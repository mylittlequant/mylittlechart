//! Shared state for the Agent API server.
//!
//! [`AgentState`] is wrapped in `Arc` and injected into every axum handler via
//! `extract::State`. The main thread updates snapshots on state-change events;
//! HTTP handlers read them via `RwLock`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use serde::{Deserialize, Serialize};

use mlc_backend::BackendCore;
use mlc_backend_data_bridge::DataBridge;
use mlc_vault::{SecretStore, Sealed};

use crate::auth::{AgentKeyRecord, AgentKeyRole, Tier};

// ===========================================================================
// AgentState — root shared state
// ===========================================================================

/// Shared state accessible by the Agent API server.
pub struct AgentState {
    /// Reference to the live-data bridge — provides access to the bar cache
    /// via [`DataBridge::get_cached_bars`] and [`DataBridge::cached_bar_keys`].
    pub bridge: Arc<DataBridge>,

    /// Snapshot of indicator data, updated by the main (render) thread.
    pub indicator_snapshot: RwLock<IndicatorSnapshot>,

    /// Snapshot of terminal structure (windows, tabs, charts, layout).
    pub terminal_snapshot: RwLock<TerminalSnapshot>,

    /// Indicator catalog — populated once at startup, rarely changes.
    pub indicator_catalog: RwLock<IndicatorCatalogSnapshot>,

    /// Drawing primitive catalog — populated once at startup.
    pub primitive_catalog: RwLock<PrimitiveCatalogSnapshot>,

    /// Watchlist snapshot — updated when watchlists change.
    pub watchlist_snapshot: RwLock<WatchlistSnapshot>,

    /// Connector status snapshot — updated periodically.
    pub connector_snapshot: RwLock<ConnectorSnapshot>,

    /// Admin-tier UI test-hook snapshot (Phase 7) — updated periodically,
    /// same cadence as the other four above.
    pub ui_state_snapshot: RwLock<UiStateSnapshot>,

    /// Command queue — HTTP handlers push, render thread drains.
    pub command_queue: Mutex<Vec<AgentCommand>>,

    /// Wall-clock time when the server was created (used to compute uptime).
    pub start_time: web_time::Instant,

    /// Milliseconds since `start_time` when an Agent API request was last served.
    ///
    /// Bumped by the access-tracking middleware on every HTTP request. The render
    /// thread reads this to skip building the (expensive) indicator/terminal/
    /// watchlist/connector snapshots when no agent has talked to us recently —
    /// those snapshots clone every indicator's full output series, which is a
    /// 20-30ms-per-second frame stall when nothing is even listening.
    /// `0` = never accessed.
    pub last_agent_access_ms: AtomicU64,

    /// Application version string (e.g. `"0.1.0"`).
    pub version: String,

    /// Optional handle to the per-process `BackendCore`. When present, the
    /// `/v1/apps` routes resolve through this — register, list, deregister,
    /// heartbeat AppSessions. When absent, those routes 503 (service has no
    /// backend to register against — Mode-1 hosts that opted out).
    ///
    /// `Mutex<Option<...>>` because `AgentState` is wrapped in `Arc` before
    /// any consumer attaches a backend, and we want a single shared state
    /// instance to hold the backend after `attach_core` is called once.
    pub core: Mutex<Option<Arc<BackendCore>>>,

    /// RAM-only, TTL-bounded holder for the decrypted `agent_keys.enc`
    /// sidecar — the source of truth `auth::auth_middleware` checks every
    /// Bearer token against. `24h` absolute TTL, no idle TTL (see
    /// `mlc_vault::store` — an agent key store must not die from inactivity
    /// between infrequent API calls, only from being unattended too long).
    ///
    /// `Arc<RwLock<Arc<SecretStore>>>` (rather than a bare `Arc<SecretStore>`)
    /// so a profile switch can RE-POINT this at a freshly built store bound
    /// to the newly active profile's own `agent_keys.enc`
    /// ([`Self::set_agent_key_store`]) — a bare `Arc<SecretStore>` field
    /// could only be re-unlocked in place, never re-pointed at a different
    /// profile's file (`mlc-app-shell-vello`'s `execute_profile_switch` used
    /// to carry a comment to that effect). The outer `Arc` is what lets
    /// `auth::auth_middleware` capture the SAME lock as its own axum
    /// middleware state (`Router::layer` needs a `Clone` state, and cloning
    /// this is a cheap pointer copy) while still reading whichever
    /// `SecretStore` is current on every request — a re-point is visible to
    /// the very next request with no restart. Every reader (including
    /// `auth_middleware`) goes through [`Self::agent_key_store`] (a brief
    /// read-lock, cloning the inner `Arc`) rather than this field directly.
    ///
    /// [`Self::new`] wires a placeholder store bound to empty paths, which
    /// is permanently sealed (nothing ever calls `unlock`/`unlock_with_key`
    /// on it) — every request answers `423` until the host builds a real
    /// one on the profile's sidecar paths and passes it to
    /// [`Self::with_agent_key_store`]. Kept this way (rather than making the
    /// field `Option`) so `auth_middleware`'s signature never has to handle
    /// "no store configured" as a state distinct from "sealed".
    agent_key_store: Arc<RwLock<Arc<SecretStore>>>,

    /// The most recently minted raw agent key, waiting for its one-time
    /// display in the UI's key-manager reveal box. Set by the render
    /// thread's `CreateKey` handling (`mlc-app-agent-api`), drained by
    /// [`Self::take_last_minted_key`].
    last_minted_key: Mutex<Option<String>>,

    /// Timestamps of failed `POST /api/v1/vault/unlock` passphrase attempts,
    /// newest last. That route sits OUTSIDE `auth_middleware` — the
    /// passphrase itself is the credential — so this sliding-window counter
    /// is the only thing standing between it and an unbounded local brute
    /// force. See [`Self::vault_unlock_rate_limited`].
    vault_unlock_failures: Mutex<Vec<web_time::Instant>>,
}

