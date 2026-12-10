//! String IDs for text fields managed by `InputCoordinator::text_fields`.
//!
//! See also the [`dispatch`] submodule for the centralised text-input dispatcher.
//!
//! These constants are the canonical identifiers passed to the uzor
//! `TextFieldStore` API.  They replace the former `FieldId` enum now that
//! `TextInputManager` has been removed in favour of the coordinator-owned
//! `TextFieldStore`.

pub mod dispatch;

/// Hex-color field in the L2 color-picker popup.
pub const HEX_COLOR: &str = "hex_color";

/// Raw PTY input field for the agent terminal pane.
pub const AGENT_PTY: &str = "agent_pty";

/// Text chat input field for the agent chat pane.
pub const AGENT_CHAT: &str = "agent_chat";

/// Numeric parameter field for derived bar-mode subscriptions.
///
/// - For `RangeBar`: price range (e.g. `"10.0"`).
/// - For `TickBar`: trade count (e.g. `"50"`).
/// - For `VolumeBar`: volume threshold (e.g. `"1.0"`).
/// - Not shown / ignored for `TimeBased` and `Footprint`.
///
/// The field is pre-filled with the current bar-mode parameter whenever the
/// bar-mode dropdown opens.  On `Enter` the value is parsed and
/// `ChartOutEvent::UpdateBarModeParam` is emitted.
pub const BAR_MODE_PARAM: &str = "bar_mode_param";

/// Custom watermark text in the settings-gear submenu.
pub const WATERMARK_TEXT: &str = "watermark_text";

/// Per-panel DOM depth-bounds band, in percent. Dynamic id — the panel id is
/// appended, so the field belongs to the ladder being edited and survives the
/// modal being reopened on another panel.
pub const DOM_DEPTH_PCT_PREFIX: &str = "dom_depth_pct:";

/// Symbol search overlay search input.
pub const SYMBOL_SEARCH: &str = "symbol_search";

/// Indicator search overlay search input.
pub const INDICATOR_SEARCH: &str = "indicator_search";

/// Compare search overlay search input.
pub const COMPARE_SEARCH: &str = "compare_search";

/// Chart browser modal search input.
pub const CHART_BROWSER_SEARCH: &str = "chart_browser_search";

/// Watchlist modal Overview-tab search input.
pub const WATCHLIST_SEARCH: &str = "watchlist_search";

/// Watchlist group name dialog input.
pub const WATCHLIST_GROUP_NAME: &str = "watchlist_group_name";

/// Preset name input modal text field.
pub const PRESET_NAME_INPUT: &str = "preset_name_input";

/// Template name input for the "Save as Template" overlay in primitive settings.
pub const PRIMITIVE_SETTINGS_TEMPLATE_NAME: &str = "prim_tmpl_name";

/// Template name input for the "Save as Template" overlay in indicator settings.
pub const INDICATOR_SETTINGS_TEMPLATE_NAME: &str = "ind_tmpl_name";

/// Template name input for the "Save as Template" overlay in compare settings.
pub const COMPARE_SETTINGS_TEMPLATE_NAME: &str = "cmp_tmpl_name";

/// Template name input for the "Save as Template" overlay in chart settings.
pub const CHART_SETTINGS_TEMPLATE_NAME: &str = "chart_tmpl_name";

/// Sub-field edit input in the Primitive Settings modal.
/// One WidgetId covers ALL inline sub-fields (stroke_width, text_content, level_N_value,
/// coord_N_price, coord_N_bar, tf_N_min/max, style_prop:*, text_prop:*, level_prop:*).
/// The discriminant (which sub-field) lives in `PrimitiveSettingsState.active_field_id`.
pub const PRIMITIVE_SETTINGS_FIELD: &str = "prim_settings_field";

/// Sub-field edit input in the Indicator Settings modal.
pub const INDICATOR_SETTINGS_FIELD: &str = "ind_settings_field";

/// Sub-field edit input in the Chart Settings modal (watermark text, etc.).
pub const CHART_SETTINGS_FIELD: &str = "chart_settings_field";

