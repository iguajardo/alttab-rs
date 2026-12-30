use crate::config::Config;
use crate::macos::ffi::{
    build_remote_ax_token, cf_array_of_ptrs, cf_bool, cf_const, cf_data_from_bytes, cf_number_f64,
    cf_number_from_u32, cf_number_i64, cf_string_to_rust, dict_get_cf, kCGWindowAlpha,
    kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerName,
    kCGWindowOwnerPID, AXUIElementCopyAttributeValue, AXUIElementCreateApplication,
    AXUIElementRef, AXUIElementSetMessagingTimeout, CFArrayGetCount, CFArrayGetValueAtIndex,
    CFGetTypeID, CFStringRef, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo,
    OwnedAxElement, OwnedCF, PrivateApis, K_AX_ERROR_SUCCESS, K_CG_NULL_WINDOW_ID,
    K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS, K_CG_WINDOW_LIST_OPTION_ALL,
};
use crate::state::{
    is_ignored_app, is_switchable_window, FocusQueryResult, Pid, Rect, SpaceId, WindowId,
    WindowInfo, SLS_TAG_MINIMIZED,
};
use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
use objc2_core_foundation::CGRect;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

#[derive(Debug, Clone, Default)]
pub struct SpaceTopology {
    pub current_spaces: HashSet<SpaceId>,
    pub space_index_map: HashMap<SpaceId, usize>,
    pub total_spaces: usize,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoverySnapshot {
    pub windows: Vec<WindowInfo>,
    /// Raw `window_id -> parent_id` mapping from SkyLight (including filtered child sheets/popovers).
    pub parent_map: HashMap<WindowId, WindowId>,
    /// Running regular GUI application PIDs (excluding `own_pid`) for per-app `AXObserver` sync.
    pub regular_pids: Vec<Pid>,
}

#[derive(Debug, Clone)]
struct AppMeta {
    name: String,
    bundle_id: String,
    is_hidden: bool,
}

#[derive(Debug, Clone)]
enum AppEntry {
    NonRegular,
    Regular(AppMeta),
}

#[derive(Debug, Clone, Default)]
struct SlsWindowMeta {
    parent_id: WindowId,
    attrs: u64,
    tags: u64,
    title: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct AxWindowMeta {
    title: Option<String>,
    is_minimized: bool,
    role: Option<String>,
    subrole: Option<String>,
}

#[derive(Debug, Clone)]
struct CachedAxWindow {
    element: OwnedAxElement,
    meta: Option<AxWindowMeta>,
}

#[derive(Debug, Default)]
pub struct AxWindowCache {
    entries: Mutex<HashMap<WindowId, CachedAxWindow>>,
}

unsafe fn ax_copy_attr(el: AXUIElementRef, key: CFStringRef) -> Option<OwnedCF> {
    let mut val: *const c_void = ptr::null();
    (AXUIElementCopyAttributeValue(el, key, &mut val) == K_AX_ERROR_SUCCESS)
        .then(|| OwnedCF::from_owned(val))
        .flatten()
}

unsafe fn ax_copy_string(el: AXUIElementRef, key: CFStringRef) -> Option<String> {
    ax_copy_attr(el, key).and_then(|cf| cf_string_to_rust(cf.as_ptr()))
}

impl AxWindowCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, wid: WindowId) -> Option<OwnedAxElement> {
        self.entries.lock().ok()?.get(&wid).map(|c| c.element.clone())
    }

    pub fn insert(&self, wid: WindowId, element: OwnedAxElement) {
        if let Ok(mut guard) = self.entries.lock() {
            guard
                .entry(wid)
                .and_modify(|e| e.element = element.clone())
                .or_insert(CachedAxWindow { element, meta: None });
        }
    }

    pub fn prune(&self, removed: &[WindowId]) {
        if !removed.is_empty() {
            if let Ok(mut guard) = self.entries.lock() {
                for id in removed {
                    guard.remove(id);
                }
            }
        }
    }

    fn get_meta(&self, wid: WindowId) -> Option<AxWindowMeta> {
        self.entries.lock().ok()?.get(&wid)?.meta.clone()
    }

