use alttab_rs::config::Config;
use alttab_rs::macos::ax_observer::AxObserverManager;
use alttab_rs::macos::capture::{capture_batch, save_cg_image_as_png, ThumbnailCache};
use alttab_rs::macos::ffi::{
    dispatch_after_f, dispatch_main_queue, dispatch_resume, dispatch_set_context,
    dispatch_source_create, dispatch_source_set_event_handler_f, dispatch_source_type_signal,
    dispatch_time, kCFRunLoopCommonModes, CFRunLoopAddSource, CFRunLoopGetMain, CFRunLoopRef,
    CFRunLoopRemoveSource, CFRunLoopSourceContext, CFRunLoopSourceCreate, CFRunLoopSourceRef,
    CFRunLoopSourceSignal, CFRunLoopWakeUp, CFTypeRef, OwnedCF, DISPATCH_TIME_NOW,
};
use alttab_rs::macos::focus::focus_window;
use alttab_rs::macos::hotkey::{spawn_hotkey_tap, AtomicHotkeyConfig, HotkeyCommand};
use alttab_rs::macos::observer::{SystemEvent, WorkspaceObserver};
use alttab_rs::macos::permissions::{check_permissions, is_accessibility_trusted};
use alttab_rs::macos::windows::{
    discover_windows, discover_windows_snapshot, frontmost_app_pid, query_parent_window_id,
    AxWindowCache,
};
use alttab_rs::state::{
    FocusQueryResult, Pid, SwitcherAction, SwitcherSession, WindowId, WindowInfo, WindowStore,
};
use alttab_rs::ui::hud::HudController;
use objc2::rc::autoreleasepool;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const COMMIT_GUARD_WINDOW: Duration = Duration::from_millis(250);
const LOG_FILE_PATH: &str = "/tmp/alttab-rs.log";
const LOG_BACKUP_PATH: &str = "/tmp/alttab-rs.log.old";
const MAX_LOG_BYTES: u64 = 512 * 1024;
const TOAST_DURATION_NS: i64 = 1_400_000_000;

#[derive(Serialize)]
struct CaptureItemResult {
    window_id: u32,
    app_name: String,
    title: String,
    is_on_current_space: bool,
    succeeded: bool,
    backend: Option<&'static str>,
    width: usize,
    height: usize,
    file: Option<String>,
    error: Option<String>,
}

impl CaptureItemResult {
    fn from_win(
        win: &WindowInfo,
        backend: Option<&'static str>,
        width: usize,
        height: usize,
        file: Option<String>,
        error: Option<String>,
    ) -> Self {
        Self {
            window_id: win.id,
            app_name: win.app_name.clone(),
            title: win.title.clone(),
            is_on_current_space: win.is_on_current_space,
            succeeded: error.is_none(),
            backend,
            width,
            height,
            file,
            error,
        }
    }
}

#[derive(Serialize)]
struct CaptureSummary {
    screen_recording_permission: bool,
    attempted: usize,
    succeeded: usize,
    elapsed_ms: u128,
    results: Vec<CaptureItemResult>,
}

fn print_usage() {
    eprintln!(
        "Usage: alttab-rs [OPTIONS]\n\n\
         Options:\n\
         \t--show-config              Show config search hierarchy, loaded files, and effective config\n\
         \t--check-permissions        Print TCC & private SkyLight symbol status as JSON\n\
         \t--list-windows [--json]    Discover windows across all Spaces\n\
         \t--capture-test <dir>       Capture up to 8 window thumbnails into <dir> as PNG\n\
         \t--focus <window_id>        Focus a specific CGWindowID using AltTab's sequence\n\
         \t--hud-preview <seconds>    Show the native NSPanel HUD for <seconds> and exit\n\
         \t--help                     Show this message"
    );
}

/// Formats current UTC time as `YYYY-MM-DDTHH:MM:SSZ` via `libc::gmtime_r` (zero crates).
fn utc_timestamp() -> [u8; 20] {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let now = unsafe { libc::time(ptr::null_mut()) };
    unsafe { libc::gmtime_r(&now, &mut tm) };
    let mut buf = [0u8; 20];
    let _ = write!(
        &mut buf[..],
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );
    buf
}

/// Single-destination bounded log writer for daemon mode (512 KB cap + 1 `.old` backup).
struct RotatingFileWriter {
    file: Option<std::fs::File>,
    written: u64,
}