/// Sub-field edit input in the Compare Settings modal (tf min/max fields).
pub const COMPARE_SETTINGS_FIELD: &str = "cmp_settings_field";

/// Inline on-chart text edit of a placed text primitive (inline-prim-text
/// arc, owner ask 2026-08-26: double-click a Text/Note/AnchoredText/
/// Callout/Comment/Signpost/PriceNote → edit its text in place, no modal).
/// One edit can be active at a time, so a fixed id suffices — the edited
/// primitive's identity lives in `ChartApp::inline_prim_text_edit`, not in
/// the id (the `PRIMITIVE_SETTINGS_FIELD` shared-id pattern, not the
/// per-instance `"{slot}:oe_field"` one).
pub const PRIM_INLINE_TEXT: &str = "prim_inline_text";

/// Inline chrome tab rename field (tab-rename arc, owner ask 2026-08-26:
/// double-click a chart tab → edit its name in place inside the tab strip,
/// no modal). One rename can be active at a time, so a fixed id suffices —
/// the renamed tab's identity lives in `ChromeState::renaming_tab`
/// (mlc-app-input-shell), not in the id (same shared-id pattern as
/// `PRIM_INLINE_TEXT`). Enter/Escape are intercepted by the input-shell's
/// own `KeyPressed` arm, so this field only needs the late-key admission
/// below for arrows/Backspace/Delete/Home/End.
pub const CHROME_TAB_RENAME: &str = "chrome_tab_rename";

/// New profile name input (profile manager / welcome wizard / settings modal).
pub const NEW_PROFILE_NAME: &str = "new_profile_name";

/// Inline profile rename input (user settings profile list row).
pub const PROFILE_RENAME: &str = "profile_rename";

/// New passphrase input (profile manager / welcome wizard / settings sync tab / vault unlock).
/// Rendered with asterisk masking.
pub const NEW_PASSPHRASE: &str = "new_passphrase";

/// Confirm passphrase input (profile manager CreatePassphrase/SetNewPassphrase / wizard).
/// Rendered with asterisk masking.
pub const CONFIRM_PASSPHRASE: &str = "confirm_passphrase";

/// Recovery key entry field — the box the user TYPES OR PASTES a key into,
/// shared by `UseRecoveryKey` (lost-passphrase recovery) and
/// `ConfirmRecoveryKey` (confirm-by-typing gate after `ShowRecoveryKey`).
/// Editable. See [`RECOVERY_KEY_DISPLAY`] for the separate, read-only
/// reveal box — the two must not share an id: `ShowRecoveryKey` and
/// `ConfirmRecoveryKey` hop back and forth (the "Back" button on the
/// confirm page returns to the reveal page without losing the key), and a
/// mistyped confirm attempt sharing this field's text would overwrite what
/// the reveal box shows on the way back.
pub const RECOVERY_KEY: &str = "recovery_key";

/// Recovery key reveal box (`ShowRecoveryKey` page,
/// `"profile_mgr:recovery_key_display"`) — the freshly-generated key,
/// selectable and copyable (caret, drag-select, Ctrl+A/Ctrl+C) but never
/// typed into (`TextFieldConfig::read_only`). See [`RECOVERY_KEY`]'s doc for
/// why this is a separate id rather than the same field toggled read-only.
pub const RECOVERY_KEY_DISPLAY: &str = "recovery_key_display";

/// Inline account-nickname edit input (user settings single-profile row,
/// `UserSettingsState::nick_edit_mode`). Sets the ACCOUNT's nickname via
/// `POST /api/account/nick` — never `PROFILE_RENAME`'s local `profile_meta`
/// display name, even though both edit the same row for a single-profile
/// identity. Not `cfg(feature = "cloud")`-gated, unlike `REDEEM_CODE`: the
/// row that owns this field compiles in every build.
#[cfg(feature = "cloud")]
pub const ACCOUNT_NICK: &str = "account_nick";

/// Telegram bot token input (alert settings notifications tab).
pub const ALERT_TG_TOKEN: &str = "alert_tg_token";

