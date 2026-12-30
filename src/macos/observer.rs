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
use objc2_foundation::{NSNotification, NSObjectProtocol};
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
    let obj = user_info.objectForKey(unsafe { NSWorkspaceApplicationKey })?;
    Some(obj.downcast_ref::<NSRunningApplication>()?.processIdentifier())
}

impl WorkspaceObserver {
    pub fn register(tx: Sender<SystemEvent>, wake_main: Arc<dyn Fn() + Send + Sync>) -> Self {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let app_notifs = unsafe {
            [
                (
                    NSWorkspaceDidActivateApplicationNotification,
                    SystemEvent::AppActivated as fn(Pid) -> SystemEvent,
                ),
                (
                    NSWorkspaceDidLaunchApplicationNotification,
                    SystemEvent::AppLaunched,
                ),
                (
                    NSWorkspaceDidTerminateApplicationNotification,
                    SystemEvent::AppTerminated,
                ),
                (
                    NSWorkspaceDidHideApplicationNotification,
                    SystemEvent::AppHidden,
                ),
                (
                    NSWorkspaceDidUnhideApplicationNotification,
                    SystemEvent::AppUnhidden,
                ),
            ]
        };

        let mut tokens = Vec::with_capacity(app_notifs.len() + 1);
        for (name, map_event) in app_notifs {
            let tx = tx.clone();
            let wake = Arc::clone(&wake_main);
            let block = RcBlock::new(move |notif: NonNull<NSNotification>| {
                if let Some(pid) = extract_pid(unsafe { notif.as_ref() }) {
                    let _ = tx.send(map_event(pid));
                    wake();
                }
            });
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            tokens.push(token);
        }

        let space_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            let _ = tx.send(SystemEvent::SpaceChanged);
            wake_main();
        });
        let space_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceActiveSpaceDidChangeNotification),
                None,
                None,
                &space_block,
            )
        };
        tokens.push(space_token);

        Self { _tokens: tokens }
    }
}
