use alttab_rs::config::Config;
use alttab_rs::macos::ax_observer::AxObserverManager;
use alttab_rs::macos::capture::{capture_batch, save_cg_image_as_png, ThumbnailCache};
use alttab_rs::macos::focus::focus_window;
use alttab_rs::macos::hotkey::{spawn_hotkey_tap, AtomicHotkeyConfig, HotkeyCommand};
use alttab_rs::macos::observer::{SystemEvent, WorkspaceObserver};
use alttab_rs::macos::permissions::{check_permissions, is_accessibility_trusted};
use alttab_rs::macos::windows::{
    discover_windows, discover_windows_snapshot, frontmost_app_pid, query_parent_window_id,
    AxWindowCache,
};
use alttab_rs::state::{
    FocusQueryResult, Pid, SwitcherAction, SwitcherSession, WindowId, WindowStore,
};
use alttab_rs::ui::hud::HudController;
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::NSOperationQueue;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const COMMIT_GUARD_WINDOW: Duration = Duration::from_millis(250);

static SIGHUP_PENDING: AtomicBool = AtomicBool::new(false);
static SIGHUP_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_sighup(_sig: libc::c_int) {
    SIGHUP_PENDING.store(true, Ordering::Release);
    let fd = SIGHUP_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

/// Creates a self-pipe `(read_fd, write_fd)` for zero-wakeup `SIGHUP` delivery:
/// both ends are `FD_CLOEXEC`, `write_fd` is `O_NONBLOCK` (async-signal-safe),
/// and `read_fd` blocks in the kernel until a signal arrives.
fn create_sighup_pipe() -> Option<(i32, i32)> {
    let mut fds = [0i32; 2];
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return None;
        }
        for fd in fds {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
        let w_flags = libc::fcntl(fds[1], libc::F_GETFL);
        if w_flags >= 0 {
            let _ = libc::fcntl(fds[1], libc::F_SETFL, w_flags | libc::O_NONBLOCK);
        }
    }
    Some((fds[0], fds[1]))
}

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
        "Usage: alttab-rs [OPTIONS]\n\
         \n\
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

fn dispatch_to_main(f: impl Fn() + Send + Sync + 'static) {
    let f = Arc::new(f);
    let block = RcBlock::new(move || {
        f();
    });
    let main_queue = NSOperationQueue::mainQueue();
    unsafe {
        main_queue.addOperationWithBlock(&block);
    }
}