/// Gift/trial code input, Settings → Account tab (owner ruling 2026-09-23;
/// moved from the old cloud-login overlay's Account view, `RedeemStatus`'s
/// own doc has why). Not `cfg(feature = "cloud")`-gated, unlike most of this
/// crate's other cloud-facing fields: the row that draws it compiles in
/// every build, same as [`ACCOUNT_NICK`].
///
/// The modal that draws it lives in `mlc-app-layout`, which cannot depend on
/// this crate, so the id is defined THERE (`REDEEM_CODE_FIELD`) and re-exported
/// here: one spelling for the store field and for the box that draws it. Enter submits, which is
/// what a ten-character code typed from a message wants.
#[cfg(feature = "cloud")]
pub const REDEEM_CODE: &str = mlc_app_layout::ui::modal_settings::REDEEM_CODE_FIELD;

/// Forum compose view's title field (cloud builds, paid-only tab). The
/// shared `uzor::input::TextFieldStore` has no multi-line mode, so this and
/// [`FORUM_BODY`]/[`FORUM_REPLY`] are single-line: a composed body/reply can
/// only ever be one paragraph, never the blank-line-separated paragraphs a
/// body FETCHED from the server may show (the reading view renders those
/// fully — see `mlc_app_layout::layout::modals::cloud_overlay::
/// draw_forum_blocks`). 3–120 chars, validated locally before submit
/// (`mlc_app_layout::ui::modal_settings::validate_forum_title`) and again
/// by the server. Enter moves focus to `FORUM_BODY` (mirrors the wizard's
/// passphrase→confirm Tab-chain, but on Enter since this field has no
/// natural "next" key otherwise).
#[cfg(feature = "cloud")]
pub const FORUM_TITLE: &str = "forum_title";

/// Forum compose view's body field — see [`FORUM_TITLE`]'s doc for the
/// single-line limitation. 1–8192 bytes; Enter submits the new thread.
#[cfg(feature = "cloud")]
pub const FORUM_BODY: &str = "forum_body";

/// Forum thread view's reply field — same single-line limitation as
/// [`FORUM_TITLE`]. Enter submits the reply, mirroring [`REDEEM_CODE`]'s
/// own Enter-submits idiom.
#[cfg(feature = "cloud")]
pub const FORUM_REPLY: &str = "forum_reply";

/// Forum v2 Boards view's search box (`mlc_app_layout::layout::modals::
/// forum_v2_overlay`). Enter submits the query.
#[cfg(feature = "cloud")]
pub const FORUM_SEARCH: &str = "forum_search";

/// DM Conversation view's draft box (`mlc_app_layout::layout::modals::
/// dm_overlay`) — plaintext only, encrypted by the shell before it ever
/// reaches the wire. Enter sends.
#[cfg(feature = "cloud")]
pub const DM_DRAFT: &str = "dm_draft";

/// DM List view's "start a conversation" peer field (`mlc_app_layout::
/// layout::modals::dm_overlay`'s `draw_open_peer_row`, new this pass — W2
/// drew no entry point for `DmRequest::Open` at all). A nick or public id;
/// Enter opens (or resumes) the conversation.
#[cfg(feature = "cloud")]
pub const DM_PEER: &str = "dm_peer";

/// DM chat-list header's own name filter (`mlc_app_layout::layout::modals::
/// messenger_overlay`'s `draw_chat_filter_row`, messenger UI-2b). A plain
/// client-side substring match against each already-loaded conversation's
/// name — never touches the server, unlike [`DM_PEER`]'s recipient
/// lookup. Escape clears the field and drops focus (same idiom `DM_PEER`'s
/// own Escape uses).
#[cfg(feature = "cloud")]
pub const DM_CHAT_FILTER: &str = "dm_chat_filter";

/// New-group dialog title. Enter does not submit; the Create button does.
#[cfg(feature = "cloud")]
pub const DM_GROUP_TITLE: &str = "dm_group_title";

