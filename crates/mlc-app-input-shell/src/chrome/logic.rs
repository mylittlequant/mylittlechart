//! Chrome geometry logic — pure functions, no platform calls, no RenderContext.

use uzor::WidgetId;
use mlc_core::i18n::{TooltipKey, current_language};
use mlc_core::HeaderAccountDisplay;

use super::types::{
    CHROME_HEIGHT, ChromeContextMenu, ChromeFlavor, ChromeHit, ChromeMenuAction, ChromeState,
};
#[cfg(feature = "cloud")]
use super::types::ChromeUpdate;

// ── Layout constants (mirrored from vello chrome.rs) ─────────────────────────

const BORDER_WIDTH: f64 = 4.0;
const BUTTON_WIDTH: f64 = 46.0;
const CLOSE_WINDOW_BUTTON_WIDTH: f64 = 36.0;
const MASCOT_BUTTON_WIDTH: f64 = 0.0;
const MENU_BUTTON_WIDTH: f64 = 36.0;
const NEW_WINDOW_BUTTON_WIDTH: f64 = 36.0;
const NEW_TAB_BUTTON_WIDTH: f64 = 28.0;
/// Gold "Sign in" text button (Web flavor, cloud builds).
#[cfg(feature = "cloud")]
const LOGIN_BUTTON_WIDTH: f64 = 68.0;
/// The header's user button (owner ruling 2026-09-10, revised same day
/// after review): content-sized — avatar + gap + nick text, plus the
/// toolkit's normal button padding on both sides, exactly like every
/// `auto_btn_width`-sized button elsewhere in the app. No empty space, no
/// chevron. `USER_BUTTON_MAX_WIDTH` is a CEILING, not a fixed width: past it
/// the nick is clipped with the existing ellipsis logic
/// (`fit_text_to_width`, same as the signed-out CTA below), so the button
/// never grows the tab strip out of its slot.
///
/// The button is in every build: a cloud one shows the signed-in account,
/// a serverless one the local profile — the name the person gave it.
const USER_BUTTON_MAX_WIDTH: f64 = 180.0;
/// Avatar circle diameter inside the button (`AvatarAndNick` /
/// `AvatarOnly` modes) — mirrored in render.rs, which draws it.
const USER_BUTTON_AVATAR_D: f64 = 20.0;
/// Padding on BOTH sides of the button's content — the toolkit's
/// own `auto_btn_width`/`ButtonConfig` default `padding_x` (mlc-app-layout's
/// `ui/widgets/button.rs`), reused here so this button sizes by the exact
/// same rule the owner asked for ("the normal button padding").
const USER_BUTTON_PAD: f64 = 8.0;
/// Gap between the avatar circle and the nick text (`AvatarAndNick` mode) —
/// the toolkit's own `ButtonConfig` default icon-to-text gap.
const USER_BUTTON_GAP: f64 = 6.0;
/// `HeaderAccountDisplay::AvatarOnly` button width — a fixed icon-button
/// size (owner spec: "a 28 px button with just the circle"), not derived
/// from `USER_BUTTON_PAD`/`USER_BUTTON_AVATAR_D` (that formula's padding is
/// sized for a padded text button, not a bare icon slot).
const USER_BUTTON_AVATAR_ONLY_WIDTH: f64 = 28.0;
/// The signed-out width: the "Sign in" pill on a cloud build. A serverless
/// build has no account to sign out of — the label is always the local
/// profile's — so there is nothing to size.
#[cfg(feature = "cloud")]
const SIGNED_OUT_BUTTON_WIDTH: f64 = LOGIN_BUTTON_WIDTH;
#[cfg(not(feature = "cloud"))]
const SIGNED_OUT_BUTTON_WIDTH: f64 = 0.0;
/// Icon-sized cloud buttons (Web flavor, cloud builds).
#[cfg(feature = "cloud")]
const CLOUD_ICON_BUTTON_WIDTH: f64 = 30.0;
/// The update control once it has widened into "Restart" — a glyph plus the
/// word, so the strip asks in words rather than hoping a changed icon is read.
#[cfg(feature = "cloud")]
const RESTART_BUTTON_WIDTH: f64 = 84.0;
const TAB_LEFT_MARGIN: f64 = 4.0;
// Real separation between tabs so compressed neighbors never appear to
// touch. Mirrored in render.rs; `fit_tab_widths`'s `reserved` budgets for
// `TAB_GAP * (n - 1)` so widening this takes width away from the tabs
// rather than overflowing the strip.
const TAB_GAP: f64 = 4.0;
const TAB_CLOSE_SIZE: f64 = 16.0;
const TAB_PADDING_H: f64 = 6.0;
/// Width of the "⋯" overflow button shown left of "+" when tabs overflow.
const TAB_OVERFLOW_WIDTH: f64 = 18.0;

// Tab-list dropdown (opened from the "⋯" overflow button).
const TAB_LIST_WIDTH: f64 = 200.0;
const TAB_LIST_ITEM_HEIGHT: f64 = 26.0;
const TAB_LIST_PADDING: f64 = 4.0;

const CONTEXT_MENU_WIDTH: f64 = 160.0;
const CONTEXT_MENU_ITEM_HEIGHT: f64 = 28.0;
const CONTEXT_MENU_PADDING: f64 = 4.0;
const CONTEXT_MENU_ITEMS_LEN: usize = 2;

// ── ButtonPositions ───────────────────────────────────────────────────────────

/// The update control's width for layout, or zero on a build without cloud.
pub(crate) fn positions_update_w(#[allow(unused)] state: &ChromeState) -> f64 {
    #[cfg(feature = "cloud")]
    {
        update_button_width(state.update, state.flavor)
    }
    #[cfg(not(feature = "cloud"))]
    {
        0.0
    }
}

/// How wide the update control is right now, in this flavor.
///
/// The single source both the painter and the hit test read. They keep their
/// own `ButtonPositions` structs, and a width computed twice is a width that
/// eventually disagrees — which in a chrome strip means clicking one button
/// and hitting another.
///
/// Zero means "not drawn": on the desktop an idle updater has nothing to
/// offer, so the slot closes and its neighbours move right. On the web the
/// button is the release catalogue rather than an updater, so it is always
/// there.
#[cfg(feature = "cloud")]
pub(crate) fn update_button_width(update: ChromeUpdate, flavor: ChromeFlavor) -> f64 {
    match (flavor, update) {
        (ChromeFlavor::Web, _) => CLOUD_ICON_BUTTON_WIDTH,
        (_, ChromeUpdate::Idle) => 0.0,
        (_, ChromeUpdate::Restart) => RESTART_BUTTON_WIDTH,
        (_, ChromeUpdate::Working { .. }) | (_, ChromeUpdate::Failed) => CLOUD_ICON_BUTTON_WIDTH,
    }
}

