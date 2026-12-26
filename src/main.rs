use alttab_rs::config::Config;
use alttab_rs::macos::capture::{capture_batch, save_cg_image_as_png, ThumbnailCache};
use alttab_rs::macos::focus::focus_window;
use alttab_rs::macos::hotkey::{spawn_hotkey_tap, AtomicHotkeyConfig, HotkeyCommand};
use alttab_rs::macos::observer::{WorkspaceEvent, WorkspaceObserver};
use alttab_rs::macos::permissions::check_permissions;
use alttab_rs::macos::windows::{discover_windows, AxWindowCache};
use alttab_rs::state::{SwitcherAction, SwitcherSession, WindowStore};
use alttab_rs::ui::hud::HudController;
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::NSOperationQueue;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

static SIGHUP_PENDING: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_sighup(_sig: libc::c_int) {
    SIGHUP_PENDING.store(true, Ordering::Release);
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

struct DaemonState {
    store: WindowStore,
    session: SwitcherSession,
    ax_cache: AxWindowCache,
    thumbs: ThumbnailCache,
    hud: HudController,
    cfg: Config,
    hotkey_cfg: Arc<AtomicHotkeyConfig>,
    own_pid: i32,
    hud_active_flag: Arc<AtomicBool>,
    thumbs_dirty_flag: Arc<AtomicBool>,
    toast_gen: Arc<AtomicU64>,
    toast_hide_gen: Arc<AtomicU64>,
    wake_fn: Arc<dyn Fn() + Send + Sync>,
    hotkey_rx: mpsc::Receiver<HotkeyCommand>,
    workspace_rx: mpsc::Receiver<WorkspaceEvent>,
}

impl DaemonState {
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
                let discovered = discover_windows(&self.ax_cache, self.own_pid, &self.cfg);
                let removed = self.store.reconcile(discovered, self.own_pid, &self.cfg);
                self.ax_cache.prune(&removed);
                self.thumbs.prune(&removed);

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
        while let Ok(ev) = self.workspace_rx.try_recv() {
            match ev {
                WorkspaceEvent::AppActivated(pid) => {
                    let focused_wid = if check_permissions(false).accessibility {
                        self.ax_cache
                            .focused_window_for_pid(pid, self.cfg.ax_timeout_secs)
                    } else {
                        None
                    };
                    let discovered = discover_windows(&self.ax_cache, self.own_pid, &self.cfg);
                    let removed = self.store.reconcile(discovered, self.own_pid, &self.cfg);
                    self.ax_cache.prune(&removed);
                    self.thumbs.prune(&removed);
                    self.store.record_app_activated(pid, focused_wid);
                    if let Some(wid) = focused_wid {
                        self.thumbs.refresh_async(
                            vec![wid],
                            self.cfg.capture_backend,
                            self.cfg.thumbnail_width as usize,
                            self.cfg.thumbnail_height as usize,
                            Arc::new(|| {}),
                        );
                    }
                }
                WorkspaceEvent::SpaceChanged => {
                    let discovered = discover_windows(&self.ax_cache, self.own_pid, &self.cfg);
                    let removed = self.store.reconcile(discovered, self.own_pid, &self.cfg);
                    self.ax_cache.prune(&removed);
                    self.thumbs.prune(&removed);
                    if !self.session.active {
                        self.hud.sync_active_space();
                    }
                }
                WorkspaceEvent::AppTerminated(_pid) => {
                    let discovered = discover_windows(&self.ax_cache, self.own_pid, &self.cfg);
                    let removed = self.store.reconcile(discovered, self.own_pid, &self.cfg);
                    self.ax_cache.prune(&removed);
                    self.thumbs.prune(&removed);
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
            }
        }

        while let Ok(cmd) = self.hotkey_rx.try_recv() {
            let action = match cmd {
                HotkeyCommand::Trigger { forward } => {
                    if !self.session.active {
                        let discovered = discover_windows(&self.ax_cache, self.own_pid, &self.cfg);
                        let removed = self.store.reconcile(discovered, self.own_pid, &self.cfg);
                        self.ax_cache.prune(&removed);
                        self.thumbs.prune(&removed);
                    }
                    let ordered = self.store.ordered_ids();
                    self.session.on_trigger(forward, &ordered)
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
    let (workspace_tx, workspace_rx) = mpsc::channel();
    let hud_active_flag = Arc::new(AtomicBool::new(false));
    let thumbs_dirty_flag = Arc::new(AtomicBool::new(false));
    let toast_gen = Arc::new(AtomicU64::new(0));
    let toast_hide_gen = Arc::new(AtomicU64::new(0));
    let hotkey_cfg = Arc::new(AtomicHotkeyConfig::from_config(&cfg));

    unsafe {
        libc::signal(libc::SIGHUP, handle_sighup as *const () as libc::sighandler_t);
    }

    let ax_cache = AxWindowCache::new();
    let mut store = WindowStore::new();
    let initial = discover_windows(&ax_cache, own_pid, &cfg);
    store.reconcile(initial, own_pid, &cfg);

    let thumbs = ThumbnailCache::new(cfg.capture_concurrency);
    let initial_ids = store.ordered_ids();
    thumbs.refresh_async(
        initial_ids,
        cfg.capture_backend,
        cfg.thumbnail_width as usize,
        cfg.thumbnail_height as usize,
        Arc::new(|| {}),
    );

    // Safety: DaemonState is only ever accessed on the main thread via `dispatch_to_main`.
    struct MainThreadState(Mutex<DaemonState>);
    unsafe impl Send for MainThreadState {}
    unsafe impl Sync for MainThreadState {}

    let noop_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let main_state = Arc::new(MainThreadState(Mutex::new(DaemonState {
        store,
        session: SwitcherSession::new(),
        ax_cache,
        thumbs,
        hud: HudController::new(mtm),
        cfg: cfg.clone(),
        hotkey_cfg: Arc::clone(&hotkey_cfg),
        own_pid,
        hud_active_flag: Arc::clone(&hud_active_flag),
        thumbs_dirty_flag: Arc::clone(&thumbs_dirty_flag),
        toast_gen: Arc::clone(&toast_gen),
        toast_hide_gen: Arc::clone(&toast_hide_gen),
        wake_fn: noop_wake,
        hotkey_rx,
        workspace_rx,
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

    if let Ok(mut guard) = main_state.0.lock() {
        guard.wake_fn = Arc::clone(&wake_fn);
    }

    // Watch SIGHUP flag so `kill -HUP <pid>` triggers instant live config reload.
    {
        let wake_sighup = Arc::clone(&wake_fn);
        let _ = std::thread::Builder::new()
            .name("alttab-rs-sighup".to_string())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(200));
                if SIGHUP_PENDING.load(Ordering::Acquire) {
                    wake_sighup();
                }
            });
    }

    let _observer = WorkspaceObserver::register(workspace_tx, Arc::clone(&wake_fn));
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