/// New-group member search. Each change enqueues `SearchUsers` on the
/// external provider. Enter does not submit.
#[cfg(feature = "cloud")]
pub const DM_GROUP_MEMBER: &str = "dm_group_member";

/// New-channel dialog title.
#[cfg(feature = "cloud")]
pub const DM_CHANNEL_TITLE: &str = "dm_channel_title";

/// New-channel topic. Empty stays `None` on create.
#[cfg(feature = "cloud")]
pub const DM_CHANNEL_TOPIC: &str = "dm_channel_topic";

/// Public-channel directory search. Each change enqueues `SearchPublicRooms`.
#[cfg(feature = "cloud")]
pub const DM_JOIN_QUERY: &str = "dm_join_query";

/// Folder editor name.
#[cfg(feature = "cloud")]
pub const DM_FOLDER_NAME: &str = "dm_folder_name";

/// Webhook URL input (credentials modal). Replaces the decorative field of
/// the same name that used to live in the alert-settings Notifications tab
/// (`alert_set:item:webhook_url`, whose click handler was a literal no-op) —
/// the value may embed its own auth token, so it is vault-gated exactly
/// like `ALERT_TG_TOKEN`.
pub const CRED_WEBHOOK_URL: &str = "cred_webhook_url";

/// Exchange id input in the credentials modal's "add key" form. Free-form
/// lowercase string (e.g. `"binance"`) — there is no canonical exchange
/// registry in this crate to draw a dropdown from, and `StoredExchangeKey::
/// exchange_id` is itself a free string.
pub const CRED_ADD_EXCHANGE: &str = "cred_add_exchange";

/// Label input in the credentials modal's "add key" form.
pub const CRED_ADD_LABEL: &str = "cred_add_label";

/// Public API key input in the credentials modal's "add key" form.
pub const CRED_ADD_API_KEY: &str = "cred_add_api_key";

/// API secret input in the credentials modal's "add key" form.
pub const CRED_ADD_API_SECRET: &str = "cred_add_api_secret";

/// Passphrase input in the credentials modal's "add key" form (OKX/KuCoin
/// style venues only — optional).
pub const CRED_ADD_PASSPHRASE: &str = "cred_add_passphrase";

/// Visible inline custom-timeframe editor field, shown in the "+ Add" row
/// slot of the `timeframe_selector` dropdown (user-granularity-templates-
/// inner arc, кусок 2 — owner spec 2026-07-16 replaced the invisible
/// "Custom…" input row with a visible inline editor; see
/// `ChartApp::granularity_edit`). Accepts a `<count><unit>` string (e.g.
/// `"7m"`, `"90m"`), validated via `mlc_core::state::Timeframe::parse` on
/// commit — see `ChartOutEvent::CommitGranularityCustom`'s doc comment.
/// Reused for both add (empty prefill) and rename (prefilled with the
/// original name) — the mode lives in `granularity_edit`, not the field id.
pub const TF_FAVORITE_INPUT: &str = "tf_favorite_input";

/// Visible inline custom numeric-param editor field, shown in the "+ Add"
/// row slot of the `timeframe_selector` dropdown for `ResolutionKind::Param`
/// chart types (user-granularity-templates-inner arc, кусок 2). Accepts a
/// positive `f64`, validated on commit — see
/// `ChartOutEvent::CommitGranularityCustom`'s doc comment. Reused for both
/// add and edit, same as `TF_FAVORITE_INPUT`.
pub const PARAM_FAVORITE_INPUT: &str = "param_favorite_input";

/// Label input in the Server tab's agent-API key manager "Create key" row
/// (agent-api-auth-and-secret-store plan, piece 4). Free-form text; an
/// empty label refuses the create rather than being rejected by this field.
pub const KEY_LABEL_INPUT: &str = "key_label_input";

/// Token/URL input in the "Open shared chart…" overlay (native-share-viewer
/// arc, 2026-09-06). Accepts a bare token, a full share URL, or a
/// `mylittlechart://share/<token>` deep link — `ChartApp::request_open_share`
/// does the stripping.
#[cfg(feature = "cloud")]
pub const SHARE_OPEN_INPUT: &str = "share_open_input";