    pub fn refresh_current_space_ax(&self, pids: &[Pid], timeout_secs: f32) {
        let Some(get_window_fn) = PrivateApis::get().ax_ui_element_get_window else { return };

        // Reuse cached immutable AXRole/AXSubrole so existing windows skip 2 Mach IPCs each.
        let cached_roles: HashMap<WindowId, (Option<String>, Option<String>)> = self
            .entries
            .lock()
            .map(|g| {
                g.iter()
                    .filter_map(|(&wid, c)| c.meta.as_ref().map(|m| (wid, (m.role.clone(), m.subrole.clone()))))
                    .collect()
            })
            .unwrap_or_default();

        let (k_windows, k_title, k_min, k_role, k_subrole) = (
            cf_const!("AXWindows"),
            cf_const!("AXTitle"),
            cf_const!("AXMinimized"),
            cf_const!("AXRole"),
            cf_const!("AXSubrole"),
        );

        let mut updates = Vec::new();
        for &pid in pids {
            unsafe {
                let Some(app_el) = OwnedCF::from_owned(AXUIElementCreateApplication(pid)) else {
                    continue;
                };
                AXUIElementSetMessagingTimeout(app_el.as_ptr(), timeout_secs);
                let Some(arr) = ax_copy_attr(app_el.as_ptr(), k_windows) else { continue };
                for i in 0..CFArrayGetCount(arr.as_ptr()) {
                    let Some(elem) = OwnedCF::retain(CFArrayGetValueAtIndex(arr.as_ptr(), i)) else {
                        continue;
                    };
                    let mut wid = 0u32;
                    if get_window_fn(elem.as_ptr(), &mut wid) != K_AX_ERROR_SUCCESS || wid == 0 {
                        continue;
                    }
                    let title = ax_copy_string(elem.as_ptr(), k_title);
                    let is_minimized = ax_copy_attr(elem.as_ptr(), k_min)
                        .and_then(|cf| cf_bool(cf.as_ptr()))
                        .unwrap_or(false);
                    let (role, subrole) = match cached_roles.get(&wid) {
                        Some((r, sr)) => (r.clone(), sr.clone()),
                        None => (ax_copy_string(elem.as_ptr(), k_role), ax_copy_string(elem.as_ptr(), k_subrole)),
                    };
                    updates.push((
                        wid,
                        CachedAxWindow {
                            element: OwnedAxElement(elem),
                            meta: Some(AxWindowMeta { title, is_minimized, role, subrole }),
                        },
                    ));
                }
            }
        }

        if let Ok(mut guard) = self.entries.lock() {
            guard.extend(updates);
        }
    }

    /// Returns cached AX element or brute-forces `_AXUIElementCreateWithRemoteToken`
    /// to resolve windows sitting on inactive Spaces (AltTab technique).
    pub fn find_or_bruteforce_ax(&self, pid: Pid, wid: WindowId) -> Option<OwnedAxElement> {
        if let Some(el) = self.get(wid) {
            return Some(el);
        }
        let apis = PrivateApis::get();
        let create_token_fn = apis.ax_ui_element_create_with_remote_token?;
        let get_window_fn = apis.ax_ui_element_get_window?;

        for elem_id in 0..1000u64 {
            let data = cf_data_from_bytes(&build_remote_ax_token(pid, elem_id));
            unsafe {
                let Some(el) = OwnedCF::from_owned(create_token_fn(data.as_ptr())) else {
                    continue;
                };
                let mut found_wid = 0u32;
                if get_window_fn(el.as_ptr(), &mut found_wid) == K_AX_ERROR_SUCCESS && found_wid == wid {
                    let wrapped = OwnedAxElement(el);
                    self.insert(wid, wrapped.clone());
                    return Some(wrapped);
                }
            }
        }
        None
    }

    fn query_window_attr(&self, app_el: &OwnedCF, attr_key: CFStringRef) -> Option<WindowId> {
        let get_window_fn = PrivateApis::get().ax_ui_element_get_window?;
        unsafe {
            let win_el = ax_copy_attr(app_el.as_ptr(), attr_key)?;
            let mut wid = 0u32;
            if get_window_fn(win_el.as_ptr(), &mut wid) == K_AX_ERROR_SUCCESS && wid != 0 {
                self.insert(wid, OwnedAxElement(win_el));
                Some(wid)
            } else {
                None
            }
        }
    }

