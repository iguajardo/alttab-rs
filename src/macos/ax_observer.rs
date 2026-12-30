use crate::macos::ffi::{
    cf_const, cf_equal, kCFRunLoopCommonModes, AXObserverAddNotification, AXObserverCreate,
    AXObserverGetRunLoopSource, AXObserverRef, AXObserverRemoveNotification,
    AXUIElementCreateApplication, AXUIElementGetPid, AXUIElementRef,
    AXUIElementSetMessagingTimeout, CFRunLoopAddSource, CFRunLoopGetCurrent, CFRunLoopRef,
    CFRunLoopRemoveSource, CFRunLoopRun, CFRunLoopSourceContext, CFRunLoopSourceCreate,
    CFRunLoopSourceRef, CFRunLoopSourceSignal, CFRunLoopStop, CFRunLoopWakeUp, CFStringRef,
    CFTypeRef, OwnedCF, PrivateApis, K_AX_ERROR_NOTIFICATION_ALREADY_REGISTERED,
    K_AX_ERROR_SUCCESS,
};
use crate::macos::observer::SystemEvent;
use crate::macos::permissions::is_accessibility_trusted;
use crate::state::Pid;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

const NOTIF_COUNT: usize = 5;
const REQUIRED_MASK: u8 = (1 << 0) | (1 << 1);

#[inline]
fn notif_cf(idx: usize) -> CFStringRef {
    match idx {
        0 => cf_const!("AXFocusedWindowChanged"),
        1 => cf_const!("AXMainWindowChanged"),
        2 => cf_const!("AXWindowCreated"),
        3 => cf_const!("AXWindowMiniaturized"),
        4 => cf_const!("AXWindowDeminiaturized"),
        _ => unreachable!(),
    }
}

enum AxObserverCmd {
    SyncPids(HashSet<Pid>),
    AttachPid(Pid),
    DetachPid(Pid),
    SetTimeout(f32),
    Shutdown,
}

struct CallbackContext {
    tx: Sender<SystemEvent>,
    wake_main: Arc<dyn Fn() + Send + Sync>,
}

struct AttachedAppObserver {
    app_el: OwnedCF,
    observer: OwnedCF,
    source: OwnedCF,
    registered_mask: u8,
}

struct WorkerState {
    own_pid: Pid,
    ax_timeout_secs: f32,
    runloop: CFRunLoopRef,
    cmds: Arc<Mutex<VecDeque<AxObserverCmd>>>,
    callback_ctx: Box<CallbackContext>,
    attached: HashMap<Pid, AttachedAppObserver>,
}

impl WorkerState {
    fn attach_pid(&mut self, pid: Pid) {
        if pid <= 0
            || pid == self.own_pid
            || self.attached.contains_key(&pid)
            || !is_accessibility_trusted()
        {
            return;
        }

        unsafe {
            let Some(app_el) = OwnedCF::from_owned(AXUIElementCreateApplication(pid)) else {
                return;
            };
            AXUIElementSetMessagingTimeout(app_el.as_ptr(), self.ax_timeout_secs);

            let mut raw_observer: AXObserverRef = ptr::null();
            let err = AXObserverCreate(pid, ax_observer_callback, &mut raw_observer);
            if err != K_AX_ERROR_SUCCESS || raw_observer.is_null() {
                log::debug!("AXObserverCreate failed for pid={pid} (err={err})");
                return;
            }
            let Some(observer) = OwnedCF::from_owned(raw_observer) else {
                return;
            };

            let refcon = self.callback_ctx.as_ref() as *const CallbackContext as *mut c_void;
            let mut registered_mask: u8 = 0;
            let mut any_required = false;

            for idx in 0..NOTIF_COUNT {
                if idx == 2 && !any_required {
                    log::debug!(
                        "AXObserver could not register focus notifications for pid={pid}; will retry later"
                    );
                    return;
                }
                let add_err = AXObserverAddNotification(
                    observer.as_ptr(),
                    app_el.as_ptr(),
                    notif_cf(idx),
                    refcon,
                );
                if add_err == K_AX_ERROR_SUCCESS {
                    registered_mask |= 1 << idx;
                }
                if ((1u8 << idx) & REQUIRED_MASK) != 0
                    && (add_err == K_AX_ERROR_SUCCESS
                        || add_err == K_AX_ERROR_NOTIFICATION_ALREADY_REGISTERED)
                {
                    any_required = true;
                }
            }

            let raw_source = AXObserverGetRunLoopSource(observer.as_ptr());
            let Some(source) = OwnedCF::retain(raw_source as CFTypeRef) else {
                Self::remove_notifications(observer.as_ptr(), app_el.as_ptr(), registered_mask);
                return;
            };

            CFRunLoopAddSource(
                self.runloop,
                source.as_ptr() as CFRunLoopSourceRef,
                kCFRunLoopCommonModes,
            );

            self.attached.insert(
                pid,
                AttachedAppObserver {
                    app_el,
                    observer,
                    source,
                    registered_mask,
                },
            );
            log::debug!("Attached AXObserver to pid={pid}");
        }
    }

