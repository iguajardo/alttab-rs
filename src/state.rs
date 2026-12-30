use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub type WindowId = u32;
pub type Pid = i32;
pub type SpaceId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub const SLS_ATTR_ORDERED: u64 = 0x2;
pub const SLS_TAG_STANDARD_MASK: u64 = 0x0300_0000_0000_0000;
pub const SLS_TAG_MINIMIZED: u64 = 0x0400_0000_0000_0000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub pid: Pid,
    pub app_name: String,
    pub bundle_id: String,
    pub title: String,
    pub bounds: Rect,
    pub space_ids: Vec<SpaceId>,
    pub space_label: Option<String>,
    pub is_on_current_space: bool,
    pub is_minimized: bool,
    pub is_hidden: bool,
    pub layer: i32,
    pub alpha: f64,
    pub last_focused_seq: u64,
    #[serde(default)]
    pub parent_id: WindowId,
    #[serde(default)]
    pub sls_attrs: u64,
    #[serde(default)]
    pub sls_tags: u64,
    #[serde(default)]
    pub has_sls_info: bool,
    #[serde(default)]
    pub ax_role: Option<String>,
    #[serde(default)]
    pub ax_subrole: Option<String>,
    /// Front-to-back WindowServer Z-order index from `CGWindowListCopyWindowInfo` (lower = closer to front).
    #[serde(default)]
    pub z_order: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusQueryResult {
    pub frontmost_pid: Pid,
    pub ax_focused_wid: Option<WindowId>,
    pub ax_main_wid: Option<WindowId>,
}

const IGNORED_BUNDLE_IDS: &[&str] = &[
    "com.apple.dock",
    "com.apple.WindowManager",
    "com.apple.controlcenter",
    "com.apple.notificationcenterui",
    "com.apple.Spotlight",
    "com.apple.screencaptureui",
];

const IGNORED_OWNER_NAMES: &[&str] = &[
    "Window Server",
    "Spotlight",
    "Control Center",
    "Notification Center",
    "Dock",
    "WindowManager",
];

pub(crate) fn is_ignored_app(bundle_id: &str, app_name: &str) -> bool {
    IGNORED_BUNDLE_IDS.contains(&bundle_id) || IGNORED_OWNER_NAMES.contains(&app_name)
}

pub fn is_switchable_window(
    win: &WindowInfo,
    own_pid: Pid,
    include_other_spaces: bool,
    include_minimized: bool,
) -> bool {
    if win.pid == own_pid || win.id == 0 {
        return false;
    }
    if win.layer != 0 {
        return false;
    }
    if win.alpha <= 0.01 {
        return false;
    }
    if win.bounds.width < 50.0 || win.bounds.height < 50.0 {
        return false;
    }
    if is_ignored_app(&win.bundle_id, &win.app_name) {
        return false;
    }
    if !include_minimized && win.is_minimized {
        return false;
    }
    if !include_other_spaces && !win.is_on_current_space && !win.is_minimized {
        return false;
    }
    if win.has_sls_info {
        if win.parent_id != 0 {
            return false;
        }
        let is_ordered = (win.sls_attrs & SLS_ATTR_ORDERED) != 0;
        let is_standard_tag = (win.sls_tags & SLS_TAG_STANDARD_MASK) != 0;
        let is_minimized_tag = (win.sls_tags & SLS_TAG_MINIMIZED) != 0;
        if !is_ordered && !((win.is_minimized || is_minimized_tag || win.is_hidden) && is_standard_tag) {
            return false;
        }
    }
    if let Some(ref role) = win.ax_role {
        if role != "AXWindow" {
            return false;
        }
    }
    if let Some(ref subrole) = win.ax_subrole {
        if !matches!(subrole.as_str(), "AXStandardWindow" | "AXDialog") {
            return false;
        }
    }
    true
}

#[derive(Debug, Default)]
pub struct WindowStore {
    windows: HashMap<WindowId, WindowInfo>,
    seq_counter: u64,
    active_window_id: Option<WindowId>,
}