fn init_logger(write_to_file: bool) {
    struct TeeWriter {
        file: Option<std::fs::File>,
    }
    impl std::io::Write for TeeWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = std::io::stderr().write_all(buf);
            if let Some(ref mut f) = self.file {
                let _ = f.write_all(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            let _ = std::io::stderr().flush();
            if let Some(ref mut f) = self.file {
                let _ = f.flush();
            }
            Ok(())
        }
    }

    let file = if write_to_file {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("/tmp/alttab-rs.log")
            .ok()
    } else {
        None
    };

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .target(env_logger::Target::Pipe(Box::new(TeeWriter { file })))
        .init();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let is_daemon = !args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--help"
                | "-h"
                | "--show-config"
                | "--check-permissions"
                | "--list-windows"
                | "--capture-test"
                | "--focus"
                | "--hud-preview"
        )
    });
    init_logger(is_daemon);

    let report = Config::load_with_report();
    let cfg = report.config.clone();
    let own_pid = std::process::id() as i32;

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        return;
    }

    if args.iter().any(|a| a == "--show-config") {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return;
    }

    if args.iter().any(|a| a == "--check-permissions") {
        let status = check_permissions(false);
        println!("{}", serde_json::to_string_pretty(&status).unwrap());
        return;
    }

    if args.iter().any(|a| a == "--list-windows") {
        let json = args.iter().any(|a| a == "--json");
        let ax_cache = AxWindowCache::new();
        let windows = discover_windows(&ax_cache, own_pid, &cfg);
        if json {
            println!("{}", serde_json::to_string_pretty(&windows).unwrap());
        } else {
            for w in &windows {
                let space = w.space_label.as_deref().unwrap_or("?");
                let status = if w.is_minimized {
                    "min"
                } else if w.is_on_current_space {
                    "cur"
                } else {
                    "other"
                };
                println!(
                    "wid={:<6} pid={:<6} [{}|{}] {} — {}",
                    w.id, w.pid, space, status, w.app_name, w.title
                );
            }
            println!("Total: {} windows", windows.len());
        }
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--capture-test") {
        let out_dir = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("captures"));
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            eprintln!("Failed to create output dir {}: {e}", out_dir.display());
            std::process::exit(1);
        }

        let perms = check_permissions(false);
        let ax_cache = AxWindowCache::new();
        let mut windows = discover_windows(&ax_cache, own_pid, &cfg);
        windows.truncate(8);

        let started = Instant::now();
        let mut results = Vec::new();
        let mut succeeded = 0usize;

        let wids: Vec<u32> = windows.iter().map(|w| w.id).collect();
        let mut batch = capture_batch(
            &wids,
            cfg.capture_backend,
            cfg.thumbnail_width as usize,
            cfg.thumbnail_height as usize,
            cfg.capture_concurrency,
        );

        for win in &windows {
            match batch.remove(&win.id) {
                Some(Ok(thumb)) => {
                    let file_path = out_dir.join(format!("win_{}_{}.png", win.id, thumb.backend));
                    match save_cg_image_as_png(&thumb.cg_image, &file_path) {
                        Ok((w, h)) => {
                            succeeded += 1;
                            results.push(CaptureItemResult {
                                window_id: win.id,
                                app_name: win.app_name.clone(),
                                title: win.title.clone(),
                                is_on_current_space: win.is_on_current_space,
                                succeeded: true,
                                backend: Some(thumb.backend),
                                width: w,
                                height: h,
                                file: Some(file_path.display().to_string()),
                                error: None,
                            });
                        }
                        Err(err) => {
                            results.push(CaptureItemResult {
                                window_id: win.id,
                                app_name: win.app_name.clone(),
                                title: win.title.clone(),
                                is_on_current_space: win.is_on_current_space,
                                succeeded: false,
                                backend: Some(thumb.backend),
                                width: thumb.width,
                                height: thumb.height,
                                file: None,
                                error: Some(err),
                            });
                        }
                    }
                }
                Some(Err(err)) => {
                    results.push(CaptureItemResult {
                        window_id: win.id,
                        app_name: win.app_name.clone(),
                        title: win.title.clone(),
                        is_on_current_space: win.is_on_current_space,
                        succeeded: false,
                        backend: None,
                        width: 0,
                        height: 0,
                        file: None,
                        error: Some(err),
                    });
                }
                None => {
                    results.push(CaptureItemResult {
                        window_id: win.id,
                        app_name: win.app_name.clone(),
                        title: win.title.clone(),
                        is_on_current_space: win.is_on_current_space,
                        succeeded: false,
                        backend: None,
                        width: 0,
                        height: 0,
                        file: None,
                        error: Some("no capture result returned".to_string()),
                    });
                }
            }
        }

        let summary = CaptureSummary {
            screen_recording_permission: perms.screen_recording,
            attempted: windows.len(),
            succeeded,
            elapsed_ms: started.elapsed().as_millis(),
            results,
        };
        println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--focus") {
        let Some(wid_str) = args.get(pos + 1) else {
            eprintln!("Missing <window_id>");
            std::process::exit(1);
        };
        let Ok(wid) = wid_str.parse::<u32>() else {
            eprintln!("Invalid <window_id>: {wid_str}");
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
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--hud-preview") {
        let secs = args
            .get(pos + 1)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(2);
        run_hud_preview(cfg, own_pid, secs);
        return;
    }

    run_daemon(cfg, own_pid);
}