    /// Queries `AXFocusedWindow`, and only queries `AXMainWindow` when `AXFocusedWindow`
    /// is missing or not recognized by `known_in_store`.
    pub fn query_app_focus(
        &self,
        pid: Pid,
        timeout_secs: f32,
        known_in_store: impl Fn(WindowId) -> bool,
    ) -> FocusQueryResult {
        let Some(app_el) = (unsafe { OwnedCF::from_owned(AXUIElementCreateApplication(pid)) }) else {
            return FocusQueryResult { frontmost_pid: pid, ax_focused_wid: None, ax_main_wid: None };
        };
        unsafe { AXUIElementSetMessagingTimeout(app_el.as_ptr(), timeout_secs) };
        let ax_focused_wid = self.query_window_attr(&app_el, cf_const!("AXFocusedWindow"));
        let ax_main_wid = match ax_focused_wid {
            Some(wid) if known_in_store(wid) => None,
            _ => self.query_window_attr(&app_el, cf_const!("AXMainWindow")),
        };
        FocusQueryResult { frontmost_pid: pid, ax_focused_wid, ax_main_wid }
    }
}

/// Returns the PID of macOS's current frontmost application (must be called on the main thread).
pub fn frontmost_app_pid() -> Option<Pid> {
    NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier())
}

/// Queries SkyLight for a single window's `parent_id` (used lazily for filtered child dialogs/sheets).
pub fn query_parent_window_id(wid: WindowId) -> Option<WindowId> {
    query_sls_window_metadata(&[wid]).get(&wid).map(|m| m.parent_id).filter(|&p| p != 0)
}

pub fn query_space_topology() -> SpaceTopology {
    let apis = PrivateApis::get();
    let (Some(conn_fn), Some(spaces_fn)) = (apis.cgs_main_connection_id, apis.cgs_copy_managed_display_spaces) else {
        return SpaceTopology::default();
    };

    let mut topology = SpaceTopology::default();
    let (k_cur, k_id, k_spaces) = (
        cf_const!("Current Space"),
        cf_const!("ManagedSpaceID"),
        cf_const!("Spaces"),
    );

    unsafe {
        let cid = conn_fn();
        let Some(displays) = (cid != 0).then(|| OwnedCF::from_owned(spaces_fn(cid))).flatten() else {
            return topology;
        };
        let mut next_index = 1usize;
        for d in 0..CFArrayGetCount(displays.as_ptr()) {
            let dict = CFArrayGetValueAtIndex(displays.as_ptr(), d);
            if dict.is_null() {
                continue;
            }
            if let Some(sid) = cf_number_i64(dict_get_cf(dict_get_cf(dict, k_cur), k_id)) {
                topology.current_spaces.insert(sid as SpaceId);
            }
            let spaces_arr = dict_get_cf(dict, k_spaces);
            if !spaces_arr.is_null() {
                for s in 0..CFArrayGetCount(spaces_arr) {
                    let s_dict = CFArrayGetValueAtIndex(spaces_arr, s);
                    if let Some(sid) = cf_number_i64(dict_get_cf(s_dict, k_id)) {
                        topology.space_index_map.entry(sid as SpaceId).or_insert_with(|| {
                            let idx = next_index;
                            next_index += 1;
                            idx
                        });
                    }
                }
            }
        }
        topology.total_spaces = topology.space_index_map.len();
    }
    topology
}

pub fn spaces_for_window(wid: WindowId) -> Vec<SpaceId> {
    let apis = PrivateApis::get();
    let (Some(conn_fn), Some(copy_fn)) = (apis.cgs_main_connection_id, apis.cgs_copy_spaces_for_windows) else {
        return Vec::new();
    };
    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return Vec::new();
        }
        let num = cf_number_from_u32(wid);
        let arr = cf_array_of_ptrs(&[num.as_ptr()]);
        let Some(spaces) = OwnedCF::from_owned(copy_fn(cid, 0x7, arr.as_ptr())) else {
            return Vec::new();
        };
        let count = CFArrayGetCount(spaces.as_ptr());
        (0..count)
            .filter_map(|i| cf_number_i64(CFArrayGetValueAtIndex(spaces.as_ptr(), i)).map(|s| s as SpaceId))
            .collect()
    }
}

fn running_app_metadata() -> HashMap<Pid, AppEntry> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    let mut map = HashMap::with_capacity(apps.count());
    for app in apps.iter() {
        let pid = app.processIdentifier();
        let entry = if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            AppEntry::NonRegular
        } else {
            AppEntry::Regular(AppMeta {
                name: app.localizedName().map(|s| s.to_string()).unwrap_or_default(),
                bundle_id: app.bundleIdentifier().map(|s| s.to_string()).unwrap_or_default(),
                is_hidden: app.isHidden(),
            })
        };
        map.insert(pid, entry);
    }
    map
}

