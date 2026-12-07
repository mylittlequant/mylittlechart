//! Paint and submit a window's frame through the uzor render hub.
//!
//! One path for the whole URX family. A frame is painted whole on the frame
//! thread — chrome, chart, overlays, sidebar, toolbar, modals, popups, toasts,
//! tooltips, spinners, in that order — into the hub's paint context, then
//! submitted. There are no cached sub-scenes: a window paints everything it
//! shows whenever it is asked to redraw.

use mlc_app_render_context::ChartCtx;
use tracing::error;
use uzor::render::{Painter as _, ShapeHelpers as _};
use uzor_render_hub::{submit_frame, SubmitParams};

use crate::{chrome, screenshot, PerWindowState};

/// Paint one frame of `pw`, submit it, and take the screenshots this frame
/// owes.
///
/// Returns the paint time and the hub's render and present times, in
/// microseconds; all three are zero when the window has no render state or
/// no size.
pub(crate) fn present_window(pw: &mut PerWindowState, frame_time: u64, msaa_samples: u8) -> (u64, u64, u64) {
    // The state is taken out of the window for the frame: the paint needs the
    // window's chart and the state at once.
    let Some(mut render) = pw.render.take() else {
        return (0, 0, 0);
    };
    let (width, height) = render.surface_config_size();
    let timing = if width == 0 || height == 0 {
        (0, 0, 0)
    } else {
        let paint_t0 = web_time::Instant::now();
        render.with_render_context(|ctx| {
            let mut chart_ctx = ChartCtx::new(ctx, None, None);
            paint_window(pw, &mut chart_ctx, frame_time, width as f64, height as f64);
        });
        // The capture flag was this paint's only: the frame is read below, and
        // the next paint decides for itself.
        pw.chart.set_capturing_screenshot(false);
        let paint_us = paint_t0.elapsed().as_micros() as u64;

        let outcome = submit_frame(
            &mut render,
            SubmitParams {
                base_color: vello::peniko::color::AlphaColor::from_rgba8(0x13, 0x17, 0x22, 0xff),
                msaa_samples,
            },
        );

        screenshot::capture_pending(pw, &render);

        if outcome.surface_lost {
            // Unrecoverable surface or device: the state is not put back, and
            // the next frame builds the window a fresh one.
            error!("[App] render surface lost — rebuilding it on the next frame");
            return (paint_us, outcome.metrics.render_to_texture_us, outcome.metrics.present_us);
        }

        (paint_us, outcome.metrics.render_to_texture_us, outcome.metrics.present_us)
    };
    pw.render = Some(render);
    timing
}