/// Gear (settings) button's width for layout — zero while the user button
/// carries a label: the gear is then hidden and its slot belongs to the
/// widened user button instead (owner ruling 2026-09-10). Only a cloud build
/// signed out has no label, so only there does the gear stand on its own.
/// Same "reads as zero when it doesn't apply" shape
/// [`update_button_width`] already uses for the update control.
pub(crate) fn gear_width(signed_in: bool) -> f64 {
    if signed_in { 0.0 } else { MENU_BUTTON_WIDTH }
}

/// The user button's width — [`SIGNED_OUT_BUTTON_WIDTH`] while signed out
/// on a cloud build (the fixed CTA pill), content-sized while a label is
/// carried per `display` (owner ruling 2026-09-10: no empty space, no
/// chevron): a gear, or avatar + gap + nick, or nick alone, or a bare avatar
/// slot — capped at [`USER_BUTTON_MAX_WIDTH`], past which the nick clips
/// with an ellipsis (`draw_account_button` applies the same cap to decide
/// when to fit).
///
/// `nick_text_w` is the CALLER's already-measured value (`ChromeState::
/// account_nick_text_w`, cached once per frame in `update_tab_widths`) —
/// this function stays pure/measurement-free like the rest of this module,
/// for the same reason [`update_button_width`] takes a resolved width
/// rather than measuring anything itself: the painter and the hit test must
/// always agree, and a width computed twice is a width that can disagree.
pub(crate) fn account_button_width(signed_in: bool, display: HeaderAccountDisplay, nick_text_w: f64) -> f64 {
    if !signed_in {
        return SIGNED_OUT_BUTTON_WIDTH;
    }
    if is_bare_gear(display, nick_text_w) {
        return MENU_BUTTON_WIDTH;
    }
    match display {
        HeaderAccountDisplay::AvatarOnly => USER_BUTTON_AVATAR_ONLY_WIDTH,
        HeaderAccountDisplay::NickOnly => {
            (USER_BUTTON_PAD * 2.0 + nick_text_w).min(USER_BUTTON_MAX_WIDTH)
        }
        // A bare gear never gets here; what is left is avatar and nick.
        HeaderAccountDisplay::Gear | HeaderAccountDisplay::AvatarAndNick => {
            (USER_BUTTON_PAD * 2.0 + USER_BUTTON_AVATAR_D + USER_BUTTON_GAP + nick_text_w)
                .min(USER_BUTTON_MAX_WIDTH)
        }
    }
}

/// Whether the user button is the bare gear: chosen so, or a nick with no
/// name behind it — a profile nobody has named yet has nothing else to show.
/// The layout ([`account_button_width`]) and the painter read it alike.
pub(crate) fn is_bare_gear(display: HeaderAccountDisplay, nick_text_w: f64) -> bool {
    match display {
        HeaderAccountDisplay::Gear => true,
        HeaderAccountDisplay::NickOnly => nick_text_w <= 0.0,
        _ => false,
    }
}

/// [`account_button_width`]'s answer for the CURRENT `state`. It is zero
/// only on a cloud build that is signed out past its CTA — never on a
/// serverless one, where the label is always the local profile's — so
/// `ButtonPositions::compute` (both this file and render.rs's copy) takes a
/// single plain `f64`.
pub(crate) fn positions_account_w(state: &ChromeState) -> f64 {
    account_button_width(state.account_label.is_some(), state.header_account_display, state.account_nick_text_w)
}

struct ButtonPositions {
    close_x: f64,
    maximize_x: f64,
    minimize_x: f64,
    close_window_left: f64,
    mascot_left: f64,
    menu_left: f64,
    new_window_left: f64,
    /// Left edge of the user button (the "Sign in" pill on a cloud build
    /// that is signed out).
    login_left: f64,
    /// Download button (cloud builds).
    #[cfg(feature = "cloud")]
    download_left: f64,
    /// News button (cloud builds).
    #[cfg(feature = "cloud")]
    news_left: f64,
}

impl ButtonPositions {
    /// `update_w` is [`update_button_width`]'s answer — zero when the
    /// update control is not drawn, which closes its slot up. `signed_in`
    /// closes the gear's own slot the same way (via [`gear_width`]) and
    /// `account_w` — [`positions_account_w`]'s answer — sizes the user
    /// button into it (content-sized, owner ruling 2026-09-10).
    fn compute(
        width: f64,
        flavor: ChromeFlavor,
        #[allow(unused)] update_w: f64,
        signed_in: bool,
        account_w: f64,
    ) -> Self {
        let close_x           = width - BUTTON_WIDTH;
        let maximize_x        = width - BUTTON_WIDTH * 2.0;
        let minimize_x        = width - BUTTON_WIDTH * 3.0;
        let close_window_left = minimize_x - CLOSE_WINDOW_BUTTON_WIDTH;
        let mascot_left       = close_window_left - MASCOT_BUTTON_WIDTH;
        let gear_w            = gear_width(signed_in);
        let new_window_left   = match flavor {
            ChromeFlavor::Native => mascot_left - gear_w - NEW_WINDOW_BUTTON_WIDTH,
            ChromeFlavor::Web => 0.0,
        };
        let menu_left = match flavor {
            ChromeFlavor::Native => mascot_left - gear_w,
            // Web: the gear is the rightmost button (mirrors render.rs) —
            // zero-width while signed in, which is what hides it.
            ChromeFlavor::Web => width - gear_w,
        };
        // The user button, left of the window controls on Native and of
        // the gear on Web.
        let login_left = match flavor {
            ChromeFlavor::Web => menu_left - account_w,
            ChromeFlavor::Native => new_window_left - account_w,
        };
        // Cloud builds carry on right-to-left — Download, then News. Native
        // and Web share this cluster: News is server-published content,
        // unrelated to whether the surface is a tab or a window, and
        // Download is the same release manifest the in-process updater
        // already reads, re-verbed on native from "download a binary" to
        // "install this update".
        //
        // The Download slot is `update_w` wide — zero when the updater is
        // idle, `RESTART_BUTTON_WIDTH` while a restart is pending. This MUST
        // stay identical to render.rs's `ButtonPositions::compute`: the
        // painter places News/Download by the real width, and a hit test or
        // `tabs_right_limit` computed on a fixed width puts every band 54px
        // off whenever the control widens into "Restart" (owner hit exactly
        // this 2026-09-04: Restart's left half opened the blog, and the tab
        // strip ran under the widened button instead of collapsing).
        #[cfg(feature = "cloud")]
        let (download_left, news_left) = (login_left - update_w, login_left - update_w - CLOUD_ICON_BUTTON_WIDTH);
        Self {
            close_x, maximize_x, minimize_x, close_window_left, mascot_left,
            menu_left, new_window_left,
            login_left,
            #[cfg(feature = "cloud")]
            download_left,
            #[cfg(feature = "cloud")]
            news_left,
        }
    }
}

