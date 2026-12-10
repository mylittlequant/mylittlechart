//! `mlc-app-shell-web` — browser shell for the MLC chart application.
//!
//! This crate is a **spike** (Phase 4 of the wasm migration plan).  It is the
//! wasm32 sibling of `mlc-app-shell-vello` (the native shell).  Everything in this
//! crate is cfg-gated under `#[cfg(target_arch = "wasm32")]` so that
//! `cargo check --workspace` (native) compiles it as an empty lib.
//!
//! # Build
//!
//! ```sh
//! cargo check -p mylittlechart-app-shell-web --target wasm32-unknown-unknown
//! wasm-pack build crates/mlc-app-shell-web --target web --out-dir ../../dist/mlc-app-shell-web
//! ```
//!
//! See `README.md` for full build + serve instructions.
//!
//! # Architecture sketch
//!
//! ```text
//! DataBridge::new().await               → Arc<DataBridge>
//! persistence::bootstrap_first_run()    ← default profile if localStorage is empty;
//!                                          true return raises the welcome wizard
//! ProfileManager::load(None)            ← profile + templates + presets + snapshots
//! BackendCore::new(bridge, None)        → Arc<BackendCore>   (no trading mgr on wasm)
//! ChartApp::new_window(core, ..)        → ChartApp  (seeds core from profile_manager,
//!                                          loads watchlists, restores/creates active preset)
//!
//! WebWindowProvider::from_id("chart")   ← DOM event source
//! Canvas2dChartRenderContext            ← render surface (mlc_core::RenderContext impl)
//!
//! requestAnimationFrame loop:
//!   provider.poll_events() → dispatch to ChartApp via mlc_app_input_shell::process_event
//!   chart_app.tick(now_ms) → flush_pending_autosave (active preset)
//!   persistence::save_persistent_state() when profile/watchlists/presets are dirty
//!   canvas_ctx = get_canvas_context()
//!   chart_app.render(&mut ctx, now_ms, false)
//!
//! visibilitychange (hidden) / beforeunload:
//!   persistence::save_persistent_state() + station.flush_persistence() (OPFS)
//! ```
//!
//! See `persistence.rs` for the full shell-persistence-duties writeup.

#[cfg(target_arch = "wasm32")]
mod context;
#[cfg(target_arch = "wasm32")]
mod perf;
#[cfg(target_arch = "wasm32")]
mod persistence;
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
mod cloud_session;
// wired by the MLC coordinator
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
pub mod messenger_io;

/// Counting global allocator (wasm-leak differential, 2026-07-26).
///
/// The renderer's RSS reached 3.8+GB while the native app sits at
/// ~500-600MB for the same workload. Wasm linear memory can only GROW
/// (no shrink in wasm32; Rust's dlmalloc never releases pages), so the
/// question is what pushes the HIGH-WATER: real retention (live bytes
/// climb with it) or dlmalloc fragmentation under per-frame churn (live
/// bytes flat while `__MLC_WASM_MEM_MB()` climbs). These counters split
/// the two — read them in `MLC_DEBUG.alloc_live_mb` / `alloc_peak_mb`
/// next to the index.html probe. Overhead: two relaxed atomics per
/// alloc/free — noise at this frame budget.
#[cfg(target_arch = "wasm32")]
mod alloc_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    pub static LIVE: AtomicUsize = AtomicUsize::new(0);
    pub static PEAK: AtomicUsize = AtomicUsize::new(0);
    pub static ALLOCS: AtomicUsize = AtomicUsize::new(0);

    pub struct CountingAlloc;

    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = System.alloc(l);
            if !p.is_null() {
                let live = LIVE.fetch_add(l.size(), Relaxed) + l.size();
                PEAK.fetch_max(live, Relaxed);
                ALLOCS.fetch_add(1, Relaxed);
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            System.dealloc(p, l);
            LIVE.fetch_sub(l.size(), Relaxed);
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
            let np = System.realloc(p, l, new_size);
            if !np.is_null() {
                if new_size >= l.size() {
                    let grow = new_size - l.size();
                    let live = LIVE.fetch_add(grow, Relaxed) + grow;
                    PEAK.fetch_max(live, Relaxed);
                } else {
                    LIVE.fetch_sub(l.size() - new_size, Relaxed);
                }
                ALLOCS.fetch_add(1, Relaxed);
            }
            np
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static GLOBAL_ALLOC_PROBE: alloc_probe::CountingAlloc = alloc_probe::CountingAlloc;

#[cfg(target_arch = "wasm32")]
use context::Canvas2dChartRenderContext;

#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;
#[cfg(target_arch = "wasm32")]
use std::sync::Arc;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local;

#[cfg(target_arch = "wasm32")]
use uzor::layout::window::WindowProvider;
#[cfg(target_arch = "wasm32")]
use uzor_window_web::WebWindowProvider;

#[cfg(target_arch = "wasm32")]
use mlc_app::ChartApp;
#[cfg(target_arch = "wasm32")]
use mlc_backend_data_bridge::DataBridge;
#[cfg(target_arch = "wasm32")]
use mlc_app_input_shell::{ChromeFlavor, CHROME_HEIGHT};

// ─── Entry point ──────────────────────────────────────────────────────────────

/// WASM entry point — invoked automatically when the module is loaded.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(start)]
pub fn start() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".to_string());
        let msg = info.payload().downcast_ref::<&'static str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("<non-string payload>");
        let js_err = js_sys::Error::new("[panic-trace]");
        let stack = js_sys::Reflect::get(&js_err, &"stack".into())
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_else(|| "<no stack>".to_string());
        web_sys::console::error_1(
            &format!("[PANIC] at {} :: {}\n=== CALLER STACK ===\n{}", loc, msg, stack).into()
        );
        console_error_panic_hook::hook(info);
    }));
    // Route all `tracing::*` calls (dig3 connectors + station internals)
    // into the browser console. Without this the WS heal loops, mux churn,
    // and silence-timer fires are silent on wasm and the bridge appears
    // healthy when it's actually thrashing reconnects.
    // Bridge `log`-crate records (mlc-app layer) into tracing so they reach
    // the console alongside dig3's native tracing output.
    let _ = tracing_log::LogTracer::init();
    // Level: INFO by default, raised by `?log=trace|debug` (or
    // localStorage "mlc.log"). This used to be TRACE unconditionally — "loud,
    // that's the point" — and in the 0.5.593 release it meant every WS frame
    // (`dig3::ws::frame received … payload_len`) became a styled console
    // line: 31 349 of them in 110 s on production (285/s), each one a
    // formatted String plus a console.log call on the main thread, retained
    // by the browser for the life of the tab. That is a measured cost paid
    // by every visitor, not a diagnostic. INFO still shows connect/heal/
    // resub and every WARN/ERROR; the per-frame stream is opt-in.
    let log_level = log_level_from_url_or_storage();
    tracing_wasm::set_as_global_default_with_config(
        tracing_wasm::WASMLayerConfigBuilder::new()
            .set_max_level(log_level)
            .build(),
    );
    // The data bridge's `dlog!` lines (`[catalogue] …`, `[tick_writers] …`,
    // prewarm timings) follow the same switch: on unless the page asked for
    // DEBUG or TRACE, they stay silent — they used to print for everyone.
    mlc_backend_data_bridge::enable_debug_log(log_level >= tracing::Level::DEBUG);
    web_sys::console::log_1(&"[mlc-app-shell-web] booting".into());
    apply_dev_proxy_gate_from_url();
    // `?share=<token>` viewer mode (chart-sharing arc) — parsed next to the
    // other boot-time URL gate; the fetch itself is async and runs at the
    // top of `run()`, before any app state exists.
    let share_token = share_token_from_url().or_else(share_token_from_cookie);
    clear_share_cookie();
    if share_token.is_some() {
        forget_share_query();
    }

    spawn_local(async move {
        if let Err(e) = run(share_token).await {
            web_sys::console::error_1(&format!("[mlc-app-shell-web] fatal: {:?}", e).into());
        }
    });
}

/// DEV-only: `?mlc_proxy_gate=entitled` flips the whole-proxy gate to
/// [`ArchiveProxyGate::Entitled`] with no claim, so must-proxy venues fail
/// with the paid-proxy error. Production index.html never sets this.
/// Must run BEFORE `DataBridge::new` — the hub reads the override map at
/// connector construction.
#[cfg(target_arch = "wasm32")]
fn apply_dev_proxy_gate_from_url() {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    let entitled_mode = search
        .split(|c| c == '?' || c == '&')
        .any(|p| p == "mlc_proxy_gate=entitled");
    if !entitled_mode {
        return;
    }
    mlc_backend_data_bridge::set_archive_proxy_gate(
        mlc_backend_data_bridge::ArchiveProxyGate::Entitled,
    );
    mlc_backend_data_bridge::set_archive_proxy_entitled(false);
    web_sys::console::warn_1(
        &"[mlc-app-shell-web] DEV mlc_proxy_gate=entitled — proxy denied".into(),
    );
}

/// Parse `?share=<token>` out of the page URL (chart-sharing arc).
/// Same split grammar as `apply_dev_proxy_gate_from_url` above.
#[cfg(target_arch = "wasm32")]
fn share_token_from_url() -> Option<String> {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    search
        .trim_start_matches('?')
        .split('&')
        .find_map(|p| p.strip_prefix("share="))
        .filter(|t| share_token_chars(t))
        .map(|t| t.to_string())
}

/// One-shot cookie the server sets while it redirects `/?share=` to `/`.
/// The address bar stays clean. The tab holds the token.
#[cfg(target_arch = "wasm32")]
fn share_token_from_cookie() -> Option<String> {
    let doc = web_sys::window()?.document()?;
    let raw = js_sys::Reflect::get(&doc, &"cookie".into()).ok()?.as_string()?;
    raw.split(';').find_map(|part| {
        let part = part.trim();
        let value = part.strip_prefix("mlc_share=")?;
        share_token_chars(value).then(|| value.to_string())
    })
}

#[cfg(target_arch = "wasm32")]
fn share_token_chars(token: &str) -> bool {
    token.len() == 32 && token.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(target_arch = "wasm32")]
fn clear_share_cookie() {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let _ = js_sys::Reflect::set(
            &doc,
            &"cookie".into(),
            &"mlc_share=; Max-Age=0; Path=/; Secure; SameSite=Lax".into(),
        );
    }
}

/// Drop `share` from the address bar. The token is already in memory.
#[cfg(target_arch = "wasm32")]
fn forget_share_query() {
    let Some(win) = web_sys::window() else { return };
    let Ok(search) = win.location().search() else { return };
    if !search.contains("share=") {
        return;
    }
    let kept: Vec<&str> = search
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("share=") && !p.starts_with("v="))
        .collect();
    let path = win.location().pathname().unwrap_or_else(|_| "/".to_string());
    let hash = win.location().hash().unwrap_or_default();
    let next = if kept.is_empty() {
        format!("{path}{hash}")
    } else {
        format!("{path}?{}{hash}", kept.join("&"))
    };
    if let Ok(history) = win.history() {
        let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&next));
    }
}

/// Console log level: `?log=trace|debug|info|warn|error` in the page URL,
/// else `localStorage["mlc.log"]` with the same words, else INFO. Same split
/// grammar as `share_token_from_url` above; read once at boot, before the
/// tracing subscriber is installed (see `start`).
#[cfg(target_arch = "wasm32")]
fn log_level_from_url_or_storage() -> tracing::Level {
    let parse = |s: &str| match s.trim().to_ascii_lowercase().as_str() {
        "trace" => Some(tracing::Level::TRACE),
        "debug" => Some(tracing::Level::DEBUG),
        "info" => Some(tracing::Level::INFO),
        "warn" | "warning" => Some(tracing::Level::WARN),
        "error" => Some(tracing::Level::ERROR),
        _ => None,
    };
    let from_url = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|search| {
            search
                .trim_start_matches('?')
                .split('&')
                .find_map(|p| p.strip_prefix("log=").and_then(parse))
        });
    if let Some(level) = from_url {
        return level;
    }
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .and_then(|storage| storage.get_item("mlc.log").ok().flatten())
        .and_then(|v| parse(&v))
        .unwrap_or(tracing::Level::INFO)
}

/// How a `?share=<token>` boot resolves (cloud builds only).
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
enum ShareBoot {
    /// No `?share=` param, or the fetch said no — normal boot.
    Normal,
    /// Screenshot share — the browser was redirected to the PNG; the app
    /// never boots (v1 viewer for screenshots, per the sharing spec).
    Redirect,
    /// Live share — the frozen preset plus the meta
    /// `ChartApp::open_shared_preset` needs to label the tab and gate the
    /// Clone action: token, title, owner, kind, effective rights, expiry.
    Live(
        mlc_core::preset::preset::ChartPreset,
        mlc_app::SharedChartMeta,
        bool,
        Vec<mlc_app::share_stream::ShareInboundOp>,
    ),
    /// `?share=` named a link the server no longer has (404, 403, 410) or one
    /// this build cannot open. No tab is made; the person is told.
    Gone(String),
    /// `?share=` could not be checked right now (offline, 5xx). No tab is
    /// made; the token is kept in the saved tabs so the next boot asks again.
    Dead(String),
}

/// Every settled object the server has for this token, in seq order.
/// Failure leaves the preset as it was published; the poll retries.
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
async fn load_share_ops(
    transport: &mlc_cloud::FetchTransport,
    token: &str,
) -> (bool, Vec<mlc_app::share_stream::ShareInboundOp>) {
    let mut after = 0i64;
    let mut live = false;
    let mut out = Vec::new();
    for _ in 0..40 {
        let Ok(resp) = transport.share_get_ops(token, after).await else {
            break;
        };
        live = resp.live;
        if resp.ops.is_empty() {
            break;
        }
        let mut tail = after;
        for op in resp.ops {
            if op.seq > tail {
                tail = op.seq;
            }
            out.push(mlc_app::share_stream::ShareInboundOp {
                seq: op.seq,
                kind: op.kind,
                object_id: op.object_id,
                body: op.body,
            });
        }
        if tail <= after || out.len() > 4000 {
            break;
        }
        after = tail;
    }
    (live, out)
}

/// Resolve a `?share=<token>` boot BEFORE any chart state exists.
///
/// The fetch goes through a throwaway anonymous transport: the share token
/// alone is the capability, and the viewer's own session (if any) must not
/// ride along. Live shares deserialize the frozen `ChartPreset` — a
/// `PRESET_VERSION` mismatch or a corrupt body falls back to a normal boot
/// with a console error rather than stranding the viewer on an error page.
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
async fn resolve_share_boot(token: Option<String>) -> ShareBoot {
    let Some(token) = token else { return ShareBoot::Normal };
    let transport = mlc_cloud::FetchTransport::new(mlc_cloud::CloudConfig {
        server_url: String::new(),
        token: None,
        profile_id: String::new(),
        device_id: String::new(),
        attestation: None,
    });
    match transport.share_get_public(&token).await {
        Ok(mlc_cloud::SharePublicResponse::Screenshot { png_url, .. }) => {
            web_sys::console::log_1(
                &format!("[share] screenshot share — redirecting to {}", png_url).into(),
            );
            if let Some(w) = web_sys::window() {
                let _ = w.location().assign(&png_url);
            }
            ShareBoot::Redirect
        }
        Ok(mlc_cloud::SharePublicResponse::Live { preset, title, owner, expires_at, rights, revision, .. }) => {
            match serde_json::from_value::<mlc_core::preset::preset::ChartPreset>(preset) {
                Ok(p) if p.version == mlc_core::preset::preset::PRESET_VERSION => {
                    web_sys::console::log_1(
                        &format!("[share] viewer boot on shared preset '{}' ({}), owner {}", title, p.id, owner).into(),
                    );
                    let (live, ops) = load_share_ops(&transport, &token).await;
                    let meta = mlc_app::SharedChartMeta {
                        token,
                        title,
                        owner_label: owner,
                        kind: "live".to_string(),
                        rights,
                        expires_at,
                        revision,
                    };
                    ShareBoot::Live(p, meta, live, ops)
                }
                Ok(p) => {
                    web_sys::console::error_1(
                        &format!("[share] preset version {} unsupported (client is on {})",
                            p.version, mlc_core::preset::preset::PRESET_VERSION).into(),
                    );
                    ShareBoot::Gone(token)
                }
                Err(e) => {
                    web_sys::console::error_1(
                        &format!("[share] shared preset did not deserialize: {}", e).into(),
                    );
                    ShareBoot::Gone(token)
                }
            }
        }
        Err(mlc_cloud::CloudError::Http { status, .. }) if matches!(status, 403 | 404 | 410) => {
            web_sys::console::warn_1(&format!("[share] link answered {status}: gone").into());
            ShareBoot::Gone(token)
        }
        Err(e) => {
            web_sys::console::error_1(
                &format!("[share] share fetch failed: {e}").into(),
            );
            ShareBoot::Dead(token)
        }
    }
}

/// Boot-time re-fetch of every shared tab `ChartApp::new_window`'s restore
/// path re-anchored as a placeholder (shared-tab-reload-anchor arc,
/// 2026-09-23) — one throwaway anonymous fetch per entry, same transport
/// shape `resolve_share_boot` above uses for the `?share=` boot path. Each
/// outcome is applied back through `state` (`try_borrow_mut`, same
/// defensive pattern `install_persistence_flush_hooks` already uses for a
/// background callback that can race a live frame's borrow) rather than
/// panicking on a double-borrow — a fetch settling mid-frame just waits for
/// the next JS microtask tick to apply.
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
fn spawn_share_reopen_fetches(
    state: Rc<RefCell<WebAppState>>,
    pending: Vec<mlc_app::share_viewer::PendingReopenShare>,
) {
    for entry in pending {
        let state = state.clone();
        spawn_local(async move {
            let transport = mlc_cloud::FetchTransport::new(mlc_cloud::CloudConfig {
                server_url: String::new(),
                token: None,
                profile_id: String::new(),
                device_id: String::new(),
                attestation: None,
            });
            match transport.share_get_public(&entry.token).await {
                Ok(mlc_cloud::SharePublicResponse::Live { preset, title, owner, expires_at, rights, revision, .. }) => {
                    match serde_json::from_value::<mlc_core::preset::preset::ChartPreset>(preset) {
                        Ok(p) if p.version == mlc_core::preset::preset::PRESET_VERSION => {
                            let meta = mlc_app::SharedChartMeta {
                                token: entry.token.clone(),
                                title,
                                owner_label: owner,
                                kind: "live".to_string(),
                                rights,
                                expires_at,
                                revision,
                            };
                            let (live, ops) = load_share_ops(&transport, &entry.token).await;
                            let can_send = meta.rights.iter().any(|r| r == "edit");
                            let token = meta.token.clone();
                            if let Ok(mut st) = state.try_borrow_mut() {
                                if let Err(e) = st.chart.fill_shared_placeholder(&entry.placeholder_id, meta, p) {
                                    web_sys::console::error_1(&format!("[share] reopen fill failed: {}", e).into());
                                } else {
                                    st.chart.queue_share_catchup(mlc_app::share_stream::ShareCatchup {
                                        token,
                                        live,
                                        can_send,
                                        ops,
                                    });
                                }
                            }
                        }
                        Ok(p) => {
                            // A schema version this build can never restore
                            // — retrying it on the next boot would not help.
                            web_sys::console::error_1(
                                &format!("[share] reopen '{}': preset version {} unsupported (this build is on {})",
                                    entry.token, p.version, mlc_core::preset::preset::PRESET_VERSION).into(),
                            );
                            if let Ok(mut st) = state.try_borrow_mut() {
                                st.chart.share_reopen_gone(&entry.placeholder_id);
                            }
                        }
                        Err(e) => {
                            web_sys::console::error_1(
                                &format!("[share] reopen '{}': shared preset did not deserialize: {}", entry.token, e).into(),
                            );
                            if let Ok(mut st) = state.try_borrow_mut() {
                                st.chart.share_reopen_gone(&entry.placeholder_id);
                            }
                        }
                    }
                }
                Ok(mlc_cloud::SharePublicResponse::Screenshot { .. }) => {
                    // A screenshot share has no chart to re-anchor — same
                    // "nothing left to retry" verdict as a 404.
                    if let Ok(mut st) = state.try_borrow_mut() {
                        st.chart.share_reopen_gone(&entry.placeholder_id);
                    }
                }
                Err(mlc_cloud::CloudError::Http { status: 404, .. })
                | Err(mlc_cloud::CloudError::Http { status: 403, .. }) => {
                    if let Ok(mut st) = state.try_borrow_mut() {
                        st.chart.share_reopen_gone(&entry.placeholder_id);
                    }
                }
                Err(e) => {
                    // Offline / 5xx / decode failure — worth retrying on
                    // the next boot rather than dropping the entry for good.
                    web_sys::console::warn_1(
                        &format!("[share] reopen '{}' transient failure: {}", entry.token, e).into(),
                    );
                    if let Ok(mut st) = state.try_borrow_mut() {
                        st.chart.share_reopen_transient(&entry.placeholder_id, &entry.token);
                    }
                }
            }
        });
    }
}