/// Nick field in the share-settings overlay.
#[cfg(feature = "cloud")]
pub const SHARE_SETTINGS_NICK: &str = "share_settings_nick";

/// Account-key box on the checkout modal's key-entry page (signed out: get
/// back into an anonymous account bought earlier). The key is a credential:
/// the box is cleared the moment the page is left.
#[cfg(feature = "cloud")]
pub const CHECKOUT_KEY_INPUT: &str = "checkout_key_input";

/// Nick search in the Friends tab. Adds the picked account as a friend.
#[cfg(feature = "cloud")]
pub const FRIENDS_NICK: &str = "friends_nick";

/// Redeem box of the Friends tab: a pasted personal invite link or code.
#[cfg(feature = "cloud")]
pub const FRIENDS_INVITE_CODE: &str = "friends_invite_code";

/// The Admin tab's seven inputs (Settings -> Admin; the ids and bounds are
/// defined next to the tab's state, `mlc_app_layout::ui::admin_tab::
/// AdminField`, so the renderer and this store cannot disagree). Mint form:
#[cfg(feature = "cloud")]
pub const ADMIN_MINT_DAYS: &str = mlc_app_layout::ui::admin_tab::FIELD_MINT_DAYS;
/// Admin tab, mint form: codes per batch.
#[cfg(feature = "cloud")]
pub const ADMIN_MINT_COUNT: &str = mlc_app_layout::ui::admin_tab::FIELD_MINT_COUNT;
/// Admin tab, mint form: optional batch note.
#[cfg(feature = "cloud")]
pub const ADMIN_MINT_NOTE: &str = mlc_app_layout::ui::admin_tab::FIELD_MINT_NOTE;
/// Admin tab, Grants section: exact nick.
#[cfg(feature = "cloud")]
pub const ADMIN_GRANT_NICK: &str = mlc_app_layout::ui::admin_tab::FIELD_GRANT_NICK;
/// Admin tab, Grants section: paid days to add.
#[cfg(feature = "cloud")]
pub const ADMIN_GRANT_DAYS: &str = mlc_app_layout::ui::admin_tab::FIELD_GRANT_DAYS;
/// Admin tab, Grants section: required lifetime-grant reason.
#[cfg(feature = "cloud")]
pub const ADMIN_GRANT_NOTE: &str = mlc_app_layout::ui::admin_tab::FIELD_GRANT_NOTE;
/// Admin tab, User section: exact nick to look up.
#[cfg(feature = "cloud")]
pub const ADMIN_USER_NICK: &str = mlc_app_layout::ui::admin_tab::FIELD_USER_NICK;
/// Admin tab, Invites section: nick of the account the invite makes.
#[cfg(feature = "cloud")]
pub const ADMIN_INVITE_NICK: &str = mlc_app_layout::ui::admin_tab::FIELD_INVITE_NICK;
/// Admin tab, Invites section: paid days the invite grants.
#[cfg(feature = "cloud")]
pub const ADMIN_INVITE_DAYS: &str = mlc_app_layout::ui::admin_tab::FIELD_INVITE_DAYS;
/// Admin tab, Invites section: optional note.
#[cfg(feature = "cloud")]
pub const ADMIN_INVITE_NOTE: &str = mlc_app_layout::ui::admin_tab::FIELD_INVITE_NOTE;

/// Inline fast-search text field hosted in the `symbol_selector` toolbar
/// dropdown (symbol-search-compare-inner arc, Wave 2, кусок 4 — owner spec
/// 2026-07-16, `ProfileUiSettings::symbol_quick_search`). Mirrors
/// `TF_FAVORITE_INPUT`'s plumbing exactly: same `draw_input`/
/// `draw_input_cursor` widget hosted over a dropdown row, same
/// `DropdownRenderInfo`-threaded geometry channel, same
/// `update_text_field_geometry` wiring. Live text drives
/// `ChartApp::symbol_quick_edit`'s per-frame result rebuild (no commit
/// validation grammar — any text is a valid substring query, unlike
/// `TF_FAVORITE_INPUT`'s `Timeframe::parse` gate).
pub const SYMBOL_QUICK_SEARCH: &str = "symbol_quick_search";