impl RotatingFileWriter {
    fn open() -> Option<Self> {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(LOG_FILE_PATH).ok()?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Some(Self { file: Some(file), written })
    }

    fn rotate_if_needed(&mut self) {
        if self.written < MAX_LOG_BYTES {
            return;
        }
        self.file = None;
        let _ = std::fs::rename(LOG_FILE_PATH, LOG_BACKUP_PATH);
        self.file = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(LOG_FILE_PATH).ok();
        self.written = 0;
    }
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.rotate_if_needed();
        if let Some(ref mut f) = self.file {
            if f.write_all(buf).is_ok() {
                self.written += buf.len() as u64;
                return Ok(buf.len());
            }
        }
        let _ = std::io::stderr().write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(ref mut f) = self.file {
            let _ = f.flush();
        }
        Ok(())
    }
}

fn init_logger(is_daemon: bool) {
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    builder.format(|buf, record| {
        let ts = utc_timestamp();
        let ts_str = std::str::from_utf8(&ts).unwrap_or("0000-00-00T00:00:00Z");
        writeln!(buf, "[{ts_str} {:<5} {}] {}", record.level(), record.target(), record.args())
    });
    if is_daemon {
        if let Some(writer) = RotatingFileWriter::open() {
            builder.target(env_logger::Target::Pipe(Box::new(writer)));
        }
    }
    builder.init();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let is_daemon = !args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--help" | "-h" | "--show-config" | "--check-permissions" | "--list-windows"
                | "--capture-test" | "--focus" | "--hud-preview"
        )
    });
    init_logger(is_daemon);

    if args.iter().any(|a| a == "--help" || a == "-h") {
        return print_usage();
    }

    let report = Config::load_with_report();
    let cfg = report.config.clone();
    let own_pid = std::process::id() as i32;

    if args.iter().any(|a| a == "--show-config") {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else if args.iter().any(|a| a == "--check-permissions") {
        println!("{}", serde_json::to_string_pretty(&check_permissions(false)).unwrap());
    } else if args.iter().any(|a| a == "--list-windows") {
        let windows = discover_windows(&AxWindowCache::new(), own_pid, &cfg);
        if args.iter().any(|a| a == "--json") {
            println!("{}", serde_json::to_string_pretty(&windows).unwrap());
        } else {
            for w in &windows {
                let status = if w.is_minimized { "min" } else if w.is_on_current_space { "cur" } else { "other" };
                println!(
                    "wid={:<6} pid={:<6} [{}|{}] {} — {}",
                    w.id, w.pid, w.space_label.as_deref().unwrap_or("?"), status, w.app_name, w.title
                );
            }
            println!("Total: {} windows", windows.len());
        }
    } else if let Some(pos) = args.iter().position(|a| a == "--capture-test") {
        let out_dir = args.get(pos + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("captures"));
        run_capture_test(&cfg, own_pid, &out_dir);
    } else if let Some(pos) = args.iter().position(|a| a == "--focus") {
        let Some(wid) = args.get(pos + 1).and_then(|s| s.parse::<u32>().ok()) else {
            eprintln!("Missing or invalid <window_id>");
            std::process::exit(1);
        };
        let ax_cache = AxWindowCache::new();
        let windows = discover_windows(&ax_cache, own_pid, &cfg);
        let Some(target) = windows.iter().find(|w| w.id == wid) else {
            eprintln!("Window {wid} not found among switchable windows");
            std::process::exit(1);
        };
        match focus_window(target, &ax_cache) {
            Ok(()) => println!("Focused wid={} ({} — {})", target.id, target.app_name, target.title),
            Err(e) => {
                eprintln!("Failed to focus wid={wid}: {e}");
                std::process::exit(1);
            }
        }
    } else if let Some(pos) = args.iter().position(|a| a == "--hud-preview") {
        let secs = args.get(pos + 1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(2);
        run_hud_preview(cfg, own_pid, secs);
    } else {
        run_daemon(cfg, own_pid);
    }
}

fn run_capture_test(cfg: &Config, own_pid: i32, out_dir: &PathBuf) {
    if let Err(e) = std::fs::create_dir_all(out_dir) {
        eprintln!("Failed to create output dir {}: {e}", out_dir.display());
        std::process::exit(1);
    }

    let perms = check_permissions(false);
    let mut windows = discover_windows(&AxWindowCache::new(), own_pid, cfg);
    windows.truncate(8);

    let started = Instant::now();
    let wids: Vec<u32> = windows.iter().map(|w| w.id).collect();
    let mut batch = capture_batch(
        &wids,
        cfg.capture_backend,
        cfg.thumbnail_width as usize,
        cfg.thumbnail_height as usize,
        cfg.capture_concurrency,
    );

    let mut succeeded = 0usize;
    let results: Vec<_> = windows
        .iter()
        .map(|win| match batch.remove(&win.id) {
            Some(Ok(thumb)) => {
                let file_path = out_dir.join(format!("win_{}_{}.png", win.id, thumb.backend));
                match save_cg_image_as_png(&thumb.cg_image, &file_path) {
                    Ok((w, h)) => {
                        succeeded += 1;
                        CaptureItemResult::from_win(win, Some(thumb.backend), w, h, Some(file_path.display().to_string()), None)
                    }
                    Err(err) => CaptureItemResult::from_win(win, Some(thumb.backend), thumb.width, thumb.height, None, Some(err)),
                }
            }
            Some(Err(err)) => CaptureItemResult::from_win(win, None, 0, 0, None, Some(err)),
            None => CaptureItemResult::from_win(win, None, 0, 0, None, Some("no capture result returned".to_string())),
        })
        .collect();

    let summary = CaptureSummary {
        screen_recording_permission: perms.screen_recording,
        attempted: windows.len(),
        succeeded,
        elapsed_ms: started.elapsed().as_millis(),
        results,
    };
    println!("{}", serde_json::to_string_pretty(&summary).unwrap());
}

fn run_hud_preview(cfg: Config, own_pid: i32, secs: u64) {
    let mtm = MainThreadMarker::new().expect("Must run on main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let windows = discover_windows(&AxWindowCache::new(), own_pid, &cfg);
    let wids: Vec<u32> = windows.iter().take(10).map(|w| w.id).collect();
    let thumbs: HashMap<_, _> = capture_batch(
        &wids,
        cfg.capture_backend,
        cfg.thumbnail_width as usize,
        cfg.thumbnail_height as usize,
        cfg.capture_concurrency,
    )
    .into_iter()
    .filter_map(|(wid, res)| res.ok().map(|t| (wid, t)))
    .collect();

    let mut hud = HudController::new(mtm);
    let win_refs: Vec<&WindowInfo> = windows.iter().collect();
    hud.show_or_update(&win_refs, usize::from(win_refs.len() > 1), &thumbs, 1, &cfg);

    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        unsafe {
            let until = objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.05);
            let _ = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                objc2_app_kit::NSEventMask::Any,
                Some(&until),
                objc2_foundation::NSDefaultRunLoopMode,
                true,
            );
        }
    }
    hud.hide();
    println!("HUD preview completed ({} windows, {} thumbnails, {}s)", windows.len(), thumbs.len(), secs);
}