// ── Tab strip layout ──────────────────────────────────────────────────────────

/// Smallest width a tab compresses to when the strip runs out of room.
///
/// Derived, not picked: the natural-width formula is `TAB_PADDING_H + text +
/// TAB_CLOSE_SIZE + TAB_PADDING_H` (see `tab_width_from_text`) — insets on
/// both sides plus the × control. The floor keeps that same shape but swaps
/// the measured `text` for a minimum readable name budget of its own: at
/// least twice `TAB_CLOSE_SIZE`, so a floored tab still shows a couple of
/// legible characters beside the × instead of next to nothing.
/// `2 * TAB_PADDING_H + 3 * TAB_CLOSE_SIZE` = 2*6 + 3*16 = 60.
pub const MIN_TAB_WIDTH: f64 = 2.0 * TAB_PADDING_H + 3.0 * TAB_CLOSE_SIZE;

/// Right edge of the tab strip: the left edge of the right-side control
/// group (window controls on Native, cloud icons + gear on Web). The tab
/// strip is everything between TAB_LEFT_MARGIN and this line — the buttons
/// are static, the tabs are dynamic and shrink to fit whatever is left.
pub fn tabs_right_limit(width: f64, state: &ChromeState) -> f64 {
    let flavor = state.flavor;
    let bp = ButtonPositions::compute(
        width, flavor, positions_update_w(state), state.account_label.is_some(), positions_account_w(state),
    );
    match flavor {
        ChromeFlavor::Native => {
            #[cfg(feature = "cloud")]
            { bp.news_left }
            #[cfg(not(feature = "cloud"))]
            { bp.login_left }
        }
        ChromeFlavor::Web => {
            #[cfg(feature = "cloud")]
            { bp.news_left }
            #[cfg(not(feature = "cloud"))]
            { bp.login_left }
        }
    }
}

/// Compress `state.tab_widths` so the whole strip fits left of the
/// right-side controls: the "+" button must always stay visible. Past the
/// floor the strip stays wider than the window and scrolls instead (see
/// `scroll_tab_strip`) — tabs never shrink below the floor and never slide
/// under the buttons.
///
/// When everything fits, each tab keeps its natural (text-measured) width.
/// On overflow they equalize — equal share of `available`, floored at
/// `MIN_TAB_WIDTH` — so a long rename cannot leave its neighbors permanently
/// squeezed. While a tab is being renamed live it keeps its natural width
/// (so the typed name stays fully visible) and the rest share what is left.
pub fn fit_tab_widths(state: &mut ChromeState, width: f64) {
    let n = state.tab_widths.len();
    if n == 0 {
        return;
    }
    let limit = tabs_right_limit(width, state);
    let reserved = TAB_LEFT_MARGIN
        + TAB_GAP * (n as f64 - 1.0).max(0.0)
        + 1.0                    // separator before "+"
        + NEW_TAB_BUTTON_WIDTH
        + 4.0;                   // breathing room before the controls
    let available = (limit - reserved).max(MIN_TAB_WIDTH);
    let natural: f64 = state.tab_widths.iter().sum();
    if natural <= available {
        return;
    }
    if let Some(ri) = state.renaming_tab {
        if ri < n {
            let live = state.tab_widths[ri].max(MIN_TAB_WIDTH);
            let rest_n = n - 1;
            if rest_n == 0 {
                state.tab_widths[ri] = live;
                return;
            }
            let rest_avail = (available - live).max(0.0);
            let each = (rest_avail / rest_n as f64).max(MIN_TAB_WIDTH);
            for (i, w) in state.tab_widths.iter_mut().enumerate() {
                if i == ri {
                    *w = live;
                } else {
                    *w = each;
                }
            }
            return;
        }
    }
    let each = (available / n as f64).max(MIN_TAB_WIDTH);
    for w in state.tab_widths.iter_mut() {
        *w = each;
    }
}

/// How much of the strip is hidden to the right (0 when everything fits).
pub fn max_tab_scroll(state: &ChromeState, width: f64) -> f64 {
    let n = state.tab_widths.len();
    if n == 0 {
        return 0.0;
    }
    let limit = tabs_right_limit(width, state);
    let strip_w = limit - TAB_LEFT_MARGIN - 1.0 - NEW_TAB_BUTTON_WIDTH - 4.0;
    let natural: f64 = state.tab_widths.iter().sum::<f64>()
        + TAB_GAP * (n as f64 - 1.0).max(0.0);
    (natural - strip_w).max(0.0)
}

/// Scroll the tab strip horizontally by `delta` px (wheel over the chrome).
/// Positive delta reveals tabs hidden to the right. Clamped both ends.
pub fn scroll_tab_strip(state: &mut ChromeState, width: f64, delta: f64) {
    let max = max_tab_scroll(state, width);
    state.tab_scroll = (state.tab_scroll + delta).clamp(0.0, max);
}

/// Cloud button hit-test — Sign in / Download / News occupy the same
/// bp-relative bands on both flavors; the Sign-in band's upper edge is the
/// one thing that differs (it butts against `new_window_left` on Native,
/// `menu_left` on Web), so that bound stays a caller-supplied parameter.
/// Written once because the two flavor arms of `hit_test` used to carry this
/// chain twice, byte-for-byte — exactly the kind of duplication that let
/// `draw_account_button`'s two copies (render.rs) silently disagree.
#[cfg(feature = "cloud")]
fn cloud_button_hit_test(x: f64, bp: &ButtonPositions, login_upper: f64) -> Option<ChromeHit> {
    if x >= bp.login_left && x < login_upper { return Some(ChromeHit::LoginButton); }
    if x >= bp.download_left && x < bp.login_left { return Some(ChromeHit::DownloadButton); }
    if x >= bp.news_left && x < bp.download_left { return Some(ChromeHit::NewsButton); }
    None
}