/// Non-`cloud` builds carry no `mlc-cloud` transport dependency at all —
/// a placeholder installed by a prior `cloud` build's save just stays
/// "Loading shared chart…" until a `cloud`-enabled build reopens it.
#[cfg(all(target_arch = "wasm32", not(feature = "cloud")))]
fn spawn_share_reopen_fetches(
    _state: Rc<RefCell<WebAppState>>,
    _pending: Vec<mlc_app::share_viewer::PendingReopenShare>,
) {
}

/// Tell the boot page (`index.html` / the published `app-boot.js`) that the
/// UI has painted its first frame, so it can dismiss the splash. Set once;
/// the splash never waits for market data.
#[cfg(target_arch = "wasm32")]
fn mark_ui_painted() {
    thread_local! {
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    if let Some(win) = web_sys::window() {
        let _ = js_sys::Reflect::set(&win, &"__MLC_UI_PAINTED__".into(), &true.into());
    }
}

// ─── Boot-time theme helpers ────────────────────────────────────────────────

/// Resolve the starting theme from the browser's own colour-scheme
/// preference — used ONLY when the profile carries no saved theme yet (a
/// genuine first visit). Owner's ruling 2026-08-31: keep this to the two
/// base themes; `high_contrast`, `mascot`/wizard_hat, `surf`, `vaporwave`
/// and `terminal` are deliberate picks, never inferred.
#[cfg(target_arch = "wasm32")]
fn preferred_theme_from_browser() -> &'static str {
    let Some(window) = web_sys::window() else { return "dark"; };
    match window.match_media("(prefers-color-scheme: light)") {
        Ok(Some(mql)) if mql.matches() => "light",
        _ => "dark",
    }
}

/// Mirror the resolved chart background into a single plain-text
/// localStorage key so the boot placeholder — pure HTML/CSS, painted before
/// any wasm runs — can match the session's theme instead of hardcoding one.
/// Call this everywhere the theme is actually applied (boot restore AND the
/// per-frame `theme_changed` drain) so the key can never drift from what the
/// app renders. `index.html` reads it back with `#131722`/dark-media-query
/// as the fallback for a key that was never written (owner's ruling
/// 2026-08-31).
#[cfg(target_arch = "wasm32")]
fn write_boot_bg(bg: &str) {
    let Some(window) = web_sys::window() else { return; };
    let Some(storage) = window.local_storage().ok().flatten() else { return; };
    let _ = storage.set_item("mlc.boot.bg", bg);
}

// ─── Async boot sequence ───────────────────────────────────────────────────────

#[cfg(target_arch = "wasm32")]
async fn run(share_token: Option<String>) -> Result<(), JsValue> {
    // `?share=` viewer boot (chart-sharing arc) — resolved FIRST so a
    // screenshot share redirects without paying the bridge/app startup.
    // Unlike the pre-rights-v1 cut, resolving a live share no longer freezes
    // this whole session into a bare, no-persistence viewer: the visitor's
    // own profile boots exactly as it does without the query param (commit
    // 794818a0's "a share viewer keeps its session", extended here from just
    // the cloud session to the whole boot), and the shared chart is layered
    // on afterward as one more read-only tab via `ChartApp::
    // open_shared_preset`. `ChartApp::is_readonly_tab` (per preset id,
    // `mlc-app/src/share_viewer.rs`) is what protects that one tab from
    // edits/autosave/persistence from here on — there is no shell-wide
    // read-only flag anymore.
    #[cfg(feature = "cloud")]
    let share_boot = resolve_share_boot(share_token).await;
    #[cfg(not(feature = "cloud"))]
    if share_token.is_some() {
        web_sys::console::warn_1(
            &"[share] ?share= ignored — this build has no cloud support".into(),
        );
    }
    #[cfg(feature = "cloud")]
    if matches!(share_boot, ShareBoot::Redirect) {
        // The browser is navigating to the PNG; never boot the app.
        return Ok(());
    }

    let (bridge, live_rx, _connector_ready_rx) = DataBridge::new().await;
    // 2026-06-24: do NOT hold the first receiver alive — `broadcast::Sender`
    // measures "lag" per-receiver, and any unread receiver drags the slow-
    // consumer counter on the whole channel. With this rx idle, BarUpdate
    // frames piling up at 290/s overflow the 65536 buffer in <4 min and the
    // backend's properly-drained receiver silently gets `Lagged`-skipped on
    // every later try_recv. Drop it explicitly so the only live receiver is
    // the one BackendCore::new owns via `bridge.add_listener()`.
    drop(live_rx);
    let bridge = Arc::new(bridge);
    web_sys::console::log_1(&"[mlc-app-shell-web] bridge ready".into());

    // ── Shell persistence duties (parity with mlc-app-shell-vello/src/main.rs
    // ProfileManager::load / record_launch / save_profile boot sequence,
    // ~4928-4990) ────────────────────────────────────────────────────────────
    // First-run: no profile in localStorage yet — create a single "default"
    // profile so the app is never profile-less, and remember whether this
    // just happened so the welcome wizard can be raised below once `app`
    // exists. Returning visits are a no-op here; `ProfileManager::load`
    // below resolves the existing profile either way.
    // A `?share=` boot goes through this exactly like any other boot (see
    // `run`'s own doc above) — the visitor's own profile is created/loaded/
    // saved the same as always; only the shared preset layered on further
    // down is protected, per-preset, via `is_readonly_tab`.
    let is_first_run = persistence::bootstrap_first_run();

    let mut profile_manager = mlc_app::user_manager::ProfileManager::load(None);
    // Glass only for a profile this boot just created. A returning profile
    // with an empty `active_ui_style` stays Solid (that empty string is the
    // old default). Theme stays the browser `prefers-color-scheme` pick
    // below, so a new session opens Glass+light or Glass+dark.
    if is_first_run
        && !profile_manager.profile.ui.welcome_wizard_seen
        && profile_manager.profile.ui.active_ui_style.is_empty()
    {
        profile_manager.profile.ui.active_ui_style = "glass".to_string();
    }
    profile_manager.profile.record_launch(env!("CARGO_PKG_VERSION"));
    if let Err(e) = profile_manager.save_profile() {
        web_sys::console::error_1(
            &format!("[mlc-app-shell-web] failed to save profile at startup: {:?}", e).into(),
        );
    }

    // Best-effort: ask the browser not to evict localStorage under storage
    // pressure. Fire-and-forget — result is only logged.
    persistence::request_storage_persistence();

    // `ChartApp::new_window` seeds core.templates/core.presets/core.user from
    // `profile_manager` and calls `self.load_watchlists()` itself (reads
    // watchlists.json straight from `global_storage()`) — no manual
    // pre-seeding needed here, same division of labour as the native shell's
    // `App::new` → `mlc_app::ChartApp::new_window` call.
    // Paper-only trading manager (TradingConfig::is_paper defaults true, and
    // there is no way to enter real API credentials from this shell). Wasm
    // arm of TradingManager::new has no runtime_handle param — spawn_task
    // uses wasm_bindgen_futures::spawn_local instead of tokio::Handle::spawn.
    let trading = mlc_backend::trading::TradingManager::new(
        bridge.clone(),
        std::path::PathBuf::from("."),
    ).ok();
    let core = mlc_backend::BackendCore::new(bridge.clone(), trading);
    let profile = profile_manager.profile.clone();
    // Restore = this shell's saved WindowState — the native shell passes
    // profile.windows[i] per OS window; the per-window state (active
    // preset id, open tabs, sidebar) lives THERE, not in the legacy
    // top-level profile fields. Passing None here made `new_window`
    // resolve an empty active_preset_id → `has_saved_preset == false` →
    // fresh default chart on EVERY boot (restore never ran).
    let restore = profile
        .ui
        .windows
        .iter()
        .find(|w| w.window_id == "win_web")
        .or_else(|| profile.ui.windows.first());
    let mut app = ChartApp::new_window(
        core,
        bridge.clone(),
        "win_web".to_string(),
        restore,
        &profile,
        &profile_manager,
        false,
    );
    // Shell duty (native parity: main.rs:1258 applies AppState.theme_preset
    // to every fresh window): restore the profile's saved theme preset —
    // without this a reload always came back on the default dark theme. A
    // genuinely empty `active_theme` (true first visit — no session, no
    // saved profile theme) follows the browser's own colour-scheme
    // preference instead of silently defaulting to dark (owner's ruling
    // 2026-08-31) — this is also what the wizard's Theme page opens on.
    let applied_theme_preset: String = if !profile.ui.active_theme.is_empty() {
        app.set_chart_theme(&profile.ui.active_theme);
        profile.ui.active_theme.clone()
    } else {
        let preset = preferred_theme_from_browser();
        app.set_chart_theme(preset);
        preset.to_string()
    };
    if let Some(style) = mlc_core::UIStyle::from_name(&profile.ui.active_ui_style) {
        app.panel_app.theme_manager.current_mut().set_style(style);
    }
    // Boot-placeholder parity: the plain HTML/CSS splash that painted before
    // this wasm module even loaded needs to know this session's resolved
    // background for the NEXT load — write it now so a reload never flashes
    // the wrong theme.
    write_boot_bg(&app.panel_app.theme_manager.current().chart.background);

    // Live-share viewer: layer the frozen preset on as a fresh, read-only
    // tab via the shared restore path both shells call (`ChartApp::
    // open_shared_preset`, `mlc-app/src/share_viewer.rs`) — inserts under a
    // fresh id, marks it read-only, stores `meta` for the tab chrome, and
    // switches this window onto it (`ChartApp::load_preset` under the hood),
    // the same restore path a chrome tab click takes. Runs AFTER
    // `new_window`'s own restore so the shared tab wins the strip; the
    // visitor's OWN tabs, if any, stay exactly as restored.
    #[cfg(feature = "cloud")]
    match share_boot {
        ShareBoot::Live(preset, meta, live, ops) => {
            let title = meta.title.clone();
            let token = meta.token.clone();
            let can_send = meta.rights.iter().any(|r| r == "edit");
            let opened = if let Some(id) = app.share_tab_id_for_token(&token) {
                match app.fill_shared_placeholder(&id, meta, preset) {
                    Ok(()) => {
                        web_sys::console::log_1(
                            &format!("[share] filled existing tab {} for '{}'", id, title).into(),
                        );
                        true
                    }
                    Err(e) => {
                        web_sys::console::error_1(
                            &format!("[share] fill of '{}' failed: {}", title, e).into(),
                        );
                        false
                    }
                }
            } else {
                match app.open_shared_preset(meta, preset) {
                    Ok(id) => {
                        web_sys::console::log_1(
                            &format!("[share] opened shared preset '{}' ({}) as a read-only tab", title, id).into(),
                        );
                        true
                    }
                    Err(e) => {
                        web_sys::console::error_1(
                            &format!("[share] failed to open shared preset '{}': {}", title, e).into(),
                        );
                        app.share_link_unavailable();
                        false
                    }
                }
            };
            if opened {
                app.queue_share_catchup(mlc_app::share_stream::ShareCatchup {
                    token,
                    live,
                    can_send,
                    ops,
                });
            }
        }
        ShareBoot::Gone(token) => {
            // A saved tab for the same token is told by its own re-fetch.
            if app.share_tab_id_for_token(&token).is_none() {
                app.share_link_unavailable();
            }
        }
        ShareBoot::Dead(token) => {
            if app.share_tab_id_for_token(&token).is_none() {
                app.share_link_deferred(&token);
            }
        }
        ShareBoot::Normal | ShareBoot::Redirect => {}
    }

    // First-run courtesy (owner's ruling 2026-08-31): `bootstrap_first_run`
    // above had to create a profile from nothing — raise the wizard
    // (theme → language → name) instead of staying silent. A returning
    // visitor with a stored profile never sees this; dismissing keeps the
    // profile bootstrap already created.
    // Gated on the profile's own persisted `welcome_wizard_seen`, not on
    // `is_first_run` (owner's ruling 2026-09-02: the wizard shows once in a
    // profile's life, and afterwards the answer comes from user data). On a
    // true first run the flag is false on the profile just bootstrapped, so
    // this still fires; `is_first_run` stays in the condition because the
    // seeding below is specifically about what boot just applied.
    if is_first_run && !app.core.user().profile().ui.welcome_wizard_seen {
        app.panel_app.user_settings_state.show_welcome_wizard = true;
        // The Theme page's "active" row highlight reads
        // `wizard_selected_theme`, which is otherwise only set by clicking
        // a row — seed it with what boot just applied (the browser-matched
        // choice) so the wizard opens on that choice already selected
        // instead of a hardcoded "dark" fallback.
        app.panel_app.user_settings_state.wizard_selected_theme = applied_theme_preset;
    }

    // Shell duty (native parity: main.rs populates these when it creates a
    // window). Without it the Profiles page renders an empty list however
    // many profiles are on disk — measured on the stand: two profiles in
    // localStorage, nothing listed. The dispatcher's rename/delete
    // follow-ups refresh these, so the list would appear only after an
    // unrelated edit, which is the sort of "works once you poke it" bug that
    // hides for months.
    {
        let profiles = profile_manager.available_profiles();
        let uss = &mut app.panel_app.user_settings_state;
        uss.available_profiles = profiles
            .iter()
            .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone()))
            .collect();
        uss.profiles_with_vault_status = profiles
            .iter()
            .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone(), p.has_vault))
            .collect();
        // Which of those profiles is the live one. Native sets this when it
        // creates a window (`main.rs`); this shell never did, so it stayed
        // the empty string — and every lookup keyed on it silently missed.
        // Measured on the stand: a profile with `vault.enc`, `salt.hex` and
        // `recovery_key.enc` all present in storage, and the vault surface
        // announcing "No vault yet", because the row it looks for is found
        // by this id and no row has an empty one.
        uss.runtime_profile_id = profile_manager.profile.domain.profile_id.clone();
    }

    web_sys::console::log_1(&"[mlc-app-shell-web] app ready".into());

    let provider = WebWindowProvider::from_id("chart")
        .map_err(|e| JsValue::from_str(&e))?;
    install_wheel_meta_listener()?;

    web_sys::console::log_1(&"[mlc-app-shell-web] render loop running".into());
    run_render_loop(app, provider, bridge, profile_manager)
}

/// What the newest DOM `wheel` event said about its kind. uzor's own wheel
/// listener converts every event to CSS pixels and drops `deltaMode` and
/// `ctrlKey`; the chart needs both to tell a continuous trackpad scroll or
/// pinch from a line-mode wheel notch.
#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy)]
struct WheelMeta {
    /// `deltaMode == DOM_DELTA_PIXEL`.
    pixel_mode: bool,
    /// `ctrlKey` (a trackpad pinch arrives as ctrl + wheel).
    ctrl_key: bool,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WHEEL_META: std::cell::Cell<WheelMeta> =
        const { std::cell::Cell::new(WheelMeta { pixel_mode: false, ctrl_key: false }) };
}

/// Record every wheel event's kind next to uzor's own listener. Both fire in
/// the same dispatch, before the render loop drains the queued events.
#[cfg(target_arch = "wasm32")]
fn install_wheel_meta_listener() -> Result<(), JsValue> {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;

    let canvas = get_canvas("chart").ok_or_else(|| JsValue::from_str("canvas#chart not found"))?;
    let closure = Closure::wrap(Box::new(move |ev: web_sys::WheelEvent| {
        WHEEL_META.with(|m| m.set(WheelMeta { pixel_mode: ev.delta_mode() == 0, ctrl_key: ev.ctrl_key() }));
    }) as Box<dyn FnMut(web_sys::WheelEvent)>);
    canvas.add_event_listener_with_callback("wheel", closure.as_ref().unchecked_ref())?;
    // Lives as long as the page, like uzor's own listeners.
    closure.forget();
    Ok(())
}

/// Flush both persistence layers on tab close/hide.
///
/// - OPFS-backed market-data cache (`station.flush_persistence()`, pre-
///   existing) — async, buffered dat/idx/blob writes.
/// - Profile/preset/watchlist/template/snapshot state
///   ([`persistence::save_persistent_state`], new) — sync, localStorage.
///
/// Drop can't await an async flush on wasm, so the browser tears down the
/// wasm instance while OPFS buffers still hold uncommitted records; the
/// localStorage-backed profile writes are synchronous and complete before
/// the handler returns, so they don't need the same care, but are run from
/// the same two listeners for one obvious flush point. Two listeners cover
/// both real teardown paths (visibilitychange="hidden" is the more-reliable
/// signal on modern browsers; beforeunload for legacy).
#[cfg(target_arch = "wasm32")]
fn install_persistence_flush_hooks(
    bridge: Arc<mlc_backend_data_bridge::DataBridge>,
    state: Rc<RefCell<WebAppState>>,
) {
    let Some(win) = web_sys::window() else { return; };

    // visibilitychange — fires when the tab is hidden (background/close).
    {
        let bridge = bridge.clone();
        let state = state.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            let doc = match web_sys::window().and_then(|w| w.document()) {
                Some(d) => d,
                None => return,
            };
            if !doc.hidden() {
                return;
            }
            // Best-effort flush: the event can fire while the RAF tick (or
            // another handler) already holds the borrow — a hard borrow_mut
            // here is a guaranteed same-thread RefCell panic. Skip; the
            // per-frame dirty drain persists on the next tick anyway.
            // Also gated on `is_persist_safe` — same rationale as the
            // per-frame drain in `run_render_loop`: a tab hidden mid-cold-
            // load must not persist the pre-restore placeholder window.
            if let Ok(mut st) = state.try_borrow_mut() {
                // Per-tab, not shell-wide (`ChartApp::is_readonly_tab`,
                // `mlc-app/src/share_viewer.rs`): a shared, read-only tab
                // never reaches localStorage, but switching to one of the
                // visitor's OWN tabs resumes normal saves the same frame —
                // a shell-wide flag used to block saves for the whole
                // session merely because a share link was ever opened. The
                // OPFS market-data flush below stays ungated regardless —
                // it is not localStorage.
                if mlc_app::persistence::autosave::is_persist_safe(&st.chart.load_state)
                {
                    // A shared tab does not block this. `save_persistent_state`
                    // already skips that preset's body. Skipping the whole
                    // save used to drop the active-tab id and the collapsed
                    // flyout sections whenever the share was what was showing.
                    let st = &mut *st;
                    persistence::save_persistent_state(&mut st.chart, &mut st.perf);
                }
            }
            let station = bridge.station();
            spawn_local(async move {
                match station.flush_persistence().await {
                    Ok(()) => {
                        web_sys::console::log_1(&"[mlc-app-shell-web] persistence flushed (hidden)".into());
                    }
                    Err(errs) => {
                        web_sys::console::warn_1(&format!(
                            "[mlc-app-shell-web] persistence flush errors ({} kinds)", errs.len()
                        ).into());
                    }
                }
            });
        });
        let _ = win.add_event_listener_with_callback(
            "visibilitychange", cb.as_ref().unchecked_ref(),
        );
        // Leak the closure — it must outlive this scope for the lifetime of
        // the shell (there is only one), same pattern as WebWindowProvider's
        // long-lived DOM listeners.
        cb.forget();
    }

    // beforeunload — legacy path for browsers that skip visibilitychange on
    // real navigation-away. Same handler, no visibility gate.
    {
        let bridge = bridge.clone();
        let state = state.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            // Best-effort — same try_borrow + is_persist_safe rationale as
            // the visibilitychange hook above.
            if let Ok(mut st) = state.try_borrow_mut() {
                // Per-tab, not shell-wide (`ChartApp::is_readonly_tab`,
                // `mlc-app/src/share_viewer.rs`): a shared, read-only tab
                // never reaches localStorage, but switching to one of the
                // visitor's OWN tabs resumes normal saves the same frame —
                // a shell-wide flag used to block saves for the whole
                // session merely because a share link was ever opened. The
                // OPFS market-data flush below stays ungated regardless —
                // it is not localStorage.
                if mlc_app::persistence::autosave::is_persist_safe(&st.chart.load_state)
                {
                    let st = &mut *st;
                    persistence::save_persistent_state(&mut st.chart, &mut st.perf);
                }
            }
            let station = bridge.station();
            spawn_local(async move {
                let _ = station.flush_persistence().await;
            });
        });
        let _ = win.add_event_listener_with_callback(
            "beforeunload", cb.as_ref().unchecked_ref(),
        );
        cb.forget();
    }
}

// ─── App state ────────────────────────────────────────────────────────────────