#[derive(Debug, Clone, Copy)]
struct PendingCommit {
    wid: WindowId,
    pid: Pid,
    at: Instant,
}

struct MainWakeData {
    state: RefCell<DaemonState>,
    scheduled: Arc<AtomicBool>,
}

struct ToastHideCtx {
    data_ptr: *const MainWakeData,
    expected_gen: u64,
}

unsafe extern "C" fn main_wake_perform(info: *mut c_void) {
    if !info.is_null() {
        let data = &*(info as *const MainWakeData);
        data.scheduled.store(false, Ordering::Release);
        if let Ok(mut state) = data.state.try_borrow_mut() {
            autoreleasepool(|_| state.drain_events());
        }
    }
}

unsafe extern "C" fn sighup_handler(ctx: *mut c_void) {
    if !ctx.is_null() {
        if let Ok(mut state) = (*(ctx as *const MainWakeData)).state.try_borrow_mut() {
            autoreleasepool(|_| state.reload_config());
        }
    }
}

unsafe extern "C" fn toast_hide_callback(ctx: *mut c_void) {
    let boxed = Box::from_raw(ctx as *mut ToastHideCtx);
    if let Ok(mut state) = (*boxed.data_ptr).state.try_borrow_mut() {
        if state.toast_gen == boxed.expected_gen && !state.session.active {
            autoreleasepool(|_| state.hud.hide());
        }
    }
}

