use crate::state::{Pid, WindowId};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSRunningApplication, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidHideApplicationNotification, NSWorkspaceDidLaunchApplicationNotification,
    NSWorkspaceDidTerminateApplicationNotification, NSWorkspaceDidUnhideApplicationNotification,
};
use objc2_foundation::{NSNotification, NSNotificationName, NSObjectProtocol};
use std::ptr::NonNull;
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// Unified stream of OS-level events delivered to `DaemonState` from `NSWorkspace`
/// and per-application `AXObserver`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    AppActivated(Pid),
    AppLaunched(Pid),
    AppTerminated(Pid),
    AppHidden(Pid),
    AppUnhidden(Pid),
    SpaceChanged,
    AxFocusChanged { pid: Pid, wid: Option<WindowId> },
    AxMainWindowChanged { pid: Pid, wid: Option<WindowId> },
    AxWindowCreated { pid: Pid, wid: Option<WindowId> },
    AxWindowStateChanged { pid: Pid },
}

pub struct WorkspaceObserver {
    _tokens: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

fn extract_pid(notification: &NSNotification) -> Option<Pid> {
    let user_info = notification.userInfo()?;
    let key = unsafe { NSWorkspaceApplicationKey };
    let obj = user_info.objectForKey(key)?;
    let app = obj.downcast_ref::<NSRunningApplication>()?;
    Some(app.processIdentifier())
}

impl WorkspaceObserver {
    pub fn register(tx: Sender<SystemEvent>, wake_main: Arc<dyn Fn() + Send + Sync>) -> Self {
        let ws = NSWorkspace::sharedWorkspace();
        let center = ws.notificationCenter();
        let mut tokens = Vec::with_capacity(6);

        let mut add_app_observer =
            |name: &'static NSNotificationName, map_event: fn(Pid) -> SystemEvent| {
                let tx = tx.clone();
                let wake = Arc::clone(&wake_main);
                let block = RcBlock::new(move |notif: NonNull<NSNotification>| {
                    let notif_ref = unsafe { notif.as_ref() };
                    if let Some(pid) = extract_pid(notif_ref) {
                        let _ = tx.send(map_event(pid));
                        wake();
                    }
                });
                let token = unsafe {
                    center.addObserverForName_object_queue_usingBlock(
                        Some(name),
                        None,
                        None,
                        &block,
                    )
                };
                tokens.push(token);
            };

        unsafe {
            add_app_observer(
                NSWorkspaceDidActivateApplicationNotification,
                SystemEvent::AppActivated,
            );
            add_app_observer(
                NSWorkspaceDidLaunchApplicationNotification,
                SystemEvent::AppLaunched,
            );
            add_app_observer(
                NSWorkspaceDidTerminateApplicationNotification,
                SystemEvent::AppTerminated,
            );
            add_app_observer(
                NSWorkspaceDidHideApplicationNotification,
                SystemEvent::AppHidden,
            );
            add_app_observer(
                NSWorkspaceDidUnhideApplicationNotification,
                SystemEvent::AppUnhidden,
            );
        }

        // Active Space changed
        {
            let tx = tx.clone();
            let wake = Arc::clone(&wake_main);
            let block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
                let _ = tx.send(SystemEvent::SpaceChanged);
                wake();
            });
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceActiveSpaceDidChangeNotification),
                    None,
                    None,
                    &block,
                )
            };
            tokens.push(token);
        }

        Self { _tokens: tokens }
    }
}