fn query_sls_window_metadata(wids: &[WindowId]) -> HashMap<WindowId, SlsWindowMeta> {
    let mut out = HashMap::new();
    if wids.is_empty() {
        return out;
    }
    let apis = PrivateApis::get();
    let (Some(conn_fn), Some(query_fn), Some(copy_fn), Some(advance_fn)) = (
        apis.cgs_main_connection_id,
        apis.sls_window_query_windows,
        apis.sls_window_query_result_copy_windows,
        apis.sls_window_iterator_advance,
    ) else {
        return out;
    };
    let (Some(get_wid), Some(get_parent), Some(get_attrs), Some(get_tags)) = (
        apis.sls_window_iterator_get_window_id,
        apis.sls_window_iterator_get_parent_id,
        apis.sls_window_iterator_get_attributes,
        apis.sls_window_iterator_get_tags,
    ) else {
        return out;
    };

    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return out;
        }
        let nums: Vec<OwnedCF> = wids.iter().map(|&wid| cf_number_from_u32(wid)).collect();
        let ptrs: Vec<*const c_void> = nums.iter().map(OwnedCF::as_ptr).collect();
        let arr = cf_array_of_ptrs(&ptrs);
        let Some(query) = OwnedCF::from_owned(query_fn(cid, arr.as_ptr(), wids.len() as i32)) else {
            return out;
        };
        let Some(iter) = OwnedCF::from_owned(copy_fn(query.as_ptr())) else { return out };

        out.reserve(wids.len());
        while advance_fn(iter.as_ptr()) {
            let wid = get_wid(iter.as_ptr());
            let title = apis.sls_window_iterator_copy_title.and_then(|copy_title| {
                OwnedCF::from_owned(copy_title(iter.as_ptr()))
                    .and_then(|t| cf_string_to_rust(t.as_ptr()))
            });
            out.insert(
                wid,
                SlsWindowMeta {
                    parent_id: get_parent(iter.as_ptr()),
                    attrs: get_attrs(iter.as_ptr()),
                    tags: get_tags(iter.as_ptr()),
                    title,
                },
            );
        }
    }
    out
}