// ── hit_test ──────────────────────────────────────────────────────────────────

pub fn hit_test(x: f64, y: f64, width: f64, height: f64, state: &ChromeState) -> ChromeHit {
    // Resize edges only make sense in native (resizable) windows.
    if state.flavor == ChromeFlavor::Native {
        let in_top    = y < BORDER_WIDTH;
        let in_bottom = y >= height - BORDER_WIDTH;
        let in_left   = x < BORDER_WIDTH;
        let in_right  = x >= width - BORDER_WIDTH;

        if in_top && in_left  { return ChromeHit::ResizeTopLeft; }
        if in_top && in_right { return ChromeHit::ResizeTopRight; }
        if in_bottom && in_left  { return ChromeHit::ResizeBottomLeft; }
        if in_bottom && in_right { return ChromeHit::ResizeBottomRight; }
        if in_top    { return ChromeHit::ResizeTop; }
        if in_bottom { return ChromeHit::ResizeBottom; }
        if in_left   { return ChromeHit::ResizeLeft; }
        if in_right  { return ChromeHit::ResizeRight; }
    }

    if y < CHROME_HEIGHT {
        let signed_in = state.account_label.is_some();
        let bp = ButtonPositions::compute(
            width, state.flavor, positions_update_w(state), signed_in, positions_account_w(state),
        );

        match state.flavor {
            ChromeFlavor::Native => {
                if x >= bp.close_x          { return ChromeHit::CloseButton; }
                if x >= bp.maximize_x       { return ChromeHit::MaximizeButton; }
                if x >= bp.minimize_x       { return ChromeHit::MinimizeButton; }
                if x >= bp.close_window_left && x < bp.minimize_x        { return ChromeHit::CloseWindowButton; }
                if x >= bp.mascot_left       && x < bp.close_window_left { return ChromeHit::MascotButton; }
                // Hidden while signed in (owner ruling 2026-09-10) — its
                // slot then belongs to the widened account button; the
                // band is empty anyway once `gear_width` is zero (menu_left
                // == mascot_left), this guard just says so explicitly.
                if !signed_in && x >= bp.menu_left && x < bp.mascot_left { return ChromeHit::MenuButton; }
                if x >= bp.new_window_left   && x < bp.menu_left         { return ChromeHit::NewWindowButton; }
                // The user button stands in every build; on a cloud one the
                // shared helper below already covers its band.
                #[cfg(not(feature = "cloud"))]
                if x >= bp.login_left && x < bp.new_window_left {
                    return ChromeHit::LoginButton;
                }
                #[cfg(feature = "cloud")]
                if let Some(hit) = cloud_button_hit_test(x, &bp, bp.new_window_left) {
                    return hit;
                }
            }
            ChromeFlavor::Web => {
                // Web: gear is rightmost; cloud builds add the cloud
                // buttons. Hidden while signed in (owner ruling 2026-09-10) —
                // see the Native arm's comment above.
                if !signed_in && x >= bp.menu_left { return ChromeHit::MenuButton; }
                #[cfg(not(feature = "cloud"))]
                if x >= bp.login_left && x < bp.menu_left {
                    return ChromeHit::LoginButton;
                }
                #[cfg(feature = "cloud")]
                if let Some(hit) = cloud_button_hit_test(x, &bp, bp.menu_left) {
                    return hit;
                }
            }
        }

        // Tabs — the strip scrolls horizontally (state.tab_scroll) when it
        // overflows; zones are clamped to the visible strip so a tab clipped
        // at either edge doesn't get phantom hits outside it.
        let strip_limit = tabs_right_limit(width, state);

        // "⋯" overflow button, immediately left of "+" (rendered on top of
        // the clipped strip, so it wins over the tab zone beneath it).
        let plus_left = (tab_strip_end_x(state) - state.tab_scroll)
            .min(strip_limit - NEW_TAB_BUTTON_WIDTH);
        if max_tab_scroll(state, width) > 0.5
            && x >= plus_left - TAB_OVERFLOW_WIDTH && x < plus_left
        {
            return ChromeHit::TabOverflow;
        }

        let mut cursor = TAB_LEFT_MARGIN - state.tab_scroll;
        // When the strip overflows, tabs end at the "⋯" button — no slivers
        // of tab may peek (or hit-test) between "⋯"/"+" and the tab area.
        let tab_area_right = if max_tab_scroll(state, width) > 0.5 {
            plus_left - TAB_OVERFLOW_WIDTH
        } else {
            strip_limit
        };
        for (i, tw) in state.tab_widths.iter().enumerate() {
            let tab_right = cursor + tw;
            let vis_left = cursor.max(TAB_LEFT_MARGIN);
            let vis_right = tab_right.min(tab_area_right);
            if x >= vis_left && x < vis_right {
                // While a tab is being renamed inline its whole body is the
                // text field — the close × is hidden (render.rs), so it is
                // not hit-tested either.
                if state.renaming_tab == Some(i) {
                    return ChromeHit::Tab(i);
                }
                // Close × is drawn only while the tab is hovered (render.rs),
                // so its zone is hit-tested only then — an invisible button
                // must not eat clicks. The hover always registers one frame
                // earlier than the click, so this never misfires.
                let tab_hovered = matches!(state.hovered,
                    ChromeHit::Tab(h) | ChromeHit::TabClose(h) | ChromeHit::TabRename(h) if h == i);
                if tab_hovered && x >= tab_right - TAB_CLOSE_SIZE {
                    return ChromeHit::TabClose(i);
                }
                return ChromeHit::Tab(i);
            }
            cursor = tab_right + TAB_GAP;
        }

        // "+" button — always pinned inside the tab strip, never pushed
        // under the right-side controls (render.rs clamps it the same way).
        let cursor = cursor.min(strip_limit - NEW_TAB_BUTTON_WIDTH);
        let new_tab_right = cursor + NEW_TAB_BUTTON_WIDTH;
        if x >= cursor && x < new_tab_right {
            return ChromeHit::NewTabButton;
        }

        return ChromeHit::Caption;
    }

    ChromeHit::None
}

// ── Tooltip helpers ───────────────────────────────────────────────────────────

