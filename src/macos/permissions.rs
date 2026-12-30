use crate::macos::ffi::{
    kAXTrustedCheckOptionPrompt, kCFBooleanFalse, kCFBooleanTrue, kCFTypeDictionaryKeyCallBacks,
    kCFTypeDictionaryValueCallBacks, AXIsProcessTrustedWithOptions, CFDictionaryCreate,
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess, OwnedCF, PrivateApis,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;

#[derive(Debug, Clone, Serialize)]
pub struct PermissionStatus {
    pub accessibility: bool,
    pub screen_recording: bool,
    pub private_symbols: BTreeMap<String, bool>,
}

fn check_accessibility(prompt: bool) -> bool {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let val = if prompt {
            kCFBooleanTrue
        } else {
            kCFBooleanFalse
        };
        let vals = [val];
        let dict_ptr = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        );
        let _dict = OwnedCF::from_owned(dict_ptr);
        AXIsProcessTrustedWithOptions(dict_ptr)
    }
}

/// Fast non-prompting check for Accessibility trust (avoids Screen Recording IPC and symbol map allocation).
pub fn is_accessibility_trusted() -> bool {
    check_accessibility(false)
}

/// Fast non-prompting check for Screen Recording permission (`CGPreflightScreenCaptureAccess`).
pub fn has_screen_recording_permission() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn check_permissions(prompt: bool) -> PermissionStatus {
    let accessibility = check_accessibility(prompt);

    let screen_recording = unsafe {
        if prompt && !CGPreflightScreenCaptureAccess() {
            CGRequestScreenCaptureAccess()
        } else {
            CGPreflightScreenCaptureAccess()
        }
    };

    let private_symbols = PrivateApis::get().symbol_report();

    PermissionStatus {
        accessibility,
        screen_recording,
        private_symbols,
    }
}
