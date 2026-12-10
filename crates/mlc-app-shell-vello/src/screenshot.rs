//! Screenshot capture, PNG encoding, and timestamp filename helpers.

use mlc_core::state::toolbar_state::ScreenshotDestination;
use tracing::{error, info, warn};
use vello::util::RenderSurface;
use vello::wgpu;

use crate::{chrome, PerWindowState};

/// Get current time as milliseconds since Unix epoch
pub(crate) fn now_ms() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Build a timestamp string suitable for a filename (YYYYMMDD_HHMMSS).
///
/// Uses `SystemTime` to avoid pulling in the `chrono` crate.
pub(crate) fn timestamp_for_filename() -> String {
    use web_time::SystemTime;
    use web_time::UNIX_EPOCH;

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Simple decomposition: seconds since epoch -> date/time components.
    // Accurate enough for filenames; does not handle leap seconds.
    let seconds_per_minute = 60u64;
    let seconds_per_hour = 3600u64;
    let seconds_per_day = 86400u64;

    let s = secs % seconds_per_minute;
    let m = (secs / seconds_per_minute) % 60;
    let h = (secs / seconds_per_hour) % 24;

    // Days since epoch (1970-01-01)
    let mut days = secs / seconds_per_day;

    // Convert days to year/month/day (Gregorian calendar)
    let mut year = 1970u64;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if days < days_in_year {
            break;
        }
        days -= days_in_year;
        year += 1;
    }
    let months = [31u64, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1u64;
    let mut day = days + 1;
    for (i, &days_in_month) in months.iter().enumerate() {
        let dim = if i == 1 && is_leap_year(year) {
            29
        } else {
            days_in_month
        };
        if day <= dim {
            break;
        }
        day -= dim;
        month += 1;
    }

    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        year, month, day, h, m, s
    )
}

pub(crate) fn is_leap_year(year: u64) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// The chart's content rect of the frame just submitted, as a crop in texture
/// pixels: the chart paints below the chrome strip.
fn chart_crop(pw: &PerWindowState) -> (u32, u32, u32, u32) {
    let (cx, cy, cw, ch) = pw.chart.screenshot_rect();
    (cx, cy + chrome::CHROME_HEIGHT as u32, cw, ch)
}