/// [`AgentState::vault_unlock_rate_limited`]'s window: at most
/// [`VAULT_UNLOCK_FAILURE_LIMIT`] failures within this many seconds before
/// `POST /api/v1/vault/unlock` answers `429` without even queuing an attempt.
const VAULT_UNLOCK_FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// See [`VAULT_UNLOCK_FAILURE_WINDOW`].
const VAULT_UNLOCK_FAILURE_LIMIT: usize = 5;

impl AgentState {
    /// Create a new [`AgentState`] wrapping the given bridge.
    ///
    /// Wires a permanently-sealed placeholder [`SecretStore`] as
    /// `agent_key_store` — every Agent API request answers `423` until the
    /// host instead calls [`Self::with_agent_key_store`] with a store bound
    /// to the profile's real `agent_keys.enc` sidecar. Kept as a 2-argument
    /// constructor so existing callers built against the pre-auth
    /// `AgentState` keep compiling unchanged.
    pub fn new(bridge: Arc<DataBridge>, version: impl Into<String>) -> Self {
        Self::with_agent_key_store(
            bridge,
            version,
            Arc::new(SecretStore::with_ttls(
                PathBuf::new(),
                PathBuf::new(),
                None,
                Duration::from_secs(24 * 60 * 60),
            )),
        )
    }

    /// Create a new [`AgentState`] with an already-built agent-key
    /// [`SecretStore`] — the host constructs this bound to
    /// `active_profile_data_dir().join("agent_keys.enc")` (and the
    /// matching `salt.hex`) via `SecretStore::with_ttls(.., None,
    /// Duration::from_secs(24 * 3600))`; this crate does not know the
    /// profile directory layout, so it takes the store rather than the
    /// paths.
    pub fn with_agent_key_store(
        bridge: Arc<DataBridge>,
        version: impl Into<String>,
        agent_key_store: Arc<SecretStore>,
    ) -> Self {
        Self {
            bridge,
            indicator_snapshot: RwLock::new(IndicatorSnapshot::default()),
            terminal_snapshot: RwLock::new(TerminalSnapshot::default()),
            indicator_catalog: RwLock::new(IndicatorCatalogSnapshot::default()),
            primitive_catalog: RwLock::new(PrimitiveCatalogSnapshot::default()),
            watchlist_snapshot: RwLock::new(WatchlistSnapshot::default()),
            connector_snapshot: RwLock::new(ConnectorSnapshot::default()),
            ui_state_snapshot: RwLock::new(UiStateSnapshot::default()),
            command_queue: Mutex::new(Vec::new()),
            start_time: web_time::Instant::now(),
            last_agent_access_ms: AtomicU64::new(0),
            version: version.into(),
            core: Mutex::new(None),
            agent_key_store: Arc::new(RwLock::new(agent_key_store)),
            last_minted_key: Mutex::new(None),
            vault_unlock_failures: Mutex::new(Vec::new()),
        }
    }