pub fn discover_windows_snapshot(
    ax_cache: &AxWindowCache,
    own_pid: Pid,
    cfg: &Config,
) -> DiscoverySnapshot {
    let topology = query_space_topology();
    let apps = running_app_metadata();
    let regular_pids: Vec<Pid> = apps
        .iter()
        .filter(|(&pid, entry)| matches!(entry, AppEntry::Regular(_)) && pid != own_pid)
        .map(|(&pid, _)| pid)
        .collect();

    let raw_list = unsafe {
        CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ALL | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            K_CG_NULL_WINDOW_ID,
        )
    };
    let Some(list) = (unsafe { OwnedCF::from_owned(raw_list) }) else {
        return DiscoverySnapshot { regular_pids, ..Default::default() };
    };

    let mut candidates = Vec::new();
    for i in 0..unsafe { CFArrayGetCount(list.as_ptr()) } {
        let dict = unsafe { CFArrayGetValueAtIndex(list.as_ptr(), i) };
        if dict.is_null() {
            continue;
        }
        // Cheap integer/float filters before String allocations or WindowServer Space IPC.
        let Some(pid) = (unsafe { cf_number_i64(dict_get_cf(dict, kCGWindowOwnerPID)) }).map(|n| n as i32) else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        let app_meta = match apps.get(&pid) {
            Some(AppEntry::NonRegular) => continue,
            Some(AppEntry::Regular(meta)) => Some(meta),
            None => None,
        };
        let layer = unsafe { cf_number_i64(dict_get_cf(dict, kCGWindowLayer)) }.unwrap_or(0) as i32;
        let alpha = unsafe { cf_number_f64(dict_get_cf(dict, kCGWindowAlpha)) }.unwrap_or(1.0);
        let Some(wid) = (unsafe { cf_number_i64(dict_get_cf(dict, kCGWindowNumber)) }).map(|n| n as u32) else {
            continue;
        };
        if layer != 0 || alpha <= 0.01 || wid == 0 {
            continue;
        }

        let bounds_dict = unsafe { dict_get_cf(dict, kCGWindowBounds) };
        let mut rect = CGRect::default();
        let has_bounds = unsafe {
            !bounds_dict.is_null()
                && CFGetTypeID(bounds_dict) != 0
                && CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut rect)
        };
        if !has_bounds || rect.size.width < 50.0 || rect.size.height < 50.0 {
            continue;
        }

        let app_name = app_meta
            .filter(|m| !m.name.is_empty())
            .map(|m| m.name.clone())
            .unwrap_or_else(|| unsafe { cf_string_to_rust(dict_get_cf(dict, kCGWindowOwnerName)) }.unwrap_or_default());
        let bundle_id = app_meta.map(|m| m.bundle_id.clone()).unwrap_or_default();
        if is_ignored_app(&bundle_id, &app_name) {
            continue;
        }

        let space_ids = spaces_for_window(wid);
        let is_on_current_space = space_ids.is_empty()
            || topology.current_spaces.is_empty()
            || space_ids.iter().any(|sid| topology.current_spaces.contains(sid));
        let space_label = space_ids
            .iter()
            .find_map(|sid| topology.space_index_map.get(sid))
            .map(|idx| format!("D{idx}"));

        candidates.push(WindowInfo {
            id: wid,
            pid,
            app_name,
            bundle_id,
            title: unsafe { cf_string_to_rust(dict_get_cf(dict, kCGWindowName)) }.unwrap_or_default(),
            bounds: Rect { x: rect.origin.x, y: rect.origin.y, width: rect.size.width, height: rect.size.height },
            space_ids,
            space_label,
            is_on_current_space,
            is_minimized: false,
            is_hidden: app_meta.is_some_and(|m| m.is_hidden),
            layer,
            alpha,
            last_focused_seq: 0,
            parent_id: 0,
            sls_attrs: 0,
            sls_tags: 0,
            has_sls_info: false,
            ax_role: None,
            ax_subrole: None,
            z_order: i as usize,
        });
    }

    // Batch-query SkyLight metadata before AX IPC so ghost/child windows and off-Space-only PIDs are skipped.
    let candidate_wids: Vec<WindowId> = candidates.iter().map(|w| w.id).collect();
    let sls_meta_map = query_sls_window_metadata(&candidate_wids);
    let parent_map: HashMap<WindowId, WindowId> = sls_meta_map
        .iter()
        .filter(|(_, meta)| meta.parent_id != 0)
        .map(|(&wid, meta)| (wid, meta.parent_id))
        .collect();

    let has_topology = topology.total_spaces > 0;
    let mut pids_to_refresh = HashSet::new();
    let mut filtered = Vec::with_capacity(candidates.len());

    for mut win in candidates {
        if let Some(sls) = sls_meta_map.get(&win.id) {
            win.has_sls_info = true;
            win.parent_id = sls.parent_id;
            win.sls_attrs = sls.attrs;
            win.sls_tags = sls.tags;
            win.is_minimized |= (sls.tags & SLS_TAG_MINIMIZED) != 0;
            if win.title.is_empty() {
                if let Some(ref sls_title) = sls.title {
                    if !sls_title.is_empty() {
                        win.title = sls_title.clone();
                    }
                }
            }
        }
        if (has_topology && win.space_ids.is_empty() && !win.is_minimized)
            || !is_switchable_window(&win, own_pid, cfg.show_other_spaces, cfg.show_minimized)
        {
            continue;
        }
        if win.is_on_current_space || win.is_minimized {
            pids_to_refresh.insert(win.pid);
        }
        filtered.push(win);
    }

    if !pids_to_refresh.is_empty() && crate::macos::permissions::is_accessibility_trusted() {
        let pids_vec: Vec<Pid> = pids_to_refresh.into_iter().collect();
        ax_cache.refresh_current_space_ax(&pids_vec, cfg.ax_timeout_secs);
    }

    let windows = filtered
        .into_iter()
        .filter_map(|mut win| {
            if let Some(meta) = ax_cache.get_meta(win.id) {
                if let Some(ax_title) = meta.title.filter(|t| !t.is_empty()) {
                    win.title = ax_title;
                }
                win.is_minimized |= meta.is_minimized;
                win.ax_role = meta.role;
                win.ax_subrole = meta.subrole;
            }
            is_switchable_window(&win, own_pid, cfg.show_other_spaces, cfg.show_minimized)
                .then_some(win)
        })
        .collect();

    DiscoverySnapshot { windows, parent_map, regular_pids }
}

pub fn discover_windows(ax_cache: &AxWindowCache, own_pid: Pid, cfg: &Config) -> Vec<WindowInfo> {
    discover_windows_snapshot(ax_cache, own_pid, cfg).windows
}