/// Take every screenshot this frame owes, read from the frame just submitted.
///
/// Three callers share the one readback: the user's (destination chosen by
/// the camera button's dropdown), the alert deliveries, and the agent API
/// requests. Each gets the chart's content rect. A window without a GPU
/// surface — presented in software on a machine with no GPU device — has
/// nothing to read; the requests are then answered with a failure, and the
/// user's with a log line, so none of them waits for a later frame.
pub(crate) fn capture_pending(pw: &mut PerWindowState, render: &uzor_render_hub::WindowRenderState) {
    let Some((device, queue, surface)) = render.gpu_handles() else {
        if pw.screenshot_pending || pw.chart.pending_alert_screenshot || !pw.pending_agent_screenshots.is_empty() {
            error!("[Screenshot] Capture failed: the window has no GPU surface to read");
            pw.screenshot_pending = false;
            pw.chart.pending_alert_screenshot = false;
            for (_, tx) in std::mem::take(&mut pw.pending_agent_screenshots) {
                let _ = tx.send(Err("screenshot capture failed: no GPU surface".to_string()));
            }
        }
        return;
    };

    if pw.screenshot_pending {
        pw.screenshot_pending = false;
        // Destination chosen via the camera button's dropdown (screenshot-
        // destination arc) — clipboard / file / share-link stub. Alert and
        // agent capture paths below are NOT gated by this.
        let destination = pw.chart.panel_app.toolbar_state.screenshot_destination;
        match capture_screenshot(device, queue, surface, Some(chart_crop(pw))) {
            Some((pixels, img_width, img_height)) => {
                if matches!(destination, ScreenshotDestination::Clipboard | ScreenshotDestination::ShareLink) {
                    match arboard::Clipboard::new() {
                        Ok(mut clipboard) => {
                            let img = arboard::ImageData {
                                width: img_width as usize,
                                height: img_height as usize,
                                bytes: std::borrow::Cow::Borrowed(&pixels),
                            };
                            if let Err(e) = clipboard.set_image(img) {
                                error!("[Screenshot] Clipboard error: {e}");
                            } else {
                                info!("[Screenshot] Copied to clipboard");
                            }
                        }
                        Err(e) => error!("[Screenshot] Failed to open clipboard: {e}"),
                    }
                }
                if destination == ScreenshotDestination::DownloadFile {
                    if let Some(png_bytes) = encode_png(&pixels, img_width, img_height) {
                        let filename = format!("screenshot_{}.png", timestamp_for_filename());
                        let path = screenshot_save_dir().join(&filename);
                        match std::fs::write(&path, &png_bytes) {
                            Ok(_) => info!("[Screenshot] Saved {} bytes to: {}", png_bytes.len(), path.display()),
                            Err(e) => error!("[Screenshot] Failed to write file: {e}"),
                        }
                    }
                }
                #[cfg(feature = "cloud")]
                if destination == ScreenshotDestination::ShareLink {
                    if !pw.chart.panel_app.user_settings_state.account_signed_in {
                        // Same-frame gating backstop (owner ruling
                        // 2026-09-06): the dropdown row is hidden and the
                        // click site refuses while signed out, but a stale
                        // selection surviving a sign-out could still reach
                        // here. The pixels already landed in the clipboard
                        // (the `Clipboard | ShareLink` match above) — just
                        // skip the upload.
                        warn!("[share] screenshot upload skipped: account_signed_in=false");
                    } else {
                        // The clipboard already holds the pixels (the
                        // `Clipboard | ShareLink` match above) — this is
                        // the upload half: encode the same crop as PNG
                        // bytes and hand them to `about_to_wait`, which
                        // owns `UpdaterHandle` and sends
                        // `UpdaterCommand::ShareScreenshot`. The clipboard
                        // is overwritten with the public URL once that
                        // upload succeeds (see `share_rx`'s apply block
                        // there).
                        let title = pw
                            .chart
                            .core
                            .presets()
                            .get(&pw.chart.panel_app.active_preset_id)
                            .map(|p| p.name.clone())
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| "chart".to_string());
                        match encode_png(&pixels, img_width, img_height) {
                            Some(png_bytes) => pw.pending_share_screenshot = Some((title, png_bytes)),
                            None => error!("[share] screenshot PNG encoding failed"),
                        }
                    }
                }
            }
            None => error!("[Screenshot] Capture failed"),
        }
    }

    // Alert screenshot capture — attach PNG bytes to pending delivery events.
    if pw.chart.pending_alert_screenshot {
        pw.chart.pending_alert_screenshot = false;
        if !pw.chart.pending_delivery_events.is_empty() {
            match capture_screenshot(device, queue, surface, Some(chart_crop(pw))) {
                Some((pixels, img_width, img_height)) => {
                    match encode_png(&pixels, img_width, img_height) {
                        Some(png_bytes) => {
                            info!(
                                "[AlertScreenshot] Captured {}x{} PNG ({} bytes) for {} alert(s)",
                                img_width, img_height, png_bytes.len(),
                                pw.chart.pending_delivery_events.len()
                            );
                            for event in pw.chart.pending_delivery_events.iter_mut() {
                                event.screenshot = Some(png_bytes.clone());
                            }
                        }
                        None => error!("[AlertScreenshot] PNG encoding failed"),
                    }
                }
                None => error!("[AlertScreenshot] Capture failed"),
            }
        }
    }

    // Agent screenshot requests — respond to pending HTTP handler waiters.
    if !pw.pending_agent_screenshots.is_empty() {
        let agent_screenshots = std::mem::take(&mut pw.pending_agent_screenshots);
        for (chart_id, tx) in agent_screenshots {
            match capture_screenshot(device, queue, surface, Some(chart_crop(pw))) {
                Some((pixels, w, h)) => {
                    match encode_png(&pixels, w, h) {
                        Some(png_bytes) => {
                            info!(
                                "[AgentScreenshot] Captured {}x{} PNG ({} bytes) for chart {}",
                                w, h, png_bytes.len(), chart_id
                            );
                            let _ = tx.send(Ok(mlc_backend_shell_http::state::ScreenshotData {
                                png_bytes,
                                width: w,
                                height: h,
                            }));
                        }
                        None => {
                            error!("[AgentScreenshot] PNG encoding failed for chart {}", chart_id);
                            let _ = tx.send(Err("PNG encoding failed".to_string()));
                        }
                    }
                }
                None => {
                    error!("[AgentScreenshot] Capture failed for chart {}", chart_id);
                    let _ = tx.send(Err("screenshot capture failed".to_string()));
                }
            }
        }
    }
}