    /// Snapshot the currently active agent-key store — a cheap `Arc` clone
    /// under a brief read lock, never held across an `.await`. Every reader
    /// that used to hold [`Self::agent_key_store`]'s old plain
    /// `Arc<SecretStore>` field goes through here instead, so a profile
    /// switch's [`Self::set_agent_key_store`] call is visible to the very
    /// next read.
    pub fn agent_key_store(&self) -> Arc<SecretStore> {
        self.agent_key_store
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Re-point the agent-key store at a DIFFERENT [`SecretStore`] — called
    /// by the host's profile-switch path with a fresh store built against
    /// the newly active profile's `agent_keys.enc` sidecar. Takes effect for
    /// the very next [`Self::agent_key_store`] read (including the next
    /// `auth::auth_middleware` request) — no restart, no stale captured
    /// `Arc`.
    pub fn set_agent_key_store(&self, new_store: Arc<SecretStore>) {
        *self
            .agent_key_store
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = new_store;
    }

    /// The shared lock itself (not a snapshot) — `lib.rs::start_server`
    /// clones this ONE `Arc<RwLock<..>>` into `auth::auth_middleware`'s own
    /// captured state, so the middleware always reads whatever
    /// [`Self::set_agent_key_store`] most recently wrote rather than a
    /// snapshot frozen at router-build time. Every other caller wants
    /// [`Self::agent_key_store`] instead.
    pub fn agent_key_store_handle(&self) -> Arc<RwLock<Arc<SecretStore>>> {
        self.agent_key_store.clone()
    }

    /// Drain the most recently minted raw agent key, if one is pending
    /// display. Surfaces the raw key exactly once — the UI's one-time
    /// reveal box drains it on the next frame and never sees it again.
    pub fn take_last_minted_key(&self) -> Option<String> {
        self.last_minted_key.lock().ok().and_then(|mut g| g.take())
    }

    /// Stash a freshly minted raw agent key for
    /// [`Self::take_last_minted_key`] to drain once. Called by the render
    /// thread right after generating the key (`CreateKey` handling in
    /// `mlc-app-agent-api`).
    pub fn set_last_minted_key(&self, raw_key: String) {
        if let Ok(mut g) = self.last_minted_key.lock() {
            *g = Some(raw_key);
        }
    }

    /// List the minted agent keys' public records (never the raw key), or
    /// [`Sealed`] while `agent_key_store` is locked — the UI's key-manager
    /// panel shows "unlock to manage keys" on that.
    pub fn list_keys(&self) -> Result<Vec<AgentKeyRecord>, Sealed> {
        let bytes = self.agent_key_store().get()?;
        Ok(crate::auth::parse_key_records(&bytes))
    }

    /// Prune failures older than [`VAULT_UNLOCK_FAILURE_WINDOW`] and report
    /// whether [`VAULT_UNLOCK_FAILURE_LIMIT`] is already reached — checked by
    /// `routes::vault`'s unlock handler BEFORE it even queues an
    /// [`AgentCommand::UnlockVault`], so a rate-limited caller never reaches
    /// PBKDF2 at all.
    pub fn vault_unlock_rate_limited(&self) -> bool {
        let mut failures = self
            .vault_unlock_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = web_time::Instant::now();
        failures.retain(|t| now.duration_since(*t) < VAULT_UNLOCK_FAILURE_WINDOW);
        failures.len() >= VAULT_UNLOCK_FAILURE_LIMIT
    }

    /// Record one failed `POST /api/v1/vault/unlock` attempt (wrong
    /// passphrase).
    pub fn record_vault_unlock_failure(&self) {
        let mut failures = self
            .vault_unlock_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = web_time::Instant::now();
        failures.retain(|t| now.duration_since(*t) < VAULT_UNLOCK_FAILURE_WINDOW);
        failures.push(now);
    }

    /// Clear the failed-unlock counter — called on a successful unlock (or
    /// when the vault was already unlocked), so a legitimate unlock is never
    /// throttled by attempts that happened before it.
    pub fn clear_vault_unlock_failures(&self) {
        if let Ok(mut failures) = self.vault_unlock_failures.lock() {
            failures.clear();
        }
    }

    /// Attach a `BackendCore` so the `/v1/apps` routes can resolve. Call
    /// from the host once after the backend is constructed; safe to call
    /// before or after `Arc::new(state)`.
    pub fn attach_core(&self, core: Arc<BackendCore>) {
        if let Ok(mut g) = self.core.lock() {
            *g = Some(core);
        }
    }

    /// Snapshot the attached backend handle if there is one. Cheap (clones
    /// an `Arc`).
    pub fn core(&self) -> Option<Arc<BackendCore>> {
        self.core.lock().ok().and_then(|g| g.as_ref().cloned())
    }

    /// Resolve the account-wide alert store's scope key for the attached
    /// backend — `profile.identity.public_id` when the live profile has a
    /// linked account, else the anonymous local fallback. Mirrors
    /// `mlc-app`'s `ChartApp::alert_account_id`
    /// (`mlc-app/src/persistence/profile.rs`), itself a byte-for-byte copy
    /// of `mlc-backend`'s crate-private `alert::manager::
    /// LOCAL_SHIM_ACCOUNT_ID` literal (see that method's own doc: the
    /// literal is `pub(crate)`/private in both places by doctrine — app/
    /// backend code goes through the account-wide facade, never a raw
    /// scope string — so this is the third intentional copy, not drift).
    /// Lives here (rather than in `mlc-app-agent-api`) because this crate
    /// already depends on `mlc-backend` directly; `mlc-app-agent-api`'s
    /// alert commands call this instead of naming `BackendCore` themselves.
    ///
    /// Returns `None` only when no backend is attached at all.
    pub fn alert_account_id(&self) -> Option<String> {
        const ANONYMOUS_ALERT_ACCOUNT_ID: &str = "local";
        let core = self.core()?;
        let user = core.user();
        let profile = user.profile();
        Some(
            profile
                .domain
                .linked_account
                .as_ref()
                .map(|linked| linked.public_id.clone())
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| ANONYMOUS_ALERT_ACCOUNT_ID.to_string()),
        )
    }

    /// Record that an Agent API request was just served (called by middleware).
    pub fn bump_access(&self) {
        let ms = self.start_time.elapsed().as_millis() as u64;
        self.last_agent_access_ms.store(ms, Ordering::Relaxed);
    }

    /// Whether an Agent API request was served within the last `within` window.
    ///
    /// Used by the render thread to gate snapshot rebuilds: if no agent has
    /// queried recently, skip the expensive snapshot cloning entirely.
    pub fn accessed_within(&self, within: std::time::Duration) -> bool {
        let last = self.last_agent_access_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        let now = self.start_time.elapsed().as_millis() as u64;
        now.saturating_sub(last) <= within.as_millis() as u64
    }

    /// Push an agent command into the queue (called from HTTP handlers).
    pub fn push_command(&self, cmd: AgentCommand) {
        if let Ok(mut q) = self.command_queue.lock() {
            q.push(cmd);
        }
    }

    /// Drain all pending commands (called from render thread each frame).
    pub fn drain_commands(&self) -> Vec<AgentCommand> {
        if let Ok(mut q) = self.command_queue.lock() {
            std::mem::take(&mut *q)
        } else {
            Vec::new()
        }
    }
}

// ===========================================================================
// Terminal snapshot types (Phase 1 — read-only discovery)
// ===========================================================================

/// Point-in-time snapshot of the entire terminal structure.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TerminalSnapshot {
    pub windows: Vec<WindowSnapshot>,
}

/// One OS window.
#[derive(Debug, Clone, Serialize)]
pub struct WindowSnapshot {
    pub window_id: String,
    pub tabs: Vec<TabSnapshot>,
    pub active_tab_id: String,
    pub charts: Vec<ChartSnapshot>,
    pub layout: LayoutNode,
}

/// One tab (preset) in a window.
#[derive(Debug, Clone, Serialize)]
pub struct TabSnapshot {
    pub preset_id: String,
    pub name: String,
    pub active: bool,
}

/// One chart leaf in a split layout.
#[derive(Debug, Clone, Serialize)]
pub struct ChartSnapshot {
    pub chart_id: u64,
    pub leaf_id: u64,
    pub symbol: String,
    pub exchange: String,
    pub timeframe: String,
    pub bar_count: usize,
    pub viewport: ViewportSnapshot,
    pub indicator_count: usize,
    pub primitive_count: usize,
    /// Summary of indicators (id + type_id + name only).
    pub indicators: Vec<IndicatorSummary>,
    /// Summary of primitives (id + type_id only).
    pub primitives: Vec<PrimitiveSummary>,
    /// Element counts for every derived series the chart can carry on its
    /// `DataBubble`. Zeros mean the writer arm never fed that kind for this
    /// instrument. Headless drivers + lightweight viz clients use these
    /// numbers to assert which streams actually reached the chart's bubble.
    #[serde(default)]
    pub derived: DerivedSeriesCounts,
}