struct DaemonState {
    store: WindowStore,
    session: SwitcherSession,
    ax_cache: AxWindowCache,
    ax_observers: Option<AxObserverManager>,
    thumbs: ThumbnailCache,
    hud: HudController,
    cfg: Config,
    hotkey_cfg: Arc<AtomicHotkeyConfig>,
    own_pid: Pid,
    pending_commit: Option<PendingCommit>,
    hud_active_flag: Arc<AtomicBool>,
    thumbs_dirty_flag: Arc<AtomicBool>,
    toast_gen: u64,
    wake_data_ptr: *const MainWakeData,
    wake_fn: Arc<dyn Fn() + Send + Sync>,
    hotkey_rx: mpsc::Receiver<HotkeyCommand>,
    system_rx: mpsc::Receiver<SystemEvent>,
}

impl DaemonState {
    fn hide_hud(&mut self) {
        self.hud_active_flag.store(false, Ordering::Release);
        self.hud.hide();
    }

    fn refresh_windows(&mut self) -> (Vec<WindowId>, HashMap<WindowId, WindowId>) {
        let snapshot = discover_windows_snapshot(&self.ax_cache, self.own_pid, &self.cfg);
        let removed = self.store.reconcile(snapshot.windows, self.own_pid, &self.cfg);
        self.ax_cache.prune(&removed);
        self.thumbs.prune(&removed);
        self.hud.prune_icons(&snapshot.regular_pids);
        if let Some(ref ax_obs) = self.ax_observers {
            ax_obs.sync_pids(&snapshot.regular_pids);
        }
        (removed, snapshot.parent_map)
    }

    fn should_suppress_for_commit(&mut self, pid: Pid, resolved_wid: Option<WindowId>) -> bool {
        let Some(pc) = self.pending_commit else { return false };
        if pc.at.elapsed() >= COMMIT_GUARD_WINDOW || pid != pc.pid || resolved_wid == Some(pc.wid) {
            self.pending_commit = None;
            return false;
        }
        true
    }

    fn sync_live_focus(
        &mut self,
        parent_map: &HashMap<WindowId, WindowId>,
        apply_commit_guard: bool,
    ) -> Option<WindowId> {
        let Some(front_pid) = frontmost_app_pid() else {
            self.store.sync_focused_window(None);
            return None;
        };
        if front_pid == self.own_pid {
            return self.store.active_window_id();
        }

        let query = if is_accessibility_trusted() {
            self.ax_cache.query_app_focus(front_pid, self.cfg.ax_timeout_secs, |wid| {
                self.store.get(wid).is_some_and(|w| w.pid == front_pid && !w.is_minimized)
            })
        } else {
            FocusQueryResult { frontmost_pid: front_pid, ax_focused_wid: None, ax_main_wid: None }
        };

        // Lazily enrich parent_map when AX reports a filtered child dialog/sheet not already mapped.
        let mut enriched_parents;
        let effective_parents = if let Some(missing_wid) = [query.ax_focused_wid, query.ax_main_wid]
            .into_iter()
            .flatten()
            .find(|&wid| !self.store.contains(wid) && !parent_map.contains_key(&wid))
        {
            enriched_parents = parent_map.clone();
            let mut cur = missing_wid;
            for _ in 0..4 {
                let Some(parent) = query_parent_window_id(cur) else { break };
                enriched_parents.insert(cur, parent);
                if self.store.contains(parent) || enriched_parents.contains_key(&parent) {
                    break;
                }
                cur = parent;
            }
            &enriched_parents
        } else {
            parent_map
        };

        let resolved = self.store.resolve_focused_window(&query, effective_parents);
        if apply_commit_guard && self.should_suppress_for_commit(front_pid, resolved) {
            return self.store.active_window_id();
        }
        self.store.sync_focused_window(resolved);
        resolved
    }

    fn refresh_thumbnail_bg(&self, wid: WindowId) {
        self.thumbs.refresh_async(
            vec![wid],
            self.cfg.capture_backend,
            self.cfg.thumbnail_width as usize,
            self.cfg.thumbnail_height as usize,
            Arc::new(|| {}),
        );
    }

    fn show_toast_briefly(&mut self, msg: &str) {
        self.toast_gen = self.toast_gen.wrapping_add(1);
        self.hud.show_toast(msg);
        if self.wake_data_ptr.is_null() {
            return;
        }
        let ctx = Box::into_raw(Box::new(ToastHideCtx {
            data_ptr: self.wake_data_ptr,
            expected_gen: self.toast_gen,
        }));
        unsafe {
            dispatch_after_f(
                dispatch_time(DISPATCH_TIME_NOW, TOAST_DURATION_NS),
                dispatch_main_queue(),
                ctx as *mut c_void,
                toast_hide_callback,
            );
        }
    }