    unsafe fn remove_notifications(
        observer: AXObserverRef,
        app_el: AXUIElementRef,
        registered_mask: u8,
    ) {
        for idx in 0..NOTIF_COUNT {
            if (registered_mask & (1 << idx)) != 0 {
                AXObserverRemoveNotification(observer, app_el, notif_cf(idx));
            }
        }
    }

    fn detach_pid(&mut self, pid: Pid) {
        let Some(entry) = self.attached.remove(&pid) else {
            return;
        };
        unsafe {
            Self::remove_notifications(
                entry.observer.as_ptr(),
                entry.app_el.as_ptr(),
                entry.registered_mask,
            );
            CFRunLoopRemoveSource(
                self.runloop,
                entry.source.as_ptr() as CFRunLoopSourceRef,
                kCFRunLoopCommonModes,
            );
        }
        log::debug!("Detached AXObserver from pid={pid}");
    }

    fn detach_all(&mut self) {
        let pids: Vec<Pid> = self.attached.keys().copied().collect();
        for pid in pids {
            self.detach_pid(pid);
        }
    }

    fn sync_pids(&mut self, active_pids: HashSet<Pid>) {
        let stale: Vec<Pid> = self
            .attached
            .keys()
            .copied()
            .filter(|pid| !active_pids.contains(pid))
            .collect();
        for pid in stale {
            self.detach_pid(pid);
        }
        for pid in active_pids {
            if !self.attached.contains_key(&pid) {
                self.attach_pid(pid);
            }
        }
    }

    fn process_pending_commands(&mut self) {
        let batch: Vec<AxObserverCmd> = match self.cmds.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return,
        };

        for cmd in batch {
            match cmd {
                AxObserverCmd::SyncPids(pids) => self.sync_pids(pids),
                AxObserverCmd::AttachPid(pid) => self.attach_pid(pid),
                AxObserverCmd::DetachPid(pid) => self.detach_pid(pid),
                AxObserverCmd::SetTimeout(secs) => self.ax_timeout_secs = secs,
                AxObserverCmd::Shutdown => {
                    self.detach_all();
                    unsafe {
                        CFRunLoopStop(self.runloop);
                    }
                    return;
                }
            }
        }
    }
}

unsafe extern "C" fn perform_commands_callback(info: *mut c_void) {
    if !info.is_null() {
        (*(info as *mut WorkerState)).process_pending_commands();
    }
}

unsafe extern "C" fn ax_observer_callback(
    _observer: AXObserverRef,
    element: AXUIElementRef,
    notification: CFStringRef,
    refcon: *mut c_void,
) {
    if refcon.is_null() || element.is_null() || notification.is_null() {
        return;
    }
    let ctx = &*(refcon as *const CallbackContext);

    let mut pid: Pid = 0;
    if AXUIElementGetPid(element, &mut pid) != K_AX_ERROR_SUCCESS || pid <= 0 {
        return;
    }

    let wid = PrivateApis::get().ax_ui_element_get_window.and_then(|get_win| {
        let mut id: u32 = 0;
        (get_win(element, &mut id) == K_AX_ERROR_SUCCESS && id != 0).then_some(id)
    });

    // Zero-allocation CFEqual matching against cached static CFStringRefs.
    let event = if cf_equal(notification, notif_cf(0)) {
        SystemEvent::AxFocusChanged { pid, wid }
    } else if cf_equal(notification, notif_cf(1)) {
        SystemEvent::AxMainWindowChanged { pid, wid }
    } else if cf_equal(notification, notif_cf(2)) {
        SystemEvent::AxWindowCreated { pid, wid }
    } else if cf_equal(notification, notif_cf(3)) || cf_equal(notification, notif_cf(4)) {
        SystemEvent::AxWindowStateChanged { pid }
    } else {
        return;
    };

    let _ = ctx.tx.send(event);
    (ctx.wake_main)();
}