/// Element counts for every Phase X0 per-Kind series carried on `DataBubble`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DerivedSeriesCounts {
    /// Footprint cluster bars.
    pub footprint_bars: usize,
    /// Renko bricks.
    pub renko_bars: usize,
    /// Three-Line-Break lines.
    pub three_line_break: usize,
    /// Point-and-Figure columns.
    pub pnf_columns: usize,
    /// Kagi segments.
    pub kagi_segments: usize,
    /// Cumulative volume delta samples.
    pub cvd_line: usize,
    /// TPO market profile sessions.
    pub tpo_sessions: usize,
    /// Open-interest delta samples.
    pub oi_delta: usize,
    /// Funding-rate samples.
    pub funding_rate: usize,
    /// DOM heatmap snapshots (column count).
    pub dom_heatmap_columns: usize,
    /// DOM trade dot ring length.
    pub dom_trade_dots: usize,
    /// Liquidation heatmap column count.
    pub liq_prints: usize,
    /// Liquidation dot ring length.
    pub liq_venues: usize,
}

/// Viewport state of a chart.
#[derive(Debug, Clone, Serialize)]
pub struct ViewportSnapshot {
    pub view_start: f64,
    pub bar_spacing: f64,
    pub chart_width: f64,
    pub chart_height: f64,
    pub bars_visible: usize,
}

/// Compact indicator reference (no computed values).
#[derive(Debug, Clone, Serialize)]
pub struct IndicatorSummary {
    pub id: u64,
    pub type_id: String,
    pub name: String,
}

/// Compact primitive reference.
#[derive(Debug, Clone, Serialize)]
pub struct PrimitiveSummary {
    pub id: u64,
    pub type_id: String,
}

/// Recursive layout tree node.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum LayoutNode {
    #[serde(rename = "leaf")]
    Leaf { chart_id: u64, leaf_id: u64 },
    #[serde(rename = "split")]
    Split {
        axis: String,
        proportions: Vec<f64>,
        children: Vec<LayoutNode>,
    },
}

impl Default for LayoutNode {
    fn default() -> Self {
        LayoutNode::Leaf { chart_id: 0, leaf_id: 0 }
    }
}

// ===========================================================================
// Agent commands (Phase 2 — write operations)
// ===========================================================================

/// Raw pixel data for a captured screenshot, returned by the render thread
/// to an HTTP handler via a oneshot channel.
pub struct ScreenshotData {
    /// PNG-encoded bytes ready for base64 encoding or direct delivery.
    pub png_bytes: Vec<u8>,
    /// Width of the captured region in pixels.
    pub width: u32,
    /// Height of the captured region in pixels.
    pub height: u32,
}

/// Commands pushed by HTTP handlers, drained by the render thread.
pub enum AgentCommand {
    // -- Viewport / navigation --
    SetViewport {
        window_id: String,
        chart_id: u64,
        view_start: Option<f64>,
        bar_spacing: Option<f64>,
        mode: Option<String>,
    },
    SwitchSymbol {
        window_id: String,
        chart_id: u64,
        symbol: String,
        exchange: String,
        timeframe: String,
        account_type: String,
    },

    /// Change chart type on a chart (candles / renko / pnf / kagi / footprint / ...).
    /// Routed through `ChartOutEvent::ChangeChartType` — same path as the
    /// chart-type dropdown click.
    SwitchChartType {
        window_id: String,
        chart_id: u64,
        chart_type: String,
    },

    /// Change timeframe on a chart. Routed through `ChartOutEvent::ChangeTimeframe`.
    SwitchTimeframe {
        window_id: String,
        chart_id: u64,
        timeframe_id: String,
    },

    /// Switch to a different preset tab on a window. Routed through
    /// `ChartOutEvent::LoadPreset`.
    SwitchPreset {
        window_id: String,
        preset_id: String,
    },

    /// Apply an internal layout split to the active window.
    /// `kind` matches the keys accepted by `ChartApp::set_internal_layout`:
    /// `"single"`, `"h"`, `"v"`, `"2x2"`, `"2l1r"`, `"1l2r"`, `"2t1b"`,
    /// `"1t2b"`, `"3cols"`, `"3rows"`, `"1big3small"`.
    SetInternalLayout {
        window_id: String,
        kind: String,
    },

    // -- Indicator CRUD (Phase 3) --
    AddIndicator {
        window_id: String,
        chart_id: u64,
        type_id: String,
        params: HashMap<String, serde_json::Value>,
        agent_id: Option<String>,
    },
    UpdateIndicator {
        window_id: String,
        chart_id: u64,
        indicator_id: u64,
        params: HashMap<String, serde_json::Value>,
        agent_id: Option<String>,
    },
    RemoveIndicator {
        window_id: String,
        chart_id: u64,
        indicator_id: u64,
        agent_id: Option<String>,
    },

    // -- Primitive CRUD (Phase 4) --
    AddPrimitive {
        window_id: String,
        chart_id: u64,
        type_id: String,
        points: Vec<[f64; 2]>,
        style: PrimitiveStyleDto,
        agent_id: Option<String>,
    },
    UpdatePrimitive {
        window_id: String,
        chart_id: u64,
        primitive_id: u64,
        points: Option<Vec<[f64; 2]>>,
        style: Option<PrimitiveStyleDto>,
        agent_id: Option<String>,
    },
    RemovePrimitive {
        window_id: String,
        chart_id: u64,
        primitive_id: u64,
        agent_id: Option<String>,
    },