/// Paint a window's whole frame into the hub's context. The context paints in
/// physical pixels with the origin at the window's top-left corner.
fn paint_window(pw: &mut PerWindowState, ctx: &mut ChartCtx<'_>, frame_time: u64, width: f64, height: f64) {
    // Screenshot-is-chart-only arc (2026-09-05): while a screenshot is
    // pending, `ChartApp` suppresses the overlay, modal and toolbar-dropdown
    // painters, and the chrome menus and tooltips are skipped below, so the
    // capture holds chart content only.
    pw.chart.set_capturing_screenshot(pw.screenshot_pending);

    // Sync chrome colours from the chart theme.
    #[cfg(target_os = "windows")]
    let dwm_border_color: String;
    {
        let theme = pw.chart.panel_app.theme_manager.current();
        pw.chrome_state.colors.background = theme.chart.background.clone();
        pw.chrome_state.colors.icon_normal = theme.colors.text_primary.clone();
        pw.chrome_state.colors.icon_hover  = theme.colors.accent.clone();
        pw.chrome_state.colors.button_hover = theme.colors.button_bg_hover.clone();
        pw.chrome_state.colors.close_hover = theme.colors.danger.clone();
        pw.chrome_state.colors.separator   = theme.colors.toolbar_divider.clone();
        pw.chrome_state.colors.tab_accent  = theme.colors.accent.clone();
        pw.chrome_state.colors.cta_bg      = theme.colors.accent.clone();
        pw.chrome_state.colors.cta_bg_hover = theme.colors.accent_hover.clone();
        pw.chrome_state.colors.tooltip_bg  = theme.colors.button_bg.clone();
        pw.chrome_state.colors.tooltip_text = theme.colors.text_primary.clone();
        #[cfg(target_os = "windows")]
        { dwm_border_color = theme.colors.ui_border.clone(); }
    }
    #[cfg(target_os = "windows")]
    if let Some(hwnd) = pw.hwnd {
        crate::platform::win32::win32_border::set_dwm_border_color(hwnd, &dwm_border_color);
    }

    // Sync tabs from open_tabs order.
    {
        let mut tabs: Vec<chrome::Tab> = {
            let open_tabs = &pw.chart.panel_app.open_tabs;
            let active_id = &pw.chart.panel_app.active_preset_id;
            let presets_guard_sb = pw.chart.core.presets();
            open_tabs
                .iter()
                .filter_map(|tab_id| {
                    presets_guard_sb.get(tab_id).map(|p| chrome::Tab {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        active: &p.id == active_id,
                    })
                })
                .collect()
        };
        for tab in &mut tabs {
            let base = tab.name.clone();
            tab.name = pw.chart.tab_display_name(&tab.id, &base);
        }
        if pw.skeleton {
            // Skeleton: no tabs at all, chrome draws only + and system buttons.
            tabs.clear();
        } else if tabs.is_empty() {
            // Safety net: should not happen after open_tabs is always populated.
            tracing::warn!("[Chrome] WARNING: tabs empty — injecting fallback Untitled");
            tabs.push(chrome::Tab {
                id: "__fallback__".to_string(),
                name: "Untitled".to_string(),
                active: true,
            });
        } else if !tabs.iter().any(|t| t.active) {
            if let Some(first) = tabs.first_mut() {
                first.active = true;
            }
        }
        pw.chrome_state.tabs = tabs;
    }

    // The frame paints its own background: the hub's submit does not clear
    // the target under a URX scene.
    ctx.set_fill_color(&pw.chrome_state.colors.background);
    ctx.fill_rect(0.0, 0.0, width, height);

    // Chrome strip.
    {
        // Only the migration page (no live chart behind it yet) still
        // suppresses tabs/buttons — an ordinary profile-manager/welcome
        // modal dims instead (see the backdrop-dim block below) and
        // leaves the chrome interactive, same as every other modal
        // (owner's ruling 2026-08-31).
        let skeleton_active = pw.chart.panel_app.user_settings_state.profile_manager_mandatory;
        chrome::update_tab_widths(&mut *ctx, &mut pw.chrome_state, width, &pw.chart.input_coordinator);
        chrome::render(&mut *ctx, &pw.chrome_state, width, skeleton_active, &pw.chart.input_coordinator);
        if let Some(backdrop) = pw.chart.panel_app.dim_backdrop_color() {
            chrome::render_backdrop_dim(&mut *ctx, width, pw.chrome_state.flavor, &backdrop);
        }
    }

    // Everything below the chrome strip paints in chart coordinates.
    ctx.save();
    ctx.translate(0.0, chrome::CHROME_HEIGHT);

    // Chart content (panels, crosshair). The toolbar and the sidebar are
    // painted by their own passes below, so they land on top of the overlay.
    pw.chart.render(&mut *ctx, frame_time, true);

    // First live chart frame after the promote: the chart content is now
    // painted. BUT retire the big startup spinner ONLY if the chart actually
    // has bars to show — otherwise the next frame falls into
    // render_full_chart_panel's empty-bars branch (3 scale border lines +
    // per-chart spinner) and the owner sees "big spinner → empty scaffold →
    // small spinner → real chart" instead of "big spinner → real chart".
    // Holding the big spinner across the empty interval bridges that gap.
    if pw.awaiting_first_live_frame {
        let chart_populated = pw
            .chart
            .panel_app
            .panel_grid
            .iter_containers()
            .any(|(_, w)| !pw.chart.core.bubbles().bars(w.current_tag_id).is_empty());
        if chart_populated {
            pw.awaiting_first_live_frame = false;
            pw.spinner_start = None;
        }
    }

    // In skeleton mode (the mandatory migration page, which has no live
    // chart behind it) the sidebar and overlay are hidden — neither is
    // painted, so no stale pixels appear. An ordinary profile-manager/
    // welcome modal no longer counts: it dims instead of hiding, and the
    // chart underneath keeps rendering normally (owner's ruling 2026-08-31).
    let skeleton_active = pw.chart.panel_app.user_settings_state.profile_manager_mandatory;

    // Overlay layer (crosshair / cursor labels / tooltip / drawing preview).
    // Skipped entirely in skeleton mode so the crosshair never draws over the
    // loading/profile-unlock screen.
    if !skeleton_active {
        pw.chart.render_overlay(&mut *ctx);

        // Per-chart loading spinner overlay, above the overlay layer so it
        // sits above the crosshair too.
        //
        // Per-chart spinner suppressed when ANY of these is true:
        //   - big startup spinner up (`spinner_start`)
        //   - still holding the spinner across the first-live-frame gap
        //     (`awaiting_first_live_frame`)
        //   - welcome wizard / profile manager screen is up
        // Owner wants exactly one ring on screen at a time.
        let _skel_active_for_spin = pw.chart.panel_app.user_settings_state.show_profile_manager
            || pw.chart.panel_app.user_settings_state.show_welcome_wizard;
        if !pw.chart.last_loading_spinners.is_empty()
            && pw.spinner_start.is_none()
            && !pw.awaiting_first_live_frame
            && !_skel_active_for_spin
        {
            let elapsed = web_time::SystemTime::now()
                .duration_since(web_time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            render_loading_spinners(&mut *ctx, &pw.chart.last_loading_spinners, elapsed);
        }
    }

    // Sidebar (below the toolbar).
    if pw.chart.sidebar_state.is_right_open() && !skeleton_active {
        pw.chart.render_sidebar_only(&mut *ctx);
    }

    // Toolbar.
    pw.chart.render_toolbar_only(&mut *ctx);

    // Modal layer — drawn AFTER overlay (crosshair) and toolbar so that modals
    // (Symbol Search, settings dialogs, color pickers, context menu, watchlist,
    // clock popup, AND the profile-manager / welcome-wizard / skeleton-fill that
    // make up the loading/login screen) always appear on top of everything else.
    // These are application-level UI, not chart content — so they belong here,
    // above the chart+overlay, never inside the chart's own passes.
    //
    // Drawn UNCONDITIONALLY every frame: render_modal_layer internally gates each
    // sub-modal on its own is_open() flag and draws nothing when closed (cheap —
    // a few branch checks). An external "any modal open" gate was WRONG: it
    // omitted the skeleton/profile/welcome screens, so the login/wizard
    // vanished and the chart bled through. Never gate this.
    //
    // Input-frame contract: render_modal_layer() does NOT call begin_frame() /
    // end_frame() — same contract as render_toolbar_only() and render_sidebar_only().
    // Widget registrations accumulate in input_coordinator.widgets and are cleared
    // by the NEXT frame's begin_frame(), which is correct: input events that arrive
    // between renders hit-test against the most-recently-registered modal zones.
    pw.chart.render_modal_layer(&mut *ctx, frame_time);

    // Panel overlay popups — drawn after sidebar and toolbar so they appear
    // on top of both.  These include the sync color grid (panel target) and
    // the panel sync menu (gear-icon dropdown on panel headers).
    if pw.chart.has_panel_overlay_popups() {
        pw.chart.render_panel_overlay_popups(&mut *ctx);
    }

    // Back to window coordinates.
    ctx.restore();

    // Chrome context menu overlay. Suppressed while capturing a screenshot
    // (screenshot-is-chart-only arc, 2026-09-05) — a right-click tab-strip
    // menu can open down into the chart rect.
    if !pw.screenshot_pending && (pw.chrome_state.context_menu.open || pw.chrome_state.tab_list_open || pw.chrome_state.account_menu_open) {
        chrome::render_context_menu(&mut *ctx, &pw.chrome_state.context_menu, &pw.chrome_state.colors);
        chrome::render_tab_list(&mut *ctx, &pw.chrome_state, width);
    }

    // Toast overlays — restyled to the modal frame (owner ask 2026-09-09,
    // toast restyle-and-anchor follow-up to §8). Each shell's composite
    // sequence has its own slot for them: after the chrome context menu and
    // the panel popups, before the tooltip layer. Painted in chart
    // coordinates, the space `ChartApp` anchors them in.
    ctx.save();
    ctx.translate(0.0, chrome::CHROME_HEIGHT);
    pw.chart.render_toasts(&mut *ctx, frame_time);
    ctx.restore();

    // Tooltips (top-most layer): chrome + toolbar. Suppressed while capturing
    // a screenshot (screenshot-is-chart-only arc, 2026-09-05) — a hover
    // tooltip is not chart content.
    if !pw.screenshot_pending {
        chrome::render_tooltip(&mut *ctx, &pw.chrome_state, width, height);
        chrome::render_tooltip_themed(&mut *ctx, &pw.toolbar_tooltip, &pw.chrome_state.colors.tooltip_bg, &pw.chrome_state.colors.tooltip_text, width, height);
    }

    // Spinner overlay — drawn topmost when the off-thread promote worker is
    // running.
    if let Some(start) = pw.spinner_start {
        render_spinner(&mut *ctx, width, height, start.elapsed().as_millis() as u64);
    }
}

/// Render the per-chart loading spinner overlay layer.
///
/// `spinners` carries `(leaf_id, (cx, cy, radius))` for every leaf currently
/// in loading state — produced by `ChartPanelRenderResult.loading_spinner`
/// during `pw.chart.render()` and persisted on `pw.chart.last_loading_spinners`.
/// Coordinates are in chart-content space (NOT including chrome offset) so
/// the caller MUST paint them under the same translate the chart was.
///
/// "Scene-ready" is implicit: the per-chart `bars.is_empty()` check in the
/// layout layer flips false the moment bars land, the next render produces
/// an empty `last_loading_spinners` list, and this fn paints nothing — the
/// transition is instant, on the SAME frame that draws the real chart. The
/// host redraw pump keeps the spinner animated while the list is non-empty.
///
/// Owner order 2026-09-24: the ring is retired — every entry draws the
/// shared spinning-hat indicator (`mlc_app_layout::ui::widgets::
/// draw_loading_hat`), same `(cx, cy, radius)` footprint as the ring it
/// replaces (a `2*radius` square centred on `(cx, cy)`).
fn render_loading_spinners(
    ctx: &mut dyn uzor::render::RenderContext,
    spinners: &[(mlc_core::LeafId, (f64, f64, f64))],
    elapsed_ms: u64,
) {
    for (_leaf, (cx, cy, radius)) in spinners {
        let size = radius * 2.0;
        mlc_app_layout::ui::widgets::draw_loading_hat(
            ctx,
            mlc_core::state::toolbar_geometry::WidgetRect::new(cx - size / 2.0, cy - size / 2.0, size, size),
            elapsed_ms,
        );
    }
}

/// Whole-window startup spinner, drawn topmost while the off-thread promote
/// worker builds the live `ChartApp`. Owner order 2026-09-24: the ring is
/// retired — draws the shared spinning-hat indicator instead, same centring
/// rule as before (owner's rule, 2026-09-03: centred on the window minus the
/// chrome strip along its top, "прям идеально").
fn render_spinner(
    ctx: &mut dyn uzor::render::RenderContext,
    window_width: f64,
    window_height: f64,
    elapsed_ms: u64,
) {
    const RADIUS: f64 = 22.0;

    let cx = window_width / 2.0;
    let cy = chrome::CHROME_HEIGHT + (window_height - chrome::CHROME_HEIGHT) / 2.0;
    let size = RADIUS * 2.0;
    mlc_app_layout::ui::widgets::draw_loading_hat(
        ctx,
        mlc_core::state::toolbar_geometry::WidgetRect::new(cx - size / 2.0, cy - size / 2.0, size, size),
        elapsed_ms,
    );
}