impl WindowStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: WindowId) -> Option<&WindowInfo> {
        self.windows.get(&id)
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.windows.contains_key(&id)
    }

    pub fn active_window_id(&self) -> Option<WindowId> {
        self.active_window_id
    }

    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// Reconciles newly discovered windows with stored MRU sequence numbers.
    /// Preserves non-empty titles and MRU sequence numbers while refreshing Z-order.
    /// Returns the IDs of windows that were removed.
    pub fn reconcile(
        &mut self,
        discovered: Vec<WindowInfo>,
        own_pid: Pid,
        cfg: &Config,
    ) -> Vec<WindowId> {
        let mut next = HashMap::with_capacity(discovered.len());

        for mut win in discovered {
            if !is_switchable_window(&win, own_pid, cfg.show_other_spaces, cfg.show_minimized) {
                continue;
            }
            if let Some(prev) = self.windows.get(&win.id) {
                win.last_focused_seq = prev.last_focused_seq;
                if win.title.is_empty() && !prev.title.is_empty() {
                    win.title = prev.title.clone();
                }
            } else {
                // Keep newly discovered untracked windows below explicitly focused items;
                // `z_order` preserves their visual front-to-back ordering on the active Space.
                win.last_focused_seq = 0;
            }
            next.insert(win.id, win);
        }

        let removed: Vec<WindowId> = self
            .windows
            .keys()
            .copied()
            .filter(|id| !next.contains_key(id))
            .collect();

        self.windows = next;
        if let Some(active_id) = self.active_window_id {
            let still_active = self
                .windows
                .get(&active_id)
                .is_some_and(|w| !w.is_minimized);
            if !still_active {
                self.active_window_id = None;
            }
        }
        removed
    }

    /// Marks `wid` as the most recently focused window.
    /// Idempotent when `wid` is already uniquely at the top of the MRU order.
    /// Returns `true` if the MRU order changed.
    pub fn record_focus(&mut self, wid: WindowId) -> bool {
        let Some(cur_seq) = self.windows.get(&wid).map(|w| w.last_focused_seq) else {
            return false;
        };

        let already_unique_top = cur_seq > 0
            && self
                .windows
                .values()
                .all(|w| w.id == wid || w.last_focused_seq < cur_seq);

        self.active_window_id = Some(wid);
        if already_unique_top {
            return false;
        }

        self.seq_counter = self.seq_counter.saturating_add(1);
        if let Some(win) = self.windows.get_mut(&wid) {
            win.last_focused_seq = self.seq_counter;
        }
        true
    }

    /// Synchronizes the store with the authoritatively resolved focused window (if any).
    /// Passing `None` indicates no switchable window currently holds focus (e.g. Desktop).
    pub fn sync_focused_window(&mut self, resolved_wid: Option<WindowId>) -> bool {
        match resolved_wid {
            Some(wid) if self.windows.contains_key(&wid) => self.record_focus(wid),
            _ => {
                self.active_window_id = None;
                false
            }
        }
    }

    /// Resolves which switchable window in the store is currently focused for `query.frontmost_pid`.
    ///
    /// Resolution order:
    /// 1. `ax_focused_wid` (walking `parent_map` to map sheets/popovers/find bars to their parent window)
    /// 2. `ax_main_wid` (walking `parent_map` the same way)
    /// 3. Frontmost (minimum `z_order`) non-minimized window of `frontmost_pid` on the current Space
    pub fn resolve_focused_window(
        &self,
        query: &FocusQueryResult,
        parent_map: &HashMap<WindowId, WindowId>,
    ) -> Option<WindowId> {
        let resolve_candidate = |start_wid: WindowId| -> Option<WindowId> {
            let mut cur = start_wid;
            let mut visited = [0u32; 8];
            for visited_len in 0..visited.len() {
                if cur == 0 || visited[..visited_len].contains(&cur) {
                    break;
                }
                visited[visited_len] = cur;
                if let Some(win) = self.windows.get(&cur) {
                    if win.pid == query.frontmost_pid && !win.is_minimized {
                        return Some(cur);
                    }
                }
                let next = parent_map
                    .get(&cur)
                    .copied()
                    .filter(|&p| p != 0)
                    .or_else(|| {
                        self.windows
                            .get(&cur)
                            .map(|w| w.parent_id)
                            .filter(|&p| p != 0)
                    });
                match next {
                    Some(parent) => cur = parent,
                    None => break,
                }
            }
            None
        };

        if let Some(wid) = query.ax_focused_wid.and_then(resolve_candidate) {
            return Some(wid);
        }
        if let Some(wid) = query.ax_main_wid.and_then(resolve_candidate) {
            return Some(wid);
        }

        // Deterministic Z-order fallback on the active Space: avoids falsely promoting
        // an off-Space window (e.g. Finder on Desktop 1 when clicking Desktop 3).
        self.windows
            .values()
            .filter(|w| w.pid == query.frontmost_pid && w.is_on_current_space && !w.is_minimized)
            .min_by_key(|w| (w.z_order, w.id))
            .map(|w| w.id)
    }

    fn cmp_windows(a: &WindowInfo, b: &WindowInfo) -> std::cmp::Ordering {
        b.last_focused_seq
            .cmp(&a.last_focused_seq)
            .then_with(|| b.is_on_current_space.cmp(&a.is_on_current_space))
            .then_with(|| a.is_minimized.cmp(&b.is_minimized))
            .then_with(|| a.z_order.cmp(&b.z_order))
            .then_with(|| a.id.cmp(&b.id))
    }

    pub fn ordered_windows(&self) -> Vec<WindowInfo> {
        let mut list: Vec<WindowInfo> = self.windows.values().cloned().collect();
        list.sort_by(Self::cmp_windows);
        list
    }

    pub fn ordered_ids(&self) -> Vec<WindowId> {
        let mut refs: Vec<&WindowInfo> = self.windows.values().collect();
        refs.sort_by(|a, b| Self::cmp_windows(a, b));
        refs.into_iter().map(|w| w.id).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitcherAction {
    None,
    ShowOrUpdate {
        items: Vec<WindowId>,
        selected_index: usize,
    },
    Commit(WindowId),
    Cancel,
}

#[derive(Debug, Default)]
pub struct SwitcherSession {
    pub active: bool,
    pub items: Vec<WindowId>,
    pub selected_index: usize,
}

impl SwitcherSession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_trigger(
        &mut self,
        forward: bool,
        ordered: &[WindowId],
        has_focused_window: bool,
    ) -> SwitcherAction {
        if !self.active {
            if ordered.is_empty() {
                return SwitcherAction::None;
            }
            self.active = true;
            self.items = ordered.to_vec();
            self.selected_index = if self.items.len() > 1 {
                if forward {
                    if has_focused_window {
                        1
                    } else {
                        0
                    }
                } else {
                    self.items.len() - 1
                }
            } else {
                0
            };
        } else if !self.items.is_empty() {
            let len = self.items.len();
            self.selected_index = if forward {
                (self.selected_index + 1) % len
            } else {
                (self.selected_index + len - 1) % len
            };
        } else {
            self.active = false;
            return SwitcherAction::Cancel;
        }

        SwitcherAction::ShowOrUpdate {
            items: self.items.clone(),
            selected_index: self.selected_index,
        }
    }

    pub fn on_move(&mut self, delta: isize) -> SwitcherAction {
        if !self.active || self.items.is_empty() {
            return SwitcherAction::None;
        }
        let len = self.items.len() as isize;
        let next = (self.selected_index as isize + delta).rem_euclid(len) as usize;
        self.selected_index = next;
        SwitcherAction::ShowOrUpdate {
            items: self.items.clone(),
            selected_index: self.selected_index,
        }
    }

    pub fn on_modifier_release(&mut self) -> SwitcherAction {
        if !self.active {
            return SwitcherAction::None;
        }
        let selected = self.items.get(self.selected_index).copied();
        self.active = false;
        self.items.clear();
        self.selected_index = 0;
        match selected {
            Some(wid) => SwitcherAction::Commit(wid),
            None => SwitcherAction::Cancel,
        }
    }

    pub fn on_cancel(&mut self) -> SwitcherAction {
        if !self.active {
            return SwitcherAction::None;
        }
        self.active = false;
        self.items.clear();
        self.selected_index = 0;
        SwitcherAction::Cancel
    }

    pub fn on_windows_removed(&mut self, removed: &[WindowId]) -> SwitcherAction {
        if !self.active || removed.is_empty() {
            return SwitcherAction::None;
        }
        let removed_set: HashSet<WindowId> = removed.iter().copied().collect();
        let prev_len = self.items.len();
        let prev_selected = self.items.get(self.selected_index).copied();
        self.items.retain(|id| !removed_set.contains(id));

        if self.items.len() == prev_len {
            return SwitcherAction::None;
        }
        if self.items.is_empty() {
            self.active = false;
            self.selected_index = 0;
            return SwitcherAction::Cancel;
        }

        if let Some(prev_id) = prev_selected {
            if let Some(pos) = self.items.iter().position(|&id| id == prev_id) {
                self.selected_index = pos;
            } else if self.selected_index >= self.items.len() {
                self.selected_index = self.items.len() - 1;
            }
        } else if self.selected_index >= self.items.len() {
            self.selected_index = self.items.len() - 1;
        }

        SwitcherAction::ShowOrUpdate {
            items: self.items.clone(),
            selected_index: self.selected_index,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_window(id: WindowId, pid: Pid) -> WindowInfo {
        WindowInfo {
            id,
            pid,
            app_name: "TestApp".to_string(),
            bundle_id: "com.example.test".to_string(),
            title: format!("Window {id}"),
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            space_ids: vec![1],
            space_label: Some("D1".to_string()),
            is_on_current_space: true,
            is_minimized: false,
            is_hidden: false,
            layer: 0,
            alpha: 1.0,
            last_focused_seq: 0,
            parent_id: 0,
            sls_attrs: 0,
            sls_tags: 0,
            has_sls_info: false,
            ax_role: None,
            ax_subrole: None,
            z_order: 0,
        }
    }

    #[test]
    fn filters_ghost_child_and_non_standard_ax_windows() {
        let own_pid = 999;

        // Safari-like ordered-out ghost popover (attrs=0, non-standard tags)
        let mut safari_ghost = sample_window(1210, 16784);
        safari_ghost.has_sls_info = true;
        safari_ghost.sls_attrs = 0x0;
        safari_ghost.sls_tags = 0x0000_0001_400c_0001;
        assert!(!is_switchable_window(&safari_ghost, own_pid, true, true));

        // Child window (sheet/popover/tooltip attached to a parent window)
        let mut child = sample_window(55, 100);
        child.has_sls_info = true;
        child.parent_id = 1125;
        child.sls_attrs = SLS_ATTR_ORDERED;
        child.sls_tags = 0x0300_0001_0048_2001;
        assert!(!is_switchable_window(&child, own_pid, true, true));

        // Real minimized standard window (ordered out, minimized + standard tags)
        let mut minimized = sample_window(66, 100);
        minimized.has_sls_info = true;
        minimized.sls_attrs = 0x0;
        minimized.sls_tags = 0x0700_0001_0048_2001;
        minimized.is_minimized = true;
        assert!(is_switchable_window(&minimized, own_pid, true, true));

        // Real hidden-app standard window (ordered out, hidden + standard tags)
        let mut hidden_app = sample_window(77, 100);
        hidden_app.has_sls_info = true;
        hidden_app.sls_attrs = 0x0;
        hidden_app.sls_tags = 0x0300_0001_0048_2001;
        hidden_app.is_hidden = true;
        assert!(is_switchable_window(&hidden_app, own_pid, true, true));

        // AX subrole filtering: reject floating/popover, accept standard/dialog
        let mut floating = sample_window(88, 100);
        floating.ax_role = Some("AXWindow".to_string());
        floating.ax_subrole = Some("AXFloatingWindow".to_string());
        assert!(!is_switchable_window(&floating, own_pid, true, true));

        let mut popover = sample_window(89, 100);
        popover.ax_role = Some("AXWindow".to_string());
        popover.ax_subrole = Some("AXPopover".to_string());
        assert!(!is_switchable_window(&popover, own_pid, true, true));

        let mut dialog = sample_window(90, 100);
        dialog.ax_role = Some("AXWindow".to_string());
        dialog.ax_subrole = Some("AXDialog".to_string());
        assert!(is_switchable_window(&dialog, own_pid, true, true));

        let mut standard = sample_window(91, 100);
        standard.ax_role = Some("AXWindow".to_string());
        standard.ax_subrole = Some("AXStandardWindow".to_string());
        assert!(is_switchable_window(&standard, own_pid, true, true));

        let mut non_window_role = sample_window(92, 100);
        non_window_role.ax_role = Some("AXGroup".to_string());
        assert!(!is_switchable_window(&non_window_role, own_pid, true, true));
    }

    #[test]
    fn filters_unswitchable_windows() {
        let own_pid = 999;
        assert!(is_switchable_window(
            &sample_window(1, 100),
            own_pid,
            true,
            true
        ));
        assert!(!is_switchable_window(
            &sample_window(2, own_pid),
            own_pid,
            true,
            true
        ));

        let mut tiny = sample_window(3, 100);
        tiny.bounds.width = 40.0;
        assert!(!is_switchable_window(&tiny, own_pid, true, true));

        let mut non_zero_layer = sample_window(4, 100);
        non_zero_layer.layer = 25;
        assert!(!is_switchable_window(&non_zero_layer, own_pid, true, true));

        let mut dock = sample_window(5, 100);
        dock.bundle_id = "com.apple.dock".to_string();
        assert!(!is_switchable_window(&dock, own_pid, true, true));

        let mut invisible = sample_window(6, 100);
        invisible.alpha = 0.0;
        assert!(!is_switchable_window(&invisible, own_pid, true, true));

        let mut other_space = sample_window(7, 100);
        other_space.is_on_current_space = false;
        assert!(is_switchable_window(&other_space, own_pid, true, true));
        assert!(!is_switchable_window(&other_space, own_pid, false, true));

        let mut minimized = sample_window(8, 100);
        minimized.is_minimized = true;
        minimized.is_on_current_space = false;
        assert!(is_switchable_window(&minimized, own_pid, false, true));
        assert!(!is_switchable_window(&minimized, own_pid, true, false));
    }

    #[test]
    fn store_preserves_mru_and_reports_removals() {
        let cfg = Config::default();
        let mut store = WindowStore::new();
        let mut w1 = sample_window(10, 100);
        w1.z_order = 2;
        let mut w2 = sample_window(20, 200);
        w2.z_order = 1;
        let mut w3 = sample_window(30, 300);
        w3.z_order = 0;

        assert!(store
            .reconcile(vec![w1.clone(), w2.clone(), w3], 999, &cfg)
            .is_empty());
        // Before any explicit focus, z_order governs current-space ordering (30 < 20 < 10).
        assert_eq!(store.ordered_ids(), vec![30, 20, 10]);

        assert!(store.record_focus(20));
        assert!(store.record_focus(10));
        // Idempotent when already at the top.
        assert!(!store.record_focus(10));
        assert_eq!(store.ordered_ids(), vec![10, 20, 30]);
        assert_eq!(store.active_window_id(), Some(10));

        let removed = store.reconcile(vec![w1, w2], 999, &cfg);
        assert_eq!(removed, vec![30]);
        assert_eq!(store.ordered_ids(), vec![10, 20]);

        let resolved = store.resolve_focused_window(
            &FocusQueryResult {
                frontmost_pid: 200,
                ax_focused_wid: None,
                ax_main_wid: None,
            },
            &HashMap::new(),
        );
        assert_eq!(resolved, Some(20));
        assert!(store.sync_focused_window(resolved));
        assert_eq!(store.ordered_ids(), vec![20, 10]);
    }

    #[test]
    fn resolve_focused_window_prefers_ax_focused_then_parent_then_ax_main_then_z_order() {
        let cfg = Config::default();
        let mut store = WindowStore::new();
        // Same app (pid 100) has two windows: w_back (z=2, older MRU high) and w_front (z=0)
        let mut w_back = sample_window(10, 100);
        w_back.z_order = 2;
        let mut w_front = sample_window(20, 100);
        w_front.z_order = 0;
        let mut w_other = sample_window(30, 200);
        w_other.z_order = 1;

        store.reconcile(vec![w_back, w_front, w_other], 999, &cfg);
        store.record_focus(10); // w_back was previously focused

        let mut parent_map = HashMap::new();
        parent_map.insert(999, 20); // Sheet/popover 999 attached to w_front (20)
        parent_map.insert(1000, 999); // Nested child -> 999 -> 20

        // 1. Direct AXFocusedWindow wins
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: Some(20),
                    ax_main_wid: Some(10),
                },
                &parent_map,
            ),
            Some(20)
        );

        // 2. Child AXFocusedWindow resolves via parent_map chain
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: Some(1000),
                    ax_main_wid: Some(10),
                },
                &parent_map,
            ),
            Some(20)
        );

        // 3. Unmapped AXFocusedWindow falls back to AXMainWindow
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: Some(777),
                    ax_main_wid: Some(20),
                },
                &parent_map,
            ),
            Some(20)
        );

        // 4. Both AX attributes missing -> deterministic z_order fallback picks w_front (z=0),
        // NOT w_back (which had the higher old MRU seq).
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: None,
                    ax_main_wid: None,
                },
                &parent_map,
            ),
            Some(20)
        );
    }

    #[test]
    fn resolve_focused_window_handles_parent_cycles_minimized_and_off_space_windows() {
        let cfg = Config::default();
        let mut store = WindowStore::new();

        let mut w_min = sample_window(10, 100);
        w_min.is_minimized = true;
        w_min.z_order = 0;

        let mut w_off_space = sample_window(20, 100);
        w_off_space.is_on_current_space = false;
        w_off_space.z_order = 1;

        let mut w_other_pid = sample_window(30, 200);
        w_other_pid.z_order = 0;

        store.reconcile(vec![w_min, w_off_space, w_other_pid], 999, &cfg);

        // Cycle in parent_map (500 -> 501 -> 500) must terminate safely
        let mut cyclic_map = HashMap::new();
        cyclic_map.insert(500, 501);
        cyclic_map.insert(501, 500);

        // No current-space non-minimized window for pid 100 -> None (e.g. clicking Desktop when Finder only has an off-space window)
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: Some(500),
                    ax_main_wid: Some(10), // minimized -> ignored
                },
                &cyclic_map,
            ),
            None
        );

        // Wrong PID in ax_focused_wid (30 belongs to pid 200) must not match pid 100
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: Some(30),
                    ax_main_wid: None,
                },
                &HashMap::new(),
            ),
            None
        );

        // Explicit AX confirmation for a non-minimized off-space window still succeeds (e.g. mid Space transition)
        assert_eq!(
            store.resolve_focused_window(
                &FocusQueryResult {
                    frontmost_pid: 100,
                    ax_focused_wid: Some(20),
                    ax_main_wid: None,
                },
                &HashMap::new(),
            ),
            Some(20)
        );
    }

    #[test]
    fn session_handles_trigger_wrap_commit_cancel_and_removal() {
        let mut s = SwitcherSession::new();
        assert_eq!(s.on_trigger(true, &[], true), SwitcherAction::None);

        assert_eq!(
            s.on_trigger(true, &[1, 2, 3], true),
            SwitcherAction::ShowOrUpdate {
                items: vec![1, 2, 3],
                selected_index: 1,
            }
        );
        assert_eq!(
            s.on_trigger(true, &[1, 2, 3], true),
            SwitcherAction::ShowOrUpdate {
                items: vec![1, 2, 3],
                selected_index: 2,
            }
        );
        assert_eq!(
            s.on_trigger(true, &[1, 2, 3], true),
            SwitcherAction::ShowOrUpdate {
                items: vec![1, 2, 3],
                selected_index: 0,
            }
        );
        assert_eq!(
            s.on_trigger(false, &[1, 2, 3], true),
            SwitcherAction::ShowOrUpdate {
                items: vec![1, 2, 3],
                selected_index: 2,
            }
        );
        // Remove the selected window (3); selection clamps to index 1 (id 2).
        assert_eq!(
            s.on_windows_removed(&[3]),
            SwitcherAction::ShowOrUpdate {
                items: vec![1, 2],
                selected_index: 1,
            }
        );
        assert_eq!(s.on_modifier_release(), SwitcherAction::Commit(2));
        assert!(!s.active);

        // Cancel flow
        assert_eq!(
            s.on_trigger(false, &[10, 20], true),
            SwitcherAction::ShowOrUpdate {
                items: vec![10, 20],
                selected_index: 1,
            }
        );
        assert_eq!(s.on_cancel(), SwitcherAction::Cancel);
        assert!(!s.active);
    }

    #[test]
    fn session_selects_index_0_when_no_switchable_window_is_focused() {
        let mut s = SwitcherSession::new();
        assert_eq!(
            s.on_trigger(true, &[10, 20, 30], false),
            SwitcherAction::ShowOrUpdate {
                items: vec![10, 20, 30],
                selected_index: 0,
            }
        );
        assert_eq!(s.on_cancel(), SwitcherAction::Cancel);

        // Backward trigger still wraps to the last item
        assert_eq!(
            s.on_trigger(false, &[10, 20, 30], false),
            SwitcherAction::ShowOrUpdate {
                items: vec![10, 20, 30],
                selected_index: 2,
            }
        );
    }

    #[test]
    fn session_single_window_selects_zero() {
        let mut s = SwitcherSession::new();
        assert_eq!(
            s.on_trigger(true, &[42], true),
            SwitcherAction::ShowOrUpdate {
                items: vec![42],
                selected_index: 0,
            }
        );
        assert_eq!(s.on_move(-1), SwitcherAction::ShowOrUpdate {
            items: vec![42],
            selected_index: 0,
        });
        assert_eq!(s.on_windows_removed(&[42]), SwitcherAction::Cancel);
        assert!(!s.active);
    }

    #[test]
    fn ordered_ids_matches_ordered_windows_order() {
        let cfg = Config::default();
        let mut store = WindowStore::new();
        let mut w1 = sample_window(10, 100);
        w1.z_order = 3;
        let mut w2 = sample_window(20, 200);
        w2.is_on_current_space = false;
        w2.z_order = 0;
        let mut w3 = sample_window(30, 300);
        w3.is_minimized = true;
        w3.z_order = 1;
        let mut w4 = sample_window(40, 400);
        w4.z_order = 2;

        store.reconcile(vec![w1, w2, w3, w4], 999, &cfg);
        store.record_focus(20);

        let expected: Vec<WindowId> = store.ordered_windows().into_iter().map(|w| w.id).collect();
        assert_eq!(store.ordered_ids(), expected);
        assert_eq!(expected, vec![20, 40, 10, 30]);
    }
}
