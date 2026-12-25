use crate::state::Pid;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSRunningApplication, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification,
    NSWorkspaceDidTerminateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSObjectProtocol};
use std::ptr::NonNull;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy)]
pub enum WorkspaceEvent {
    AppActivated(Pid),
    SpaceChanged,
    AppTerminated(Pid),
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
    pub fn register(tx: Sender<WorkspaceEvent>, wake_main: std::sync::Arc<dyn Fn() + Send + Sync>) -> Self {
        let ws = NSWorkspace::sharedWorkspace();
        let center = ws.notificationCenter();
        let mut tokens = Vec::new();

        // App activated
        {
            let tx = tx.clone();
            let wake = std::sync::Arc::clone(&wake_main);
            let block = RcBlock::new(move |notif: NonNull<NSNotification>| {
                let notif_ref = unsafe { notif.as_ref() };
                if let Some(pid) = extract_pid(notif_ref) {
                    let _ = tx.send(WorkspaceEvent::AppActivated(pid));
                    wake();
                }
            });
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidActivateApplicationNotification),
                    None,
                    None,
                    &block,
                )
            };
            tokens.push(token);
        }

        // Active space changed
        {
            let tx = tx.clone();
            let wake = std::sync::Arc::clone(&wake_main);
            let block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
                let _ = tx.send(WorkspaceEvent::SpaceChanged);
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

        // App terminated
        {
            let tx = tx.clone();
            let wake = std::sync::Arc::clone(&wake_main);
            let block = RcBlock::new(move |notif: NonNull<NSNotification>| {
                let notif_ref = unsafe { notif.as_ref() };
                if let Some(pid) = extract_pid(notif_ref) {
                    let _ = tx.send(WorkspaceEvent::AppTerminated(pid));
                    wake();
                }
            });
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidTerminateApplicationNotification),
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