    // -- Screenshot (Phase 5) --
    /// Request a PNG screenshot of a specific chart in a window.
    ///
    /// The render thread captures the frame, encodes it to PNG, and sends
    /// the result back via `response_tx`.  The HTTP handler awaits the
    /// oneshot receiver with a timeout.
    RequestScreenshot {
        window_id: String,
        chart_id: u64,
        agent_id: Option<String>,
        response_tx: tokio::sync::oneshot::Sender<Result<ScreenshotData, String>>,
    },

    // -- Key management (UI-initiated) --
    /// Create a new managed API key with the given label, tier and role.
    ///
    /// Pushed by the UI key manager "Create" button. The render thread
    /// (`mlc-app-agent-api`) generates 32 random bytes, fingerprints them,
    /// appends an `AgentKeyRecord` to the `agent_keys.enc` sidecar under the
    /// retained `VaultKey`, calls `agent_key_store.unlock_with_key` to
    /// refresh the HTTP-facing RAM copy, then calls
    /// [`AgentState::set_last_minted_key`] so the UI's one-time reveal box
    /// can pick up the raw key.
    CreateKey {
        label: String,
        tier: Tier,
        role: AgentKeyRole,
    },
    /// Revoke the managed agent key with the given fingerprint.
    ///
    /// Pushed by the UI key manager delete [X] button. Keyed by
    /// `fingerprint_hex` rather than label — labels are not required to be
    /// unique, fingerprints are (short of two callers minting the exact
    /// same 32 random bytes).
    DeleteKey {
        fingerprint_hex: String,
    },

    /// Unlock the active profile's vault from the loopback-only, bearer-free
    /// `POST /api/v1/vault/unlock` route (the passphrase itself is the
    /// credential — see `routes::vault`'s module doc). The render thread
    /// (`mlc-app-agent-api`) reuses `ChartApp::try_unlock_credentials` —
    /// the same passphrase→key derivation, `vault.enc` validation, and
    /// `sync_vault_sidecars`/`needs_vault_unlock = false` path the UI's own
    /// "Unlock" button drives — rather than re-deriving anything here.
    /// Answers `Ok(())` immediately (no re-derivation) when the vault is
    /// already unlocked this session.
    UnlockVault {
        passphrase: String,
        response_tx: tokio::sync::oneshot::Sender<Result<(), VaultUnlockError>>,
    },

    // -- UI test hooks (Phase 7 — admin-tier automation, owner ruling
    // 2026-09-05: the native control plane on `:17420` is the sanctioned
    // way to drive the native app without a mouse) --
    /// Dispatch a click as if it landed on the widget id `hit_id` — the
    /// same entry point `ChartApp::dispatch_panel_click` mouse clicks reach
    /// (toolbar ids and panel/overlay ids both flow through it). An id the
    /// app's own match does not recognise is already a silent no-op there,
    /// so this is applied unconditionally and the HTTP handler always
    /// answers `202` with `{"accepted": true}`.
    UiDispatch {
        window_id: String,
        hit_id: String,
    },
    /// Set a `TextFieldStore` field's text directly — the same effect as
    /// typing into it. `field` must be one of `mlc_app::text_input::
    /// known_field_ids()`; the render thread validates it (the only place
    /// that list is reachable from — this crate never depends on
    /// `ChartApp`) and answers through `response_tx` so the HTTP handler
    /// can return `400` for an unknown field, mirroring how
    /// `RequestScreenshot` above gets a real answer back from the render
    /// thread instead of firing and forgetting.
    UiSetText {
        window_id: String,
        field: String,
        text: String,
        response_tx: tokio::sync::oneshot::Sender<Result<(), String>>,
    },

    // -- Share viewer (native-share-viewer arc, 2026-09-06) --
    #[cfg(feature = "cloud")]
    /// Open a share link's frozen preset as a new, read-only tab in
    /// `window_id`. Routed to `ChartApp::request_open_share` (`mlc-app`'s
    /// `share_viewer` module); the shell drains the pending request and
    /// does the actual network fetch + `open_shared_preset` call, same as
    /// the toolbar's own "open" dropdown item.
    OpenShare {
        window_id: String,
        token: String,
    },
    #[cfg(feature = "cloud")]
    /// Clone a share link into a new, writable preset of the caller's own
    /// in `window_id`. Routed to `ChartApp::request_clone_share`; the
    /// shell drains it, calls `POST /api/share/{token}/clone`, and applies
    /// the result via `apply_cloned_preset`. `right ⊇ {read, clone}` gates
    /// this at the server (plan §5); no bespoke gate lives here.
    CloneShare {
        window_id: String,
        token: String,
    },

    // -- Alerts (Arc C3, alerts-account-wide-and-telegram-delivery-2026-09-06) --
    /// Create an account-wide alert. The render thread resolves the
    /// caller's account id (`AgentState::alert_account_id`), stamps a live
    /// subscription bubble via `BackendCore::ensure_alert_bubble`, and
    /// persists the account-wide store to `alerts.json`. Answers with the
    /// new alert's id so the HTTP handler can return `201` synchronously
    /// instead of firing and forgetting.
    CreateAlert {
        address: AlertAddressDto,
        condition: AlertConditionDto,
        response_tx: tokio::sync::oneshot::Sender<Result<u64, String>>,
    },
    /// List every alert belonging to the caller's account, across every
    /// instrument.
    ListAlerts {
        response_tx: tokio::sync::oneshot::Sender<Result<Vec<AlertListEntry>, String>>,
    },
    /// Remove an alert by its global id. `Ok(true)` = removed, `Ok(false)`
    /// = no alert with that id.
    DeleteAlert {
        id: u64,
        response_tx: tokio::sync::oneshot::Sender<Result<bool, String>>,
    },
    /// Send a Telegram test message through the existing Vault-tab
    /// send-test path (`tg_test_pending`, `mlc-app-shell-vello/src/
    /// main.rs`'s Telegram test block) rather than duplicating the send
    /// logic here.
    TestAlertDelivery {
        response_tx: tokio::sync::oneshot::Sender<Result<(), TestAlertDeliveryError>>,
    },
}