/// Per-session state for the web shell, replacing the old thread_local! PRESS_POS / MOUSE_PRESSED.
#[cfg(target_arch = "wasm32")]
struct WebAppState {
    chart:              ChartApp,
    input:              mlc_app_input_shell::InputState,
    chrome:             mlc_app_input_shell::ChromeState,
    dirty:              mlc_app_input_shell::DirtyFlags,
    out:                mlc_app_input_shell::DispatchOut,
    toolbar_tooltip:    mlc_app_input_shell::TooltipState,
    screenshot_pending: bool,
    /// DOM canvas element for cursor CSS updates.
    canvas_id:          String,
    /// Settle-debounce for `chart.resize` (audit D2).  `canvas.client_width()/
    /// client_height()` is measured every RAF frame (cheap), but a raw per-frame
    /// value can land mid-reflow (47px slivers observed) if it's applied straight
    /// into viewport geometry — native only resizes on discrete OS events, wasm
    /// has no such boundary since there's no dedicated resize callback wired to
    /// `chart.resize` (the DOM `resize` listener only feeds `poll_events`, and
    /// layout can also change without a `resize` event, e.g. sidebar toggle).
    /// `last_measured` holds the previous frame's raw reading; `last_applied`
    /// holds the size actually handed to `chart.resize`. The size is applied
    /// only once two consecutive frames agree, so a single sliver frame never
    /// reaches viewport geometry — cost is one frame (~16ms) of extra latency.
    last_measured:      Option<(u32, u32)>,
    last_applied:       Option<(u32, u32)>,
    /// Frame-time EMA for the Monitoring panel (wasm-native browsers have
    /// no sysinfo; fps/frame-time is the honest subset we can measure via
    /// `performance.now()`). `last_render_ms` holds the previous frame's
    /// `now_ms` at the top of the render callback; delta feeds `fps_ema`
    /// with the same 0.9/0.1 low-pass as `mlc-app-shell-vello`.
    fps_ema:            f64,
    last_frame_time_ms: f64,
    last_render_ms:     Option<f64>,
    /// DataBridge handle so the Monitoring/Performance tab can read live
    /// counts (ws_task_count_total, connector count) same as native.
    bridge:             Arc<mlc_backend_data_bridge::DataBridge>,
    /// Owns the multi-profile index / vault-key bookkeeping for the profile
    /// commands (`profile_create`/`profile_rename`/`profile_switch`/
    /// `profile_delete`/`profile_set_avatar`) drained from
    /// `chart.pending_updater_cmd` below. Native parity: the shell's own
    /// `App::profile_manager` field (`mlc-app-shell-vello/src/main.rs`) —
    /// `ChartApp` itself never owns one (see
    /// `mlc_app::user_manager::dispatch`'s module doc comment). Loaded once
    /// at boot in `run()` and threaded through here; there is no per-window
    /// fanout to do on this shell since it hosts exactly one `ChartApp`.
    profile_manager:    mlc_app::user_manager::ProfileManager,
    /// Cloud session driver (sign-in overlay + sync transport). Cloud builds only.
    /// Present in a `?share=` viewer session too (2026-09-05): the viewer's
    /// read-only gate is about chart persistence, not about who is looking.
    /// The first cut set this to `None` for a viewer, and the account button
    /// then said "Sign in" to a signed-in owner opening his own share link,
    /// which read as being signed out. Init writes only the device id, and
    /// drive() polls entitlements — both fine for the visitor's own browser.
    #[cfg(feature = "cloud")]
    cloud:              Option<cloud_session::CloudSession>,
    /// Always-on frame/persistence instrumentation (wasm-only perf arc,
    /// 2026-09-05) — see `perf.rs` module doc for the phase boundaries and
    /// why this exists. Long-frame `console.warn`/summary `console.info`
    /// fire regardless of the `?perf=1` HUD; the field lives here (plain,
    /// not its own `Rc<RefCell<_>>`) because it's touched from the same
    /// `state.borrow_mut()` scopes every other per-frame field already is.
    perf:               perf::PerfMeter,
}

#[cfg(target_arch = "wasm32")]
impl WebAppState {
    fn new(
        chart: ChartApp,
        canvas_id: &str,
        bridge: Arc<mlc_backend_data_bridge::DataBridge>,
        profile_manager: mlc_app::user_manager::ProfileManager,
    ) -> Self {
        let mut input = mlc_app_input_shell::InputState::default();
        // Web shell renders chrome — offset chart by chrome height.
        input.chrome_height = CHROME_HEIGHT;
        let mut chrome = mlc_app_input_shell::ChromeState::new("");
        chrome.flavor = ChromeFlavor::Web;
        Self {
            chart,
            input,
            chrome,
            dirty:  mlc_app_input_shell::DirtyFlags::default(),
            out:    mlc_app_input_shell::DispatchOut::default(),
            // 700ms delay matches the native shell's toolbar tooltip
            // (mlc-app-shell-vello/src/main.rs:1450) — the chrome tooltip
            // (tabs/window buttons) keeps the crate default (500ms) on both
            // shells via `ChromeState::new()`.
            toolbar_tooltip:    mlc_app_input_shell::TooltipState::with_delay(700.0),
            screenshot_pending: false,
            canvas_id:          canvas_id.to_string(),
            last_measured:      None,
            last_applied:       None,
            fps_ema:            60.0,
            last_frame_time_ms: 16.0,
            last_render_ms:     None,
            bridge,
            profile_manager,
            #[cfg(feature = "cloud")]
            cloud: Some(cloud_session::CloudSession::init("")),
            perf: perf::PerfMeter::new(),
        }
    }
}

/// Drives `CloudSession` — forum v2 / DM / news polling plus the
/// login/entitlements flow (owner review 2026-09-23, finding F2). This is
/// the network half of the per-frame duties: `CloudSession::drive` only
/// mutates `ChartApp` state and issues `spawn_local` network calls, it
/// never touches the canvas, so unlike `render_frame` it is safe to run
/// from the RAF-stall watchdog's `set_interval` as well as the rAF frame
/// closure — without this second call site, forum/DM/news polling froze
/// on a backgrounded tab (`requestAnimationFrame` throttles to zero there;
/// `set_interval` does not, see the watchdog's own doc comment) until
/// focus or reload.
///
/// `last_driven_ms` is a guard shared between both call sites: on the
/// frame where a stalled rAF resumes, the watchdog's `set_interval`
/// callback and the newly-resumed frame callback can both observe the
/// stall condition in the same JS turn — skip a repeat drive for a
/// timestamp that was already driven (`CloudSession::drive` is keyed off
/// wall-clock `now_ms` for its own due-checks, so replaying the same
/// instant twice is redundant, not merely wasteful).
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
fn drive_cloud_network(st: &mut WebAppState, now_ms: u64, last_driven_ms: &Rc<std::cell::Cell<u64>>) {
    if now_ms <= last_driven_ms.get() {
        return;
    }
    last_driven_ms.set(now_ms);
    if let Some(cloud) = &st.cloud {
        cloud.drive(&mut st.chart, now_ms as f64);
        // A key account just signed in: its vault opens with the key derived
        // from its account key, with no passphrase prompt.
        if let Some(vault_key) = cloud.take_pending_vault_key() {
            if let Err(e) = st.chart.apply_account_vault_key(*vault_key, &mut st.profile_manager) {
                web_sys::console::warn_1(&format!("[account-key] vault not opened: {e}").into());
            }
        }
    }
}

// ─── RAF render loop ───────────────────────────────────────────────────────────