fn tooltip_for_hit(hit: ChromeHit, is_maximized: bool) -> Option<&'static str> {
    let lang = current_language();
    match hit {
        ChromeHit::CloseButton       => Some(TooltipKey::CloseApp.get(lang)),
        ChromeHit::CloseWindowButton => Some(TooltipKey::CloseWindow.get(lang)),
        ChromeHit::MinimizeButton    => Some(TooltipKey::Minimize.get(lang)),
        ChromeHit::MaximizeButton    => {
            if is_maximized {
                Some(TooltipKey::Restore.get(lang))
            } else {
                Some(TooltipKey::Maximize.get(lang))
            }
        }
        ChromeHit::NewWindowButton   => Some(TooltipKey::NewWindow.get(lang)),
        ChromeHit::MenuButton        => Some(TooltipKey::Menu.get(lang)),
        ChromeHit::NewTabButton      => Some(TooltipKey::NewTab.get(lang)),
        ChromeHit::TabClose(_)       => Some(TooltipKey::CloseTab.get(lang)),
        _ => None,
    }
}

fn widget_id_for_hit(hit: ChromeHit) -> Option<&'static str> {
    match hit {
        ChromeHit::CloseButton       => Some("chrome_close_app"),
        ChromeHit::CloseWindowButton => Some("chrome_close_window"),
        ChromeHit::MinimizeButton    => Some("chrome_minimize"),
        ChromeHit::MaximizeButton    => Some("chrome_maximize"),
        ChromeHit::NewWindowButton   => Some("chrome_new_window"),
        ChromeHit::MenuButton        => Some("chrome_menu"),
        ChromeHit::NewTabButton      => Some("chrome_new_tab"),
        ChromeHit::TabClose(_)       => Some("chrome_close_tab"),
        _ => None,
    }
}

/// Update chrome tooltip state. Call every frame when the cursor is in the chrome area.
pub fn update_tooltip(state: &mut ChromeState, cursor_x: f64, cursor_y: f64, time_ms: f64) {
    let hit = state.hovered;

    let widget_id = widget_id_for_hit(hit).map(WidgetId::from);
    // Window-chrome buttons (close/minimize/menu/...) never sit behind a
    // chart-toolbar dropdown — no suppression applies here.
    state.tooltip.update(widget_id.clone(), time_ms, false);

    if let (Some(wid), Some(text)) = (widget_id, tooltip_for_hit(hit, state.is_maximized)) {
        state.tooltip.request_tooltip(wid, text.to_string(), (cursor_x, cursor_y), time_ms);
    }
}

// ── Context menu ──────────────────────────────────────────────────────────────

/// Hit-test the chrome context menu. Returns the action if a menu item was clicked.
pub fn context_menu_hit_test(menu: &ChromeContextMenu, x: f64, y: f64) -> Option<ChromeMenuAction> {
    if !menu.open { return None; }

    let item_count = CONTEXT_MENU_ITEMS_LEN as f64;
    let menu_h = CONTEXT_MENU_PADDING * 2.0 + item_count * CONTEXT_MENU_ITEM_HEIGHT;

    if x < menu.x || x >= menu.x + CONTEXT_MENU_WIDTH || y < menu.y || y >= menu.y + menu_h {
        return None;
    }

    let rel_y = y - menu.y - CONTEXT_MENU_PADDING;
    if rel_y < 0.0 { return None; }
    let idx = (rel_y / CONTEXT_MENU_ITEM_HEIGHT) as usize;

    match idx {
        0 => Some(ChromeMenuAction::CloseWindow),
        1 => Some(ChromeMenuAction::DeleteWindow),
        _ => None,
    }
}

/// Update the hovered index based on mouse position.
pub fn context_menu_hover(menu: &mut ChromeContextMenu, x: f64, y: f64) {
    if !menu.open {
        menu.hovered_index = -1;
        return;
    }

    let item_count = CONTEXT_MENU_ITEMS_LEN as f64;
    let menu_h = CONTEXT_MENU_PADDING * 2.0 + item_count * CONTEXT_MENU_ITEM_HEIGHT;

    if x < menu.x || x >= menu.x + CONTEXT_MENU_WIDTH || y < menu.y || y >= menu.y + menu_h {
        menu.hovered_index = -1;
        return;
    }

    let rel_y = y - menu.y - CONTEXT_MENU_PADDING;
    if rel_y < 0.0 {
        menu.hovered_index = -1;
        return;
    }
    let idx = (rel_y / CONTEXT_MENU_ITEM_HEIGHT) as i32;
    if idx < CONTEXT_MENU_ITEMS_LEN as i32 {
        menu.hovered_index = idx;
    } else {
        menu.hovered_index = -1;
    }
}

// ── Tab strip helpers ─────────────────────────────────────────────────────────

/// Returns the x coordinate of the left edge of the + button — after the
/// (scrolled) tabs, pinned inside the strip when they overflow.
pub fn new_tab_button_x(state: &ChromeState, width: f64) -> f64 {
    let limit = tabs_right_limit(width, state);
    (tab_strip_end_x(state) - state.tab_scroll).min(limit - NEW_TAB_BUTTON_WIDTH)
}

fn tab_strip_end_x(state: &ChromeState) -> f64 {
    let mut cursor = TAB_LEFT_MARGIN;
    for tw in &state.tab_widths {
        cursor += tw + TAB_GAP;
    }
    cursor
}

/// Geometry of the tab-list dropdown (opened from the "⋯" overflow button):
/// right-aligned under the "+"/"⋯" cluster, just below the chrome strip.
pub fn tab_list_rect(state: &ChromeState, width: f64) -> (f64, f64, f64, f64) {
    let limit = tabs_right_limit(width, state);
    let plus_left = (tab_strip_end_x(state) - state.tab_scroll)
        .min(limit - NEW_TAB_BUTTON_WIDTH);
    let h = TAB_LIST_PADDING * 2.0 + state.tabs.len() as f64 * TAB_LIST_ITEM_HEIGHT;
    let x = (plus_left + NEW_TAB_BUTTON_WIDTH - TAB_LIST_WIDTH).max(4.0);
    (x, CHROME_HEIGHT, TAB_LIST_WIDTH, h)
}

/// Hit-test the open tab-list dropdown: Some(tab index) on a row, None
/// outside. Coordinates are window-space (same as `hit_test`).
pub fn tab_list_hit_test(state: &ChromeState, x: f64, y: f64, width: f64) -> Option<usize> {
    if !state.tab_list_open {
        return None;
    }
    let (mx, my, mw, mh) = tab_list_rect(state, width);
    if x < mx || x >= mx + mw || y < my || y >= my + mh {
        return None;
    }
    let idx = ((y - my - TAB_LIST_PADDING) / TAB_LIST_ITEM_HEIGHT) as usize;
    if idx < state.tabs.len() {
        Some(idx)
    } else {
        None
    }
}

