use crate::config::Config;
use crate::macos::ffi::{
    build_remote_ax_token, cf_array_of_ptrs, cf_bool, cf_data_from_bytes, cf_number_f64,
    cf_number_from_u32, cf_number_i64, cf_string, cf_string_to_rust, dict_get_raw,
    AXUIElementCopyAttributeValue, AXUIElementCreateApplication, AXUIElementSetMessagingTimeout,
    CFArrayGetCount, CFArrayGetValueAtIndex, CFGetTypeID, CGRectC,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, OwnedAxElement, OwnedCF,
    PrivateApis, K_AX_ERROR_SUCCESS, K_CG_NULL_WINDOW_ID,
    K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS, K_CG_WINDOW_LIST_OPTION_ALL,
};
use crate::state::{
    is_switchable_window, FocusQueryResult, Pid, Rect, SpaceId, WindowId, WindowInfo,
    SLS_TAG_MINIMIZED,
};
use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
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
    is_regular: bool,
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

#[derive(Debug, Default)]
pub struct AxWindowCache {
    elements: Mutex<HashMap<WindowId, OwnedAxElement>>,
    meta: Mutex<HashMap<WindowId, AxWindowMeta>>,
}

impl AxWindowCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, wid: WindowId) -> Option<OwnedAxElement> {
        self.elements.lock().ok()?.get(&wid).cloned()
    }

    pub fn insert(&self, wid: WindowId, el: OwnedAxElement) {
        if let Ok(mut guard) = self.elements.lock() {
            guard.insert(wid, el);
        }
    }

    pub fn prune(&self, removed: &[WindowId]) {
        if removed.is_empty() {
            return;
        }
        if let Ok(mut els) = self.elements.lock() {
            for id in removed {
                els.remove(id);
            }
        }
        if let Ok(mut meta) = self.meta.lock() {
            for id in removed {
                meta.remove(id);
            }
        }
    }

    fn get_meta(&self, wid: WindowId) -> Option<AxWindowMeta> {
        self.meta.lock().ok()?.get(&wid).cloned()
    }

    pub fn refresh_current_space_ax(&self, pids: &[Pid], timeout_secs: f32) {
        let Some(get_window_fn) = PrivateApis::get().ax_ui_element_get_window else {
            return;
        };
        let k_windows = cf_string("AXWindows");
        let k_title = cf_string("AXTitle");
        let k_minimized = cf_string("AXMinimized");
        let k_role = cf_string("AXRole");
        let k_subrole = cf_string("AXSubrole");

        let mut new_elements = Vec::new();
        let mut new_meta = Vec::new();

        for &pid in pids {
            unsafe {
                let app_ptr = AXUIElementCreateApplication(pid);
                let Some(app_el) = OwnedCF::from_owned(app_ptr) else {
                    continue;
                };
                AXUIElementSetMessagingTimeout(app_el.as_ptr(), timeout_secs);

                let mut val: *const c_void = ptr::null();
                let err = AXUIElementCopyAttributeValue(app_el.as_ptr(), k_windows.as_ptr(), &mut val);
                if err != K_AX_ERROR_SUCCESS || val.is_null() {
                    continue;
                }
                let Some(arr) = OwnedCF::from_owned(val) else {
                    continue;
                };
                let count = CFArrayGetCount(arr.as_ptr());
                for i in 0..count {
                    let elem_ptr = CFArrayGetValueAtIndex(arr.as_ptr(), i);
                    let Some(elem) = OwnedCF::retain(elem_ptr) else {
                        continue;
                    };
                    let mut wid: u32 = 0;
                    if get_window_fn(elem.as_ptr(), &mut wid) == K_AX_ERROR_SUCCESS && wid != 0 {
                        let mut title = None;
                        let mut t_val: *const c_void = ptr::null();
                        if AXUIElementCopyAttributeValue(
                            elem.as_ptr(),
                            k_title.as_ptr(),
                            &mut t_val,
                        ) == K_AX_ERROR_SUCCESS
                        {
                            if let Some(t_cf) = OwnedCF::from_owned(t_val) {
                                title = cf_string_to_rust(t_cf.as_ptr());
                            }
                        }

                        let mut is_minimized = false;
                        let mut m_val: *const c_void = ptr::null();
                        if AXUIElementCopyAttributeValue(
                            elem.as_ptr(),
                            k_minimized.as_ptr(),
                            &mut m_val,
                        ) == K_AX_ERROR_SUCCESS
                        {
                            if let Some(m_cf) = OwnedCF::from_owned(m_val) {
                                is_minimized = cf_bool(m_cf.as_ptr()).unwrap_or(false);
                            }
                        }

                        let mut role = None;
                        let mut r_val: *const c_void = ptr::null();
                        if AXUIElementCopyAttributeValue(
                            elem.as_ptr(),
                            k_role.as_ptr(),
                            &mut r_val,
                        ) == K_AX_ERROR_SUCCESS
                        {
                            if let Some(r_cf) = OwnedCF::from_owned(r_val) {
                                role = cf_string_to_rust(r_cf.as_ptr());
                            }
                        }

                        let mut subrole = None;
                        let mut sr_val: *const c_void = ptr::null();
                        if AXUIElementCopyAttributeValue(
                            elem.as_ptr(),
                            k_subrole.as_ptr(),
                            &mut sr_val,
                        ) == K_AX_ERROR_SUCCESS
                        {
                            if let Some(sr_cf) = OwnedCF::from_owned(sr_val) {
                                subrole = cf_string_to_rust(sr_cf.as_ptr());
                            }
                        }

                        new_elements.push((wid, OwnedAxElement(elem)));
                        new_meta.push((
                            wid,
                            AxWindowMeta {
                                title,
                                is_minimized,
                                role,
                                subrole,
                            },
                        ));
                    }
                }
            }
        }

        if let Ok(mut els) = self.elements.lock() {
            for (wid, el) in new_elements {
                els.insert(wid, el);
            }
        }
        if let Ok(mut meta) = self.meta.lock() {
            for (wid, m) in new_meta {
                meta.insert(wid, m);
            }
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
            let token_bytes = build_remote_ax_token(pid, elem_id);
            let data = cf_data_from_bytes(&token_bytes);
            unsafe {
                let raw_el = create_token_fn(data.as_ptr());
                let Some(el) = OwnedCF::from_owned(raw_el) else {
                    continue;
                };
                let mut found_wid: u32 = 0;
                if get_window_fn(el.as_ptr(), &mut found_wid) == K_AX_ERROR_SUCCESS
                    && found_wid == wid
                {
                    let wrapped = OwnedAxElement(el);
                    self.insert(wid, wrapped.clone());
                    return Some(wrapped);
                }
            }
        }
        None
    }

    fn query_window_attr(&self, app_el: &OwnedCF, attr_name: &str) -> Option<WindowId> {
        let get_window_fn = PrivateApis::get().ax_ui_element_get_window?;
        let k_attr = cf_string(attr_name);
        unsafe {
            let mut val: *const c_void = ptr::null();
            if AXUIElementCopyAttributeValue(app_el.as_ptr(), k_attr.as_ptr(), &mut val)
                != K_AX_ERROR_SUCCESS
                || val.is_null()
            {
                return None;
            }
            let win_el = OwnedCF::from_owned(val)?;
            let mut wid: u32 = 0;
            if get_window_fn(win_el.as_ptr(), &mut wid) == K_AX_ERROR_SUCCESS && wid != 0 {
                self.insert(wid, OwnedAxElement(win_el));
                Some(wid)
            } else {
                None
            }
        }
    }

    pub fn focused_window_for_pid(&self, pid: Pid, timeout_secs: f32) -> Option<WindowId> {
        let app_el = unsafe { OwnedCF::from_owned(AXUIElementCreateApplication(pid)) }?;
        unsafe {
            AXUIElementSetMessagingTimeout(app_el.as_ptr(), timeout_secs);
        }
        self.query_window_attr(&app_el, "AXFocusedWindow")
    }

    /// Queries the frontmost application's `AXFocusedWindow`, and only queries `AXMainWindow`
    /// if `AXFocusedWindow` returned `None` or a window ID not recognized by `known_in_store`.
    pub fn query_app_focus(
        &self,
        pid: Pid,
        timeout_secs: f32,
        known_in_store: impl Fn(WindowId) -> bool,
    ) -> FocusQueryResult {
        let Some(app_el) = (unsafe { OwnedCF::from_owned(AXUIElementCreateApplication(pid)) }) else {
            return FocusQueryResult {
                frontmost_pid: pid,
                ax_focused_wid: None,
                ax_main_wid: None,
            };
        };
        unsafe {
            AXUIElementSetMessagingTimeout(app_el.as_ptr(), timeout_secs);
        }
        let ax_focused_wid = self.query_window_attr(&app_el, "AXFocusedWindow");
        let ax_main_wid = match ax_focused_wid {
            Some(wid) if known_in_store(wid) => None,
            _ => self.query_window_attr(&app_el, "AXMainWindow"),
        };
        FocusQueryResult {
            frontmost_pid: pid,
            ax_focused_wid,
            ax_main_wid,
        }
    }
}

