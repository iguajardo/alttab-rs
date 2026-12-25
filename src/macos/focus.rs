use crate::macos::ffi::{
    build_make_key_window_packets, cf_string, kCFBooleanFalse, kCFBooleanTrue,
    AXUIElementPerformAction, AXUIElementSetAttributeValue, PrivateApis, ProcessSerialNumber,
    K_SLPS_MODE_USER_GENERATED,
};
use crate::macos::windows::AxWindowCache;
use crate::state::WindowInfo;
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

/// Focuses a single window (including across macOS Spaces) using AltTab's sequence:
/// unhide -> unminimize -> `_SLPSSetFrontProcessWithOptions` -> `SLPSPostEventRecordTo` -> `AXRaise`.
pub fn focus_window(win: &WindowInfo, ax_cache: &AxWindowCache) -> Result<(), String> {
    let running_app = NSRunningApplication::runningApplicationWithProcessIdentifier(win.pid);
    if let Some(ref app) = running_app {
        if app.isHidden() {
            app.unhide();
        }
    }

    let ax_el = ax_cache.find_or_bruteforce_ax(win.pid, win.id);

    if let Some(ref el) = ax_el {
        if win.is_minimized {
            let k_min = cf_string("AXMinimized");
            unsafe {
                AXUIElementSetAttributeValue(el.as_ptr(), k_min.as_ptr(), kCFBooleanFalse);
            }
        }
    }

    let apis = PrivateApis::get();
    let mut skylighted = false;
    if let (Some(get_psn), Some(set_front), Some(post_event)) = (
        apis.get_process_for_pid,
        apis.slps_set_front_process_with_options,
        apis.slps_post_event_record_to,
    ) {
        let mut psn = ProcessSerialNumber::default();
        let status = unsafe { get_psn(win.pid, &mut psn) };
        if status == 0 {
            let s1 = unsafe { set_front(&mut psn, win.id, K_SLPS_MODE_USER_GENERATED) };
            let (p1, p2) = build_make_key_window_packets(win.id);
            let s2 = unsafe { post_event(&mut psn, p1.as_ptr()) };
            let s3 = unsafe { post_event(&mut psn, p2.as_ptr()) };
            if s1 == 0 && s2 == 0 && s3 == 0 {
                skylighted = true;
            } else {
                log::debug!(
                    "SkyLight focus returned non-zero statuses ({s1}, {s2}, {s3}) for wid={}",
                    win.id
                );
            }
        }
    }

    if !skylighted {
        if let Some(ref app) = running_app {
            #[allow(deprecated)]
            app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
        }
    }

    if let Some(ref el) = ax_el {
        let k_raise = cf_string("AXRaise");
        let k_main = cf_string("AXMain");
        unsafe {
            AXUIElementPerformAction(el.as_ptr(), k_raise.as_ptr());
            AXUIElementSetAttributeValue(el.as_ptr(), k_main.as_ptr(), kCFBooleanTrue);
        }
    } else if !skylighted && running_app.is_none() {
        return Err(format!(
            "Could not resolve NSRunningApplication or AXUIElement for pid={} wid={}",
            win.pid, win.id
        ));
    }

    Ok(())
}