/// How far the pointer may stray from the open tab list before it closes.
///
/// A dropdown that opens on hover has to close on leave, or it stays over the
/// chart until something unrelated is clicked — owner, 2026-09-03: "залипает".
/// The slack keeps a hand that clips a boundary by a pixel from flickering it
/// shut on the way in.
const TAB_LIST_LEAVE_SLACK: f64 = 10.0;

/// Whether the open tab-list dropdown should close for a pointer at `(x, y)`.
///
/// The live region is the panel, inflated by [`TAB_LIST_LEAVE_SLACK`] and
/// extended up to the top of the window. The extension is what makes the
/// journey from the "⋯" button down into the list continuous: the button sits
/// in the chrome strip above the panel and inside its horizontal span, so
/// without it the pointer would leave the region the instant it left the
/// button, closing the very list it just opened.
pub fn tab_list_should_close(state: &ChromeState, x: f64, y: f64, width: f64) -> bool {
    if !state.tab_list_open {
        return false;
    }
    let (mx, my, mw, mh) = tab_list_rect(state, width);
    x < mx - TAB_LIST_LEAVE_SLACK
        || x > mx + mw + TAB_LIST_LEAVE_SLACK
        || y < -TAB_LIST_LEAVE_SLACK
        || y > my + mh + TAB_LIST_LEAVE_SLACK
}

/// Update the hovered row of the open tab-list dropdown.
pub fn tab_list_hover(state: &mut ChromeState, x: f64, y: f64, width: f64) {
    state.tab_list_hovered = tab_list_hit_test(state, x, y, width).map(|i| i as i32).unwrap_or(-1);
}

// ── Account menu (under the header avatar) ────────────────────────────────────

/// Width of the account menu.
pub const ACCOUNT_MENU_WIDTH: f64 = 210.0;
/// Height of one account-menu row.
pub const ACCOUNT_MENU_ITEM_HEIGHT: f64 = 28.0;
/// Padding above the first and below the last account-menu row.
pub const ACCOUNT_MENU_PADDING: f64 = 4.0;

/// What a row of the account menu does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountMenuItem {
    /// Open the checkout modal on the plans ("Upgrade / Plans").
    UpgradePlans,
    /// Open User Settings on the Account tab.
    AccountSettings,
}

impl AccountMenuItem {
    /// The rows, top to bottom.
    pub const ALL: [AccountMenuItem; 2] = [AccountMenuItem::UpgradePlans, AccountMenuItem::AccountSettings];
}

/// Geometry of the account menu: `(x, y, w, h)` in window space, right-aligned
/// with the account button and just below the chrome strip. Cloud builds only:
/// the account button does not exist without them.
#[cfg(feature = "cloud")]
pub fn account_menu_rect(state: &ChromeState, width: f64) -> (f64, f64, f64, f64) {
    let signed_in = state.account_label.is_some();
    let bp = ButtonPositions::compute(
        width, state.flavor, positions_update_w(state), signed_in, positions_account_w(state),
    );
    let right = bp.login_left + positions_account_w(state);
    let h = ACCOUNT_MENU_PADDING * 2.0 + AccountMenuItem::ALL.len() as f64 * ACCOUNT_MENU_ITEM_HEIGHT;
    let x = (right - ACCOUNT_MENU_WIDTH).max(4.0);
    (x, CHROME_HEIGHT, ACCOUNT_MENU_WIDTH, h)
}

/// Which row of the open account menu `(x, y)` is on, if any.
#[cfg(feature = "cloud")]
pub fn account_menu_hit_test(state: &ChromeState, x: f64, y: f64, width: f64) -> Option<AccountMenuItem> {
    if !state.account_menu_open {
        return None;
    }
    let (mx, my, mw, mh) = account_menu_rect(state, width);
    if x < mx || x >= mx + mw || y < my || y >= my + mh {
        return None;
    }
    let idx = ((y - my - ACCOUNT_MENU_PADDING) / ACCOUNT_MENU_ITEM_HEIGHT).floor();
    if idx < 0.0 {
        return None;
    }
    AccountMenuItem::ALL.get(idx as usize).copied()
}

/// Update the hovered row of the open account menu.
#[cfg(feature = "cloud")]
pub fn account_menu_hover(state: &mut ChromeState, x: f64, y: f64, width: f64) {
    state.account_menu_hovered = account_menu_hit_test(state, x, y, width)
        .and_then(|item| AccountMenuItem::ALL.iter().position(|i| *i == item))
        .map(|i| i as i32)
        .unwrap_or(-1);
}

/// Scroll the strip so tab `idx` is fully visible (used when a tab is
/// activated from the overflow list — it may be scrolled out of view).
pub fn scroll_tab_into_view(state: &mut ChromeState, width: f64, idx: usize) {
    if idx >= state.tab_widths.len() {
        return;
    }
    let limit = tabs_right_limit(width, state);
    let visible_right = limit - NEW_TAB_BUTTON_WIDTH - TAB_OVERFLOW_WIDTH - 5.0;
    let mut left = TAB_LEFT_MARGIN;
    for w in state.tab_widths.iter().take(idx) {
        left += w + TAB_GAP;
    }
    let right = left + state.tab_widths[idx];
    let cur_left = left - state.tab_scroll;
    let cur_right = right - state.tab_scroll;
    if cur_right > visible_right {
        scroll_tab_strip(state, width, cur_right - visible_right);
    } else if cur_left < TAB_LEFT_MARGIN {
        scroll_tab_strip(state, width, cur_left - TAB_LEFT_MARGIN);
    }
}

/// Left edge (window x, scroll applied) of tab `idx`.
pub fn tab_left_x(state: &ChromeState, idx: usize) -> f64 {
    let mut cursor = TAB_LEFT_MARGIN - state.tab_scroll;
    for w in state.tab_widths.iter().take(idx) {
        cursor += w + TAB_GAP;
    }
    cursor
}

/// Insertion index for a tab dropped at cursor x (window space): the count
/// of resting tabs whose MIDPOINT lies left of x. Range 0..=len.
pub fn tab_drop_index(state: &ChromeState, x: f64) -> usize {
    let mut cursor = TAB_LEFT_MARGIN - state.tab_scroll;
    let mut idx = 0;
    for w in &state.tab_widths {
        if x > cursor + w / 2.0 {
            idx += 1;
        }
        cursor += w + TAB_GAP;
    }
    idx
}