/// Returns the PID of macOS's current frontmost application (must be called on the main thread).
pub fn frontmost_app_pid() -> Option<Pid> {
    let ws = NSWorkspace::sharedWorkspace();
    ws.frontmostApplication().map(|app| app.processIdentifier())
}

/// Queries SkyLight for a single window's `parent_id` (used lazily when an `AXFocusedWindow`
/// refers to a filtered child dialog/sheet not already in the discovery snapshot's `parent_map`).
pub fn query_parent_window_id(wid: WindowId) -> Option<WindowId> {
    query_sls_window_metadata(&[wid])
        .get(&wid)
        .map(|m| m.parent_id)
        .filter(|&p| p != 0)
}

pub fn query_space_topology() -> SpaceTopology {
    let apis = PrivateApis::get();
    let (Some(conn_fn), Some(spaces_fn)) =
        (apis.cgs_main_connection_id, apis.cgs_copy_managed_display_spaces)
    else {
        return SpaceTopology::default();
    };

    let mut topology = SpaceTopology::default();
    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return topology;
        }
        let raw_displays = spaces_fn(cid);
        let Some(displays) = OwnedCF::from_owned(raw_displays) else {
            return topology;
        };
        let display_count = CFArrayGetCount(displays.as_ptr());
        let mut next_index = 1usize;

        for d in 0..display_count {
            let dict = CFArrayGetValueAtIndex(displays.as_ptr(), d);
            if dict.is_null() {
                continue;
            }

            let current_dict = dict_get_raw(dict, "Current Space");
            if !current_dict.is_null() {
                if let Some(sid) = cf_number_i64(dict_get_raw(current_dict, "ManagedSpaceID")) {
                    topology.current_spaces.insert(sid as SpaceId);
                }
            }

            let spaces_arr = dict_get_raw(dict, "Spaces");
            if !spaces_arr.is_null() {
                let s_count = CFArrayGetCount(spaces_arr);
                for s in 0..s_count {
                    let s_dict = CFArrayGetValueAtIndex(spaces_arr, s);
                    if let Some(sid) = cf_number_i64(dict_get_raw(s_dict, "ManagedSpaceID")) {
                        let sid = sid as SpaceId;
                        topology.space_index_map.entry(sid).or_insert_with(|| {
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
    let (Some(conn_fn), Some(copy_fn)) =
        (apis.cgs_main_connection_id, apis.cgs_copy_spaces_for_windows)
    else {
        return Vec::new();
    };
    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return Vec::new();
        }
        let num = cf_number_from_u32(wid);
        let arr = cf_array_of_ptrs(&[num.as_ptr()]);
        // mask 0x7 queries all spaces (user, fullscreen, current)
        let raw_spaces = copy_fn(cid, 0x7, arr.as_ptr());
        let Some(spaces) = OwnedCF::from_owned(raw_spaces) else {
            return Vec::new();
        };
        let count = CFArrayGetCount(spaces.as_ptr());
        let mut out = Vec::with_capacity(count.max(0) as usize);
        for i in 0..count {
            let item = CFArrayGetValueAtIndex(spaces.as_ptr(), i);
            if let Some(sid) = cf_number_i64(item) {
                out.push(sid as SpaceId);
            }
        }
        out
    }
}

fn running_app_metadata() -> HashMap<Pid, AppMeta> {
    let mut map = HashMap::new();
    let ws = NSWorkspace::sharedWorkspace();
    let apps = ws.runningApplications();
    for app in apps.iter() {
        let pid = app.processIdentifier();
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bundle_id = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let is_hidden = app.isHidden();
        let is_regular = app.activationPolicy() == NSApplicationActivationPolicy::Regular;
        map.insert(
            pid,
            AppMeta {
                name,
                bundle_id,
                is_hidden,
                is_regular,
            },
        );
    }
    map
}

fn query_sls_window_metadata(wids: &[WindowId]) -> HashMap<WindowId, SlsWindowMeta> {
    let mut out = HashMap::new();
    if wids.is_empty() {
        return out;
    }
    let apis = PrivateApis::get();
    let (
        Some(conn_fn),
        Some(query_fn),
        Some(copy_windows_fn),
        Some(advance_fn),
        Some(get_wid_fn),
        Some(get_parent_fn),
        Some(get_attrs_fn),
        Some(get_tags_fn),
    ) = (
        apis.cgs_main_connection_id,
        apis.sls_window_query_windows,
        apis.sls_window_query_result_copy_windows,
        apis.sls_window_iterator_advance,
        apis.sls_window_iterator_get_window_id,
        apis.sls_window_iterator_get_parent_id,
        apis.sls_window_iterator_get_attributes,
        apis.sls_window_iterator_get_tags,
    )
    else {
        return out;
    };

    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return out;
        }
        let nums: Vec<OwnedCF> = wids.iter().map(|&wid| cf_number_from_u32(wid)).collect();
        let ptrs: Vec<*const c_void> = nums.iter().map(|n| n.as_ptr()).collect();
        let arr = cf_array_of_ptrs(&ptrs);

        let raw_query = query_fn(cid, arr.as_ptr(), wids.len() as i32);
        let Some(query) = OwnedCF::from_owned(raw_query) else {
            return out;
        };
        let raw_iter = copy_windows_fn(query.as_ptr());
        let Some(iter) = OwnedCF::from_owned(raw_iter) else {
            return out;
        };

        while advance_fn(iter.as_ptr()) {
            let wid = get_wid_fn(iter.as_ptr());
            let parent_id = get_parent_fn(iter.as_ptr());
            let attrs = get_attrs_fn(iter.as_ptr());
            let tags = get_tags_fn(iter.as_ptr());
            let title = apis.sls_window_iterator_copy_title.and_then(|copy_title_fn| {
                let raw_title = copy_title_fn(iter.as_ptr());
                OwnedCF::from_owned(raw_title).and_then(|t| cf_string_to_rust(t.as_ptr()))
            });
            out.insert(
                wid,
                SlsWindowMeta {
                    parent_id,
                    attrs,
                    tags,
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
        .filter(|(&pid, meta)| meta.is_regular && pid != own_pid)
        .map(|(&pid, _)| pid)
        .collect();

    let raw_list = unsafe {
        CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ALL | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            K_CG_NULL_WINDOW_ID,
        )
    };
    let Some(list) = (unsafe { OwnedCF::from_owned(raw_list) }) else {
        return DiscoverySnapshot {
            windows: Vec::new(),
            parent_map: HashMap::new(),
            regular_pids,
        };
    };

    let count = unsafe { CFArrayGetCount(list.as_ptr()) };
    let mut candidates = Vec::new();
    let mut pids_to_refresh = HashSet::new();

    for i in 0..count {
        let dict = unsafe { CFArrayGetValueAtIndex(list.as_ptr(), i) };
        if dict.is_null() {
            continue;
        }
        let Some(wid) =
            (unsafe { cf_number_i64(dict_get_raw(dict, "kCGWindowNumber")) }).map(|n| n as u32)
        else {
            continue;
        };
        let Some(pid) =
            (unsafe { cf_number_i64(dict_get_raw(dict, "kCGWindowOwnerPID")) }).map(|n| n as i32)
        else {
            continue;
        };
        let layer =
            unsafe { cf_number_i64(dict_get_raw(dict, "kCGWindowLayer")) }.unwrap_or(0) as i32;
        let alpha = unsafe { cf_number_f64(dict_get_raw(dict, "kCGWindowAlpha")) }.unwrap_or(1.0);
        let owner_name = unsafe { cf_string_to_rust(dict_get_raw(dict, "kCGWindowOwnerName")) }
            .unwrap_or_default();
        let cg_title =
            unsafe { cf_string_to_rust(dict_get_raw(dict, "kCGWindowName")) }.unwrap_or_default();

        let bounds_dict = unsafe { dict_get_raw(dict, "kCGWindowBounds") };
        let mut rect = CGRectC::default();
        let has_bounds = unsafe {
            !bounds_dict.is_null()
                && CFGetTypeID(bounds_dict) != 0
                && CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut rect)
        };
        if !has_bounds {
            continue;
        }

        let app_meta = apps.get(&pid);
        // Only include regular GUI applications (avoids status bar helpers / background daemons)
        if let Some(meta) = app_meta {
            if !meta.is_regular {
                continue;
            }
        }

        let space_ids = spaces_for_window(wid);
        let is_on_current_space = if space_ids.is_empty() || topology.current_spaces.is_empty() {
            true
        } else {
            space_ids
                .iter()
                .any(|sid| topology.current_spaces.contains(sid))
        };
        let space_label = space_ids
            .iter()
            .find_map(|sid| topology.space_index_map.get(sid))
            .map(|idx| format!("D{idx}"));

        let info = WindowInfo {
            id: wid,
            pid,
            app_name: app_meta
                .filter(|m| !m.name.is_empty())
                .map(|m| m.name.clone())
                .unwrap_or(owner_name),
            bundle_id: app_meta.map(|m| m.bundle_id.clone()).unwrap_or_default(),
            title: cg_title,
            bounds: Rect {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width,
                height: rect.size.height,
            },
            space_ids,
            space_label,
            is_on_current_space,
            is_minimized: false,
            is_hidden: app_meta.map(|m| m.is_hidden).unwrap_or(false),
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
        };

        if is_switchable_window(&info, own_pid, true, true) {
            pids_to_refresh.insert(pid);
            candidates.push(info);
        }
    }

    // Batch-query SkyLight window attributes, tags, parent IDs, and titles.
    let candidate_wids: Vec<WindowId> = candidates.iter().map(|w| w.id).collect();
    let sls_meta_map = query_sls_window_metadata(&candidate_wids);
    let parent_map: HashMap<WindowId, WindowId> = sls_meta_map
        .iter()
        .filter(|(_, meta)| meta.parent_id != 0)
        .map(|(&wid, meta)| (wid, meta.parent_id))
        .collect();

    // Refresh AX metadata only if Accessibility is trusted (avoids hangs/errors otherwise)
    let pids_vec: Vec<Pid> = pids_to_refresh.into_iter().collect();
    if crate::macos::permissions::is_accessibility_trusted() {
        ax_cache.refresh_current_space_ax(&pids_vec, cfg.ax_timeout_secs);
    }

    let has_topology = topology.total_spaces > 0;
    let mut result = Vec::with_capacity(candidates.len());
    for mut win in candidates {
        if let Some(sls) = sls_meta_map.get(&win.id) {
            win.has_sls_info = true;
            win.parent_id = sls.parent_id;
            win.sls_attrs = sls.attrs;
            win.sls_tags = sls.tags;
            if (sls.tags & SLS_TAG_MINIMIZED) != 0 {
                win.is_minimized = true;
            }
            if win.title.is_empty() {
                if let Some(ref sls_title) = sls.title {
                    if !sls_title.is_empty() {
                        win.title = sls_title.clone();
                    }
                }
            }
        }
        if let Some(meta) = ax_cache.get_meta(win.id) {
            if let Some(ax_title) = meta.title {
                if !ax_title.is_empty() {
                    win.title = ax_title;
                }
            }
            win.is_minimized = win.is_minimized || meta.is_minimized;
            win.ax_role = meta.role;
            win.ax_subrole = meta.subrole;
        }
        // Filter out AppKit's internal off-Space dummy/helper windows (e.g. 500x500 / 64x64 at y=456)
        // that are not assigned to any Space and are not minimized.
        if has_topology && win.space_ids.is_empty() && !win.is_minimized {
            continue;
        }
        if is_switchable_window(&win, own_pid, cfg.show_other_spaces, cfg.show_minimized) {
            result.push(win);
        }
    }

    DiscoverySnapshot {
        windows: result,
        parent_map,
        regular_pids,
    }
}

pub fn discover_windows(ax_cache: &AxWindowCache, own_pid: Pid, cfg: &Config) -> Vec<WindowInfo> {
    discover_windows_snapshot(ax_cache, own_pid, cfg).windows
}