/// Why [`AgentCommand::TestAlertDelivery`] could not be queued, distinguished
/// so the HTTP handler can answer a different status per cause (`423` for a
/// sealed vault, `400` for a configured-but-empty bot token) instead of a
/// generic failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestAlertDeliveryError {
    /// The native alert-secrets vault sidecar is sealed — mirrors the Vault
    /// tab's own gate ("own bot = signed-in, vault-backed").
    Sealed,
    /// The vault is unlocked but no Telegram bot token has been set yet.
    NoToken,
    /// No window is open to carry the UI-state mirror the existing
    /// `tg_test_pending` send path drains. Cannot happen while the Agent
    /// API server itself is running (it starts alongside the first
    /// window), handled rather than panicking.
    NoWindow,
}

/// Why [`AgentCommand::UnlockVault`] could not unlock the vault, distinguished
/// so `routes::vault`'s handler can answer a different status per cause
/// (`401` for a wrong passphrase, `404` for a profile with no vault at all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultUnlockError {
    /// The passphrase did not decrypt `vault.enc`.
    WrongPassphrase,
    /// The active profile has no `vault.enc` to unlock — vault setup was
    /// never run for it.
    NoVault,
    /// No backend/window is attached to carry out the unlock. Cannot happen
    /// while the Agent API server itself is running (it starts alongside the
    /// first window, same as [`TestAlertDeliveryError::NoWindow`]), handled
    /// rather than panicking.
    NotReady,
}

/// The instrument an alert watches — field-compatible with
/// `mylittlechart-server`'s `mlc-alert-daemon` `alert_item.rs` wire shape
/// (`{exchange, symbol, account_type}`) so the same JSON can later be
/// pushed as an `alerts`-category sync item (plan §2/C3.4). `account_type`
/// is accepted/echoed on every surface but only fully honored by
/// `AgentCommand::ListAlerts`/`DeleteAlert` today — see `AgentCommand::
/// CreateAlert`'s handler doc in `mlc-app-agent-api::commands` for why
/// creation cannot yet stamp a non-Spot account type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertAddressDto {
    pub exchange: String,
    pub symbol: String,
    #[serde(default)]
    pub account_type: String,
}

/// The condition that fires an alert — a flat (not internally-tagged)
/// struct that serializes to the SAME JSON shape as `mlc-alert-daemon`'s
/// internally-tagged `ConditionWire` for the `"price_cross"` case
/// (`{"kind":"price_cross","price":...,"direction":"up"}`), while also
/// covering every other native `mlc_core::alert::AlertCondition` kind for
/// `GET .../alerts` (that daemon only evaluates Price-source crossings —
/// the honest subset — so its own type never needs `price2`/`percentage` at
/// all; unknown extra fields are tolerated by its `#[serde(tag = "kind")]`
/// deserializer regardless).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertConditionDto {
    /// `"price_cross"` for a `CreateAlert` request (the only kind that
    /// route accepts); one of `"price_cross"`, `"greater_than"`,
    /// `"less_than"`, `"entering_range"`, `"exiting_range"`,
    /// `"inside_range"`, `"outside_range"`, `"moving_up"`, `"moving_down"`,
    /// `"moving_up_or_down"` on a `ListAlerts` response.
    pub kind: String,
    pub price: f64,
    /// `"up"` / `"down"` / `"either"` — only meaningful (and only ever
    /// present) for `kind: "price_cross"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    /// Second price for a range condition — only present for
    /// `entering_range`/`exiting_range`/`inside_range`/`outside_range`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price2: Option<f64>,
    /// Percentage for a `moving_*` condition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentage: Option<f64>,
}

/// One alert in a `GET .../alerts` response.
#[derive(Debug, Clone, Serialize)]
pub struct AlertListEntry {
    pub id: u64,
    pub address: AlertAddressDto,
    pub condition: AlertConditionDto,
    /// `true` when `AlertStatus::Active` — a paused/triggered/expired
    /// alert answers `false`.
    pub enabled: bool,
    /// Unix timestamp millis.
    pub created_at: u64,
    /// Unix timestamp millis of the last trigger, if any.
    pub last_fired: Option<u64>,
}

/// Style fields for a drawing primitive (used in commands and responses).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrimitiveStyleDto {
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default = "default_width")]
    pub width: f64,
    #[serde(default = "default_style")]
    pub style: String,
    pub fill_color: Option<String>,
    pub fill_opacity: Option<f64>,
}

fn default_color() -> String { "#e74c3c".to_string() }
fn default_width() -> f64 { 2.0 }
fn default_style() -> String { "solid".to_string() }

// ===========================================================================
// Indicator snapshot types (existing)
// ===========================================================================

/// Point-in-time snapshot of all active indicator instances.
///
/// Updated by the main thread; read by HTTP handlers.
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndicatorSnapshot {
    /// Indicator instances grouped by symbol.
    pub symbols: HashMap<String, Vec<IndicatorInstanceSnapshot>>,
}

/// A single indicator instance snapshot.
#[derive(Debug, Clone, Serialize)]
pub struct IndicatorInstanceSnapshot {
    /// Opaque instance id (monotonically increasing within a session).
    pub id: u64,
    /// Machine-readable type identifier (e.g. `"ema"`).
    pub type_id: String,
    /// Human-readable type name (e.g. `"Exponential Moving Average"`).
    pub type_name: String,
    /// Symbol the indicator is attached to (e.g. `"BTCUSDT"`).
    pub symbol: String,
    /// Bubble id (color tag / sync group / home auto-bubble) this indicator
    /// lives in, if applicable.  Indicator ownership is by bubble.
    pub bubble_id: Option<u64>,
    /// Parameter map (key → JSON value).
    pub params: HashMap<String, serde_json::Value>,
    /// Computed output series.
    pub outputs: Vec<IndicatorOutputSnapshot>,
}