/// Pre-compute tab widths from raw pixel measurements.
/// Caller (vello shell) measures text with `dyn RenderContext` and passes widths here.
pub fn apply_tab_widths(state: &mut ChromeState, widths: Vec<f64>) {
    state.tab_widths = widths;
}

/// Returns the expected tab text for width calculation — vello shell uses this
/// to know which strings to measure.
pub fn tab_names(state: &ChromeState) -> impl Iterator<Item = &str> {
    state.tabs.iter().map(|t| t.name.as_str())
}

/// Compute the raw tab width from a measured text width (mirrors vello chrome logic).
pub fn tab_width_from_text(text_w: f64) -> f64 {
    TAB_PADDING_H + text_w + TAB_CLOSE_SIZE + TAB_PADDING_H
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::types::{ChromeFlavor, ChromeState};

    fn overflow_state(widths: Vec<f64>, renaming: Option<usize>) -> (ChromeState, f64) {
        let mut state = ChromeState::new("t");
        state.flavor = ChromeFlavor::Native;
        state.tab_widths = widths;
        state.renaming_tab = renaming;
        // Wide enough that MIN_TAB_WIDTH * n still fits, but the natural
        // sum does not — equalize (not the floor) is the interesting path.
        (state, 1200.0)
    }

    #[test]
    fn fit_keeps_natural_when_everything_fits() {
        let (mut state, width) = overflow_state(vec![80.0, 90.0, 100.0], None);
        fit_tab_widths(&mut state, width);
        assert_eq!(state.tab_widths, vec![80.0, 90.0, 100.0]);
    }

    #[test]
    fn fit_equalizes_on_overflow_after_rename() {
        let (mut state, width) = overflow_state(vec![300.0, 300.0, 300.0, 500.0], None);
        let before: f64 = state.tab_widths.iter().sum();
        fit_tab_widths(&mut state, width);
        let after: f64 = state.tab_widths.iter().sum();
        assert!(after < before, "overflow must shrink the strip");
        let first = state.tab_widths[0];
        for w in &state.tab_widths {
            assert!((w - first).abs() < 0.001, "overflow equalizes, got {:?}", state.tab_widths);
            assert!(*w >= MIN_TAB_WIDTH);
        }
    }

    #[test]
    fn fit_keeps_live_rename_natural_and_equalizes_neighbors() {
        let (mut state, width) = overflow_state(vec![300.0, 300.0, 300.0, 500.0], Some(3));
        fit_tab_widths(&mut state, width);
        assert!((state.tab_widths[3] - 500.0).abs() < 0.001, "live tab keeps natural");
        let rest = &state.tab_widths[..3];
        assert!((rest[0] - rest[1]).abs() < 0.001);
        assert!((rest[1] - rest[2]).abs() < 0.001);
        assert!(rest[0] >= MIN_TAB_WIDTH);
        assert!(rest[0] < 300.0, "neighbors give up width so the live tab can stay natural");
    }
}

#[cfg(all(test, feature = "cloud"))]
mod cloud_tests {
    use super::*;
    use crate::chrome::types::{ChromeFlavor, ChromeState, ChromeUpdate};

    fn native_state(update: ChromeUpdate) -> ChromeState {
        let mut state = ChromeState::new("t");
        state.flavor = ChromeFlavor::Native;
        state.update = update;
        state
    }