/// Perform a synchronous GPU readback of the render texture.
///
/// Returns raw RGBA pixels (after optional crop) and the final `(width, height)`,
/// or `None` on failure.  The caller is responsible for PNG encoding and
/// clipboard operations so that both can share the same pixel buffer.
///
/// `crop` is `Some((x, y, w, h))` in texture-pixel coordinates.  Coordinates
/// are clamped to the texture boundary to avoid panics on out-of-bounds rects.
pub(crate) fn capture_screenshot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    surface: &RenderSurface<'_>,
    crop: Option<(u32, u32, u32, u32)>,
) -> Option<(Vec<u8>, u32, u32)> {
    let texture = &surface.target_texture;
    let size = texture.size();
    let full_width = size.width;
    let full_height = size.height;

    if full_width == 0 || full_height == 0 {
        error!("[Screenshot] Texture has zero dimension ({full_width}x{full_height})");
        return None;
    }

    let bytes_per_pixel = 4u32; // Rgba8Unorm
    let unpadded_bytes_per_row = full_width * bytes_per_pixel;

    // wgpu requires rows aligned to 256 bytes (COPY_BYTES_PER_ROW_ALIGNMENT)
    const ALIGNMENT: u32 = 256;
    let padded_bytes_per_row =
        unpadded_bytes_per_row.div_ceil(ALIGNMENT) * ALIGNMENT;

    let buffer_size = (padded_bytes_per_row * full_height) as u64;

    // Create a staging buffer for GPU -> CPU transfer
    let staging_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screenshot_staging_buffer"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // Encode the copy command
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("screenshot_copy_encoder"),
    });

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging_buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(full_height),
            },
        },
        wgpu::Extent3d {
            width: full_width,
            height: full_height,
            depth_or_array_layers: 1,
        },
    );

    queue.submit(std::iter::once(encoder.finish()));

    // Map the staging buffer and wait for completion via a channel
    let buffer_slice = staging_buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), wgpu::BufferAsyncError>>();
    buffer_slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });

    // Poll until the mapping callback fires
    loop {
        match device.poll(wgpu::PollType::Poll) {
            Ok(_) => {}
            Err(e) => {
                error!("[Screenshot] Device poll error: {e:?}");
                return None;
            }
        }
        match rx.try_recv() {
            Ok(Ok(())) => break,
            Ok(Err(e)) => {
                error!("[Screenshot] Buffer map error: {e:?}");
                return None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // Mapping not yet complete; spin and try again
                std::hint::spin_loop();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                error!("[Screenshot] Map channel disconnected unexpectedly");
                return None;
            }
        }
    }

    // Read the full pixel data (strip row padding)
    let data = buffer_slice.get_mapped_range();
    let mut full_pixels: Vec<u8> =
        Vec::with_capacity((full_width * full_height * bytes_per_pixel) as usize);

    for row in 0..full_height {
        let start = (row * padded_bytes_per_row) as usize;
        let end = start + unpadded_bytes_per_row as usize;
        full_pixels.extend_from_slice(&data[start..end]);
    }

    drop(data);
    staging_buffer.unmap();

    // Apply optional crop
    let (pixels, out_width, out_height) = if let Some((cx, cy, cw, ch)) = crop {
        // Clamp to texture bounds to avoid panics
        let cx = cx.min(full_width);
        let cy = cy.min(full_height);
        let cw = cw.min(full_width - cx);
        let ch = ch.min(full_height - cy);

        if cw == 0 || ch == 0 {
            warn!("[Screenshot] Crop rect is empty after clamping — using full frame");
            (full_pixels, full_width, full_height)
        } else {
            let mut cropped = Vec::with_capacity((cw * ch * bytes_per_pixel) as usize);
            for row in cy..(cy + ch) {
                let start = ((row * full_width + cx) * bytes_per_pixel) as usize;
                let end = start + (cw * bytes_per_pixel) as usize;
                cropped.extend_from_slice(&full_pixels[start..end]);
            }
            (cropped, cw, ch)
        }
    } else {
        (full_pixels, full_width, full_height)
    };

    Some((pixels, out_width, out_height))
}

/// Return the directory where screenshots should be saved.
///
/// Owner ruling (2026-09-05): the "Download File" destination goes to the
/// user's normal Downloads folder — where every browser download lands —
/// not Pictures. Prefers [`downloads_dir`], falling back to
/// `Pictures\Screenshots` only when Downloads cannot be resolved (no home
/// env var at all — a stripped service account), and finally to the current
/// working directory so the function always returns a usable path.
///
/// No `dirs`/`directories` crate is in this workspace's dependency tree
/// (checked before writing this), so both paths are built the same way the
/// previous Pictures-only implementation already did: joining onto the
/// platform's home-directory env var. That is also exactly what the owner
/// asked for (`%USERPROFILE%\Downloads` / `~/Downloads`), so no new
/// dependency is needed here.
pub(crate) fn screenshot_save_dir() -> std::path::PathBuf {
    if let Some(dir) = downloads_dir() {
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    if let Some(home) = home_dir() {
        let dir = home.join("Pictures").join("Screenshots");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    std::env::current_dir().unwrap_or_default()
}

/// The OS "Downloads" folder: `%USERPROFILE%\Downloads` on Windows,
/// `$HOME/Downloads` on macOS/Linux. `None` when the platform's home env
/// var is unset, letting the caller fall back.
fn downloads_dir() -> Option<std::path::PathBuf> {
    home_dir().map(|home| home.join("Downloads"))
}

/// The platform's home directory env var, unparsed: `USERPROFILE` on
/// Windows, `HOME` elsewhere.
fn home_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE").map(std::path::PathBuf::from)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    }
}

/// Encode raw RGBA pixels to PNG bytes.
pub(crate) fn encode_png(pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut png_bytes: Vec<u8> = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = match encoder.write_header() {
            Ok(w) => w,
            Err(e) => {
                error!("[Screenshot] PNG header error: {e}");
                return None;
            }
        };
        if let Err(e) = writer.write_image_data(pixels) {
            error!("[Screenshot] PNG write error: {e}");
            return None;
        }
        // writer (and encoder) drop here, releasing the borrow on png_bytes
    }
    Some(png_bytes)
}