/// One output series of a computed indicator.
#[derive(Debug, Clone, Serialize)]
pub struct IndicatorOutputSnapshot {
    /// Output name (e.g. `"value"`, `"signal"`, `"histogram"`).
    pub name: String,
    /// Series values aligned with the bar series (oldest first).
    pub values: Vec<f64>,
}

// ===========================================================================
// Catalog snapshot types (Phase 6 — metadata and discovery)
// ===========================================================================

/// Static catalog of all available indicator types.
///
/// Populated once at startup from the indicator registry.
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndicatorCatalogSnapshot {
    pub indicators: Vec<CatalogIndicator>,
}

/// Definition of one indicator type available in the catalog.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogIndicator {
    /// Machine-readable identifier (e.g. `"sma"`).
    pub type_id: String,
    /// Full display name (e.g. `"Simple Moving Average"`).
    pub name: String,
    /// Short abbreviation shown in chart legends (e.g. `"SMA"`).
    pub short_name: String,
    /// Category group (e.g. `"trend"`, `"oscillator"`, `"volume"`).
    pub category: String,
    /// Human-readable description.
    pub description: String,
    /// Whether this indicator renders as an overlay on the price chart.
    pub overlay: bool,
    /// Configurable parameters for this indicator.
    pub params: Vec<CatalogParam>,
    /// Output series produced by this indicator.
    pub outputs: Vec<CatalogOutput>,
}

/// One configurable parameter of a catalog indicator.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogParam {
    /// Machine-readable parameter name (e.g. `"period"`).
    pub name: String,
    /// Human-readable label shown in the UI (e.g. `"Period"`).
    pub display_name: String,
    /// Type tag: `"int"`, `"float"`, `"bool"`, `"select"`, `"color"`, `"source"`.
    pub param_type: String,
    /// Default value as a JSON value (int, float, bool, or string).
    pub default_value: serde_json::Value,
    /// Minimum numeric value, if applicable.
    pub min: Option<f64>,
    /// Maximum numeric value, if applicable.
    pub max: Option<f64>,
}

/// One output series produced by a catalog indicator.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogOutput {
    /// Machine-readable output name (e.g. `"value"`, `"signal"`).
    pub name: String,
    /// Suggested default hex color for rendering (e.g. `"#2196f3"`).
    pub color: Option<String>,
}

/// Static catalog of all available drawing primitive types.
///
/// Populated once at startup from the drawing registry.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PrimitiveCatalogSnapshot {
    pub primitives: Vec<CatalogPrimitive>,
}

/// Definition of one drawing primitive type.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogPrimitive {
    /// Machine-readable identifier (e.g. `"trend_line"`).
    pub type_id: String,
    /// Human-readable label (e.g. `"Trend Line"`).
    pub display_name: String,
    /// Visual kind group (e.g. `"lines"`, `"shapes"`, `"fibonacci"`, `"text"`).
    pub kind: String,
    /// How many chart clicks are required to place this primitive
    /// (e.g. `"TwoPoint"`, `"OnePoint"`, `"FreeForm"`).
    pub click_behavior: String,
    /// Default hex color applied when placing a new instance.
    pub default_color: String,
    /// Whether this primitive supports an attached text label.
    pub supports_text: bool,
    /// Whether this primitive supports multiple horizontal price levels
    /// (e.g. Fibonacci retracement, Pitchfork).
    pub has_levels: bool,
}

// ===========================================================================
// Watchlist snapshot types (Phase 6)
// ===========================================================================

/// Point-in-time snapshot of all user watchlists.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchlistSnapshot {
    pub watchlists: Vec<WatchlistEntry>,
}

/// One watchlist.
#[derive(Debug, Clone, Serialize)]
pub struct WatchlistEntry {
    /// Stable numeric id.
    pub id: u64,
    /// User-visible name.
    pub name: String,
    /// Whether this is the currently selected watchlist.
    pub active: bool,
    /// Ordered list of symbols in this watchlist.
    pub items: Vec<WatchlistItemEntry>,
}

/// One symbol entry inside a watchlist.
#[derive(Debug, Clone, Serialize)]
pub struct WatchlistItemEntry {
    /// Trading pair symbol (e.g. `"BTCUSDT"`).
    pub symbol: String,
    /// Exchange identifier (e.g. `"binance"`).
    pub exchange: String,
    /// Asset category (e.g. `"crypto"`, `"stock"`, `"forex"`).
    pub category: String,
}

// ===========================================================================
// Connector status snapshot types (Phase 6)
// ===========================================================================

/// Point-in-time snapshot of all configured exchange connectors.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ConnectorSnapshot {
    pub connectors: Vec<ConnectorEntry>,
}

/// Status of one exchange connector.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectorEntry {
    /// Exchange identifier (e.g. `"binance"`).
    pub exchange_id: String,
    /// Whether the connector is currently active (REST polling enabled).
    pub active: bool,
    /// Whether the WebSocket feed is currently connected.
    pub ws_active: bool,
    /// Number of symbols tracked by this connector.
    pub symbol_count: usize,
}

// ===========================================================================
// UI test-hook snapshot types (Phase 7 — admin-tier automation)
// ===========================================================================

/// Point-in-time snapshot of admin-tier UI test-hook state, one entry per
/// open window. Built by `mlc-app-agent-api`'s `update_ui_state_snapshot`
/// and served by `GET /api/v1/windows/:window_id/ui/state` (owner ruling
/// 2026-09-05: the native control plane on `:17420` is the sanctioned way
/// to drive/inspect the native app without a mouse).
#[derive(Debug, Clone, Default, Serialize)]
pub struct UiStateSnapshot {
    pub windows: Vec<WindowUiState>,
}