/// Every fixed-id `TextFieldStore` field declared above, for validating an
/// admin-tier `AgentCommand::UiSetText` field id (owner ruling 2026-09-05:
/// the native control plane on `:17420` may set any of these directly, the
/// same effect as typing into them). Deliberately excludes
/// [`DOM_DEPTH_PCT_PREFIX`], which is a prefix a per-panel id is appended
/// to, not a field id on its own.
pub fn known_field_ids() -> &'static [&'static str] {
    // An array literal cannot switch its elements on a feature, so the list
    // is two slices: the fields every build has, and the server's own.
    const BASE: &[&str] = &[
        HEX_COLOR,
        AGENT_PTY,
        AGENT_CHAT,
        BAR_MODE_PARAM,
        WATERMARK_TEXT,
        SYMBOL_SEARCH,
        INDICATOR_SEARCH,
        COMPARE_SEARCH,
        CHART_BROWSER_SEARCH,
        WATCHLIST_SEARCH,
        WATCHLIST_GROUP_NAME,
        PRESET_NAME_INPUT,
        PRIMITIVE_SETTINGS_TEMPLATE_NAME,
        INDICATOR_SETTINGS_TEMPLATE_NAME,
        COMPARE_SETTINGS_TEMPLATE_NAME,
        CHART_SETTINGS_TEMPLATE_NAME,
        PRIMITIVE_SETTINGS_FIELD,
        INDICATOR_SETTINGS_FIELD,
        CHART_SETTINGS_FIELD,
        COMPARE_SETTINGS_FIELD,
        PRIM_INLINE_TEXT,
        CHROME_TAB_RENAME,
        NEW_PROFILE_NAME,
        PROFILE_RENAME,
        NEW_PASSPHRASE,
        CONFIRM_PASSPHRASE,
        RECOVERY_KEY,
        ALERT_TG_TOKEN,
        CRED_WEBHOOK_URL,
        CRED_ADD_EXCHANGE,
        CRED_ADD_LABEL,
        CRED_ADD_API_KEY,
        CRED_ADD_API_SECRET,
        CRED_ADD_PASSPHRASE,
        TF_FAVORITE_INPUT,
        PARAM_FAVORITE_INPUT,
        SYMBOL_QUICK_SEARCH,
        KEY_LABEL_INPUT,
    ];
    // The server's own fields exist in a build that has the server.
    #[cfg(feature = "cloud")]
    const SERVER: &[&str] = &[
        SHARE_OPEN_INPUT, SHARE_SETTINGS_NICK, CHECKOUT_KEY_INPUT, FRIENDS_NICK, FRIENDS_INVITE_CODE,
        ACCOUNT_NICK, REDEEM_CODE, ADMIN_MINT_DAYS, ADMIN_MINT_COUNT, ADMIN_MINT_NOTE, ADMIN_GRANT_NICK,
        ADMIN_GRANT_DAYS, ADMIN_GRANT_NOTE, ADMIN_USER_NICK, ADMIN_INVITE_NICK, ADMIN_INVITE_DAYS,
        ADMIN_INVITE_NOTE,
        FORUM_TITLE, FORUM_BODY, FORUM_REPLY, FORUM_SEARCH, DM_DRAFT, DM_PEER, DM_CHAT_FILTER,
        DM_GROUP_TITLE, DM_GROUP_MEMBER, DM_CHANNEL_TITLE, DM_CHANNEL_TOPIC, DM_JOIN_QUERY,
        DM_FOLDER_NAME,
    ];
    #[cfg(not(feature = "cloud"))]
    const SERVER: &[&str] = &[];
    static IDS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        let mut ids = Vec::with_capacity(BASE.len() + SERVER.len());
        ids.extend_from_slice(BASE);
        ids.extend_from_slice(SERVER);
        ids
    });
    IDS.as_slice()
}
