use crate::macos::ffi::{
    kAXTrustedCheckOptionPrompt, kCFBooleanFalse, kCFBooleanTrue, kCFTypeDictionaryKeyCallBacks,
    kCFTypeDictionaryValueCallBacks, AXIsProcessTrustedWithOptions, CFDictionaryCreate,
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess, OwnedCF, PrivateApis,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize)]
pub struct PermissionStatus {
    pub accessibility: bool,
    pub screen_recording: bool,
    pub private_symbols: BTreeMap<String, bool>,
}

fn make_ax_prompt_dict(prompt: bool) -> OwnedCF {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let vals = [if prompt {
            kCFBooleanTrue
        } else {
            kCFBooleanFalse
        }];
        let dict_ptr = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        );
        OwnedCF::from_owned(dict_ptr).expect("CFDictionaryCreate failed")
    }
}

fn check_accessibility(prompt: bool) -> bool {
    if !prompt {
        static NO_PROMPT_DICT: OnceLock<OwnedCF> = OnceLock::new();
        let dict = NO_PROMPT_DICT.get_or_init(|| make_ax_prompt_dict(false));
        return unsafe { AXIsProcessTrustedWithOptions(dict.as_ptr()) };
    }
    let dict = make_ax_prompt_dict(true);
    unsafe { AXIsProcessTrustedWithOptions(dict.as_ptr()) }
}

/// Fast non-prompting check for Accessibility trust (zero CF allocations after first call).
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

    PermissionStatus {
        accessibility,
        screen_recording,
        private_symbols: PrivateApis::get().symbol_report(),
    }
}