/// One window's admin-tier UI state.
#[derive(Debug, Clone, Serialize)]
pub struct WindowUiState {
    pub window_id: String,
    #[cfg(feature = "cloud")]
    pub account: UiAccountState,
    #[cfg(feature = "cloud")]
    pub overlay: UiOverlayState,
    /// `mlc_app::ChartApp::panel_to_str` spelling of `SidebarState::
    /// right_panel`; `None` when no right-sidebar panel is open.
    pub right_panel: Option<String>,
    pub events: UiEventsState,
    /// Events still waiting for a toast paint — a count, not a drain (the
    /// snapshot must not consume the queue just by being read).
    pub toasts_pending: usize,
    /// `"clipboard"` / `"download_file"` / `"share_link"` — the same
    /// `serde(rename_all = "snake_case")` spelling
    /// `mlc_core::state::toolbar_state::ScreenshotDestination` already
    /// serializes to in a saved profile.
    pub screenshot_destination: String,
    /// The window's active tab (native-share-viewer arc, 2026-09-06) — an
    /// agent driving `share/open`/`share/clone` reads this to confirm the
    /// resulting tab landed read-only (or writable, for a clone) without a
    /// second round trip to the server.
    pub active_preset: ActivePresetUiState,
    /// Account-wide alert summary (alerts-account-wide-and-telegram-
    /// delivery-2026-09-06 plan §5) — cheap enough to build every `ui/
    /// state` snapshot cycle rather than needing its own endpoint.
    pub alerts: AlertsUiState,
}

/// Account-wide alert summary shown on `GET .../ui/state`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AlertsUiState {
    /// Total alerts for the caller's account, across every instrument.
    pub count: usize,
    /// Unix timestamp millis of the most recent trigger across every alert
    /// in the account, if any has fired at all.
    pub last_fired_at: Option<u64>,
}

/// The window's active preset tab: id, whether `ChartApp::is_readonly_tab`
/// holds for it, and — only for a shared/read-only tab — the share it came
/// from.
#[derive(Debug, Clone, Serialize)]
pub struct ActivePresetUiState {
    pub id: String,
    pub readonly: bool,
    /// `None` for an ordinary (non-shared) tab, `Some` for a tab opened via
    /// `ChartApp::open_shared_preset` — mirrors `ChartApp::shared_chart_meta`.
    #[cfg(feature = "cloud")]
    pub shared: Option<SharedChartUiState>,
}

#[cfg(feature = "cloud")]
/// The share a read-only tab was opened from — the subset of
/// `mlc_app::SharedChartMeta` the UI/agent surface needs: enough to label
/// the tab and gate the "Clone" action on `rights` without exposing
/// `title`/`kind`/`expires_at` this snapshot has no other use for.
#[derive(Debug, Clone, Serialize)]
pub struct SharedChartUiState {
    pub token: String,
    pub owner_label: String,
    pub rights: Vec<String>,
}

#[cfg(feature = "cloud")]
/// Signed-in / paid-tier facts, read from `UserSettingsState` +
/// `CloudLoginState` + `CloudOverlayState` (cloud builds only for the last
/// two — both default `false` in a non-cloud build).
#[derive(Debug, Clone, Serialize)]
pub struct UiAccountState {
    pub signed_in: bool,
    /// The account's current label (nick if set, else the OAuth display
    /// name) — `None` when signed out.
    pub label: Option<String>,
    pub is_paid: bool,
    pub forum_entitled: bool,
}

#[cfg(feature = "cloud")]
/// News/Download overlay state (cloud builds only — every field is the
/// non-cloud default in a build without the `cloud` feature).
#[derive(Debug, Clone, Default, Serialize)]
pub struct UiOverlayState {
    pub open: bool,
    /// `"news"` / `"download"` — `None` in a non-cloud build.
    pub kind: Option<String>,
    /// `"posts"` / `"patch_notes"` / `"forum"` — `None` in a non-cloud
    /// build. Same spelling `NewsTab::id()` (and the `cloud_overlay:tab:*`
    /// widget ids) already use.
    pub news_tab: Option<String>,
    pub forum: UiForumState,
}

#[cfg(feature = "cloud")]
/// Forum tab sub-state — paid-only communication board.
#[derive(Debug, Clone, Default, Serialize)]
pub struct UiForumState {
    /// `"list"` / `"thread"` / `"compose"` — `None` in a non-cloud build.
    pub view: Option<String>,
    /// Threads currently loaded in the thread-list fetch (`ForumListState::
    /// Loaded`); `0` while empty, loading, or errored.
    pub threads: usize,
    /// The open thread's id, once loaded — `None` while loading or when
    /// not in the thread view.
    pub current_thread_id: Option<i64>,
    /// The most relevant refusal currently showing: the open thread's load
    /// error, the reply error, the compose error, or (failing all of
    /// those) the thread-list fetch error — whichever surface actually has
    /// one right now.
    pub last_error: Option<String>,
}

/// System event log summary (`ChartApp::system_events`) — sign-in/tier/
/// share/nick/sync/update/alert/memory facts, newest-first.
#[derive(Debug, Clone, Serialize)]
pub struct UiEventsState {
    pub unread: usize,
    pub total: usize,
    /// Up to 5 newest events.
    pub last: Vec<UiEventEntry>,
}

/// One system event, as shown in the Events panel.
#[derive(Debug, Clone, Serialize)]
pub struct UiEventEntry {
    pub id: u64,
    /// `Debug` spelling of `mlc_core::SystemEventKind` (`"Account"`,
    /// `"Tier"`, `"Share"`, `"Nick"`, `"Sync"`, `"Update"`, `"Alert"`,
    /// `"Memory"`, `"Info"`) — the same spelling the Events panel's own row
    /// renderer already prints (`mlc-app-sidebar-content/src/render.rs`'s
    /// `kind_label`).
    pub kind: String,
    pub title: String,
    pub at_ms: i64,
    pub read: bool,
}