fn run_hud_preview(cfg: Config, own_pid: i32, secs: u64) {
    let mtm = MainThreadMarker::new().expect("Must run on main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let ax_cache = AxWindowCache::new();
    let windows = discover_windows(&ax_cache, own_pid, &cfg);
    let wids: Vec<u32> = windows.iter().take(10).map(|w| w.id).collect();
    let batch = capture_batch(
        &wids,
        cfg.capture_backend,
        cfg.thumbnail_width as usize,
        cfg.thumbnail_height as usize,
        cfg.capture_concurrency,
    );
    let mut thumbs = std::collections::HashMap::new();
    for (wid, res) in batch {
        if let Ok(t) = res {
            thumbs.insert(wid, t);
        }
    }

    let mut hud = HudController::new(mtm);
    let selected = if windows.len() > 1 { 1 } else { 0 };
    hud.show_or_update(&windows, selected, &thumbs, &cfg);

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
    println!(
        "HUD preview completed ({} windows, {} thumbnails, {}s)",
        windows.len(),
        thumbs.len(),
        secs
    );
}

#[derive(Debug, Clone, Copy)]
struct PendingCommit {
    wid: WindowId,
    pid: Pid,
    at: Instant,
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
    toast_gen: Arc<AtomicU64>,
    toast_hide_gen: Arc<AtomicU64>,
    wake_fn: Arc<dyn Fn() + Send + Sync>,
    hotkey_rx: mpsc::Receiver<HotkeyCommand>,
    system_rx: mpsc::Receiver<SystemEvent>,
}

impl DaemonState {
    fn refresh_windows(&mut self) -> (Vec<WindowId>, HashMap<WindowId, WindowId>) {
        let snapshot = discover_windows_snapshot(&self.ax_cache, self.own_pid, &self.cfg);
        let removed = self
            .store
            .reconcile(snapshot.windows, self.own_pid, &self.cfg);
        self.ax_cache.prune(&removed);
        self.thumbs.prune(&removed);
        if let Some(ref ax_obs) = self.ax_observers {
            ax_obs.sync_pids(&snapshot.regular_pids);
        }
        (removed, snapshot.parent_map)
    }

    fn should_suppress_for_commit(&mut self, pid: Pid, resolved_wid: Option<WindowId>) -> bool {
        let Some(pc) = self.pending_commit else {
            return false;
        };
        if pc.at.elapsed() >= COMMIT_GUARD_WINDOW || pid != pc.pid {
            self.pending_commit = None;
            return false;
        }
        if resolved_wid == Some(pc.wid) {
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
            self.ax_cache
                .query_app_focus(front_pid, self.cfg.ax_timeout_secs, |wid| {
                    self.store
                        .get(wid)
                        .is_some_and(|w| w.pid == front_pid && !w.is_minimized)
                })
        } else {
            FocusQueryResult {
                frontmost_pid: front_pid,
                ax_focused_wid: None,
                ax_main_wid: None,
            }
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
                let Some(parent) = query_parent_window_id(cur) else {
                    break;
                };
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

        let resolved = self
            .store
            .resolve_focused_window(&query, effective_parents);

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
        let gen = self.toast_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.hud.show_toast(msg);
        let toast_gen = Arc::clone(&self.toast_gen);
        let toast_hide_gen = Arc::clone(&self.toast_hide_gen);
        let hud_active = Arc::clone(&self.hud_active_flag);
        let wake_cb = Arc::clone(&self.wake_fn);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1400));
            if toast_gen.load(Ordering::Acquire) == gen && !hud_active.load(Ordering::Acquire) {
                toast_hide_gen.store(gen, Ordering::Release);
                wake_cb();
            }
        });
    }

    fn reload_config(&mut self) {
        // Cancel any open switcher session so changing hold_modifier mid-hold never gets stuck.
        if self.session.active {
            self.session.on_cancel();
            self.hud_active_flag.store(false, Ordering::Release);
            self.hud.hide();
        }

        let paths = Config::search_paths();
        match Config::load_from_paths(&paths) {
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
                        report.loaded_paths,
                        self.cfg.capture_backend
                    );
                }
                self.show_toast_briefly(&format!("Config reloaded — {shortcut}"));
            }
            Err(errors) => {
                log::warn!(
                    "Config reload failed; keeping previous config: {}",
                    errors.join("; ")
                );
                self.show_toast_briefly("Config reload failed — check /tmp/alttab-rs.log");
            }
        }
    }

    fn drain_events(&mut self) {
        if SIGHUP_PENDING.swap(false, Ordering::AcqRel) {
            self.reload_config();
        }

        let mut needs_refresh = false;
        let mut needs_focus_sync = false;
        let mut space_changed = false;
        let mut app_terminated = false;
        let mut fast_focus_candidate: Option<(Pid, WindowId)> = None;

        while let Ok(ev) = self.system_rx.try_recv() {
            match ev {
                SystemEvent::AppActivated(pid) => {
                    if let Some(ref ax_obs) = self.ax_observers {
                        ax_obs.attach_pid(pid);
                    }
                    needs_refresh = true;
                    needs_focus_sync = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::AppLaunched(pid) => {
                    if let Some(ref ax_obs) = self.ax_observers {
                        ax_obs.attach_pid(pid);
                    }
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
                SystemEvent::AppHidden(_)
                | SystemEvent::AppUnhidden(_)
                | SystemEvent::AxWindowCreated { .. }
                | SystemEvent::AxWindowStateChanged { .. } => {
                    needs_refresh = true;
                    needs_focus_sync = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::SpaceChanged => {
                    needs_refresh = true;
                    needs_focus_sync = true;
                    space_changed = true;
                    fast_focus_candidate = None;
                }
                SystemEvent::AxFocusChanged { pid, wid }
                | SystemEvent::AxMainWindowChanged { pid, wid } => {
                    if let Some(w) = wid {
                        let is_known_visible = self
                            .store
                            .get(w)
                            .is_some_and(|info| info.pid == pid && !info.is_minimized);
                        if is_known_visible {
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
                if let SwitcherAction::ShowOrUpdate {
                    items,
                    selected_index,
                } = self.session.on_windows_removed(&removed)
                {
                    self.render_hud(&items, selected_index);
                } else if !self.session.active {
                    self.hud_active_flag.store(false, Ordering::Release);
                    self.hud.hide();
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
            let empty_parents = HashMap::new();
            if let Some(wid) = self.sync_live_focus(&empty_parents, true) {
                self.refresh_thumbnail_bg(wid);
            }
        }

        while let Ok(cmd) = self.hotkey_rx.try_recv() {
            let action = match cmd {
                HotkeyCommand::Trigger { forward } => {
                    if !self.session.active {
                        // User explicitly started a switch: live OS focus is authoritative.
                        self.pending_commit = None;
                        let (_, parent_map) = self.refresh_windows();
                        let active_wid = self.sync_live_focus(&parent_map, false);
                        let ordered = self.store.ordered_ids();
                        self.session
                            .on_trigger(forward, &ordered, active_wid.is_some())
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
                SwitcherAction::ShowOrUpdate {
                    items,
                    selected_index,
                } => {
                    self.hud_active_flag.store(true, Ordering::Release);
                    self.render_hud(&items, selected_index);
                    let thumbs = self.thumbs.clone();
                    let cfg = self.cfg.clone();
                    let flag = Arc::clone(&self.hud_active_flag);
                    let dirty = Arc::clone(&self.thumbs_dirty_flag);
                    let wake_cb = Arc::clone(&self.wake_fn);
                    let cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                        if flag.load(Ordering::Acquire) {
                            dirty.store(true, Ordering::Release);
                            wake_cb();
                        }
                    });
                    thumbs.refresh_async(
                        items,
                        cfg.capture_backend,
                        cfg.thumbnail_width as usize,
                        cfg.thumbnail_height as usize,
                        cb,
                    );
                }
                SwitcherAction::Commit(wid) => {
                    self.hud_active_flag.store(false, Ordering::Release);
                    self.hud.hide();
                    if let Some(win) = self.store.get(wid).cloned() {
                        self.pending_commit = Some(PendingCommit {
                            wid,
                            pid: win.pid,
                            at: Instant::now(),
                        });
                        self.store.record_focus(wid);
                        if let Err(err) = focus_window(&win, &self.ax_cache) {
                            log::warn!("Failed to focus window {wid}: {err}");
                        }
                    }
                }
                SwitcherAction::Cancel => {
                    self.hud_active_flag.store(false, Ordering::Release);
                    self.hud.hide();
                }
            }
        }
        if self.thumbs_dirty_flag.swap(false, Ordering::AcqRel) && self.session.active {
            let items = self.session.items.clone();
            let selected = self.session.selected_index;
            self.render_hud(&items, selected);
        }
        let hide_gen = self.toast_hide_gen.swap(0, Ordering::AcqRel);
        if hide_gen != 0
            && hide_gen == self.toast_gen.load(Ordering::Acquire)
            && !self.session.active
        {
            self.hud.hide();
        }
    }

    fn render_hud(&mut self, item_ids: &[u32], selected_index: usize) {
        let windows: Vec<_> = item_ids
            .iter()
            .filter_map(|id| self.store.get(*id).cloned())
            .collect();
        let snapshot = self.thumbs.snapshot();
        self.hud
            .show_or_update(&windows, selected_index, &snapshot, &self.cfg);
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
        perms.accessibility,
        perms.screen_recording
    );
    if !perms.accessibility {
        log::warn!("Accessibility/control permission not granted: global hotkeys and AX window raising require it (on macOS 27+, check Privacy & Security -> System & App Protection Override).");
    }
    if !perms.screen_recording {
        log::warn!("Screen Recording permission not granted: thumbnails will fall back to app icons.");
    }

    let (hotkey_tx, hotkey_rx) = mpsc::channel();
    let (system_tx, system_rx) = mpsc::channel();
    let hud_active_flag = Arc::new(AtomicBool::new(false));
    let thumbs_dirty_flag = Arc::new(AtomicBool::new(false));
    let toast_gen = Arc::new(AtomicU64::new(0));
    let toast_hide_gen = Arc::new(AtomicU64::new(0));
    let hotkey_cfg = Arc::new(AtomicHotkeyConfig::from_config(&cfg));

    let sighup_read_fd = if let Some((read_fd, write_fd)) = create_sighup_pipe() {
        SIGHUP_WRITE_FD.store(write_fd, Ordering::Release);
        Some(read_fd)
    } else {
        log::warn!("Failed to create SIGHUP self-pipe; SIGHUP live reload disabled");
        None
    };

    unsafe {
        libc::signal(libc::SIGHUP, handle_sighup as *const () as libc::sighandler_t);
    }

    let ax_cache = AxWindowCache::new();
    let store = WindowStore::new();
    let thumbs = ThumbnailCache::new(cfg.capture_concurrency);

    // Safety: DaemonState is only ever accessed on the main thread via `dispatch_to_main`.
    struct MainThreadState(Mutex<DaemonState>);
    unsafe impl Send for MainThreadState {}
    unsafe impl Sync for MainThreadState {}

    let noop_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let main_state = Arc::new(MainThreadState(Mutex::new(DaemonState {
        store,
        session: SwitcherSession::new(),
        ax_cache,
        ax_observers: None,
        thumbs,
        hud: HudController::new(mtm),
        cfg: cfg.clone(),
        hotkey_cfg: Arc::clone(&hotkey_cfg),
        own_pid,
        pending_commit: None,
        hud_active_flag: Arc::clone(&hud_active_flag),
        thumbs_dirty_flag: Arc::clone(&thumbs_dirty_flag),
        toast_gen: Arc::clone(&toast_gen),
        toast_hide_gen: Arc::clone(&toast_hide_gen),
        wake_fn: noop_wake,
        hotkey_rx,
        system_rx,
    })));

    let wake_fn: Arc<dyn Fn() + Send + Sync> = {
        let ms = Arc::clone(&main_state);
        Arc::new(move || {
            let ms_inner = Arc::clone(&ms);
            dispatch_to_main(move || {
                if let Ok(mut guard) = ms_inner.0.lock() {
                    guard.drain_events();
                }
            });
        })
    };

    let ax_observers = match AxObserverManager::spawn(
        own_pid,
        cfg.ax_timeout_secs,
        system_tx.clone(),
        Arc::clone(&wake_fn),
    ) {
        Ok(mgr) => Some(mgr),
        Err(err) => {
            log::error!("Failed to spawn per-app AXObserver manager: {err}");
            None
        }
    };

    if let Ok(mut guard) = main_state.0.lock() {
        guard.wake_fn = Arc::clone(&wake_fn);
        guard.ax_observers = ax_observers;
        // Seed initial window list, attach AX observers to running regular apps, and sync live focus.
        let (_, parent_map) = guard.refresh_windows();
        guard.sync_live_focus(&parent_map, false);
        let initial_ids = guard.store.ordered_ids();
        guard.thumbs.refresh_async(
            initial_ids,
            guard.cfg.capture_backend,
            guard.cfg.thumbnail_width as usize,
            guard.cfg.thumbnail_height as usize,
            Arc::new(|| {}),
        );
    }

    // Block on the SIGHUP self-pipe so `kill -HUP <pid>` triggers instant live config reload
    // with zero polling and zero idle CPU wakeups.
    if let Some(read_fd) = sighup_read_fd {
        let wake_sighup = Arc::clone(&wake_fn);
        let _ = std::thread::Builder::new()
            .name("alttab-rs-sighup".to_string())
            .spawn(move || {
                let mut buf = [0u8; 16];
                loop {
                    let n = unsafe {
                        libc::read(
                            read_fd,
                            buf.as_mut_ptr() as *mut libc::c_void,
                            buf.len(),
                        )
                    };
                    if n > 0 {
                        wake_sighup();
                    } else if n == 0
                        || std::io::Error::last_os_error().kind()
                            != std::io::ErrorKind::Interrupted
                    {
                        break;
                    }
                }
            });
    }

    let _observer = WorkspaceObserver::register(system_tx, Arc::clone(&wake_fn));
    if let Err(err) = spawn_hotkey_tap(
        hotkey_cfg,
        Arc::clone(&hud_active_flag),
        hotkey_tx,
        wake_fn,
    ) {
        log::error!("Failed to spawn hotkey tap thread: {err}");
    }

    app.run();
}
