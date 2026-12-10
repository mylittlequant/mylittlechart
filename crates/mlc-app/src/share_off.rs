//! The serverless answers of the shared-chart tab queries.
//!
//! A tab opened from a share link is read-only, follows its author's stream
//! and may hold a live link. All of that is the server's, and it is compiled
//! only with the server (`share_viewer`, `share_stream`, `share_live`, behind
//! `cloud`). The tab code asks the same questions in every build, so a build
//! without the server answers them here: there is no shared chart, so no tab
//! is read-only, no link is on, and a saved shared tab opens as nothing.

use mlc_core::user_profile::profile::PersistedSharedTab;

use crate::ChartApp;

impl ChartApp {
    /// No tab is a link to someone else's chart.
    pub fn is_share_link(&self, _preset_id: &str) -> bool {
        false
    }

    /// Every cold load renumbers: no stream names the saved ids.
    pub(crate) fn keeps_primitive_ids(&self, _preset_id: &str) -> bool {
        false
    }

    /// No tab is read-only.
    pub fn is_readonly_tab(&self, _preset_id: &str) -> bool {
        false
    }

    /// No sharer suffix: the stored name is the title.
    pub fn tab_display_name(&self, _preset_id: &str, base_name: &str) -> String {
        base_name.to_string()
    }

    /// The list a restore found in the profile, unchanged: nothing here is
    /// open as a shared tab, and nothing is dropped from the profile either.
    pub(crate) fn collect_open_shared_tabs(&self) -> Vec<PersistedSharedTab> {
        self.saved_shared_tabs.clone()
    }

    /// Nothing to re-open: no placeholder is installed and no tab is made
    /// active by this. The list itself stays with the window (see the
    /// restore path) for its next save.
    pub(crate) fn install_shared_tab_placeholders(
        &mut self,
        _shared: &[PersistedSharedTab],
    ) -> Option<String> {
        None
    }

    /// No stream: no op was queued for a cold load.
    pub fn drain_share_catchup(&mut self) {}

    /// The live link is off, and so are its viewport and cursor.
    pub fn share_live_on(&self) -> bool {
        false
    }

    pub fn share_live_viewport_on(&self) -> bool {
        false
    }

    pub fn share_live_cursor_on(&self) -> bool {
        false
    }

    /// Nobody is drawing on this chart from elsewhere.
    pub(crate) fn remote_preview_overlay(
        &self,
        _bid: mlc_core::ids::BubbleId,
    ) -> &[Box<dyn mlc_core::drawing::primitives_v2::Primitive>] {
        &[]
    }
}