    fn reload_config(&mut self) {
        if self.session.active {
            self.session.on_cancel();
            self.hide_hud();
        }
        match Config::load_from_paths(&Config::search_paths()) {
            Ok(report) => {
                self.cfg = report.config;
                self.hotkey_cfg.update(&self.cfg);
                self.thumbs.set_concurrency(self.cfg.capture_concurrency);
                if let Some(ref ax_obs) = self.ax_observers {
                    ax_obs.set_timeout(self.cfg.ax_timeout_secs);
                }
                let (_, parent_map) = self.refresh_windows();
                self.sync_live_focus(&parent_map, false);

                let shortcut = self.cfg.shortcut_label();
                if report.loaded_paths.is_empty() {
                    log::info!("Reloaded config: using defaults (shortcut: {shortcut})");
                } else {
                    log::info!(
                        "Reloaded config from {:?} (shortcut: {shortcut}, backend: {:?})",
                        report.loaded_paths, self.cfg.capture_backend
                    );
                }
                self.show_toast_briefly(&format!("Config reloaded — {shortcut}"));
            }
            Err(errors) => {
                log::warn!("Config reload failed; keeping previous config: {}", errors.join("; "));
                self.show_toast_briefly("Config reload failed — check /tmp/alttab-rs.log");
            }
        }
    }