/// Manages per-application macOS `AXObserver` subscriptions on a dedicated background `CFRunLoop`
/// thread so slow or hung applications never block the main UI thread or HUD rendering.
pub struct AxObserverManager {
    cmds: Arc<Mutex<VecDeque<AxObserverCmd>>>,
    runloop: OwnedCF,
    wakeup_source: OwnedCF,
    thread: Option<JoinHandle<()>>,
}

impl AxObserverManager {
    pub fn spawn(
        own_pid: Pid,
        ax_timeout_secs: f32,
        tx: Sender<SystemEvent>,
        wake_main: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Self> {
        let cmds = Arc::new(Mutex::new(VecDeque::new()));
        let cmds_worker = Arc::clone(&cmds);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(OwnedCF, OwnedCF), String>>();

        let thread = std::thread::Builder::new()
            .name("alttab-rs-ax-observer".to_string())
            .spawn(move || unsafe {
                let rl = CFRunLoopGetCurrent();
                let Some(retained_rl) = OwnedCF::retain(rl as CFTypeRef) else {
                    let _ = ready_tx.send(Err("CFRunLoopGetCurrent returned null".to_string()));
                    return;
                };

                let state_ptr = Box::into_raw(Box::new(WorkerState {
                    own_pid,
                    ax_timeout_secs,
                    runloop: rl,
                    cmds: cmds_worker,
                    callback_ctx: Box::new(CallbackContext { tx, wake_main }),
                    attached: HashMap::new(),
                }));

                let mut source_ctx = CFRunLoopSourceContext {
                    info: state_ptr as *mut c_void,
                    perform: Some(perform_commands_callback),
                    ..Default::default()
                };
                let raw_source = CFRunLoopSourceCreate(ptr::null(), 0, &mut source_ctx);
                let Some(wakeup_source) = OwnedCF::from_owned(raw_source as CFTypeRef) else {
                    drop(Box::from_raw(state_ptr));
                    let _ = ready_tx.send(Err("CFRunLoopSourceCreate returned null".to_string()));
                    return;
                };

                CFRunLoopAddSource(
                    rl,
                    wakeup_source.as_ptr() as CFRunLoopSourceRef,
                    kCFRunLoopCommonModes,
                );

                if ready_tx.send(Ok((retained_rl, wakeup_source.clone()))).is_err() {
                    CFRunLoopRemoveSource(
                        rl,
                        wakeup_source.as_ptr() as CFRunLoopSourceRef,
                        kCFRunLoopCommonModes,
                    );
                    drop(Box::from_raw(state_ptr));
                    return;
                }

                CFRunLoopRun();

                (*state_ptr).detach_all();
                CFRunLoopRemoveSource(
                    rl,
                    wakeup_source.as_ptr() as CFRunLoopSourceRef,
                    kCFRunLoopCommonModes,
                );
                drop(Box::from_raw(state_ptr));
            })?;

        let (runloop, wakeup_source) = ready_rx
            .recv()
            .map_err(|_| std::io::Error::other("AX observer thread exited during initialization"))?
            .map_err(std::io::Error::other)?;

        Ok(Self {
            cmds,
            runloop,
            wakeup_source,
            thread: Some(thread),
        })
    }

    fn send(&self, cmd: AxObserverCmd) {
        if let Ok(mut q) = self.cmds.lock() {
            q.push_back(cmd);
        }
        unsafe {
            CFRunLoopSourceSignal(self.wakeup_source.as_ptr() as CFRunLoopSourceRef);
            CFRunLoopWakeUp(self.runloop.as_ptr() as CFRunLoopRef);
        }
    }

    pub fn sync_pids(&self, pids: &[Pid]) {
        self.send(AxObserverCmd::SyncPids(pids.iter().copied().collect()));
    }

    pub fn attach_pid(&self, pid: Pid) {
        self.send(AxObserverCmd::AttachPid(pid));
    }

    pub fn detach_pid(&self, pid: Pid) {
        self.send(AxObserverCmd::DetachPid(pid));
    }

    pub fn set_timeout(&self, timeout_secs: f32) {
        self.send(AxObserverCmd::SetTimeout(timeout_secs));
    }
}

impl Drop for AxObserverManager {
    fn drop(&mut self) {
        self.send(AxObserverCmd::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