#[cfg(target_arch = "wasm32")]
fn run_render_loop(
    mut app: ChartApp,
    provider: WebWindowProvider,
    bridge: Arc<mlc_backend_data_bridge::DataBridge>,
    profile_manager: mlc_app::user_manager::ProfileManager,
) -> Result<(), JsValue> {
    // The browser cannot run agents: the Agents panel shows a notice instead
    // of its control pane (`mlc_app_sidebar_content::shell_caps`).
    mlc_app_sidebar_content::shell_caps::set_agents_control_available(false);
    // Boot-time reopen queue (shared-tab-reload-anchor arc, 2026-09-23):
    // `ChartApp::new_window`'s restore path (in `run`, above) already
    // seeded a placeholder + queue entry per shared tab that survived a
    // reload at its saved slot. Drain it before `app` moves into
    // `WebAppState` below — once fetched, each outcome is applied through
    // the same `Rc<RefCell<WebAppState>>` every other post-boot async call
    // in this shell uses (`cloud_session.rs`'s own `spawn_local` idiom).
    // `spawn_share_reopen_fetches` itself no-ops in a non-`cloud` build
    // (no `mlc-cloud` transport dependency there at all).
    let reopen_queue = app.take_pending_reopen_shares();
    let state = Rc::new(RefCell::new(WebAppState::new(app, "chart", bridge.clone(), profile_manager)));
    spawn_share_reopen_fetches(state.clone(), reopen_queue);

    // ── Perf snapshot export (owner ruling 2026-09-05: the chart keeps the
    // MEASUREMENT only; display/collection moved to dig2browser's CDP driver,
    // `dig2browser/tools/cdp-control/cdp_control.py`'s `perf`/`hud` verbs) ──
    // `window.__MLC_PERF()` — one on-demand snapshot per call, built by
    // `perf::PerfMeter::snapshot_js`; nothing here runs per-frame. `try_borrow`
    // because DevTools can call this mid-frame while the RAF closure below
    // already holds `state` mutably — that case answers `{"busy":true}`
    // instead of panicking on a double-borrow.
    {
        let state_for_perf = state.clone();
        let perf_closure = Closure::wrap(Box::new(move || -> JsValue {
            match state_for_perf.try_borrow() {
                Ok(st) => st.perf.snapshot_js(),
                Err(_) => {
                    let busy = js_sys::Object::new();
                    let _ = js_sys::Reflect::set(&busy, &"busy".into(), &true.into());
                    busy.into()
                }
            }
        }) as Box<dyn Fn() -> JsValue>);
        if let Some(win) = web_sys::window() {
            let _ = js_sys::Reflect::set(&win, &"__MLC_PERF".into(), perf_closure.as_ref().unchecked_ref());
        }
        // Lives for the page — same "one closure per page load, never
        // reconstructed" shape as the RAF closure and the RAF-stall
        // watchdog below (`std::mem::forget(closure)` /
        // `std::mem::forget(watchdog_closure)`).
        std::mem::forget(perf_closure);
    }

    // Wire Ctrl+C / Ctrl+X to read the active selection out of TextFieldStore.
    // The closure runs synchronously inside the DOM `copy` / `cut` listener in
    // uzor-window-web — only window allowed to write `clipboardData`.
    {
        let state_for_copy = state.clone();
        provider.set_copy_provider(move || {
            let st = state_for_copy.borrow();
            let coord = st.chart.input_coordinator.borrow();
            coord.text_fields().copy_selection()
        });
    }

    // Flush profile/preset/watchlist state (localStorage) + OPFS-backed
    // market-data cache on tab close/hide. Parity duty (see doc comment on
    // `install_persistence_flush_hooks`) — was already present for OPFS,
    // now covers user state too.
    install_persistence_flush_hooks(bridge, state.clone());

    let provider = Rc::new(RefCell::new(provider));

    let closure: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));
    let closure_clone = closure.clone();

    let state_clone = state.clone();
    let provider_clone = provider.clone();

    // RAF-stall watchdog (incident 2026-07-16): overnight Chrome throttled
    // requestAnimationFrame to zero on a background tab — the frame closure
    // below never ran, `tick_writers`' 65536-cap broadcast overflowed, and
    // 112,652 `LiveUpdate`s dropped silently while the WS callbacks kept
    // delivering. Stamped at the TOP of the frame closure body (below); the
    // `set_interval` watchdog further down reads it to detect the stall.
    let last_frame_ms: Rc<std::cell::Cell<f64>> = Rc::new(std::cell::Cell::new(js_sys::Date::now()));
    let last_frame_ms_for_raf = last_frame_ms.clone();

    // Double-drive guard for `drive_cloud_network`, shared with the
    // RAF-stall watchdog below — see that function's own doc comment.
    #[cfg(feature = "cloud")]
    let last_network_drive_ms: Rc<std::cell::Cell<u64>> = Rc::new(std::cell::Cell::new(0));
    #[cfg(feature = "cloud")]
    let last_network_drive_ms_for_raf = last_network_drive_ms.clone();

    *closure.borrow_mut() = Some(Closure::wrap(Box::new(move || {
        // ── RAF-stall watchdog stamp ─────────────────────────────────────────
        last_frame_ms_for_raf.set(js_sys::Date::now());

        // ── Perf: begin frame timer (see perf.rs module doc) ────────────────
        let mut frame_timer = perf::FrameTimer::start();

        // ── Diag counter ─────────────────────────────────────────────────────
        if let Some(win) = web_sys::window() {
            let _ = js_sys::Reflect::set(
                &win,
                &"MLC_FRAMES".into(),
                &js_sys::Reflect::get(&win, &"MLC_FRAMES".into())
                    .map(|v| v.as_f64().unwrap_or(0.0) + 1.0)
                    .unwrap_or(1.0)
                    .into(),
            );
        }

        // ── Process DOM events ────────────────────────────────────────────────
        let events = provider_clone.borrow_mut().poll_events();
        frame_timer.set_events_drained(events.len());
        {
            let mut st = state_clone.borrow_mut();
            let canvas_id = st.canvas_id.clone();
            for event in events {
                dispatch_event(&mut st, event, &canvas_id);
            }
        }
        frame_timer.enter(perf::Phase::TickChart);

        // ── Tick ──────────────────────────────────────────────────────────────
        // Split into three sub-phases (owner report 2026-09-05: a 2254.7ms
        // "tick" during station warmup needed an address, not a bucket) —
        // `tick_chart` isolates `chart.tick` itself from the drains and the
        // cloud driver that follow it in the same borrow.
        {
            let now_ms = web_time::SystemTime::now()
                .duration_since(web_time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let mut st = state_clone.borrow_mut();
            st.chart.tick(now_ms);
            // Budget-sliced catalogue ingestion (owner ruling 2026-09-05,
            // wasm-lag-measurements doc): `tick_writers`' `SymbolsLoaded` arm
            // (run inside `chart.tick` above) only enqueues an exchange id —
            // this walks the pending queue a few symbols at a time so a
            // large catalogue (Deribit, 11k+ symbols) never lands inside one
            // frame. Native equivalent: mlc-app-shell-vello/main.rs, right
            // after its own `tick_writers` call.
            let catalogue_events = st.chart.core.ingest_catalogues(mlc_backend::CATALOGUE_INGEST_BUDGET_WEB);
            if !catalogue_events.is_empty() {
                st.chart.react_to_events(&catalogue_events, now_ms);
            }
            frame_timer.enter(perf::Phase::TickDrains);
            // Drain queued WatchlistActions into core.watchlist_manager + bridge.
            // Native equivalent: mlc-app-shell-vello/main.rs:2191-2360 (which writes
            // into a parallel AppState cache). Wasm has one window — drive the
            // single source of truth (core.watchlist_manager) directly.
            // Without this, Symbol Search star clicks queue Toggle actions that
            // nobody consumes — symbols never reach the watchlist and the
            // mini-ticker subscription never starts.
            st.chart.drain_watchlist_actions();
            // Same parity gap, same class: "Save as..." in any of the four
            // template menus queues a TemplateAction, and until this call the
            // only drain lived in the native shell's frame loop. On the web
            // build the queue grew for the life of the tab and every template
            // the user saved was dropped — the menu went on saying "(no
            // templates)". The apply itself belongs to ChartApp; the shell
            // only has to ask for it.
            st.chart.drain_template_actions();
            frame_timer.enter(perf::Phase::TickCloud);

            // Cloud session driver: advances the sign-in overlay's
            // device-code flow (spawn_local futures report back through the
            // session's mailbox, applied on the next frame). `None` in a
            // read-only `?share=` viewer session — nothing to drive. Also
            // called from the RAF-stall watchdog below — see
            // `drive_cloud_network`'s own doc comment.
            #[cfg(feature = "cloud")]
            drive_cloud_network(&mut st, now_ms, &last_network_drive_ms_for_raf);
        }
        frame_timer.enter(perf::Phase::Drains);

        // ── Drain deferred cold-preset apply ─────────────────────────────────
        // Native equivalent: mlc-app-shell-vello/main.rs:4462-4482, gated on
        // GpuDone (one frame after the promote). Wasm has no such fence — the
        // RAF callback already IS "one frame later" relative to whatever
        // dispatch_event call above set `pending_cold_apply` (e.g. a chrome
        // tab click routing through `LoadPreset`), so draining immediately
        // here is the correct wasm-shaped equivalent, not a shortcut.
        //
        // `pending_cold_apply` is the ONLY place that clears `load_state`
        // back to `Live` after `LoadPreset` stashes the cold-apply body and
        // flips to `Loading` (chart_out_events.rs:142). Before this was
        // wired, wasm never called this drain anywhere — any `LoadPreset`
        // (chrome tab click, preset load) would stash the body once and then
        // sit forever on the loading skeleton because nothing ever consumed
        // the stash. Parity-sweep finding, not cosmetic.
        //
        // MUST run before the persistence drain below: on the FIRST frame
        // after boot (and on every warm-miss chrome-tab switch),
        // `ChartApp::new_window` already called `process_chart_out_event
        // (LoadPreset)` synchronously during construction — that call sets
        // `active_preset_id`, calls `persist_profile()` (→ `profile_dirty =
        // true`), and then STASHES the actual restore body (chart_type,
        // bubbles, viewport snap-arming) into `pending_cold_apply` instead of
        // applying it inline (`chart_out_events.rs:1974-1991`). If the
        // persistence drain ran first on that frame, it would
        // `build_window_state()` + overwrite `profile.json` from a window
        // whose bubbles/chart_type have not been restored yet (still
        // whatever `new_window`'s placeholder container carried — "candles",
        // no attached bubble) while `load_state == Loading`. Draining the
        // cold apply first means `chart_type`/viewport-snap-arming land
        // before the persistence gate below even runs its `is_persist_safe`
        // check.
        {
            let mut st = state_clone.borrow_mut();
            st.chart.drain_pending_cold_apply();
        }

        // ── Drain theme changes ───────────────────────────────────────────────
        // Native parity: main.rs "Drain theme changes → AppState → all
        // windows". Single-window shell — no propagation needed; marking the
        // profile dirty makes the drain below persist `ui.active_theme`
        // (save_persistent_state reads theme_manager.preset_name()).
        {
            let mut st = state_clone.borrow_mut();
            if st.chart.theme_changed.take().is_some() {
                st.chart.profile_dirty = true;
                // Keep the boot-placeholder's localStorage mirror current —
                // see `write_boot_bg`'s doc comment for why this write lives
                // at both theme-application sites.
                write_boot_bg(&st.chart.panel_app.theme_manager.current().chart.background);
            }
        }

        // ── Drain clipboard requests ──────────────────────────────────────────
        // Native parity (`main.rs`, "Drain clipboard requests"): the app sets
        // `clipboard_text` when something asks to be copied — today that is
        // the recovery key's "Copy key" button — and the shell is what
        // actually reaches the clipboard. This shell took it from nobody.
        {
            let text = state_clone.borrow_mut().chart.clipboard_text.take();
            if let Some(text) = text {
                clipboard_write_text(&text);
            }
        }

        // ── Drain profile-family commands ─────────────────────────────────────
        // This shell had NO drain for `pending_updater_cmd` at all before this
        // arc (`grep pending_updater_cmd crates/mlc-app-shell-web` returned
        // zero hits) — every click on Create/Rename/Delete/Set-avatar profile,
        // plus Sign In/Logout/wizard/vault commands, was taken from the
        // `Option` by nobody and dropped in silence. The five profile-family
        // commands now route through the shared dispatcher (mlc-app); each
        // `ProfileManager` mutation is already durable when the dispatcher
        // returns (its methods write straight to `global_storage()`) — the
        // work below is this shell's own follow-up, the single-`ChartApp`
        // equivalent of native's per-window fanout (`sync_profiles_to_windows`
        // + `user_settings_state` mirror updates, `mlc-app-shell-vello/main.rs`).
        // Every other command (vault/e2e, logout, start_device_auth, ...) is
        // explicitly out of scope for this shell for now (see task doc) but
        // MUST still be logged — a command reaching neither shell must never
        // disappear without a trace again.
        {
            let mut st = state_clone.borrow_mut();
            let cmd = st.chart.pending_updater_cmd.take();
            if let Some(cmd) = cmd {
                use mlc_app::user_manager::{ProfileCommandOutcome, ProfileEffect};
                // Credentials modal mid-session re-unlock — NOT one of the
                // five profile-family commands the shared dispatcher below
                // owns (it would report `NotForMe` and get logged as an
                // unhandled command), and deliberately not routed through
                // `e2e_setup:` either — see that command's native-shell arm
                // and `ChartApp::try_unlock_credentials`'s own doc for why.
                // Shell duty parity (`mylittlechart/CLAUDE.md`): this is the
                // same command the native shell's `main.rs` handles, wired
                // here in the same change rather than left for wasm to grow
                // silently missing (the failure mode this rule was written
                // to catch, per history: render_overlay, log-bridge, ...).
                if let Some(passphrase) = cmd.strip_prefix("cred_unlock:") {
                    match st.chart.try_unlock_credentials(passphrase) {
                        Ok(()) => {
                            web_sys::console::log_1(
                                &"[mlc-app-shell-web] credentials: vault unlocked mid-session".into(),
                            );
                        }
                        Err(e) => {
                            st.chart.panel_app.user_settings_state.vault_unlock_error = Some(e.clone());
                            st.chart.panel_app.user_settings_state.vault_unlock_attempts += 1;
                            web_sys::console::error_1(
                                &format!("[mlc-app-shell-web] credentials: unlock failed: {}", e).into(),
                            );
                        }
                    }
                } else if let Some(passphrase) = cmd.strip_prefix("e2e_setup:") {
                    // Vault-family command #1 of 5 — see this arm's siblings
                    // below for `recovery_unlock:` / `set_new_passphrase:` /
                    // `recovery_key_confirmed` / `vault_skip_to_wizard`.
                    // This is THE defect this arc exists to fix: this shell
                    // had no handler for `e2e_setup:` at all, so Settings →
                    // "Set Up Encryption" could never create a vault in the
                    // browser (confirm field cleared, nothing else
                    // happened). `ChartApp::apply_vault_setup` is the shared
                    // body — same crypto/`core` key-sync sequence native
                    // uses for its own same-profile branches — this arm only
                    // owns the page-navigation follow-up, the single-
                    // `ChartApp` equivalent of native's per-window fanout.
                    let target_id = st.chart.panel_app.user_settings_state.profile_manager_target_id.clone();
                    let current_id = st.profile_manager.profile.domain.profile_id.clone();
                    if !target_id.is_empty() && target_id != current_id {
                        // Setting up a DIFFERENT, not-yet-active profile's
                        // vault — native validates/creates it then tears
                        // down/rebuilds windows to switch in. Same missing
                        // capability as `ProfileEffect::SwitchRequested`
                        // (no multi-profile session swap on this shell yet)
                        // — decline visibly rather than silently applying
                        // the derived key to the wrong profile's `core`.
                        web_sys::console::warn_1(&format!(
                            "[mlc-app-shell-web] e2e_setup for profile {} declined — no multi-profile session swap on this shell yet",
                            target_id
                        ).into());
                    } else {
                        let state = &mut *st;
                        match state.chart.apply_vault_setup(passphrase, &mut state.profile_manager) {
                            mlc_app::VaultSetupOutcome::Ready { recovery_key: Some(rk) } => {
                                use mlc_app_layout::ui::modal_settings::{
                                    CredentialsView, ProfileManagerPage, UserSettingsTab,
                                };
                                {
                                    let rk_wid = uzor::WidgetId::from(mlc_app::text_input::RECOVERY_KEY_DISPLAY);
                                    let mut ic = state.chart.input_coordinator.borrow_mut();
                                    ic.text_fields_mut().set_text(&rk_wid, &rk);
                                    if let Some(fs) = ic.text_fields_mut().field_state_mut(&rk_wid) {
                                        // Cursor at the START, not the end: the reveal box is a
                                        // real (scrollable) input now, and a cursor seeded at the
                                        // far end would scroll to show the TAIL of the key by
                                        // default — the "first three groups off-screen" defect
                                        // the two-line paint this replaced was built to avoid.
                                        fs.cursor = 0;
                                        fs.selection_start = None;
                                    }
                                }
                                state.chart.panel_app.user_settings_state.recovery_key_display = Some(rk);
                                state.chart.panel_app.user_settings_state.vault_unlock_error = None;
                                // Which page-selector enum advances is decided
                                // by which host is already up — the standalone
                                // modal (native-boot-equivalent / new-profile
                                // wizard flow) or the Vault tab (mid-session
                                // "Set up"). Forcing the modal open
                                // unconditionally here, as before, is exactly
                                // the modal-on-modal bug this arc closes.
                                if state.chart.panel_app.user_settings_state.show_profile_manager {
                                    state.chart.panel_app.user_settings_state.profile_manager_page =
                                        ProfileManagerPage::ShowRecoveryKey;
                                } else {
                                    state.chart.panel_app.credentials_state.view =
                                        CredentialsView::ShowRecoveryKey;
                                    state.chart.panel_app.user_settings_state.active_tab = UserSettingsTab::Vault;
                                    state.chart.panel_app.user_settings_state.is_open = true;
                                }
                                web_sys::console::log_1(
                                    &"[mlc-app-shell-web] vault created — showing recovery key".into(),
                                );
                            }
                            mlc_app::VaultSetupOutcome::Ready { recovery_key: None } => {
                                // `close_profile_manager` resets the flag AND
                                // blurs any of its own fields still holding
                                // keyboard focus — a bare flag write here used
                                // to leave that focus behind (owner-review
                                // 2026-09-23 stale-focus audit).
                                state.chart.close_profile_manager();
                                state.chart.panel_app.user_settings_state.vault_unlock_error = None;
                                web_sys::console::log_1(&"[mlc-app-shell-web] vault unlocked".into());
                            }
                            mlc_app::VaultSetupOutcome::WrongPassphrase(e) => {
                                let uss = &mut state.chart.panel_app.user_settings_state;
                                uss.vault_unlock_error = Some(e.clone());
                                uss.vault_unlock_attempts += 1;
                                web_sys::console::error_1(
                                    &format!("[mlc-app-shell-web] e2e_setup: {}", e).into(),
                                );
                            }
                            mlc_app::VaultSetupOutcome::Error(e) => {
                                state.chart.panel_app.user_settings_state.vault_unlock_error =
                                    Some(format!("Failed to create vault: {}", e));
                                web_sys::console::error_1(
                                    &format!("[mlc-app-shell-web] e2e_setup: {}", e).into(),
                                );
                            }
                        }
                    }
                } else if let Some(recovery_key_text) = cmd.strip_prefix("recovery_unlock:") {
                    // Vault-family command #2 of 5 — recover the ACTIVE
                    // profile's vault via its recovery key. See
                    // `ChartApp::apply_recovery_unlock`'s doc for why this
                    // unseals `core` directly instead of native's
                    // "set the key, rely on a later window rebuild to merge
                    // secrets" shape: this shell has no rebuild step.
                    let target_id = st.chart.panel_app.user_settings_state.profile_manager_target_id.clone();
                    let current_id = st.profile_manager.profile.domain.profile_id.clone();
                    if !target_id.is_empty() && target_id != current_id {
                        web_sys::console::warn_1(&format!(
                            "[mlc-app-shell-web] recovery_unlock for profile {} declined — no multi-profile session swap on this shell yet",
                            target_id
                        ).into());
                    } else {
                        let state = &mut *st;
                        match state.chart.apply_recovery_unlock(recovery_key_text, &mut state.profile_manager) {
                            Ok(()) => {
                                use mlc_app_layout::ui::modal_settings::{
                                    CredentialsView, ProfileManagerPage, UserSettingsTab,
                                };
                                {
                                    let np_wid = uzor::WidgetId::from(mlc_app::text_input::NEW_PASSPHRASE);
                                    let cp_wid = uzor::WidgetId::from(mlc_app::text_input::CONFIRM_PASSPHRASE);
                                    let mut ic = state.chart.input_coordinator.borrow_mut();
                                    ic.text_fields_mut().clear(&np_wid);
                                    ic.text_fields_mut().clear(&cp_wid);
                                    ic.text_fields_mut().blur();
                                }
                                {
                                    let uss = &mut state.chart.panel_app.user_settings_state;
                                    uss.vault_unlock_error = None;
                                    uss.set_passphrase_error.clear();
                                    uss.new_passphrase_focused = false;
                                    uss.confirm_passphrase_focused = false;
                                }
                                // Same host test as the `e2e_setup:` arm's own
                                // ShowRecoveryKey navigation above.
                                if state.chart.panel_app.user_settings_state.show_profile_manager {
                                    state.chart.panel_app.user_settings_state.profile_manager_page =
                                        ProfileManagerPage::SetNewPassphrase;
                                } else {
                                    state.chart.panel_app.credentials_state.view =
                                        CredentialsView::SetNewPassphrase;
                                    state.chart.panel_app.user_settings_state.active_tab = UserSettingsTab::Vault;
                                    state.chart.panel_app.user_settings_state.is_open = true;
                                }
                                web_sys::console::log_1(
                                    &"[mlc-app-shell-web] recovery key accepted — set a new passphrase".into(),
                                );
                            }
                            Err(e) => {
                                let uss = &mut state.chart.panel_app.user_settings_state;
                                uss.vault_unlock_error = Some(e.clone());
                                uss.vault_unlock_attempts += 1;
                                web_sys::console::error_1(
                                    &format!("[mlc-app-shell-web] recovery_unlock: {}", e).into(),
                                );
                            }
                        }
                    }
                } else if let Some(new_passphrase) = cmd.strip_prefix("set_new_passphrase:") {
                    // Vault-family command #3 of 5 — mandatory re-key after
                    // a recovery-key unlock. `ChartApp::apply_new_passphrase`
                    // is the shared body (`ProfileManager::rekey_vault` +
                    // the `core.templates_mut()` key-sync this codebase
                    // already had to learn once not to skip).
                    let state = &mut *st;
                    match state.chart.apply_new_passphrase(new_passphrase, &mut state.profile_manager) {
                        Ok(new_recovery_key_fmt) => {
                            use mlc_app_layout::ui::modal_settings::{
                                CredentialsView, ProfileManagerPage, UserSettingsTab,
                            };
                            {
                                let rk_wid = uzor::WidgetId::from(mlc_app::text_input::RECOVERY_KEY_DISPLAY);
                                let mut ic = state.chart.input_coordinator.borrow_mut();
                                ic.text_fields_mut().set_text(&rk_wid, &new_recovery_key_fmt);
                                if let Some(fs) = ic.text_fields_mut().field_state_mut(&rk_wid) {
                                    // Cursor at the START — see the sibling seed site above for
                                    // why (real scrollable input now, not a hand-painted
                                    // two-line box).
                                    fs.cursor = 0;
                                    fs.selection_start = None;
                                }
                            }
                            {
                                let np_wid = uzor::WidgetId::from(mlc_app::text_input::NEW_PASSPHRASE);
                                let cp_wid = uzor::WidgetId::from(mlc_app::text_input::CONFIRM_PASSPHRASE);
                                let mut ic = state.chart.input_coordinator.borrow_mut();
                                ic.text_fields_mut().clear(&np_wid);
                                ic.text_fields_mut().clear(&cp_wid);
                                ic.text_fields_mut().blur();
                            }
                            {
                                let uss = &mut state.chart.panel_app.user_settings_state;
                                uss.recovery_key_display = Some(new_recovery_key_fmt);
                                uss.new_passphrase_focused = false;
                                uss.confirm_passphrase_focused = false;
                                uss.set_passphrase_error.clear();
                            }
                            // Same host test as this file's other two vault
                            // page navigations above.
                            if state.chart.panel_app.user_settings_state.show_profile_manager {
                                state.chart.panel_app.user_settings_state.profile_manager_page =
                                    ProfileManagerPage::ShowRecoveryKey;
                            } else {
                                state.chart.panel_app.credentials_state.view = CredentialsView::ShowRecoveryKey;
                                state.chart.panel_app.user_settings_state.active_tab = UserSettingsTab::Vault;
                                state.chart.panel_app.user_settings_state.is_open = true;
                            }
                            web_sys::console::log_1(
                                &"[mlc-app-shell-web] vault re-keyed — showing new recovery key".into(),
                            );
                        }
                        Err(e) => {
                            state.chart.panel_app.user_settings_state.set_passphrase_error =
                                format!("Failed to re-key vault: {}", e);
                            web_sys::console::error_1(
                                &format!("[mlc-app-shell-web] set_new_passphrase: {}", e).into(),
                            );
                        }
                    }
                } else if cmd == "recovery_key_confirmed" {
                    // Vault-family command #4 of 5 — user acknowledged
                    // having written down a recovery key (first-time setup
                    // or post-recovery re-key; both funnel here since
                    // neither native branch this could also mean — "just-
                    // created-profile switch" / "post-rekey skeleton
                    // promote" — has a web equivalent to defer to; there is
                    // nothing left to promote on a shell with one always-
                    // live `ChartApp`).
                    st.profile_manager.clear_pending_recovery_key();
                    st.chart.finish_vault_setup();
                    web_sys::console::log_1(&"[mlc-app-shell-web] recovery key confirmed".into());
                } else if cmd == "vault_skip_to_wizard" {
                    // Vault-family command #5 of 5 — "Forgot passphrase?
                    // Create new profile". Native creates a brand-new
                    // profile, switches the active-profile index to it, and
                    // reseeds `core`/`profile_manager` for it — a real
                    // profile switch, same missing capability as
                    // `profile_switch:` → `ProfileEffect::SwitchRequested`
                    // (no multi-profile session swap on this shell yet).
                    // Not reachable from either shell's UI today — no
                    // "Forgot passphrase?" button is actually wired up
                    // anywhere (`vault_unlock_attempts`'s doc comment
                    // describes the intent, nothing renders it) — so this is
                    // not a regression, just the same honest decline as the
                    // profile-switch case rather than a half-correct swap
                    // that would leave `core` showing a mix of the old and
                    // new profile.
                    web_sys::console::warn_1(
                        &"[mlc-app-shell-web] vault_skip_to_wizard declined — no multi-profile session swap on this shell yet".into(),
                    );
                } else if cmd == "wizard_complete" {
                    // Bare "wizard_complete" — no name attached. Owner's
                    // identity ruling 2026-09-02: an anonymous profile
                    // carries no user-facing name, so there is nothing left
                    // to rename. `bootstrap_first_run` already guaranteed a
                    // profile exists before the wizard could ever show (the
                    // app must never be profile-less), and the shared
                    // dispatcher in `mlc-app` already hid the wizard
                    // (`show_welcome_wizard = false`) before this command
                    // was queued — nothing left for this shell to do.
                    web_sys::console::log_1(&"[mlc-app-shell-web] wizard_complete".into());
                } else {
                match ChartApp::dispatch_profile_command(&cmd, &mut st.profile_manager) {
                    ProfileCommandOutcome::Handled(ProfileEffect::Renamed { id, new_name, was_active }) => {
                        if was_active {
                            st.chart.panel_app.user_settings_state.profile_display_name = new_name.clone();
                        }
                        let profiles = st.profile_manager.available_profiles();
                        st.chart.panel_app.user_settings_state.available_profiles = profiles
                            .iter()
                            .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone()))
                            .collect();
                        st.chart.panel_app.user_settings_state.profiles_with_vault_status = profiles
                            .iter()
                            .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone(), p.has_vault))
                            .collect();
                        web_sys::console::log_1(
                            &format!("[mlc-app-shell-web] profile renamed: id={} name={}", id, new_name).into(),
                        );
                    }
                    ProfileCommandOutcome::Handled(ProfileEffect::AvatarSet { avatar, .. }) => {
                        st.chart.panel_app.user_settings_state.profile_avatar = avatar.clone();
                        web_sys::console::log_1(
                            &format!("[mlc-app-shell-web] profile avatar set to: {}", avatar).into(),
                        );
                    }
                    ProfileCommandOutcome::Handled(ProfileEffect::Created { id, display_name }) => {
                        // Show passphrase setup — no profile switch yet (parity
                        // with native: the switch happens only after the vault
                        // is created, which is still a vault/e2e command and
                        // out of scope here).
                        use mlc_app_layout::ui::modal_settings::ProfileManagerPage;
                        // Refresh the lists before showing anything: a profile
                        // that exists on disk but not in these vectors is
                        // invisible in both the settings panel and the
                        // Profiles page. Measured on the stand — created
                        // `mtest`, storage held three profiles, the modal
                        // listed two. Rename and delete already refresh here;
                        // create was the one path that did not.
                        let profiles = st.profile_manager.available_profiles();
                        {
                            let uss = &mut st.chart.panel_app.user_settings_state;
                            uss.available_profiles = profiles
                                .iter()
                                .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone()))
                                .collect();
                            uss.profiles_with_vault_status = profiles
                                .iter()
                                .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone(), p.has_vault))
                                .collect();
                            uss.show_profile_manager = true;
                            uss.profile_manager_page = ProfileManagerPage::CreatePassphrase;
                            uss.profile_manager_target_id = id.clone();
                            uss.profile_manager_target_name = display_name.clone();
                            uss.vault_unlock_error = None;
                        }
                        {
                            let np_wid = uzor::WidgetId::from(mlc_app::text_input::NEW_PASSPHRASE);
                            st.chart.input_coordinator.borrow_mut().text_fields_mut().clear(&np_wid);
                        }
                        web_sys::console::log_1(
                            &format!("[mlc-app-shell-web] profile created: {} ({})", display_name, id).into(),
                        );
                    }
                    ProfileCommandOutcome::Handled(ProfileEffect::Deleted { id }) => {
                        let profiles = st.profile_manager.available_profiles();
                        st.chart.panel_app.user_settings_state.available_profiles = profiles
                            .iter()
                            .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone()))
                            .collect();
                        st.chart.panel_app.user_settings_state.profiles_with_vault_status = profiles
                            .iter()
                            .map(|p| (p.id.clone(), p.display_name.clone(), p.avatar.clone(), p.has_vault))
                            .collect();
                        web_sys::console::log_1(
                            &format!("[mlc-app-shell-web] profile deleted: {}", id).into(),
                        );
                    }
                    ProfileCommandOutcome::Handled(ProfileEffect::SwitchAlreadyActive) => {
                        web_sys::console::log_1(
                            &"[mlc-app-shell-web] profile_switch: already on this profile, ignoring".into(),
                        );
                    }
                    ProfileCommandOutcome::Handled(ProfileEffect::SwitchRequested { id }) => {
                        // Native tears down/rebuilds OS windows for a hot-reload
                        // (`App::execute_profile_switch`); this shell has one
                        // canvas and no equivalent session-swap path. Log
                        // loudly instead of silently no-opping — building that
                        // swap (reload BackendCore + ChartApp for a different
                        // profile) is a separate, larger arc, not something to
                        // sneak into this drain.
                        web_sys::console::warn_1(&format!(
                            "[mlc-app-shell-web] profile_switch to {} validated but NOT executed — this shell has no multi-profile session swap yet",
                            id
                        ).into());
                    }
                    ProfileCommandOutcome::Failed(e) => {
                        web_sys::console::error_1(
                            &format!("[mlc-app-shell-web] profile command failed: {} ({})", e, cmd).into(),
                        );
                    }
                    ProfileCommandOutcome::NotForMe => {
                        // Vault/e2e (`e2e_setup`, `recovery_unlock`,
                        // `set_new_passphrase`, `recovery_key_confirmed`,
                        // `vault_skip_to_wizard`) and updater-only (`logout`,
                        // `start_device_auth`) commands are explicitly out of
                        // scope for this shell for now — logged, not dropped.
                        // `wizard_complete` is NOT one of these — it has its
                        // own arm above (no name to rename to since the
                        // wizard's Profile Name page is gone).
                        web_sys::console::warn_1(
                            &format!("[mlc-app-shell-web] unhandled updater command: {:?}", cmd).into(),
                        );
                    }
                }
                } // end else (not a credentials re-unlock)
            }
        }

        // ── Persist dirty user state ──────────────────────────────────────────
        // Native equivalent: mlc-app-shell-vello/main.rs:2743-2864 (per-frame
        // dirty-flag drain inside `about_to_wait`). `profile_dirty` /
        // `profile_geometry_dirty` / `watchlists_dirty` are shared `ChartApp`
        // fields already set by shared input-handling code (chrome tab
        // clicks, preset rename/delete, watchlist edits, ...) — this was the
        // one piece with nobody on the wasm side ever reading them. Also
        // covers `PresetAction` → disk (native step 9 of `save_all`):
        // `flush_pending_autosave` (tick(), above) only stages preset
        // upserts into `preset_actions` / the in-memory core registry —
        // nothing wrote them to `global_storage()` before this.
        //
        // `is_persist_safe` gate (mirrors `flush_pending_autosave` /
        // `collect_state_into_preset`, both of which early-return under the
        // same `LoadState::Loading` check): while a cold apply is stashed
        // (`LoadPreset` set `profile_dirty = true` synchronously at
        // construction time, BEFORE the drain above could possibly have run
        // yet on the very first call inside `new_window`'s own constructor),
        // saving here would persist the pre-restore placeholder window state
        // — the disaster path `flush_pending_autosave`'s own doc comment
        // calls out by name (`7a9d1d2`). `drain_pending_cold_apply` above
        // already flips `load_state` back to `Live` once the real restore
        // finishes, so by the time this check runs post-drain the gate opens
        // on the SAME frame the cold apply completed.
        frame_timer.enter(perf::Phase::Persist);
        {
            let mut st = state_clone.borrow_mut();
            let persist_safe = mlc_app::persistence::autosave::is_persist_safe(&st.chart.load_state);
            // Per-tab hard gate (`ChartApp::is_readonly_tab`, `mlc-app/src/
            // share_viewer.rs`): a shared, read-only tab must never persist,
            // dirty flags or not — but this is keyed to whichever preset is
            // ACTIVE right now, not a shell-wide flag frozen at boot, so
            // switching away to one of the visitor's own tabs resumes normal
            // saves the same frame. `save_persistent_state`'s own preset
            // loop additionally skips any readonly preset's body regardless
            // of which tab is active, so a shared preset can never reach
            // local preset storage even via an unrelated dirty flag.
            if persist_safe
                && (st.chart.profile_dirty || st.chart.profile_geometry_dirty || st.chart.watchlists_dirty
                    || !st.chart.preset_actions.is_empty())
            {
                // Reborrow once — see the flush-hook call sites above for why
                // `st.chart`/`st.perf` can't be split straight off a `RefMut`.
                let st = &mut *st;
                persistence::save_persistent_state(&mut st.chart, &mut st.perf);
            }
        }
        // Diag block + `render_frame` below are bookkeeping/paint, not
        // persistence — fold back into `Drains` until the render phase
        // boundary explicitly reopens below (see perf.rs module doc).
        frame_timer.enter(perf::Phase::Drains);

        // ── Diag: expose active bubble's last bar timestamp + bars count + close
        //     to JS so `dev-attach --eval window.MLC_DEBUG` can see whether the
        //     live tick actually reaches the bubble (the chart reads from there).
        if let Some(win) = web_sys::window() {
            let st = state_clone.borrow();
            let active_cid = st.chart.panel_app.panel_grid.active_container_id();
            let active_bid = active_cid.and_then(|cid| st.chart.bubble_for_chart(cid));
            let (sym, count, last_ts, last_close) = active_bid
                .and_then(|bid| st.chart.with_bubble(bid, |b| {
                    let last = b.bars.last();
                    (
                        b.address.symbol.clone(),
                        b.bars.len() as f64,
                        last.map(|x| x.timestamp as f64).unwrap_or(0.0),
                        last.map(|x| x.close).unwrap_or(0.0),
                    )
                }))
                .unwrap_or_else(|| ("<none>".to_string(), 0.0, 0.0, 0.0));
            // Footprint-hang diag (handoff 2026-07-05 §2.1-2.3): expose BOTH
            // series' extents + the derived-seed flag so the cluster/grid
            // drift and the cold-open spinner can be diagnosed from live
            // numbers instead of code-guessing.
            let (first_ts_bubble, fp_len, fp_first_ts, fp_last_ts, fp_last_cum_delta) = active_bid
                .and_then(|bid| st.chart.with_bubble(bid, |b| {
                    let fp = b.footprint_bars.as_deref().unwrap_or(&[]);
                    (
                        b.bars.first().map(|x| x.timestamp as f64).unwrap_or(0.0),
                        fp.len() as f64,
                        fp.first().map(|x| x.open_time as f64).unwrap_or(0.0),
                        fp.last().map(|x| x.open_time as f64).unwrap_or(0.0),
                        fp.last().map(|x| x.cumulative_delta).unwrap_or(0.0),
                    )
                }))
                .unwrap_or((0.0, 0.0, 0.0, 0.0, 0.0));
            let chart_type = active_cid
                .and_then(|cid| st.chart.chart_type_for_chart(cid))
                .unwrap_or("<none>");
            let (view_start, bar_spacing, chart_width, bar_count_vp) = active_cid
                .and_then(|cid| st.chart.panel_app.panel_grid.containers().get(&cid))
                .map(|w| (
                    w.viewport().view_start,
                    w.viewport().bar_spacing,
                    w.viewport().chart_width,
                    w.viewport().bar_count as f64,
                ))
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            // Crosshair exactly as the renderers receive it. `x`/`y` are
            // PANE-LOCAL — the crosshair renderer draws them as `rect.x + x`
            // — while chart overlays resolve their own geometry in ABSOLUTE
            // coordinates. Every hover-lands-in-the-wrong-place defect is one
            // of those two spaces used where the other was meant, and this is
            // the probe that tells them apart instead of guessing from a
            // screenshot. `cross_pane` is -1 for the main pane.
            let (cross_vis, cross_pane, cross_x, cross_y) = active_cid
                .and_then(|cid| st.chart.panel_app.panel_grid.containers().get(&cid))
                .map(|w| (
                    w.crosshair.visible,
                    w.crosshair.pane_index.map(|p| p as f64).unwrap_or(-1.0),
                    w.crosshair.x,
                    w.crosshair.y,
                ))
                .unwrap_or((false, -1.0, 0.0, 0.0));
            let dbg = js_sys::Object::new();
            let _ = js_sys::Reflect::set(&dbg, &"cross_vis".into(), &cross_vis.into());
            let _ = js_sys::Reflect::set(&dbg, &"cross_pane".into(), &cross_pane.into());
            let _ = js_sys::Reflect::set(&dbg, &"cross_x".into(), &cross_x.into());
            let _ = js_sys::Reflect::set(&dbg, &"cross_y".into(), &cross_y.into());
            let _ = js_sys::Reflect::set(&dbg, &"symbol".into(), &sym.into());
            let _ = js_sys::Reflect::set(&dbg, &"bars".into(), &count.into());
            let _ = js_sys::Reflect::set(&dbg, &"last_ts".into(), &last_ts.into());
            let _ = js_sys::Reflect::set(&dbg, &"last_close".into(), &last_close.into());
            let _ = js_sys::Reflect::set(&dbg, &"view_start".into(), &view_start.into());
            let _ = js_sys::Reflect::set(&dbg, &"bar_spacing".into(), &bar_spacing.into());
            let _ = js_sys::Reflect::set(&dbg, &"chart_width".into(), &chart_width.into());
            let _ = js_sys::Reflect::set(&dbg, &"bar_count_vp".into(), &bar_count_vp.into());
            let _ = js_sys::Reflect::set(&dbg, &"chart_type".into(), &chart_type.into());
            let _ = js_sys::Reflect::set(&dbg, &"first_ts_bubble".into(), &first_ts_bubble.into());
            let _ = js_sys::Reflect::set(&dbg, &"fp_len".into(), &fp_len.into());
            let _ = js_sys::Reflect::set(&dbg, &"fp_first_ts".into(), &fp_first_ts.into());
            let _ = js_sys::Reflect::set(&dbg, &"fp_last_ts".into(), &fp_last_ts.into());
            let _ = js_sys::Reflect::set(&dbg, &"fp_last_cum_delta".into(), &fp_last_cum_delta.into());
            // Indicator introspection (owner report 2026-07-05: VOLUME
            // neither auto-added nor visible in the picker) — expose whether
            // the definition registered and what instances the active bubble
            // actually carries, so the failing hop is visible live.
            {
                let has_volume_def = st.chart.core.indicators()
                    .definitions()
                    .iter()
                    .any(|d| d.type_id.eq_ignore_ascii_case("volume"));
                let _ = js_sys::Reflect::set(&dbg, &"def_volume".into(), &has_volume_def.into());
                let inst_list: String = active_bid
                    .map(|bid| st.chart.core.indicators()
                        .instances_for_bubble(bid)
                        .iter()
                        // `!` marks a HIDDEN instance — visibility is
                        // persisted state, and a probe that cannot show it
                        // cannot prove whether a reload kept it.
                        .map(|i| format!("{}#{}{}", i.type_id, i.id, if i.visible { "" } else { "!" }))
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(&dbg, &"instances".into(), &inst_list.into());
                let def_count = st.chart.core.indicators().definitions().len() as f64;
                let _ = js_sys::Reflect::set(&dbg, &"def_count".into(), &def_count.into());
                use std::sync::atomic::Ordering::Relaxed;
                let _ = js_sys::Reflect::set(&dbg, &"comp_sync_runs".into(),
                    &(mlc_app::input::chart_out_events::COMPANION_SYNC_RUNS.load(Relaxed) as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"comp_add_ok".into(),
                    &(mlc_app::input::chart_out_events::COMPANION_ADD_OK.load(Relaxed) as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"comp_add_fail".into(),
                    &(mlc_app::input::chart_out_events::COMPANION_ADD_FAIL.load(Relaxed) as f64).into());
            }

            // Compare overlay diag — for debugging the compare-chart retry path.
            // Shows what compare series are currently mounted on the active
            // window and what's still queued in `pending_compare` waiting for
            // BarsLoaded.
            {
                let pending: Vec<String> = st.chart.pending_compare_diag();
                let pending_arr = js_sys::Array::new();
                for s in &pending {
                    pending_arr.push(&s.clone().into());
                }
                let _ = js_sys::Reflect::set(&dbg, &"pending_compare".into(), &pending_arr);

                let series: Vec<String> = active_cid
                    .and_then(|cid| st.chart.panel_app.panel_grid.containers().get(&cid))
                    .map(|w| w.compare_overlay.series.iter()
                        .map(|s| format!("{} bars={} vis={}", s.symbol, s.bars.len(), s.visible))
                        .collect())
                    .unwrap_or_default();
                let series_arr = js_sys::Array::new();
                for s in &series {
                    series_arr.push(&s.clone().into());
                }
                let _ = js_sys::Reflect::set(&dbg, &"compare_series".into(), &series_arr);

                let _ = js_sys::Reflect::set(&dbg, &"modal".into(), &st.chart.modal_state_diag().into());
                let _ = js_sys::Reflect::set(&dbg, &"cmp_attempts".into(), &(st.chart.compare_add_attempts() as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"cmp_success".into(), &(st.chart.compare_add_success() as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"cmp_queued".into(), &(st.chart.compare_add_queued() as f64).into());
            }

            // Wasm-leak differential (2026-07-26, renderer RSS 4+GB while
            // JS heap stayed ~25MB): totals that grow WITH the data plane
            // vs an allocator-side leak. Read alongside
            // `window.__MLC_WASM_MEM_MB()` (index.html probe) — if memory
            // climbs while these stay flat, the growth is retained garbage,
            // not data.
            {
                let mut bubble_count = 0f64;
                let mut total_bars = 0f64;
                let mut total_layer_bars = 0f64;
                let mut dom_probe = (0usize, 0usize, 0i64, 0i64, 0i64, 0i64);
                let mut dom_span = (0.0f64, 0.0f64);
                let mut dom_mask = String::new();
                let mut dom_live_sum = 0.0f64;
                let bm = st.chart.core.bubbles();
                bm.each_bubble(|b| {
                    bubble_count += 1.0;
                    total_bars += b.bars_len() as f64;
                    total_layer_bars += b.kline_layer_points() as f64;
                    let p = b.dom_probe();
                    if p.0 > dom_probe.0 {
                        dom_probe = p;
                        dom_span = b.dom_price_span();
                        dom_mask = b.dom_column_mask(120);
                        dom_live_sum = b.dom_live_sum();
                    }
                });
                let _ = js_sys::Reflect::set(&dbg, &"dom_mask".into(), &dom_mask.into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_live_sum".into(), &dom_live_sum.into());
                // Realized-liquidation tape: prints held and how many venues
                // they came from. A sparse feed and a broken pump look the
                // same on the chart — these tell them apart.
                let mut liq_prints = 0f64;
                let mut liq_venues = 0f64;
                let mut liq_usd = 0f64;
                bm.each_bubble(|b| {
                    let (p, v, u) = b.liq_probe();
                    if p as f64 > liq_prints {
                        liq_prints = p as f64;
                        liq_venues = v as f64;
                        liq_usd = u;
                    }
                });
                let _ = js_sys::Reflect::set(&dbg, &"liq_prints".into(), &liq_prints.into());
                let _ = js_sys::Reflect::set(&dbg, &"liq_venues".into(), &liq_venues.into());
                let _ = js_sys::Reflect::set(&dbg, &"liq_usd".into(), &liq_usd.round().into());
                // How many venues' books this workspace actually holds for the
                // active chart's instrument. The aggregated heat can only fold
                // what is in this registry, so a source toggle that changes
                // nothing is answered here first: one book means there was
                // nothing to fold, not that the fold is broken.
                let book_venues = active_cid
                    .and_then(|cid| {
                        let sym = st.chart.symbol_for_chart(cid)?;
                        Some(st.chart.core.ob_trackers_for_symbol(&sym).len())
                    })
                    .unwrap_or(0);
                let _ = js_sys::Reflect::set(&dbg, &"book_venues".into(), &(book_venues as f64).into());
                // Same question for the liquidation side: how many rings the
                // workspace holds for this symbol. A silent overlay is either
                // a sparse feed or an empty enumeration, and only this
                // separates them.
                let liq_ring_keys = active_cid
                    .and_then(|cid| {
                        let sym = st.chart.symbol_for_chart(cid)?;
                        Some(
                            st.chart
                                .core
                                .liq_series_for_symbol(&sym)
                                .into_iter()
                                .map(|(ex, at, _)| format!("{}:{:?}", ex.as_str(), at))
                                .collect::<Vec<_>>(),
                        )
                    })
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(&dbg, &"liq_rings".into(), &(liq_ring_keys.len() as f64).into());
                // WHICH venues, not just how many: a roster that arms six and
                // resolves four is a different defect from one that arms four,
                // and the count alone cannot tell them apart.
                let _ = js_sys::Reflect::set(
                    &dbg,
                    &"liq_ring_keys".into(),
                    &liq_ring_keys.join(",").into(),
                );
                // What was ARMED, before the series lookup — the gate set.
                // `liq_armed` minus `liq_ring_keys` is exactly the set of
                // venues we subscribed and cannot read back.
                let liq_armed = active_cid
                    .and_then(|cid| {
                        let sym = st.chart.symbol_for_chart(cid)?;
                        Some(
                            st.chart
                                .core
                                .liq_subscribed_for_symbol(&sym)
                                .into_iter()
                                .map(|(ex, at)| format!("{}:{:?}", ex.as_str(), at))
                                .collect::<Vec<_>>(),
                        )
                    })
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(&dbg, &"liq_armed".into(), &liq_armed.join(",").into());
                // Base units per contract per armed venue. A venue that
                // quotes contracts and resolves to 1.0 here is a catalogue
                // miss, not a coin-quoting venue — and it would silently
                // put that venue's prints four orders of magnitude out.
                let liq_contract = active_cid
                    .and_then(|cid| {
                        let sym = st.chart.symbol_for_chart(cid)?;
                        let syms = st.chart.core.exchange_symbols();
                        Some(
                            st.chart
                                .core
                                .liq_subscribed_for_symbol(&sym)
                                .into_iter()
                                .map(|(ex, at)| {
                                    let futures = !matches!(
                                        at,
                                        digdigdig3::AccountType::Spot | digdigdig3::AccountType::Margin
                                    );
                                    format!(
                                        "{}={}",
                                        ex.as_str(),
                                        syms.contract_size_for(ex.as_str(), &sym, futures)
                                    )
                                })
                                .collect::<Vec<_>>(),
                        )
                    })
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(
                    &dbg,
                    &"liq_contract_size".into(),
                    &liq_contract.join(",").into(),
                );
                // Why a multiplier resolved to 1: how many records the
                // catalogue holds for the venue, how many are derivative
                // records, and how many resolved a contract multiplier at
                // ingest. "0 with mult" is a loader problem, not a lookup
                // one. Every catalogued venue, not a hardcoded three: the
                // old fixed ["gateio","okx","kucoin"] list stayed silent
                // about every other venue, which reads as "that venue has no
                // catalogue" and cost a wrong diagnosis on 2026-08-30.
                // (Was `!s.extra.is_null()` — the lean `CatalogueSymbol`
                // record never stores the raw `extra` JSON at all;
                // `contract_multiplier` is the one fact ever extracted from
                // it, done once at ingest, see `mlc-backend::CatalogueSymbol`.)
                let cat = {
                    let syms = st.chart.core.exchange_symbols();
                    let mut labels: Vec<String> = syms.exchange_labels().collect();
                    labels.sort();
                    labels
                        .iter()
                        .map(|label| {
                            let label = label.as_str();
                            let (total, fut, with_mult) = syms
                                .find_by_label(label)
                                .and_then(|eid| syms.symbols_for(eid))
                                .map(|v| {
                                    let fut = v
                                        .iter()
                                        .filter(|s| {
                                            !matches!(
                                                s.account_type,
                                                digdigdig3::AccountType::Spot
                                                    | digdigdig3::AccountType::Margin
                                            )
                                        })
                                        .count();
                                    let mult = v.iter().filter(|s| s.contract_multiplier.is_some()).count();
                                    (v.len(), fut, mult)
                                })
                                .unwrap_or((0, 0, 0));
                            format!("{}:{}/{}f/{}x", label, total, fut, with_mult)
                        })
                        .collect::<Vec<_>>()
                };
                let _ = js_sys::Reflect::set(&dbg, &"sym_catalog".into(), &cat.join(" ").into());
                // Projected-liquidation inputs and output, side by side: the
                // layer draws nothing when EITHER the open-interest series is
                // empty or the model produced no rows, and those are
                // completely different repairs.
                let (oi_points, oi_first, oi_last, proj_levels, proj_standing) = active_cid
                    .and_then(|cid| st.chart.bubble_for_chart(cid))
                    .map(|bid| {
                        let bubbles = st.chart.core.bubbles();
                        let oi = bubbles.oi_delta(bid).unwrap_or(&[]);
                        let proj = bubbles
                            .liq_projection(bid)
                            .map(|v| (v.len(), v.iter().filter(|l| !l.consumed()).count()))
                            .unwrap_or((0, 0));
                        (
                            oi.len(),
                            oi.first().map(|p| p.oi).unwrap_or(0.0),
                            oi.last().map(|p| p.oi).unwrap_or(0.0),
                            proj.0,
                            proj.1,
                        )
                    })
                    .unwrap_or((0, 0.0, 0.0, 0, 0));
                let _ = js_sys::Reflect::set(&dbg, &"oi_points".into(), &(oi_points as f64).into());
                // The two bar-window profiles: `rows` is what the prepass
                // produced, so an empty one means the compute never ran while
                // a full one with nothing on screen means the draw is at
                // fault. Different repairs, same symptom.
                let (vp_rows, tpo_rows) = active_cid
                    .and_then(|cid| st.chart.panel_app.panel_grid.containers().get(&cid))
                    .map(|w| {
                        (
                            w.vp_overlay.as_ref().map(|v| v.rows.len()).unwrap_or(0),
                            w.tpo_profile_overlay.as_ref().map(|v| v.rows.len()).unwrap_or(0),
                        )
                    })
                    .unwrap_or((0, 0));
                let _ = js_sys::Reflect::set(&dbg, &"vp_rows".into(), &(vp_rows as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"tpo_rows".into(), &(tpo_rows as f64).into());
                // The venue fold, as a number: which foreign series are held
                // and how many bars each carries. A profile that folds
                // nothing and one whose venues answered nothing look the
                // same on screen — this separates them.
                let profile_bars: String = {
                    let mut parts: Vec<String> = st
                        .chart
                        .profile_bars
                        .iter()
                        .map(|((sym, tf, eid), bars)| {
                            // Bar count AND mean volume: a venue that answers
                            // in a different unit is invisible in the count
                            // and obvious in the mean.
                            let mean = if bars.is_empty() {
                                0.0
                            } else {
                                bars.iter().map(|b| b.volume).sum::<f64>() / bars.len() as f64
                            };
                            format!("{}:{}:{}={}@{:.1}", sym, tf, eid.as_str(), bars.len(), mean)
                        })
                        .collect();
                    parts.sort();
                    parts.join(",")
                };
                let _ = js_sys::Reflect::set(&dbg, &"profile_bars".into(), &profile_bars.into());
                // Row counts stay put when venues are folded — the grain is
                // set by the price range, which barely moves. The TOTAL is
                // what a fold changes, so that is what gets measured.
                let (vp_total, tpo_total) = active_cid
                    .and_then(|cid| st.chart.panel_app.panel_grid.containers().get(&cid))
                    .map(|w| {
                        (
                            w.vp_overlay.as_ref().map(|v| v.rows.iter().map(|r| r.total_volume).sum::<f64>()).unwrap_or(0.0),
                            w.tpo_profile_overlay.as_ref().map(|v| v.total_count as f64).unwrap_or(0.0),
                        )
                    })
                    .unwrap_or((0.0, 0.0));
                let _ = js_sys::Reflect::set(&dbg, &"vp_total".into(), &vp_total.into());
                let _ = js_sys::Reflect::set(&dbg, &"tpo_total".into(), &tpo_total.into());
                let oi_hist = active_cid
                    .and_then(|cid| st.chart.bubble_for_chart(cid))
                    .map(|bid| {
                        st.chart
                            .core
                            .bubbles()
                            .oi_hist_shape(bid)
                            .into_iter()
                            .map(|(v, n)| format!("{}={}", v, n))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(&dbg, &"oi_hist".into(), &oi_hist.join(",").into());
                // Per-venue OI HISTORY shape — the projection's real input,
                // distinct from the OI Delta pane's websocket series above.
                let oi_hist = active_cid
                    .and_then(|cid| st.chart.bubble_for_chart(cid))
                    .map(|bid| {
                        st.chart
                            .core
                            .bubbles()
                            .oi_hist_shape(bid)
                            .into_iter()
                            .map(|(v, n)| format!("{}={}", v, n))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(&dbg, &"oi_hist".into(), &oi_hist.join(",").into());
                let _ = js_sys::Reflect::set(&dbg, &"oi_first".into(), &oi_first.into());
                let _ = js_sys::Reflect::set(&dbg, &"oi_last".into(), &oi_last.into());
                let _ = js_sys::Reflect::set(&dbg, &"proj_levels".into(), &(proj_levels as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"proj_standing".into(), &(proj_standing as f64).into());
                let liq_probe = active_cid
                    .and_then(|cid| {
                        let sym = st.chart.symbol_for_chart(cid)?;
                        Some(st.chart.core.liq_ring_probe(&sym))
                    })
                    .unwrap_or_default();
                let _ = js_sys::Reflect::set(&dbg, &"liq_ring_probe".into(), &liq_probe.join(" | ").into());
                let (lag_events, lag_dropped) = st.chart.core.lag_stats();
                let _ = js_sys::Reflect::set(&dbg, &"lag_events".into(), &(lag_events as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"lag_dropped".into(), &(lag_dropped as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_cells".into(), &(dom_probe.0 as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_cols".into(), &(dom_probe.1 as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_bar_ms".into(), &(dom_probe.2 as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_row_ticks".into(), &(dom_probe.3 as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_oldest".into(), &(dom_probe.4 as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_newest".into(), &(dom_probe.5 as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_lo".into(), &dom_span.0.into());
                let _ = js_sys::Reflect::set(&dbg, &"dom_hi".into(), &dom_span.1.into());
                let (trade_total, trade_instruments) = st.chart.core.trade_store.totals();
                let _ = js_sys::Reflect::set(&dbg, &"bubble_count".into(), &bubble_count.into());
                let _ = js_sys::Reflect::set(&dbg, &"total_bars".into(), &total_bars.into());
                let _ = js_sys::Reflect::set(&dbg, &"total_layer_bars".into(), &total_layer_bars.into());
                let _ = js_sys::Reflect::set(&dbg, &"total_trades".into(), &(trade_total as f64).into());
                let _ = js_sys::Reflect::set(&dbg, &"trade_instruments".into(), &(trade_instruments as f64).into());
                let containers = st.chart.panel_app.panel_grid.containers().len() as f64;
                let _ = js_sys::Reflect::set(&dbg, &"containers".into(), &containers.into());
                // Counting-allocator split (see `alloc_probe`): live bytes
                // flat + wasm memory climbing = dlmalloc fragmentation;
                // both climbing = real retention.
                use std::sync::atomic::Ordering::Relaxed;
                let live_mb = crate::alloc_probe::LIVE.load(Relaxed) as f64 / 1048576.0;
                let peak_mb = crate::alloc_probe::PEAK.load(Relaxed) as f64 / 1048576.0;
                let allocs = crate::alloc_probe::ALLOCS.load(Relaxed) as f64;
                let _ = js_sys::Reflect::set(&dbg, &"alloc_live_mb".into(), &live_mb.round().into());
                let _ = js_sys::Reflect::set(&dbg, &"alloc_peak_mb".into(), &peak_mb.round().into());
                let _ = js_sys::Reflect::set(&dbg, &"alloc_count".into(), &allocs.into());
                // Wasm linear-memory size (same `WebAssembly.Memory.buffer.
                // byteLength` value `__MLC_WASM_MEM_MB()` in index.html
                // already computes) next to `offscreen_px` — the live pixel
                // count of the OffscreenCanvas(es) this shell owns (today:
                // the two cached blur-backdrop scratch surfaces, see
                // `context::blur_scratch_offscreen_px`). Neither wasm linear
                // memory nor GPU/compositor backing stores are counted by
                // `alloc_live_mb`/`alloc_peak_mb` or the JS heap, so a single
                // `MLC_DEBUG` read now tells all three apart.
                let wasm_mem_mb = crate::perf::wasm_memory_mb();
                let _ = js_sys::Reflect::set(&dbg, &"wasm_mem_mb".into(), &wasm_mem_mb.round().into());
                let offscreen_px = crate::context::blur_scratch_offscreen_px();
                let _ = js_sys::Reflect::set(&dbg, &"offscreen_px".into(), &(offscreen_px as f64).into());
                // Sidebar state (two-clicks-after-reload defect hunt).
                let sp = format!("{:?}", st.chart.sidebar_state.right_panel);
                let _ = js_sys::Reflect::set(&dbg, &"sidebar_panel".into(), &sp.into());
                let _ = js_sys::Reflect::set(
                    &dbg,
                    &"sidebar_open".into(),
                    &st.chart.sidebar_state.is_right_open().into(),
                );
            }

            let _ = js_sys::Reflect::set(&win, &"MLC_DEBUG".into(), &dbg);
        }

        frame_timer.enter(perf::Phase::RenderSetup);
        // ── Render frame ──────────────────────────────────────────────────────
        // `render_frame` takes `&mut frame_timer` and marks its own
        // `RenderChart`/`RenderOverlay`/`RenderPresent` sub-phase boundaries
        // internally (see its body) — it never borrows `state` for the
        // whole call, only in short-lived scopes, so handing it a plain
        // `&mut FrameTimer` on the stack doesn't fight those borrows.
        let render_result = render_frame(state_clone.clone(), &mut frame_timer);
        match render_result {
            Ok(_) => mark_ui_painted(),
            Err(e) => {
                web_sys::console::error_1(&format!("[mlc-app-shell-web] render error: {:?}", e).into());
            }
        }
        // Screenshot/share/cure/background-warm below are post-render
        // bookkeeping drains, not paint work — back into `Drains` (see
        // perf.rs module doc: this bucket accumulates across three
        // disjoint spans, of which this is the last).
        frame_timer.enter(perf::Phase::Drains);

        // ── Screenshot capture ────────────────────────────────────────────────
        // Check AFTER render so the canvas contains the just-painted frame.
        // Two triggers feed the same path:
        //   1. `WebAppState.screenshot_pending` — set by the shell Ctrl+S
        //      branch (`mlc-app-input-shell/src/dispatch.rs:635`) via `&mut bool`.
        //   2. `ChartApp.drain_pending_screenshot()` — set by
        //      `ChartApp::request_screenshot()`, which is what the toolbar
        //      camera button reaches through
        //      `ChartOutEvent::Screenshot → process_chart_out_event` (same path
        //      native uses).  Without draining this on every frame the toolbar
        //      button silently misses.
        {
            let pending = {
                let mut st = state_clone.borrow_mut();
                let shell_flag = st.screenshot_pending;
                if shell_flag { st.screenshot_pending = false; }
                let chart_flag = st.chart.drain_pending_screenshot();
                shell_flag || chart_flag
            };
            if pending {
                // Chart-local content rect (chart open space + scales, no
                // chrome/toolbars/sidebar) — parity with the native crop
                // (`screenshot_rect()` / gpu_submit.rs).
                let (rect, destination) = {
                    let st = state_clone.borrow();
                    (
                        st.chart.screenshot_rect(),
                        st.chart.panel_app.toolbar_state.screenshot_destination,
                    )
                };
                // Screenshot-destination arc: the camera button's dropdown
                // picks where user-initiated shots go; Ctrl+S shares it
                // (both triggers land here). Parity with the native branch
                // in `mlc-app-shell-vello/src/render/gpu_submit.rs`.
                match destination {
                    mlc_core::state::toolbar_state::ScreenshotDestination::Clipboard => {
                        trigger_screenshot_to_clipboard("chart", Some(rect));
                    }
                    mlc_core::state::toolbar_state::ScreenshotDestination::DownloadFile => {
                        trigger_screenshot_download("chart", Some(rect));
                    }
                    mlc_core::state::toolbar_state::ScreenshotDestination::ShareLink => {
                        // Chart-sharing arc: upload the cropped PNG via
                        // `POST /api/share/screenshot`, then the ABSOLUTE
                        // share URL (origin + url_path) goes to the
                        // clipboard — see `CloudSession::share_screenshot`.
                        // Title: the active preset's name, else "chart".
                        #[cfg(feature = "cloud")]
                        {
                            let upload = {
                                let st = state_clone.borrow();
                                let id = st.chart.panel_app.active_preset_id.clone();
                                let name = st.chart.core.presets().get(&id).map(|p| p.name.clone());
                                let title = name
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or_else(|| "chart".to_string());
                                st.cloud
                                    .clone()
                                    .filter(|c| c.is_signed_in())
                                    .map(|cloud| (cloud, title))
                            };
                            match upload {
                                Some((cloud, title)) => {
                                    let epoch = cloud.begin_preview();
                                    let cloud_card = cloud.clone();
                                    screenshot_region_blob("chart", Some(rect), None, move |blob| {
                                        cloud.share_screenshot(blob, title, epoch);
                                    });
                                    screenshot_region_blob(
                                        "chart",
                                        Some(rect),
                                        Some(SHARE_CARD_MAX_EDGE),
                                        move |card| {
                                            cloud_card.offer_preview_card(epoch, card);
                                        },
                                    );
                                }
                                // The dropdown's ShareLink row is hidden for
                                // anonymous sessions; a shot landing here
                                // anyway (read-only viewer, stale state) is a
                                // refusal, not a silent clipboard fallback.
                                None => {
                                    web_sys::console::warn_1(
                                        &"[share] share-link refused: no signed-in cloud session".into(),
                                    );
                                }
                            }
                        }
                        #[cfg(not(feature = "cloud"))]
                        {
                            trigger_screenshot_to_clipboard("chart", Some(rect));
                            web_sys::console::log_1(
                                &"[share] share-link needs a cloud build — copied to clipboard instead".into(),
                            );
                        }
                    }
                }
            }
        }

        // ── Drain pending live-share requests ────────────────────────────────
        // Toolbar "share_chart" button → `ChartOutEvent::ShareLiveChart` →
        // `ChartApp::request_share_live()`. The POST lives here, not in the
        // click handler, because the cloud session (and its token) belongs to
        // WebAppState. Anonymous clicks are refused at the click site
        // (panel_click.rs); a drain without a signed-in session is a bug-level
        // event and is logged as one.
        #[cfg(feature = "cloud")]
        {
            let request = {
                let mut st = state_clone.borrow_mut();
                if st.chart.take_pending_share_copy() {
                    if let Some(token) = st.chart.active_share_token() {
                        let url = cloud_session::absolute_share_url(&format!("/?share={token}"));
                        crate::clipboard_write_text(&url);
                        st.chart.push_system_event(
                            mlc_core::SystemEventKind::Share,
                            "Stream on",
                            format!("Link copied to clipboard: {url}"),
                            true,
                        );
                    }
                }
                if st.chart.drain_pending_share_live() {
                    let id = st.chart.panel_app.active_preset_id.clone();
                    let name = st.chart.core.presets().get(&id).map(|p| p.name.clone()).unwrap_or_default();
                    // The registry copy is not the open chart. Drawings live
                    // in the live store until this snapshot. Publishing the
                    // registry copy overwrites the link with an empty chart.
                    st.chart.collect_state_into_preset(&id, &name);
                    if st.chart.load_state.is_loading() {
                        web_sys::console::warn_1(&"[share] refused: chart is still loading".into());
                        None
                    } else {
                        let preset = st.chart.core.presets().get(&id).cloned();
                        let rect = st.chart.screenshot_rect();
                        let flags = st.chart.share_publish_flags();
                        Some((st.cloud.clone(), preset, rect, flags))
                    }
                } else {
                    None
                }
            };
            if let Some((cloud, preset, rect, flags)) = request {
                let (clone_allowed, interaction, visibility) = flags;
                match (cloud, preset) {
                    (Some(cloud), Some(preset)) if cloud.is_signed_in() => {
                        // The registry preset as-is: `bars` is
                        // `skip_serializing` (mlc-core preset/snapshots.rs),
                        // so the JSON is the restorable skeleton already —
                        // the mlc-updater strip pass exists for OLD files
                        // that still carry bars, not for this in-memory
                        // serialization. The card PNG is the same chart
                        // crop the camera uses, capped so the preview
                        // route accepts it. The link is still created if
                        // the crop cannot start.
                        match serde_json::to_value(&preset) {
                            Ok(preset_json) => {
                                let title = preset.name.clone();
                                let preset_id = preset.id.clone();
                                let preset_id_fallback = preset_id.clone();
                                let title_fallback = title.clone();
                                let preset_fallback = preset_json.clone();
                                let cloud_fallback = cloud.clone();
                                let interaction_owned = interaction.to_string();
                                let visibility_owned = visibility.to_string();
                                let interaction_fallback = interaction_owned.clone();
                                let visibility_fallback = visibility_owned.clone();
                                let started = screenshot_region_blob(
                                    "chart",
                                    Some(rect),
                                    Some(SHARE_CARD_MAX_EDGE),
                                    move |blob| {
                                        cloud.share_live(
                                            title,
                                            preset_json,
                                            preset_id,
                                            Some(blob),
                                            clone_allowed,
                                            interaction_owned,
                                            visibility_owned,
                                        );
                                    },
                                );
                                if !started {
                                    cloud_fallback.share_live(
                                        title_fallback,
                                        preset_fallback,
                                        preset_id_fallback,
                                        None,
                                        clone_allowed,
                                        interaction_fallback,
                                        visibility_fallback,
                                    );
                                }
                            }
                            Err(e) => {
                                web_sys::console::error_1(
                                    &format!("[share] preset serialize failed: {}", e).into(),
                                );
                            }
                        }
                    }
                    (Some(_), Some(_)) => {
                        web_sys::console::warn_1(&"[share] live share refused: not signed in".into());
                    }
                    (Some(_), None) => {
                        web_sys::console::warn_1(
                            &"[share] live share: active preset not in the registry".into(),
                        );
                    }
                    (None, _) => {
                        web_sys::console::warn_1(
                            &"[share] live share refused: no cloud session (viewer mode)".into(),
                        );
                    }
                }
            }
        }

        // ── Drain pending REST cure ───────────────────────────────────────────
        // Mirrors the native shell (mlc-app-shell-vello/src/main.rs:4372).  Any flow
        // that enqueues onto `pending_cure_after_preset_load` (LoadPreset warm
        // path, do_split, retag — anything that needs a fresh REST sweep)
        // relies on a per-frame drain on the host side, otherwise the queue
        // accumulates forever and the new chart sits on stale data.
        {
            let mut st = state_clone.borrow_mut();
            st.chart.drain_pending_cure_after_preset_load();
        }

        // ── Background-warm: pre-hydrate open tabs into live_preset_cache ─────
        // Native equivalent: mlc-app-shell-vello/main.rs:4491-4494. Pure
        // optimization (self-paced VecDeque, idempotent, exits when empty) —
        // without it every chrome tab click is a cold load instead of a
        // zero-flicker cache hit. Same per-frame-drain shape as the cure
        // drain above.
        {
            let mut st = state_clone.borrow_mut();
            st.chart.seed_background_warm_if_idle();
            st.chart.drain_one_background_warm();
        }

        // ── Perf: close out the frame (see perf.rs module doc) ───────────────
        {
            let mut st = state_clone.borrow_mut();
            frame_timer.finish(&mut st.perf);
        }

        // ── Schedule next frame ───────────────────────────────────────────────
        if let Some(win) = web_sys::window() {
            if let Some(cb) = closure_clone.borrow().as_ref() {
                let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
            }
        }
    }) as Box<dyn FnMut()>));

    if let Some(win) = web_sys::window() {
        if let Some(cb) = closure.borrow().as_ref() {
            let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
        }
    }

    std::mem::forget(closure);

    // RAF-stall fallback drain (incident 2026-07-16): `setInterval` keeps
    // firing at roughly its requested cadence even on a backgrounded tab
    // under Chrome's intensive-timer-throttling policy (clamped to ~1/min),
    // unlike `requestAnimationFrame`, which Chrome can throttle all the way
    // to zero. When the RAF frame closure hasn't stamped `last_frame_ms` in
    // over 15s, RAF is stalled — run a DATA-ONLY `ChartApp::tick` (the
    // sanctioned single-window `tick_writers` drain +
    // `react_to_events`, see `mlc-app/src/frame_lifecycle/tick.rs`) so the
    // 65536-cap broadcast channel keeps draining instead of overflowing.
    // Even a once-per-minute drain comfortably keeps up with the ~700
    // updates/min the incident's overflow was measured at (112,652 dropped
    // over ~4h). Deliberately does NOT render and does NOT reschedule RAF
    // (rendering into a backgrounded/invisible tab is wasted GPU work the
    // browser will throttle anyway) and does NOT stamp `last_frame_ms`
    // (which would silence the watchdog while RAF is still stalled).
    {
        let state_for_watchdog = state.clone();
        #[cfg(feature = "cloud")]
        let last_network_drive_ms_for_watchdog = last_network_drive_ms.clone();
        let watchdog_closure = Closure::wrap(Box::new(move || {
            if js_sys::Date::now() - last_frame_ms.get() > 15_000.0 {
                // Timestamp source matches the RAF frame closure's own
                // `tick` call above (`web_time::SystemTime`), not
                // `js_sys::Date::now()` (used only for the stall check
                // against `last_frame_ms`, which is stamped from the same
                // source) — keeps `ChartApp::tick`'s wall-clock reads
                // consistent regardless of which path drove them.
                let now_ms = web_time::SystemTime::now()
                    .duration_since(web_time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                if let Ok(mut st) = state_for_watchdog.try_borrow_mut() {
                    st.chart.tick(now_ms);
                    // Forum/DM/news polling (owner review 2026-09-23,
                    // finding F2): without this, `CloudSession::drive` was
                    // called only from the rAF frame closure above, which
                    // Chrome throttles to zero on a hidden tab — forum/DM
                    // state froze until focus or reload. `tick` above
                    // already keeps the broadcast-drain half alive on a
                    // stall (incident 2026-07-16); this is the cloud half.
                    #[cfg(feature = "cloud")]
                    drive_cloud_network(&mut st, now_ms, &last_network_drive_ms_for_watchdog);
                }
            }
        }) as Box<dyn FnMut()>);
        if let Some(win) = web_sys::window() {
            let _ = win.set_interval_with_callback_and_timeout_and_arguments_0(
                watchdog_closure.as_ref().unchecked_ref(),
                5_000,
            );
        }
        std::mem::forget(watchdog_closure);
    }

    Ok(())
}

// ─── WebPlatform ──────────────────────────────────────────────────────────────

#[cfg(target_arch = "wasm32")]
struct WebPlatform<'a> {
    canvas_id: &'a str,
}

#[cfg(target_arch = "wasm32")]
fn cursor_style_to_css(style: mlc_core::CursorStyle) -> &'static str {
    match style {
        mlc_core::CursorStyle::Default    => "default",
        mlc_core::CursorStyle::Pointer    => "pointer",
        mlc_core::CursorStyle::Grab       => "grab",
        mlc_core::CursorStyle::Grabbing   => "grabbing",
        mlc_core::CursorStyle::Move       => "move",
        mlc_core::CursorStyle::NsResize   => "ns-resize",
        mlc_core::CursorStyle::EwResize   => "ew-resize",
        mlc_core::CursorStyle::NeswResize => "nesw-resize",
        mlc_core::CursorStyle::NwseResize => "nwse-resize",
        mlc_core::CursorStyle::Crosshair  => "crosshair",
        mlc_core::CursorStyle::NotAllowed => "not-allowed",
        mlc_core::CursorStyle::None       => "none",
    }
}

#[cfg(target_arch = "wasm32")]
fn get_canvas(canvas_id: &str) -> Option<web_sys::HtmlCanvasElement> {
    use wasm_bindgen::JsCast;
    let doc = web_sys::window()?.document()?;
    doc.get_element_by_id(canvas_id)?
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .ok()
}

#[cfg(target_arch = "wasm32")]
impl mlc_app_input_shell::Platform for WebPlatform<'_> {
    fn set_cursor(&self, style: mlc_core::CursorStyle) {
        if let Some(canvas) = get_canvas(self.canvas_id) {
            let _ = canvas.style().set_property("cursor", cursor_style_to_css(style));
        }
    }

    fn set_cursor_visible(&self, visible: bool) {
        if let Some(canvas) = get_canvas(self.canvas_id) {
            let css = if visible { "" } else { "none" };
            let _ = canvas.style().set_property("cursor", css);
        }
    }

    fn drag_window(&self) {}
    fn drag_resize_window(&self, _: mlc_app_input_shell::ResizeDir) {}
    fn set_minimized(&self, _: bool) {}
    fn set_maximized(&self, _: bool) {}
    fn is_maximized(&self) -> bool { false }

    fn window_size(&self) -> (u32, u32) {
        get_canvas(self.canvas_id)
            .map(|c| (c.client_width() as u32, c.client_height() as u32))
            .unwrap_or((800, 600))
    }

    fn clipboard_write(&self, text: &str) {
        clipboard_write_text(text);
    }

    fn clipboard_read(&self) -> Option<String> {
        None
    }

    fn request_redraw(&self) {
        // RAF loop drives itself.
    }
}

// ─── Input dispatch ────────────────────────────────────────────────────────────

#[cfg(target_arch = "wasm32")]
fn map_platform_event_to_shell(
    event: uzor::input::core::event_processor::PlatformEvent,
    state: &mlc_app_input_shell::InputState,
) -> Option<mlc_app_input_shell::ShellEvent> {
    use uzor::input::core::event_processor::PlatformEvent;
    use uzor::input::keyboard::events::KeyCode;
    use uzor::input::pointer::state::MouseButton;
    use mlc_app_input_shell::{ShellEvent, MouseBtn, NormalizedModifiers, LogicalKey, PhysicalKey};

    match event {
        PlatformEvent::PointerDown { x, y, button: MouseButton::Left } => {
            Some(ShellEvent::MouseInput { button: MouseBtn::Left, pressed: true, x, y })
        }
        PlatformEvent::PointerUp { x, y, button: MouseButton::Left } => {
            Some(ShellEvent::MouseInput { button: MouseBtn::Left, pressed: false, x, y })
        }
        PlatformEvent::PointerMoved { x, y } => {
            Some(ShellEvent::CursorMoved { x, y })
        }
        PlatformEvent::PointerLeft => {
            Some(ShellEvent::CursorLeft)
        }
        PlatformEvent::Scroll { dx, dy } => {
            // `PlatformEvent::Scroll` carries CSS pixels on web (uzor's own
            // wheel listener already normalizes `deltaMode` — see its doc
            // comment). Convert to this crate's "~20 units per notch"
            // contract the same way native's `PixelDelta` branch does
            // (recon: item 1, `docs/mlc/research/owner-review-2026-09-23/
            // input-hotkeys-and-modal-wheel.md`) — previously passed
            // through raw pixel-mode deltas (~100-120/notch), ~5-6x more
            // sensitive than native for the same physical wheel click.
            use mlc_app_input_shell::pixels_to_notch_units;
            // uzor's listener normalizes `deltaMode` away; the side listener
            // (`install_wheel_meta_listener`) kept it, plus `ctrlKey`, which
            // a browser sets on a trackpad pinch.
            let meta = WHEEL_META.with(|m| m.get());
            Some(ShellEvent::Scroll {
                dx: pixels_to_notch_units(dx),
                dy: pixels_to_notch_units(dy),
                continuous: meta.pixel_mode,
                pinch: meta.pixel_mode && meta.ctrl_key,
            })
        }
        PlatformEvent::WindowResized { width, height } => {
            Some(ShellEvent::Resized { w: width, h: height })
        }
        PlatformEvent::PointerDown { x: _, y: _, button: MouseButton::Right } => {
            Some(ShellEvent::MouseInput { button: MouseBtn::Right, pressed: true,
                x: state.last_mouse_pos.0, y: state.last_mouse_pos.1 })
        }
        PlatformEvent::PointerUp { x: _, y: _, button: MouseButton::Right } => {
            Some(ShellEvent::MouseInput { button: MouseBtn::Right, pressed: false,
                x: state.last_mouse_pos.0, y: state.last_mouse_pos.1 })
        }

        // Keyboard.  Mirrors mlc-app-shell-vello/src/window/event_handler.rs:101-150 —
        // KeyDown only (no KeyUp), explicit Logical/Physical mapping so modals
        // and text fields see Escape / Enter / Backspace / character input.
        PlatformEvent::ModifiersChanged { modifiers } => {
            Some(ShellEvent::ModifiersChanged(NormalizedModifiers {
                ctrl:  modifiers.ctrl,
                shift: modifiers.shift,
                alt:   modifiers.alt,
            }))
        }
        PlatformEvent::KeyDown { key, .. } => {
            let logical = match key {
                KeyCode::Escape    => LogicalKey::Escape,
                KeyCode::Backspace => LogicalKey::Backspace,
                KeyCode::Enter     => LogicalKey::Enter,
                // Space is NOT mapped: uzor-window-web already emits
                // `TextInput { " " }` for it (single printable scalar), which
                // lands below as ImeCommit → on_char_input(' '). Mapping it to
                // LogicalKey::Space as well made the dispatcher insert a second
                // space — every space typed into a web text field doubled
                // (forum thread 3, 2026-09-05). Native has no IME commit for
                // Space, which is why the dispatcher inserts on the key there.
                KeyCode::Space     => LogicalKey::Other,
                KeyCode::Tab       => LogicalKey::Tab,
                KeyCode::Delete    => LogicalKey::Delete,
                KeyCode::ArrowLeft  => LogicalKey::ArrowLeft,
                KeyCode::ArrowRight => LogicalKey::ArrowRight,
                KeyCode::ArrowUp    => LogicalKey::ArrowUp,
                KeyCode::ArrowDown  => LogicalKey::ArrowDown,
                KeyCode::Home       => LogicalKey::Home,
                KeyCode::End        => LogicalKey::End,
                KeyCode::PageUp     => LogicalKey::PageUp,
                KeyCode::PageDown   => LogicalKey::PageDown,
                _                   => LogicalKey::Other,
            };
            let physical = match key {
                KeyCode::A => PhysicalKey::KeyA,
                KeyCode::B => PhysicalKey::KeyB,
                KeyCode::C => PhysicalKey::KeyC,
                KeyCode::S => PhysicalKey::KeyS,
                KeyCode::V => PhysicalKey::KeyV,
                KeyCode::X => PhysicalKey::KeyX,
                KeyCode::Y => PhysicalKey::KeyY,
                KeyCode::Z => PhysicalKey::KeyZ,
                _          => PhysicalKey::Other,
            };
            Some(ShellEvent::KeyPressed { logical, physical })
        }
        PlatformEvent::TextInput { text } => {
            // Treat as IME commit so text-fields ingest typed characters.
            Some(ShellEvent::ImeCommit(text))
        }
        PlatformEvent::ClipboardPaste { text } => {
            // Ctrl+V routed via the `paste` DOM listener in uzor-window-web.
            // ImeCommit feeds the whole string into the focused TextFieldStore
            // field at once — matches winit Ime::Commit on native.
            Some(ShellEvent::ImeCommit(text))
        }
        PlatformEvent::ClipboardCut => {
            // Ctrl+X: the `cut` DOM listener has already written the selection
            // to the OS clipboard.  Now we synthesize a Backspace into the
            // focused field; TextFieldStore's Backspace handler deletes the
            // current selection if one is active (store.rs:454).
            Some(ShellEvent::KeyPressed {
                logical:  LogicalKey::Backspace,
                physical: PhysicalKey::Other,
            })
        }

        _ => None,
    }
}

#[cfg(target_arch = "wasm32")]
fn dispatch_event(
    st: &mut WebAppState,
    event: uzor::input::core::event_processor::PlatformEvent,
    canvas_id: &str,
) {
    if let Some(shell_ev) = map_platform_event_to_shell(event, &st.input) {
        let platform = WebPlatform { canvas_id };
        mlc_app_input_shell::process_event(
            &mut st.input,
            &mut st.chrome,
            &mut st.dirty,
            &mut st.chart,
            &platform,
            shell_ev,
            &mut st.toolbar_tooltip,
            &mut st.screenshot_pending,
            &mut st.out,
        );
        // Reset one-shot flags.
        st.out = mlc_app_input_shell::DispatchOut::default();
    }
}

// ─── Render frame ──────────────────────────────────────────────────────────────

#[cfg(target_arch = "wasm32")]
fn render_frame(state: Rc<RefCell<WebAppState>>, timer: &mut perf::FrameTimer) -> Result<(), JsValue> {
    use wasm_bindgen::JsCast;

    let win = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let doc = win.document().ok_or_else(|| JsValue::from_str("no document"))?;
    let canvas = doc
        .get_element_by_id("chart")
        .ok_or_else(|| JsValue::from_str("canvas#chart not found"))?
        .dyn_into::<web_sys::HtmlCanvasElement>()?;

    let dpr = win.device_pixel_ratio();

    let css_w = canvas.client_width() as u32;
    let css_h = canvas.client_height() as u32;
    let phys_w = (css_w as f64 * dpr) as u32;
    let phys_h = (css_h as f64 * dpr) as u32;
    if canvas.width() != phys_w { canvas.set_width(phys_w); }
    if canvas.height() != phys_h { canvas.set_height(phys_h); }

    let raw_ctx = canvas
        .get_context("2d")?
        .ok_or_else(|| JsValue::from_str("could not get 2d context"))?
        .dyn_into::<web_sys::CanvasRenderingContext2d>()?;

    raw_ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0)?;

    // ── Settle-debounced resize (audit D2) ─────────────────────────────────
    // `canvas.client_width()/client_height()` is measured every RAF frame
    // above (cheap DOM read), but a raw per-frame value can land mid-reflow —
    // 47px slivers observed — if fed straight into `chart.resize`. Native only
    // resizes on discrete OS `WindowResized` events; wasm's DOM `resize`
    // listener alone is not enough because layout can also change without a
    // `resize` event firing (sidebar toggle, flex/CSS changes). Apply only
    // once two consecutive frames agree on the same (css_w, css_h) AND that
    // value differs from what's already applied — one-frame latency (~16ms)
    // is the cost, and the DOM-reflow sliver class stops reaching viewport
    // geometry entirely. First frame ever (no previous measurement) applies
    // immediately so the chart isn't left at 0×0 for a frame.
    {
        let mut st = state.borrow_mut();
        let measured = (css_w, css_h);
        let is_first_frame = st.last_measured.is_none() && st.last_applied.is_none();
        let settled = st.last_measured == Some(measured);
        let already_applied = st.last_applied == Some(measured);
        if (is_first_frame || settled) && !already_applied {
            let chart_h = measured.1.saturating_sub(CHROME_HEIGHT as u32);
            st.chart.resize(measured.0, chart_h);
            st.last_applied = Some(measured);
        }
        st.last_measured = Some(measured);
    }

    // Rendering uses the RAW per-frame css size (not the debounced-applied
    // size) purely for canvas2d transform/fill extents
    // (`Canvas2dChartRenderContext::canvas_width/height`) — chart layout
    // itself reads `chart.width`/`chart.height` (set by the applied resize
    // above), not from `ctx`, via `prepare_frame`. `set_coordinate_space`
    // overwrites `chart_width`/`chart_height` on `ctx` per sub-pane before any
    // primitive draws, so the two dimensions never fight over chart geometry —
    // the only consumers of the raw ctx dimensions are `canvas_width()`/
    // `canvas_height()`, used as a cosmetic fallback bound in a couple of
    // drawing primitives (cycle_lines/time_cycles), not layout-critical.
    let mut ctx = Canvas2dChartRenderContext::new(raw_ctx, dpr, css_w, css_h);

    // Wall-clock epoch ms — NOT `win.performance().now()`, which is
    // monotonic since the PAGE'S OWN navigation start (routinely a small
    // number of ms), not since the Unix epoch. This `now_ms` reaches
    // `relative_time()` (`cloud_overlay.rs`, shared by the Forum/DM
    // overlays) as `current_time_ms`, which compares it against server
    // RFC3339 timestamps — fed the navigation-relative clock, every delta
    // went deeply negative and clamped to 0, so every post/board read
    // "just now" regardless of age. `web_time::SystemTime` is wall-clock on
    // wasm too (backed by `Date.now()`) — the same primitive `tick()`'s own
    // `now_ms` above and `modal_settings.rs`'s own `now_ms()` helper (the
    // one that stamps `boards_fetched_at` et al.) already use; the native
    // shell's `frame_time` (`mlc-app-shell-vello`'s `screenshot::now_ms()`)
    // is the same primitive too, so this fix brings wasm in line with what
    // native, and this crate's own `tick()` call above, always did.
    let now_ms = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    // ── Perf sample (fps + frame_time) — same EMA as mlc-app-shell-vello ──────
    // Only fields the browser can honestly give us: fps + frame_time from
    // `performance.now()` deltas, RAM via performance.memory (Chromium-only,
    // best-effort). Everything sysinfo-only (per-core CPU, RAM total, GPU
    // name/driver) stays 0 / empty under wasm — the Monitoring panel already
    // no-ops those tiles when the source is absent.
    let now_hires = win.performance().map(|p| p.now()).unwrap_or(0.0);
    {
        let mut st = state.borrow_mut();
        if let Some(prev) = st.last_render_ms {
            let dt_ms = (now_hires - prev).max(0.001);
            let instant_fps = 1000.0 / dt_ms;
            st.fps_ema = st.fps_ema * 0.9 + instant_fps * 0.1;
            st.last_frame_time_ms = dt_ms;
        }
        st.last_render_ms = Some(now_hires);

        // Write perf tiles only when the Monitoring panel is open.
        use mlc_app_sidebar_content::state::RightSidebarPanel;
        let monitoring_open = st.chart.sidebar_state.is_right_open()
            && st.chart.sidebar_state.right_panel == RightSidebarPanel::Monitoring;
        if monitoring_open {
            let fps = st.fps_ema;
            let frame_time_ms = st.last_frame_time_ms;
            // performance.memory is Chromium-only, non-standard, quantized to
            // 100KB — best-effort, browsers may return None.
            let ram_mb = js_sys::Reflect::get(&win.performance().unwrap(), &"memory".into())
                .ok()
                .and_then(|mem| js_sys::Reflect::get(&mem, &"usedJSHeapSize".into()).ok())
                .and_then(|v| v.as_f64())
                .map(|b| b / (1024.0 * 1024.0))
                .unwrap_or(0.0);

            // Cross-cutting counts (same source as mlc-app-shell-vello).
            let ws_connections = st.bridge.ws_task_count_total();
            let active_connectors = st.chart.core.agent_metrics_snapshot().len();
            let lag_events = st.chart.lag_event_count;
            let total_bars: usize = st.chart.panel_app.panel_grid.containers()
                .values()
                .map(|w| st.chart.core.bubbles().bars(w.current_tag_id).len())
                .sum();
            // Chart-app internal profiling — same fields shell-vello reads.
            let tick_us = st.chart.last_tick_us;
            let event_process_us = st.chart.last_event_process_us;
            let auto_scale_us = st.chart.last_auto_scale_us;
            let indicator_recalc_us = st.chart.last_indicator_recalc_us;
            let indicator_recalc_count = st.chart.core.indicators().count() as u32;
            let (indicator_incremental_count, indicator_full_count) =
                st.chart.core.indicators().recalc_stats();
            let orderbook_panel_us = st.chart.last_orderbook_panel_us;
            let dom_panel_us = st.chart.last_dom_panel_us;
            let l2_panel_us = st.chart.last_l2_panel_us;
            let heatmap_panel_us = st.chart.last_heatmap_panel_us;
            let trade_panel_us = st.chart.last_trade_panel_us;
            let bar_apply_us = st.chart.last_bar_apply_us;
            let ob_event_count = st.chart.last_ob_event_count;
            let trade_event_count = st.chart.last_trade_event_count;
            let composite_us = st.chart.last_composite_us;

            let perf = &mut st.chart.sidebar_state.performance_data;
            perf.fps = fps;
            perf.frame_time_ms = frame_time_ms;
            perf.ram_mb = ram_mb;
            perf.window_count = 1; // wasm shell is single-window by design
            perf.total_bars = total_bars;
            perf.ws_connections = ws_connections;
            perf.active_connectors = active_connectors;
            perf.lag_events = lag_events;
            perf.tick_us = tick_us;
            perf.event_process_us = event_process_us;
            perf.auto_scale_us = auto_scale_us;
            perf.indicator_recalc_us = indicator_recalc_us;
            perf.indicator_recalc_count = indicator_recalc_count;
            perf.indicator_incremental_count = indicator_incremental_count;
            perf.indicator_full_count = indicator_full_count;
            perf.orderbook_panel_us = orderbook_panel_us;
            perf.dom_panel_us = dom_panel_us;
            perf.l2_panel_us = l2_panel_us;
            perf.heatmap_panel_us = heatmap_panel_us;
            perf.trade_panel_us = trade_panel_us;
            perf.bar_apply_us = bar_apply_us;
            perf.ob_event_count = ob_event_count;
            perf.trade_event_count = trade_event_count;
            perf.composite_us = composite_us;
            perf.render_backend = mlc_app_sidebar_content::state::RenderBackend::Canvas2d;
            // Sysinfo-only fields (per_core_cpu, gpu_name/driver, ram_total_mb,
            // system CPU, process CPU) stay at their defaults — browsers do
            // not expose those. msaa_samples, fps_limit, scene_build_us,
            // gpu_render_us also stay at defaults (no wgpu/native-render
            // pipeline in canvas2d).
        }
    }
    timer.enter(perf::Phase::RenderChart);

    // ── Tab sync (mirror of scene_builder.rs:63-94 for the web shell) ─────────
    {
        let mut st = state.borrow_mut();
        let mut tabs: Vec<mlc_app_input_shell::Tab> = {
            let open_tabs = &st.chart.panel_app.open_tabs;
            let active_id = st.chart.panel_app.active_preset_id.clone();
            let presets_guard = st.chart.core.presets();
            open_tabs
                .iter()
                .filter_map(|tab_id| {
                    presets_guard.get(tab_id).map(|p| mlc_app_input_shell::Tab {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        active: p.id == active_id,
                    })
                })
                .collect()
        };
        for tab in &mut tabs {
            let base = tab.name.clone();
            tab.name = st.chart.tab_display_name(&tab.id, &base);
        }
        if tabs.is_empty() {
            tabs.push(mlc_app_input_shell::Tab {
                id: "__fallback__".to_string(),
                name: "Untitled".to_string(),
                active: true,
            });
        } else if !tabs.iter().any(|t| t.active) {
            if let Some(first) = tabs.first_mut() {
                first.active = true;
            }
        }
        st.chrome.tabs = tabs;

        // The account button. The shell has held the token since boot and
        // never told the strip, so the button invited a signed-in visitor to
        // sign in, forever (owner, 2026-09-03). Read every frame from the
        // session that owns the token, so it cannot drift from the truth —
        // the native shell does the same from `auth_rx`.
        #[cfg(feature = "cloud")]
        {
            // A `?share=` viewer keeps its session too, so a signed-in
            // owner opening his own share link still sees his account here.
            let label = st.cloud.as_ref().and_then(|c| c.account_label());
            if st.chrome.account_label != label {
                st.chrome.account_label = label;
            }
            st.chrome.account_provider = st.cloud.as_ref().and_then(|c| c.account_provider());
            // Header account-button display mode (owner ruling 2026-09-10) —
            // same per-frame mirror as `account_label`/`account_provider`
            // above, from the profile-backed settings mirror the Account
            // tab itself reads/writes.
            let display = st.chart.panel_app.user_settings_state.header_account_display;
            st.chrome.header_account_display = display;
        }

        // Sync chrome colours from the chart theme — wasm parity with the
        // native shell (scene_builder.rs:42-51). Without this the preset
        // tab strip keeps its hardcoded defaults and ignores theme/skin
        // switches (owner defect 2026-07-31).
        {
            let theme = st.chart.panel_app.theme_manager.current();
            let c = (
                theme.chart.background.clone(),
                theme.colors.text_primary.clone(),
                theme.colors.accent.clone(),
                theme.colors.button_bg_hover.clone(),
                theme.colors.danger.clone(),
                theme.colors.toolbar_divider.clone(),
                theme.colors.button_bg.clone(),
                theme.colors.accent_hover.clone(),
            );
            let colors = &mut st.chrome.colors;
            colors.background = c.0;
            colors.icon_normal = c.1;
            colors.icon_hover = c.2.clone();
            colors.button_hover = c.3;
            colors.close_hover = c.4;
            colors.separator = c.5;
            colors.tab_accent = c.2.clone();
            colors.cta_bg = c.2;
            colors.cta_bg_hover = c.7;
            colors.tooltip_bg = c.6;
            colors.tooltip_text = colors.icon_normal.clone();
        }
    }

    // ── Measure tab widths ────────────────────────────────────────────────────
    {
        let mut st = state.borrow_mut();
        // Through the RefMut deref the borrow checker can't see chrome/chart
        // as disjoint fields — reborrow as a plain &mut first.
        let st = &mut *st;
        mlc_app_input_shell::update_tab_widths(&mut ctx, &mut st.chrome, css_w as f64, &st.chart.input_coordinator);
    }

    // ── Chart render ──────────────────────────────────────────────────────────
    // Translate by CHROME_HEIGHT so chart's local (0,0) is just below the chrome
    // strip — mirrors native scene_builder.rs:131-138 (chart_ctx y_offset =
    // CHROME_HEIGHT). Dispatch already subtracts CHROME_HEIGHT from mouse Y
    // (via `input.chrome_height`) so click coords stay consistent.
    //
    // render_modal_layer is rendered immediately after — it paints toolbar
    // dropdowns, the preset-name dialog, indicator/symbol search modals, the
    // settings modal, etc. Without it ALL modals are state-only: the flags
    // flip but zero pixels paint. Native composites these via
    // scene_builder.rs:280-284 with the same CHROME_HEIGHT offset.
    {
        use uzor::render::Painter;
        ctx.save();
        ctx.translate(0.0, CHROME_HEIGHT);
        {
            let mut st = state.borrow_mut();
            // skip_toolbar_draw: chart + sidebar first. Immediate-mode
            // canvas2d would otherwise paint the right sidebar ON TOP of
            // left/top-toolbar flyouts (native composites toolbar_scene
            // after sidebar_scene). Hits still come from last_toolbar_result
            // inside render(); paint of toolbars/dropdowns is the pass below.
            st.chart.render(&mut ctx, now_ms, true);
            timer.enter(perf::Phase::RenderOverlay);
            st.chart.render_overlay(&mut ctx);

            // Per-leaf loading spinner overlay — same rects and the shared
            // spinning-hat renderer as native's `render_loading_spinners`
            // (mlc-app-shell-vello/src/render/scene_builder.rs:805-818),
            // drawn right after the overlay layer so it sits above the
            // crosshair too, same ordering native uses. `elapsed_ms` reuses
            // this frame's wall-clock `now_ms` — `draw_loading_hat` is a
            // pure `elapsed_ms % 2400` loop, so any monotonic ms clock
            // works, and the RAF loop (`request_animation_frame`, always
            // rescheduled below) already redraws every frame while any
            // leaf is loading, matching native's continuous-redraw rule
            // with no extra gating needed. No `spinner_start`/
            // `awaiting_first_live_frame` suppression here: those gate
            // native's whole-window startup spinner for its off-thread
            // skeleton-to-live `ChartApp` promote, which the single-window
            // wasm shell has no equivalent of — the HTML boot splash IS
            // the web startup spinner (see `index.html`). Still suppressed
            // while the welcome wizard / profile manager screen is up,
            // mirroring native's `_skel_active_for_spin` "one indicator on
            // screen at a time" rule.
            if !st.chart.last_loading_spinners.is_empty()
                && !st.chart.panel_app.user_settings_state.show_profile_manager
                && !st.chart.panel_app.user_settings_state.show_welcome_wizard
            {
                for (_leaf, (cx, cy, radius)) in &st.chart.last_loading_spinners {
                    let size = radius * 2.0;
                    mlc_app_layout::ui::widgets::draw_loading_hat(
                        &mut ctx,
                        mlc_core::state::toolbar_geometry::WidgetRect::new(
                            cx - size / 2.0,
                            cy - size / 2.0,
                            size,
                            size,
                        ),
                        now_ms,
                    );
                }
            }

            st.chart.render_toolbar_only(&mut ctx);
            st.chart.render_modal_layer(&mut ctx, now_ms);
            // Panel overlay popups (sync color grid targeting a panel, e.g. the
            // Trading tab's color picker) — composited after the modal layer so
            // they are never covered by it, mirrors scene_builder.rs:284-300.
            // Without this call the popup opens in state (sync_color_grid.is_open())
            // but paints zero pixels on wasm — same class of bug as the missing
            // render_overlay/log-bridge/cold-apply-drain wasm-parity gaps.
            if st.chart.has_panel_overlay_popups() {
                st.chart.render_panel_overlay_popups(&mut ctx);
            }
        }
        ctx.restore();
    }
    timer.enter(perf::Phase::RenderPresent);

    // ── Tooltip tick — mirrors mlc-app-shell-vello/src/main.rs:4339-4351 ──────
    // Dwell tooltips only flip `visible` inside `TooltipState::update()`/
    // `request_tooltip()`, both of which are otherwise driven exclusively from
    // `CursorMoved` in `dispatch.rs` (chrome/logic.rs:156-165,
    // dispatch.rs:311-361). A stationary cursor stops firing `CursorMoved`, so
    // without a per-frame re-arm the show-delay condition
    // (`should_show`, mlc-app-input-shell/src/tooltip.rs:115-117) never gets
    // re-evaluated and a tooltip that was mid-dwell when the pointer stopped
    // moving can never become visible. Native re-arms this every frame from
    // its `about_to_wait` callback; the wasm RAF loop (`render_frame`, called
    // every frame unconditionally, see `run_render_loop` above) never did.
    {
        let mut st = state.borrow_mut();
        let time_ms = st.input.chrome_tooltip_start.elapsed().as_secs_f64() * 1000.0;
        let (mx, my) = st.input.last_mouse_pos;
        mlc_app_input_shell::chrome::update_tooltip(&mut st.chrome, mx, my, time_ms);
        let hovered = st.toolbar_tooltip.hovered_widget().cloned();
        let dropdown_open = st.chart.panel_app.toolbar_state.has_open_dropdown();
        st.toolbar_tooltip.update(hovered, time_ms, dropdown_open);
    }

    // ── Chrome render ─────────────────────────────────────────────────────────
    {
        let st = state.borrow();
        mlc_app_input_shell::render(&mut ctx, &st.chrome, css_w as f64, false, &st.chart.input_coordinator);
        // Dim the chrome strip to match an open `dim_backdrop` modal — its own
        // backdrop fill stops at the top of the chart content (ChartApp never
        // sees the chrome strip; the shell subtracts CHROME_HEIGHT from the
        // window size before it gets there). Web has no system window-control
        // cluster to spare (owner's ruling 2026-08-31: native leaves
        // minimise/maximise/close undimmed, web has none of those), so this
        // dims the strip edge to edge — mirrors the native shell's own call in
        // `mlc-app-shell-vello/src/render/scene_builder.rs`.
        if let Some(backdrop) = st.chart.panel_app.dim_backdrop_color() {
            mlc_app_input_shell::chrome::render_backdrop_dim(&mut ctx, css_w as f64, st.chrome.flavor, &backdrop);
        }
        mlc_app_input_shell::render_tab_list(&mut ctx, &st.chrome, css_w as f64);
    }
    // System-event toasts — restyled to the modal frame (owner ask
    // 2026-09-09, toast restyle-and-anchor follow-up to §8). Painted after
    // the chrome strip/tab list, before tooltips, same screenshot gate as
    // the tooltip layer below: a toast must never bleed into a captured
    // chart PNG. `ChartApp::render_toasts` needs `&mut` (it drains the bus
    // and registers the ✕/drag hit zones), so this is its own `borrow_mut`
    // scope rather than sharing the chrome block's read-only `borrow()`.
    {
        use uzor::render::Painter;
        let mut st = state.borrow_mut();
        if !st.chart.is_capturing_screenshot() {
            // Hit zones are chart-local (dispatch subtracts the chrome
            // strip). Paint in that same space, or the ✕ sits a chrome-height
            // above the widget that should receive the click.
            ctx.save();
            ctx.translate(0.0, CHROME_HEIGHT);
            st.chart.render_toasts(&mut ctx, now_ms);
            ctx.restore();
        }
    }
    {
        let st = state.borrow();
        // Tooltips are the last layer and float over the chart rect — a
        // toolbar-button tooltip ("Screenshot", of all things) was captured
        // into the PNG on 2026-09-05. Both tooltip painters skip the frame a
        // screenshot is taken from; the capture runs right after this
        // function returns, so `is_capturing_screenshot()` is the same
        // predicate every ChartApp overlay painter already gates on.
        if !st.chart.is_capturing_screenshot() {
            mlc_app_input_shell::render_tooltip(&mut ctx, &st.chrome, css_w as f64, css_h as f64);
            // Toolbar/sidebar-item tooltips (left/top/right/bottom toolbar
            // strips, agent + free-slot sidebar rows) live in the separate
            // `toolbar_tooltip` TooltipState (dispatch.rs:316-360) — native
            // paints it via its own `render_tooltip_themed` call on every
            // render path (mlc-app-shell-vello/src/render/scene_builder.rs:318
            // etc.); the web shell tracked the state but never painted it.
            mlc_app_input_shell::render_tooltip_themed(
                &mut ctx,
                &st.toolbar_tooltip,
                &st.chrome.colors.tooltip_bg,
                &st.chrome.colors.tooltip_text,
                css_w as f64,
                css_h as f64,
            );
        }
    }

    Ok(())
}

/// Write `text` to the OS clipboard through the async Clipboard API.
///
/// Both copy paths on this shell were dead before this: the platform hook
/// below was a stub, so Ctrl+C in any text field copied nothing, and
/// `ChartApp::clipboard_text` — the explicit copy request behind the recovery
/// key's "Copy key" button — had no drain at all (native drains it in
/// `main.rs`). That second one matters most: it is the single moment the app
/// hands the user a secret it will never show again and asks them to keep it,
/// and the button did nothing at all.
///
/// Fire-and-forget: the promise is not awaited, only its rejection is logged.
/// A browser that refuses the write (no permission, no user gesture, an
/// insecure origin) must say so in the console rather than fail silently, but
/// nothing in the app waits on the answer.
#[cfg(target_arch = "wasm32")]
fn clipboard_write_text(text: &str) {
    let Some(win) = web_sys::window() else {
        return;
    };
    let promise = win.navigator().clipboard().write_text(text);
    // Driven to completion in a detached microtask, the same way the
    // screenshot copy below does it.
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = wasm_bindgen_futures::JsFuture::from(promise).await {
            web_sys::console::error_1(&format!("[clipboard] writeText failed: {:?}", e).into());
        }
    });
}

// ─── Screenshot: chart-region crop → canvas.toBlob → destination ────────────

/// Produces a PNG `Blob` of the chart region and hands it to `consumer`.
///
/// `rect_css` is the chart-local content rect (`ChartApp::screenshot_rect()`)
/// in css px; the chart is painted translated down by `CHROME_HEIGHT` and the
/// canvas backing store is physical px (`css * dpr`), so the source rect is
/// `(x*dpr, (y+CHROME_HEIGHT)*dpr, w*dpr, h*dpr)` clamped to the canvas.
/// Cropping goes through a temp canvas + `drawImage` (native does a GPU
/// readback crop in `mlc-app-shell-vello/src/screenshot.rs` — this is the
/// canvas2d parity of it).  `rect_css = None` captures the whole canvas.
///
/// The toBlob `Closure` is stored in an `Rc<RefCell<Option<…>>>` so the JS GC
/// cannot collect it before the callback fires, then it self-destructs.
///
/// `max_edge` caps the longer side. The share-card route refuses a PNG above
/// 2048 px or 2 MiB, so a card capture passes `SHARE_CARD_MAX_EDGE` (a
/// `cloud` build's constant). A clipboard, download, or screenshot-share
/// body passes `None`.
///
/// Returns whether `toBlob` was started. A `false` means `consumer` will not
/// run (crop failed, or the browser refused the encode).
#[cfg(target_arch = "wasm32")]
fn screenshot_region_blob(
    canvas_id: &str,
    rect_css: Option<(u32, u32, u32, u32)>,
    max_edge: Option<u32>,
    consumer: impl FnOnce(web_sys::Blob) + 'static,
) -> bool {
    use wasm_bindgen::JsCast;

    let result: Result<web_sys::HtmlCanvasElement, JsValue> = (|| {
        let canvas = get_canvas(canvas_id)
            .ok_or_else(|| JsValue::from_str("canvas not found"))?;
        let Some((rx, ry, rw, rh)) = rect_css else {
            return Ok(canvas);
        };
        if rw == 0 || rh == 0 {
            return Err(JsValue::from_str("empty crop rect"));
        }
        let win = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
        let dpr = win.device_pixel_ratio();
        let cw = canvas.width();
        let ch = canvas.height();
        // Chart-local css px → physical source rect (chart is painted
        // translated by CHROME_HEIGHT, see render_frame).
        let sx = ((rx as f64) * dpr) as u32;
        let sy = ((ry as f64 + CHROME_HEIGHT) * dpr) as u32;
        let sw = ((rw as f64) * dpr) as u32;
        let sh = ((rh as f64) * dpr) as u32;
        // Clamp to the canvas (mirrors the native crop clamp discipline).
        if sx >= cw || sy >= ch {
            return Err(JsValue::from_str("crop rect outside canvas"));
        }
        let sw = sw.min(cw - sx);
        let sh = sh.min(ch - sy);

        let doc = win.document().ok_or_else(|| JsValue::from_str("no document"))?;
        let tmp = doc
            .create_element("canvas")?
            .dyn_into::<web_sys::HtmlCanvasElement>()?;
        let long = sw.max(sh).max(1);
        let (dw, dh) = match max_edge {
            Some(max_edge) if long > max_edge => {
                let scale = max_edge as f64 / long as f64;
                (
                    ((sw as f64 * scale).round() as u32).max(1),
                    ((sh as f64 * scale).round() as u32).max(1),
                )
            }
            _ => (sw, sh),
        };
        tmp.set_width(dw);
        tmp.set_height(dh);
        let tctx = tmp
            .get_context("2d")?
            .ok_or_else(|| JsValue::from_str("no 2d context"))?
            .dyn_into::<web_sys::CanvasRenderingContext2d>()?;
        tctx.draw_image_with_html_canvas_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(
            &canvas,
            sx as f64,
            sy as f64,
            sw as f64,
            sh as f64,
            0.0,
            0.0,
            dw as f64,
            dh as f64,
        )?;
        Ok(tmp)
    })();

    let source = match result {
        Ok(c) => c,
        Err(e) => {
            web_sys::console::error_1(&format!("[screenshot] crop failed: {:?}", e).into());
            return false;
        }
    };

    // Keep the closure alive until the browser calls it once, then self-drop.
    let closure_slot: Rc<RefCell<Option<Closure<dyn FnMut(web_sys::Blob)>>>> =
        Rc::new(RefCell::new(None));
    let closure_slot_inner = closure_slot.clone();

    let cb = Closure::once(move |blob: web_sys::Blob| {
        let _ = closure_slot_inner.borrow_mut().take();
        consumer(blob);
    });

    *closure_slot.borrow_mut() = Some(cb);

    let cb_ref = closure_slot
        .borrow()
        .as_ref()
        .map(|c| c.as_ref().unchecked_ref::<js_sys::Function>().clone());

    if let Some(cb_fn) = cb_ref {
        if let Err(e) = source.to_blob_with_type(&cb_fn, "image/png") {
            web_sys::console::error_1(
                &format!("[screenshot] to_blob_with_type failed: {:?}", e).into(),
            );
            let _ = closure_slot.borrow_mut().take();
            return false;
        }
        return true;
    }
    false
}

/// Longer side of the PNG posted to `POST /api/share/{token}/preview`.
/// The route rejects either side above 2048 and a body above 2 MiB; 1600
/// stays under both for a chart crop. Both callers are `cloud` code, so the
/// constant is too: a build without the server carries none of it.
#[cfg(all(target_arch = "wasm32", feature = "cloud"))]
const SHARE_CARD_MAX_EDGE: u32 = 1600;

/// Copies the current chart region (open space + scales, no chrome/toolbars/
/// sidebar — parity with the native crop) as a PNG to the OS clipboard.
///
/// Flow: `screenshot_region_blob` → `ClipboardItem({"image/png": blob})` →
/// `navigator.clipboard.write([item])`.
#[cfg(target_arch = "wasm32")]
fn trigger_screenshot_to_clipboard(canvas_id: &str, rect_css: Option<(u32, u32, u32, u32)>) {
    screenshot_region_blob(canvas_id, rect_css, None, |blob| {
        let result: Result<(), JsValue> = (|| {
            // Build ClipboardItem: { "image/png": blob }
            let record = js_sys::Object::new();
            js_sys::Reflect::set(&record, &"image/png".into(), &blob)?;
            let item =
                web_sys::ClipboardItem::new_with_record_from_str_to_blob_promise(&record)?;
            let items = js_sys::Array::of1(&item);

            let win = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
            let clipboard = win.navigator().clipboard();
            let promise = clipboard.write(items.as_ref());

            // Drive the promise to completion in a detached microtask.
            wasm_bindgen_futures::spawn_local(async move {
                if let Err(e) = wasm_bindgen_futures::JsFuture::from(promise).await {
                    web_sys::console::error_1(
                        &format!("[screenshot] clipboard.write failed: {:?}", e).into(),
                    );
                } else {
                    web_sys::console::log_1(&"[screenshot] copied to clipboard".into());
                }
            });

            Ok(())
        })();

        if let Err(e) = result {
            web_sys::console::error_1(
                &format!("[screenshot] clipboard setup failed: {:?}", e).into(),
            );
        }
    });
}

/// Downloads the current chart region as a PNG file through the browser —
/// the wasm arm of the `DownloadFile` screenshot destination (native parity:
/// `mlc-app-shell-vello/src/render/gpu_submit.rs`'s file-save branch).
///
/// Flow: `screenshot_region_blob` → object URL → temp `<a download>` click →
/// revoke. Filename mirrors the native `screenshot_YYYYMMDD_HHMMSS.png`
/// (`mlc-app-shell-vello/src/screenshot.rs::timestamp_for_filename`), using
/// `js_sys::Date` local time.
#[cfg(target_arch = "wasm32")]
fn trigger_screenshot_download(canvas_id: &str, rect_css: Option<(u32, u32, u32, u32)>) {
    use wasm_bindgen::JsCast;

    screenshot_region_blob(canvas_id, rect_css, None, |blob| {
        let result: Result<(), JsValue> = (|| {
            let url = web_sys::Url::create_object_url_with_blob(&blob)?;
            let win = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
            let doc = win.document().ok_or_else(|| JsValue::from_str("no document"))?;
            let now = js_sys::Date::new_0();
            let filename = format!(
                "screenshot_{}{:02}{:02}_{:02}{:02}{:02}.png",
                now.get_full_year(),
                now.get_month() + 1,
                now.get_date(),
                now.get_hours(),
                now.get_minutes(),
                now.get_seconds(),
            );
            let anchor = doc
                .create_element("a")?
                .dyn_into::<web_sys::HtmlAnchorElement>()?;
            anchor.set_href(&url);
            anchor.set_download(&filename);
            anchor.click();
            web_sys::Url::revoke_object_url(&url)?;
            web_sys::console::log_1(&format!("[screenshot] download triggered: {}", filename).into());
            Ok(())
        })();

        if let Err(e) = result {
            web_sys::console::error_1(
                &format!("[screenshot] download setup failed: {:?}", e).into(),
            );
        }
    });
}

/// Static checks on the boot page: the splash must never depend on market
/// data (B1 — a persisted shared tab on an unreachable venue pinned every boot).
#[cfg(test)]
mod boot_page_tests {
    const INDEX_HTML: &str = include_str!("../index.html");

    /// The body of the splash-dismiss script.
    fn dismiss_script() -> &'static str {
        let start = INDEX_HTML
            .find("function dismissSplashWhenPainted")
            .expect("dismiss function present");
        &INDEX_HTML[start..]
    }

    #[test]
    fn splash_dismisses_on_ui_paint_not_on_bars() {
        let script = dismiss_script();
        assert!(script.contains("__MLC_UI_PAINTED__"), "splash keys off the paint flag");
        assert!(!script.contains("MLC_DEBUG"), "splash must not read the data mirror");
        assert!(!script.contains(".bars"), "splash must not wait for bars");
    }

    #[test]
    fn splash_shows_the_spinning_hat_alone() {
        assert!(!INDEX_HTML.contains("loading chart engine"), "boot caption is gone");
        assert!(!INDEX_HTML.contains("boot-caption"));
        assert!(INDEX_HTML.contains("boot-hat.svg"), "the hat stays");
    }

    #[test]
    fn splash_has_a_bounded_wait() {
        let script = dismiss_script();
        assert!(script.contains("MAX_WAIT_MS"), "a frame loop that never paints cannot pin the splash");
    }

    #[test]
    fn wasm_shell_sets_the_paint_flag() {
        let lib = include_str!("lib.rs");
        assert!(lib.contains("\"__MLC_UI_PAINTED__\""));
        assert!(lib.contains("Ok(_) => mark_ui_painted()"));
    }
}