    fn drain_events(&mut self) {
        let (mut needs_refresh, mut needs_focus_sync, mut space_changed, mut app_terminated) =
            (false, false, false, false);
        let mut fast_focus_candidate: Option<(Pid, WindowId)> = None;

        while let Ok(ev) = self.system_rx.try_recv() {
            match ev {
                SystemEvent::AppLaunched(pid) => {
                    if let Some(ref ax_obs) = self.ax_observers {
                        ax_obs.attach_pid(pid);
                    }
                }
                SystemEvent::AppActivated(pid) => {
                    if let Some(ref ax_obs) = self.ax_observers {
                        ax_obs.attach_pid(pid);
                    }
                    needs_refresh = true;
                    needs_focus_sync = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::AppTerminated(pid) => {
                    if let Some(ref ax_obs) = self.ax_observers {
                        ax_obs.detach_pid(pid);
                    }
                    needs_refresh = true;
                    needs_focus_sync = true;
                    app_terminated = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::SpaceChanged => {
                    needs_refresh = true;
                    needs_focus_sync = true;
                    space_changed = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::AppHidden(_)
                | SystemEvent::AppUnhidden(_)
                | SystemEvent::AxWindowCreated { .. }
                | SystemEvent::AxWindowStateChanged { .. } => {
                    needs_refresh = true;
                    needs_focus_sync = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::AxFocusChanged { pid, wid } | SystemEvent::AxMainWindowChanged { pid, wid } => {
                    if let Some(w) = wid {
                        let known = self.store.get(w).is_some_and(|i| i.pid == pid && !i.is_minimized);
                        if known {
                            if !needs_refresh {
                                fast_focus_candidate = Some((pid, w));
                            }
                        } else if frontmost_app_pid() == Some(pid) {
                            needs_refresh = true;
                            needs_focus_sync = true;
                            fast_focus_candidate = None;
                        }
                    } else if frontmost_app_pid() == Some(pid) {
                        needs_focus_sync = true;
                    }
                }
            }
        }

        if needs_refresh {
            let (removed, parent_map) = self.refresh_windows();
            if app_terminated && self.session.active {
                if let SwitcherAction::ShowOrUpdate { items, selected_index } = self.session.on_windows_removed(&removed) {
                    self.render_hud(&items, selected_index);
                } else if !self.session.active {
                    self.hide_hud();
                }
            }
            if space_changed && !self.session.active {
                self.hud.sync_active_space();
            }
            if needs_focus_sync && !self.session.active {
                if let Some(wid) = self.sync_live_focus(&parent_map, true) {
                    self.refresh_thumbnail_bg(wid);
                }
            }
        } else if let Some((pid, wid)) = fast_focus_candidate {
            if !self.session.active
                && frontmost_app_pid() == Some(pid)
                && !self.should_suppress_for_commit(pid, Some(wid))
            {
                self.store.record_focus(wid);
                self.refresh_thumbnail_bg(wid);
            }
        } else if needs_focus_sync && !self.session.active {
            if let Some(wid) = self.sync_live_focus(&HashMap::new(), true) {
                self.refresh_thumbnail_bg(wid);
            }
        }

        while let Ok(cmd) = self.hotkey_rx.try_recv() {
            let was_active = self.session.active;
            let action = match cmd {
                HotkeyCommand::Trigger { forward } => {
                    if !was_active {
                        self.pending_commit = None;
                        let (_, parent_map) = self.refresh_windows();
                        let active_wid = self.sync_live_focus(&parent_map, false);
                        let ordered = self.store.ordered_ids();
                        self.session.on_trigger(forward, &ordered, active_wid.is_some())
                    } else {
                        self.session.on_trigger(forward, &[], true)
                    }
                }
                HotkeyCommand::Move(delta) => self.session.on_move(delta),
                HotkeyCommand::Commit => self.session.on_modifier_release(),
                HotkeyCommand::Cancel => self.session.on_cancel(),
                HotkeyCommand::ReloadConfig => {
                    self.reload_config();
                    SwitcherAction::None
                }
            };

            match action {
                SwitcherAction::None => {}
                SwitcherAction::ShowOrUpdate { items, selected_index } => {
                    self.hud_active_flag.store(true, Ordering::Release);
                    self.render_hud(&items, selected_index);
                    // Only capture async thumbnails when opening the HUD, not on every Tab/Arrow step.
                    if !was_active {
                        let flag = Arc::clone(&self.hud_active_flag);
                        let dirty = Arc::clone(&self.thumbs_dirty_flag);
                        let wake_cb = Arc::clone(&self.wake_fn);
                        self.thumbs.refresh_async(
                            items,
                            self.cfg.capture_backend,
                            self.cfg.thumbnail_width as usize,
                            self.cfg.thumbnail_height as usize,
                            Arc::new(move || {
                                if flag.load(Ordering::Acquire) {
                                    dirty.store(true, Ordering::Release);
                                    wake_cb();
                                }
                            }),
                        );
                    }
                }
                SwitcherAction::Commit(wid) => {
                    self.hide_hud();
                    if let Some(win) = self.store.get(wid).cloned() {
                        self.pending_commit = Some(PendingCommit { wid, pid: win.pid, at: Instant::now() });
                        self.store.record_focus(wid);
                        if let Err(err) = focus_window(&win, &self.ax_cache) {
                            log::warn!("Failed to focus window {wid}: {err}");
                        }
                    }
                }
                SwitcherAction::Cancel => self.hide_hud(),
            }
        }

        if self.thumbs_dirty_flag.swap(false, Ordering::AcqRel) && self.session.active {
            let items = self.session.items.clone();
            let selected = self.session.selected_index;
            self.render_hud(&items, selected);
        }
    }

    fn render_hud(&mut self, item_ids: &[u32], selected_index: usize) {
        let windows: Vec<&WindowInfo> = item_ids.iter().filter_map(|id| self.store.get(*id)).collect();
        let thumb_gen = self.thumbs.generation();
        let (hud, cfg) = (&mut self.hud, &self.cfg);
        self.thumbs.with_items(|thumbs| hud.show_or_update(&windows, selected_index, thumbs, thumb_gen, cfg));
    }
}

fn run_daemon(cfg: Config, own_pid: i32) {
    let mtm = MainThreadMarker::new().expect("Must run on main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let mut perms = check_permissions(false);
    if !perms.accessibility || !perms.screen_recording {
        perms = check_permissions(true);
    }
    log::info!(
        "Starting alttab-rs (accessibility={}, screen_recording={})",
        perms.accessibility, perms.screen_recording
    );
    if !perms.accessibility {
        log::warn!("Accessibility/control permission not granted: global hotkeys and AX window raising require it.");
    }
    if !perms.screen_recording {
        log::warn!("Screen Recording permission not granted: thumbnails will fall back to app icons.");
    }

    let (hotkey_tx, hotkey_rx) = mpsc::channel();
    let (system_tx, system_rx) = mpsc::channel();
    let hud_active_flag = Arc::new(AtomicBool::new(false));
    let thumbs_dirty_flag = Arc::new(AtomicBool::new(false));
    let wake_scheduled = Arc::new(AtomicBool::new(false));
    let hotkey_cfg = Arc::new(AtomicHotkeyConfig::from_config(&cfg));

    let wake_data_ptr = Box::into_raw(Box::new(MainWakeData {
        state: RefCell::new(DaemonState {
            store: WindowStore::new(),
            session: SwitcherSession::new(),
            ax_cache: AxWindowCache::new(),
            ax_observers: None,
            thumbs: ThumbnailCache::new(cfg.capture_concurrency),
            hud: HudController::new(mtm),
            cfg: cfg.clone(),
            hotkey_cfg: Arc::clone(&hotkey_cfg),
            own_pid,
            pending_commit: None,
            hud_active_flag: Arc::clone(&hud_active_flag),
            thumbs_dirty_flag: Arc::clone(&thumbs_dirty_flag),
            toast_gen: 0,
            wake_data_ptr: ptr::null(),
            wake_fn: Arc::new(|| {}),
            hotkey_rx,
            system_rx,
        }),
        scheduled: Arc::clone(&wake_scheduled),
    }));

    // Zero-allocation coalesced main-thread wakeup source on the main CFRunLoop.
    let (main_rl, main_source) = unsafe {
        let rl = CFRunLoopGetMain();
        let retained_rl = OwnedCF::retain(rl as CFTypeRef).expect("CFRunLoopGetMain returned null");
        let mut ctx = CFRunLoopSourceContext {
            info: wake_data_ptr as *mut c_void,
            perform: Some(main_wake_perform),
            ..Default::default()
        };
        let source = OwnedCF::from_owned(CFRunLoopSourceCreate(ptr::null(), 0, &mut ctx) as CFTypeRef)
            .expect("CFRunLoopSourceCreate returned null");
        CFRunLoopAddSource(rl, source.as_ptr() as CFRunLoopSourceRef, kCFRunLoopCommonModes);
        (retained_rl, source)
    };

    let wake_fn: Arc<dyn Fn() + Send + Sync> = {
        let (scheduled, rl, src) = (Arc::clone(&wake_scheduled), main_rl.clone(), main_source.clone());
        Arc::new(move || {
            if !scheduled.swap(true, Ordering::AcqRel) {
                unsafe {
                    CFRunLoopSourceSignal(src.as_ptr() as CFRunLoopSourceRef);
                    CFRunLoopWakeUp(rl.as_ptr() as CFRunLoopRef);
                }
            }
        })
    };

    // Zero-thread SIGHUP live config reload via GCD dispatch_source on the main queue.
    let _sighup_source = unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        let src = dispatch_source_create(dispatch_source_type_signal(), libc::SIGHUP as usize, 0, dispatch_main_queue());
        if !src.is_null() {
            dispatch_set_context(src, wake_data_ptr as *mut c_void);
            dispatch_source_set_event_handler_f(src, sighup_handler);
            dispatch_resume(src);
        } else {
            log::warn!("Failed to create SIGHUP dispatch source; SIGHUP live reload disabled");
        }
        src
    };

    let ax_observers = AxObserverManager::spawn(own_pid, cfg.ax_timeout_secs, system_tx.clone(), Arc::clone(&wake_fn))
        .map_err(|err| log::error!("Failed to spawn per-app AXObserver manager: {err}"))
        .ok();

    {
        let mut state = unsafe { (*wake_data_ptr).state.borrow_mut() };
        state.wake_data_ptr = wake_data_ptr;
        state.wake_fn = Arc::clone(&wake_fn);
        state.ax_observers = ax_observers;
        let (_, parent_map) = state.refresh_windows();
        state.sync_live_focus(&parent_map, false);
        let initial_ids = state.store.ordered_ids();
        state.thumbs.refresh_async(
            initial_ids,
            state.cfg.capture_backend,
            state.cfg.thumbnail_width as usize,
            state.cfg.thumbnail_height as usize,
            Arc::new(|| {}),
        );
    }

    let _observer = WorkspaceObserver::register(system_tx, Arc::clone(&wake_fn));
    if let Err(err) = spawn_hotkey_tap(hotkey_cfg, hud_active_flag, hotkey_tx, wake_fn) {
        log::error!("Failed to spawn hotkey tap thread: {err}");
    }

    app.run();

    unsafe {
        CFRunLoopRemoveSource(
            main_rl.as_ptr() as CFRunLoopRef,
            main_source.as_ptr() as CFRunLoopSourceRef,
            kCFRunLoopCommonModes,
        );
        drop(Box::from_raw(wake_data_ptr));
    }
}