    /// The account menu hangs under the avatar: right edge on the account
    /// button's right edge, first row "Upgrade / Plans", second the account
    /// settings, and only while open.
    #[test]
    fn the_account_menu_sits_under_the_avatar_and_hit_tests_its_rows() {
        let width = 1200.0;
        let mut state = native_state(ChromeUpdate::Idle);
        state.account_label = Some("Al".to_string());
        state.account_nick_text_w = 12.0;

        assert_eq!(account_menu_hit_test(&state, 1000.0, 40.0, width), None, "closed: nothing to hit");

        state.account_menu_open = true;
        let (mx, my, mw, mh) = account_menu_rect(&state, width);
        assert_eq!(my, CHROME_HEIGHT, "just below the chrome strip");
        let bp = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&state), true, positions_account_w(&state),
        );
        let button_right = bp.login_left + positions_account_w(&state);
        assert!((mx + mw - button_right).abs() < 0.001, "right-aligned with the account button");
        assert_eq!(mh, ACCOUNT_MENU_PADDING * 2.0 + 2.0 * ACCOUNT_MENU_ITEM_HEIGHT);

        let first = my + ACCOUNT_MENU_PADDING + ACCOUNT_MENU_ITEM_HEIGHT / 2.0;
        let second = first + ACCOUNT_MENU_ITEM_HEIGHT;
        assert_eq!(account_menu_hit_test(&state, mx + 10.0, first, width), Some(AccountMenuItem::UpgradePlans));
        assert_eq!(account_menu_hit_test(&state, mx + 10.0, second, width), Some(AccountMenuItem::AccountSettings));
        assert_eq!(account_menu_hit_test(&state, mx - 5.0, first, width), None, "left of the menu");
        assert_eq!(account_menu_hit_test(&state, mx + 10.0, my + mh + 2.0, width), None, "below the menu");

        account_menu_hover(&mut state, mx + 10.0, second, width);
        assert_eq!(state.account_menu_hovered, 1);
        account_menu_hover(&mut state, 5.0, 500.0, width);
        assert_eq!(state.account_menu_hovered, -1);
    }

    #[test]
    fn restart_widens_download_slot_and_moves_tabs_limit_left() {
        let width = 1200.0;
        let idle = native_state(ChromeUpdate::Idle);
        let restart = native_state(ChromeUpdate::Restart);
        let idle_limit = tabs_right_limit(width, &idle);
        let restart_limit = tabs_right_limit(width, &restart);
        assert!(
            (idle_limit - restart_limit - RESTART_BUTTON_WIDTH).abs() < 0.001,
            "Restart must push the tab strip's right limit left by the widened button"
        );
    }

    #[test]
    fn hit_test_matches_painted_restart_geometry() {
        let width = 1200.0;
        let height = 800.0;
        let state = native_state(ChromeUpdate::Restart);
        // Same geometry render.rs paints: Restart spans
        // [login_left - RESTART_BUTTON_WIDTH, login_left).
        let bp = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&state), false, positions_account_w(&state),
        );
        assert!((bp.login_left - bp.download_left - RESTART_BUTTON_WIDTH).abs() < 0.001);
        // Both edges of the painted Restart button must hit Download — the
        // left half used to fall through to News (owner, 2026-09-04).
        assert_eq!(hit_test(bp.download_left + 1.0, 10.0, width, height, &state), ChromeHit::DownloadButton);
        assert_eq!(hit_test(bp.login_left - 1.0, 10.0, width, height, &state), ChromeHit::DownloadButton);
        // The News button painted one icon-slot left of the widened control
        // must hit News.
        let news_mid = bp.download_left - CLOUD_ICON_BUTTON_WIDTH / 2.0;
        assert_eq!(hit_test(news_mid, 10.0, width, height, &state), ChromeHit::NewsButton);
    }

    #[test]
    fn idle_closes_the_download_slot_for_hit_test_and_tabs_alike() {
        let width = 1200.0;
        let height = 800.0;
        let state = native_state(ChromeUpdate::Idle);
        let bp = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&state), false, positions_account_w(&state),
        );
        // No update control drawn: News butts directly against Sign in, and a
        // click on the painted News button hits News, not a phantom Download.
        assert!((bp.login_left - bp.news_left - CLOUD_ICON_BUTTON_WIDTH).abs() < 0.001);
        let news_mid = bp.login_left - CLOUD_ICON_BUTTON_WIDTH / 2.0;
        assert_eq!(hit_test(news_mid, 10.0, width, height, &state), ChromeHit::NewsButton);
    }

    /// Owner report 2026-09-05, revised 2026-09-10: the button is now
    /// content-sized (avatar + gap + nick, capped at
    /// [`USER_BUTTON_MAX_WIDTH`]) rather than a fixed width — so a nick
    /// length change BELOW the cap DOES move the button (the whole point of
    /// "no empty space"). What must still never move is the tab strip once
    /// the nick is long enough to hit the cap: two different nicks that
    /// BOTH exceed it produce the identical capped width and the identical
    /// tab-strip right limit, however much further one overshoots the other.
    #[test]
    fn long_account_label_does_not_widen_button_or_move_tabs_limit() {
        let width = 1200.0;
        let mut long = native_state(ChromeUpdate::Idle);
        long.account_label = Some("a".repeat(24));
        long.account_nick_text_w = 500.0; // comfortably past the cap
        let mut longer = native_state(ChromeUpdate::Idle);
        longer.account_label = Some("a".repeat(80));
        longer.account_nick_text_w = 5000.0; // absurdly past the cap

        let long_limit = tabs_right_limit(width, &long);
        let longer_limit = tabs_right_limit(width, &longer);
        assert_eq!(
            long_limit, longer_limit,
            "once the nick is past the cap, overshooting it further must not move the tab strip's right limit"
        );

        let bp_long = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&long), true, positions_account_w(&long),
        );
        let bp_longer = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&longer), true, positions_account_w(&longer),
        );
        let button_w_long = bp_long.new_window_left - bp_long.login_left;
        let button_w_longer = bp_longer.new_window_left - bp_longer.login_left;
        assert!(
            (button_w_long - button_w_longer).abs() < 0.001,
            "account button width must not grow past the cap regardless of how long the label is"
        );
        assert!(
            button_w_longer <= USER_BUTTON_MAX_WIDTH + 0.001,
            "account button must stay within its cap regardless of label length"
        );
    }

    /// The 2026-09-10 content-sizing ruling's other half: a SHORT nick makes
    /// a narrower button than the cap (no empty space to its right), and a
    /// nick long enough to exceed the cap is held at the cap — `render.rs`'s
    /// `draw_account_button` is what actually clips it with an ellipsis;
    /// this is the layout half, which only needs to prove the WIDTH itself
    /// stops growing at the cap.
    #[test]
    fn short_nick_narrows_button_long_nick_hits_cap() {
        let width = 1200.0;
        let mut short = native_state(ChromeUpdate::Idle);
        short.account_label = Some("Al".to_string());
        short.account_nick_text_w = 12.0; // "Al" at 12px sans-serif, ballpark
        let mut long = native_state(ChromeUpdate::Idle);
        long.account_label = Some("a".repeat(40));
        long.account_nick_text_w = 400.0; // comfortably past the cap

        let bp_short = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&short), true, positions_account_w(&short),
        );
        let bp_long = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&long), true, positions_account_w(&long),
        );
        let button_w_short = bp_short.new_window_left - bp_short.login_left;
        let button_w_long = bp_long.new_window_left - bp_long.login_left;

        assert!(
            button_w_short < USER_BUTTON_MAX_WIDTH,
            "a short nick must not pad the button out to the cap — no empty space"
        );
        assert!(
            button_w_short < button_w_long,
            "a shorter nick must make a narrower button than a longer one"
        );
        assert!(
            (button_w_long - USER_BUTTON_MAX_WIDTH).abs() < 0.001,
            "a nick past the cap holds the button exactly at the cap"
        );
    }

    /// The 2026-09-10 gear-merge ruling: signed in, the gear's own hit band
    /// disappears (its slot went to the account button) and the account
    /// button widens to fit its content, directly against `new_window` with
    /// no gap — no leftover sliver where a click hits neither.
    #[test]
    fn signed_in_hides_gear_and_widens_account_button() {
        let width = 1200.0;
        let height = 800.0;
        let mut state = native_state(ChromeUpdate::Idle);
        state.account_label = Some("nick".to_string());
        state.account_nick_text_w = 24.0;

        let bp = ButtonPositions::compute(
            width, ChromeFlavor::Native, positions_update_w(&state), true, positions_account_w(&state),
        );
        assert!((bp.menu_left - bp.mascot_left).abs() < 0.001, "gear's slot collapses to zero width");
        let expected_w = USER_BUTTON_PAD * 2.0 + USER_BUTTON_AVATAR_D + USER_BUTTON_GAP + state.account_nick_text_w;
        assert!(
            (bp.new_window_left - bp.login_left - expected_w).abs() < 0.001,
            "account button widens to fit avatar + gap + nick"
        );

        // A click where the gear used to be must reach neither MenuButton
        // (hidden) nor a dead zone — it lands on NewWindowButton, whose
        // slot now extends into the freed gear band.
        let old_gear_mid = bp.mascot_left - 10.0;
        assert_eq!(
            hit_test(old_gear_mid, 10.0, width, height, &state),
            ChromeHit::NewWindowButton,
        );
    }
}
