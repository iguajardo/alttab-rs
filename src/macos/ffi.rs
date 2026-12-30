#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr;
use std::sync::OnceLock;

pub type CFTypeRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type CFDataRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFRunLoopRef = *mut c_void;
pub type CFRunLoopSourceRef = *mut c_void;
pub type AXUIElementRef = *const c_void;
pub type AXObserverRef = *const c_void;
pub type CGImageRef = *const c_void;

pub type AXError = i32;
pub type OSStatus = i32;
pub type CGSConnectionID = u32;
pub type CGWindowID = u32;
pub type CGSWindowCaptureOptions = u32;

pub const K_AX_ERROR_SUCCESS: AXError = 0;
pub const K_AX_ERROR_CANNOT_COMPLETE: AXError = -25204;
pub const K_AX_ERROR_NOTIFICATION_UNSUPPORTED: AXError = -25207;
pub const K_AX_ERROR_NOTIFICATION_ALREADY_REGISTERED: AXError = -25209;
pub const K_AX_ERROR_NOTIFICATION_NOT_REGISTERED: AXError = -25210;
pub const K_AX_ERROR_API_DISABLED: AXError = -25211;
pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub const K_CF_NUMBER_SINT32_TYPE: isize = 3;
pub const K_CF_NUMBER_SINT64_TYPE: isize = 4;
pub const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
pub const K_SLPS_MODE_USER_GENERATED: u32 = 0x200;

/// Bit flags for `CGSHWCaptureWindowList`.
pub const K_CGS_CAPTURE_BEST_RESOLUTION: CGSWindowCaptureOptions = 1 << 8; // 0x0100
pub const K_CGS_CAPTURE_NOMINAL_RESOLUTION: CGSWindowCaptureOptions = 1 << 9; // 0x0200
pub const K_CGS_CAPTURE_IGNORE_GLOBAL_CLIP_SHAPE: CGSWindowCaptureOptions = 1 << 11; // 0x0800

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessSerialNumber {
    pub high_long_of_psn: u32,
    pub low_long_of_psn: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGPointC {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGSizeC {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGRectC {
    pub origin: CGPointC,
    pub size: CGSizeC,
}

pub type AXObserverCallback = unsafe extern "C" fn(
    observer: AXObserverRef,
    element: AXUIElementRef,
    notification: CFStringRef,
    refcon: *mut c_void,
);

#[repr(C)]
pub struct CFRunLoopSourceContext {
    pub version: isize,
    pub info: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(info: *const c_void) -> *const c_void>,
    pub release: Option<unsafe extern "C" fn(info: *const c_void)>,
    pub copy_description: Option<unsafe extern "C" fn(info: *const c_void) -> CFStringRef>,
    pub equal: Option<unsafe extern "C" fn(info1: *const c_void, info2: *const c_void) -> u8>,
    pub hash: Option<unsafe extern "C" fn(info: *const c_void) -> usize>,
    pub schedule: Option<unsafe extern "C" fn(info: *mut c_void, rl: CFRunLoopRef, mode: CFStringRef)>,
    pub cancel: Option<unsafe extern "C" fn(info: *mut c_void, rl: CFRunLoopRef, mode: CFStringRef)>,
    pub perform: Option<unsafe extern "C" fn(info: *mut c_void)>,
}

impl Default for CFRunLoopSourceContext {
    fn default() -> Self {
        Self {
            version: 0,
            info: ptr::null_mut(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: None,
        }
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFBooleanTrue: CFBooleanRef;
    pub static kCFBooleanFalse: CFBooleanRef;
    pub static kCFRunLoopCommonModes: CFStringRef;

    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFGetTypeID(cf: CFTypeRef) -> usize;

    pub fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
    pub fn CFArrayCreate(
        allocator: CFAllocatorRef,
        values: *const *const c_void,
        num_values: isize,
        callbacks: *const c_void,
    ) -> CFArrayRef;
    pub static kCFTypeArrayCallBacks: c_void;

    pub fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    pub fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    pub static kCFTypeDictionaryKeyCallBacks: c_void;
    pub static kCFTypeDictionaryValueCallBacks: c_void;

    pub fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    pub fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    pub fn CFStringGetLength(the_string: CFStringRef) -> isize;
    pub fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    pub fn CFStringGetTypeID() -> usize;

    pub fn CFNumberCreate(
        allocator: CFAllocatorRef,
        the_type: isize,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    pub fn CFNumberGetValue(
        number: CFNumberRef,
        the_type: isize,
        value_ptr: *mut c_void,
    ) -> bool;
    pub fn CFNumberGetTypeID() -> usize;

    pub fn CFBooleanGetValue(boolean: CFBooleanRef) -> bool;
    pub fn CFBooleanGetTypeID() -> usize;

    pub fn CFDataCreate(
        allocator: CFAllocatorRef,
        bytes: *const u8,
        length: isize,
    ) -> CFDataRef;

    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopRemoveSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopRun();
    pub fn CFRunLoopStop(rl: CFRunLoopRef);
    pub fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    pub fn CFRunLoopSourceCreate(
        allocator: CFAllocatorRef,
        order: isize,
        context: *mut CFRunLoopSourceContext,
    ) -> CFRunLoopSourceRef;
    pub fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub static kAXTrustedCheckOptionPrompt: CFStringRef;

    pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> AXError;
    pub fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(
        element: AXUIElementRef,
        timeout_in_seconds: f32,
    ) -> AXError;
    pub fn AXObserverCreate(
        application: i32,
        callback: AXObserverCallback,
        out_observer: *mut AXObserverRef,
    ) -> AXError;
    pub fn AXObserverAddNotification(
        observer: AXObserverRef,
        element: AXUIElementRef,
        notification: CFStringRef,
        refcon: *mut c_void,
    ) -> AXError;
    pub fn AXObserverRemoveNotification(
        observer: AXObserverRef,
        element: AXUIElementRef,
        notification: CFStringRef,
    ) -> AXError;
    pub fn AXObserverGetRunLoopSource(observer: AXObserverRef) -> CFRunLoopSourceRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGRequestScreenCaptureAccess() -> bool;
    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    pub fn CGRectMakeWithDictionaryRepresentation(
        dict: CFDictionaryRef,
        rect: *mut CGRectC,
    ) -> bool;
    pub fn CGImageGetWidth(image: CGImageRef) -> usize;
    pub fn CGImageGetHeight(image: CGImageRef) -> usize;
    pub fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    pub fn CGColorSpaceRelease(space: *mut c_void);
    pub fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    pub fn CGContextDrawImage(c: *mut c_void, rect: CGRectC, image: CGImageRef);
    pub fn CGContextRelease(c: *mut c_void);
}

pub const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;
pub const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
pub const K_CG_NULL_WINDOW_ID: u32 = 0;

/// Owned CoreFoundation object wrapper calling `CFRelease` on drop.
#[derive(Debug)]
pub struct OwnedCF(pub CFTypeRef);

unsafe impl Send for OwnedCF {}
unsafe impl Sync for OwnedCF {}

impl OwnedCF {
    /// Wraps an object following the CoreFoundation Create/Copy rule (caller owns +1 retain).
    ///
    /// # Safety
    /// `ptr` must be null or a valid retained CoreFoundation object.
    pub unsafe fn from_owned(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    /// Retains a borrowed CoreFoundation object (+1 retain).
    ///
    /// # Safety
    /// `ptr` must be null or a valid CoreFoundation object.
    pub unsafe fn retain(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(CFRetain(ptr)))
        }
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Clone for OwnedCF {
    fn clone(&self) -> Self {
        unsafe { Self(CFRetain(self.0)) }
    }
}

impl Drop for OwnedCF {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

#[derive(Debug, Clone)]
pub struct OwnedAxElement(pub OwnedCF);

impl OwnedAxElement {
    pub fn as_ptr(&self) -> AXUIElementRef {
        self.0.as_ptr()
    }
}

#[derive(Debug, Clone)]
pub struct OwnedCGImage(pub OwnedCF);

impl OwnedCGImage {
    pub fn as_ptr(&self) -> CGImageRef {
        self.0.as_ptr()
    }

    pub fn width(&self) -> usize {
        unsafe { CGImageGetWidth(self.0.as_ptr()) }
    }

    pub fn height(&self) -> usize {
        unsafe { CGImageGetHeight(self.0.as_ptr()) }
    }
}

pub fn cf_string(s: &str) -> OwnedCF {
    let c = std::ffi::CString::new(s).expect("CFString input must not contain NUL bytes");
    let ptr = unsafe { CFStringCreateWithCString(ptr::null(), c.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
    unsafe { OwnedCF::from_owned(ptr).expect("CFStringCreateWithCString failed") }
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_string_to_rust(ptr: CFStringRef) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    if CFGetTypeID(ptr) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(ptr);
    let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
    let mut buf = vec![0u8; max_size.max(1) as usize];
    if CFStringGetCString(
        ptr,
        buf.as_mut_ptr() as *mut c_char,
        buf.len() as isize,
        K_CF_STRING_ENCODING_UTF8,
    ) {
        let c_str = CStr::from_ptr(buf.as_ptr() as *const c_char);
        Some(c_str.to_string_lossy().into_owned())
    } else {
        None
    }
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_number_i64(ptr: CFNumberRef) -> Option<i64> {
    if ptr.is_null() {
        return None;
    }
    if CFGetTypeID(ptr) != CFNumberGetTypeID() {
        return None;
    }
    let mut val: i64 = 0;
    if CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, &mut val as *mut i64 as *mut c_void) {
        Some(val)
    } else {
        None
    }
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_number_f64(ptr: CFNumberRef) -> Option<f64> {
    if ptr.is_null() {
        return None;
    }
    if CFGetTypeID(ptr) != CFNumberGetTypeID() {
        return None;
    }
    let mut val: f64 = 0.0;
    if CFNumberGetValue(ptr, K_CF_NUMBER_FLOAT64_TYPE, &mut val as *mut f64 as *mut c_void) {
        Some(val)
    } else {
        None
    }
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_bool(ptr: CFBooleanRef) -> Option<bool> {
    if ptr.is_null() {
        return None;
    }
    if CFGetTypeID(ptr) != CFBooleanGetTypeID() {
        return None;
    }
    Some(CFBooleanGetValue(ptr))
}

pub fn cf_number_from_u32(val: u32) -> OwnedCF {
    let v = val as i32;
    let ptr = unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_SINT32_TYPE,
            &v as *const i32 as *const c_void,
        )
    };
    unsafe { OwnedCF::from_owned(ptr).expect("CFNumberCreate failed") }
}

pub fn cf_array_of_ptrs(values: &[*const c_void]) -> OwnedCF {
    let ptr = unsafe {
        CFArrayCreate(
            ptr::null(),
            values.as_ptr(),
            values.len() as isize,
            &kCFTypeArrayCallBacks as *const c_void,
        )
    };
    unsafe { OwnedCF::from_owned(ptr).expect("CFArrayCreate failed") }
}

pub fn cf_data_from_bytes(bytes: &[u8]) -> OwnedCF {
    let ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), bytes.len() as isize) };
    unsafe { OwnedCF::from_owned(ptr).expect("CFDataCreate failed") }
}

/// # Safety
/// `dict` must be null or a valid `CFDictionaryRef`.
pub unsafe fn dict_get_raw(dict: CFDictionaryRef, key: &str) -> *const c_void {
    if dict.is_null() {
        return ptr::null();
    }
    let k = cf_string(key);
    CFDictionaryGetValue(dict, k.as_ptr())
}

/// Dynamically loaded private macOS APIs (SkyLight & HIServices).
/// Never link directly against private frameworks so missing symbols degrade gracefully.
pub struct PrivateApis {
    pub cgs_main_connection_id: Option<unsafe extern "C" fn() -> CGSConnectionID>,
    pub cgs_copy_spaces_for_windows:
        Option<unsafe extern "C" fn(CGSConnectionID, c_int, CFArrayRef) -> CFArrayRef>,
    pub cgs_copy_managed_display_spaces:
        Option<unsafe extern "C" fn(CGSConnectionID) -> CFArrayRef>,
    pub cgs_hw_capture_window_list: Option<
        unsafe extern "C" fn(
            CGSConnectionID,
            *const CGWindowID,
            c_int,
            CGSWindowCaptureOptions,
        ) -> CFArrayRef,
    >,
    pub slps_set_front_process_with_options:
        Option<unsafe extern "C" fn(*mut ProcessSerialNumber, CGWindowID, u32) -> OSStatus>,
    pub slps_post_event_record_to:
        Option<unsafe extern "C" fn(*mut ProcessSerialNumber, *const u8) -> OSStatus>,
    pub get_process_for_pid: Option<unsafe extern "C" fn(i32, *mut ProcessSerialNumber) -> OSStatus>,
    pub ax_ui_element_get_window:
        Option<unsafe extern "C" fn(AXUIElementRef, *mut CGWindowID) -> AXError>,
    pub ax_ui_element_create_with_remote_token:
        Option<unsafe extern "C" fn(CFDataRef) -> AXUIElementRef>,
    pub sls_window_query_windows:
        Option<unsafe extern "C" fn(CGSConnectionID, CFArrayRef, c_int) -> CFTypeRef>,
    pub sls_window_query_result_copy_windows: Option<unsafe extern "C" fn(CFTypeRef) -> CFTypeRef>,
    pub sls_window_iterator_advance: Option<unsafe extern "C" fn(CFTypeRef) -> bool>,
    pub sls_window_iterator_get_window_id: Option<unsafe extern "C" fn(CFTypeRef) -> CGWindowID>,
    pub sls_window_iterator_get_parent_id: Option<unsafe extern "C" fn(CFTypeRef) -> CGWindowID>,
    pub sls_window_iterator_get_attributes: Option<unsafe extern "C" fn(CFTypeRef) -> u64>,
    pub sls_window_iterator_get_tags: Option<unsafe extern "C" fn(CFTypeRef) -> u64>,
    pub sls_window_iterator_copy_title: Option<unsafe extern "C" fn(CFTypeRef) -> CFStringRef>,
}

unsafe impl Send for PrivateApis {}
unsafe impl Sync for PrivateApis {}

unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &CStr) -> Option<T> {
    if handle.is_null() {
        return None;
    }
    let sym = libc::dlsym(handle, name.as_ptr());
    if sym.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy::<*mut c_void, T>(&sym))
    }
}

unsafe fn load_sym_with_fallback<T: Copy>(
    primary: *mut c_void,
    fallback: *mut c_void,
    name: &CStr,
) -> Option<T> {
    load_sym::<T>(primary, name).or_else(|| load_sym::<T>(fallback, name))
}

impl PrivateApis {
    pub fn get() -> &'static PrivateApis {
        static INSTANCE: OnceLock<PrivateApis> = OnceLock::new();
        INSTANCE.get_or_init(|| unsafe {
            let skylight_path = c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
            let app_services_path =
                c"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices";

            let skylight = libc::dlopen(skylight_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            let app_services =
                libc::dlopen(app_services_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            let default_handle = libc::RTLD_DEFAULT;

            PrivateApis {
                cgs_main_connection_id: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"CGSMainConnectionID",
                ),
                cgs_copy_spaces_for_windows: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"CGSCopySpacesForWindows",
                ),
                cgs_copy_managed_display_spaces: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"CGSCopyManagedDisplaySpaces",
                ),
                cgs_hw_capture_window_list: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"CGSHWCaptureWindowList",
                ),
                slps_set_front_process_with_options: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"_SLPSSetFrontProcessWithOptions",
                ),
                slps_post_event_record_to: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLPSPostEventRecordTo",
                ),
                get_process_for_pid: load_sym_with_fallback(
                    app_services,
                    default_handle,
                    c"GetProcessForPID",
                ),
                ax_ui_element_get_window: load_sym_with_fallback(
                    app_services,
                    default_handle,
                    c"_AXUIElementGetWindow",
                ),
                ax_ui_element_create_with_remote_token: load_sym_with_fallback(
                    app_services,
                    default_handle,
                    c"_AXUIElementCreateWithRemoteToken",
                ),
                sls_window_query_windows: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowQueryWindows",
                ),
                sls_window_query_result_copy_windows: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowQueryResultCopyWindows",
                ),
                sls_window_iterator_advance: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowIteratorAdvance",
                ),
                sls_window_iterator_get_window_id: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowIteratorGetWindowID",
                ),
                sls_window_iterator_get_parent_id: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowIteratorGetParentID",
                ),
                sls_window_iterator_get_attributes: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowIteratorGetAttributes",
                ),
                sls_window_iterator_get_tags: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowIteratorGetTags",
                ),
                sls_window_iterator_copy_title: load_sym_with_fallback(
                    skylight,
                    default_handle,
                    c"SLSWindowIteratorCopyTitle",
                ),
            }
        })
    }

    pub fn symbol_report(&self) -> BTreeMap<String, bool> {
        let mut map = BTreeMap::new();
        map.insert(
            "CGSMainConnectionID".to_string(),
            self.cgs_main_connection_id.is_some(),
        );
        map.insert(
            "CGSCopySpacesForWindows".to_string(),
            self.cgs_copy_spaces_for_windows.is_some(),
        );
        map.insert(
            "CGSCopyManagedDisplaySpaces".to_string(),
            self.cgs_copy_managed_display_spaces.is_some(),
        );
        map.insert(
            "CGSHWCaptureWindowList".to_string(),
            self.cgs_hw_capture_window_list.is_some(),
        );
        map.insert(
            "_SLPSSetFrontProcessWithOptions".to_string(),
            self.slps_set_front_process_with_options.is_some(),
        );
        map.insert(
            "SLPSPostEventRecordTo".to_string(),
            self.slps_post_event_record_to.is_some(),
        );
        map.insert(
            "GetProcessForPID".to_string(),
            self.get_process_for_pid.is_some(),
        );
        map.insert(
            "_AXUIElementGetWindow".to_string(),
            self.ax_ui_element_get_window.is_some(),
        );
        map.insert(
            "_AXUIElementCreateWithRemoteToken".to_string(),
            self.ax_ui_element_create_with_remote_token.is_some(),
        );
        map.insert(
            "SLSWindowQueryWindows".to_string(),
            self.sls_window_query_windows.is_some(),
        );
        map.insert(
            "SLSWindowQueryResultCopyWindows".to_string(),
            self.sls_window_query_result_copy_windows.is_some(),
        );
        map.insert(
            "SLSWindowIteratorAdvance".to_string(),
            self.sls_window_iterator_advance.is_some(),
        );
        map.insert(
            "SLSWindowIteratorGetWindowID".to_string(),
            self.sls_window_iterator_get_window_id.is_some(),
        );
        map.insert(
            "SLSWindowIteratorGetParentID".to_string(),
            self.sls_window_iterator_get_parent_id.is_some(),
        );
        map.insert(
            "SLSWindowIteratorGetAttributes".to_string(),
            self.sls_window_iterator_get_attributes.is_some(),
        );
        map.insert(
            "SLSWindowIteratorGetTags".to_string(),
            self.sls_window_iterator_get_tags.is_some(),
        );
        map.insert(
            "SLSWindowIteratorCopyTitle".to_string(),
            self.sls_window_iterator_copy_title.is_some(),
        );
        map
    }
}

/// Builds the pair of 248-byte (`0xf8`) event records sent via `SLPSPostEventRecordTo`
/// to make a specific `CGWindowID` the key window without raising all windows of its app.
pub fn build_make_key_window_packets(window_id: u32) -> ([u8; 0xf8], [u8; 0xf8]) {
    let mut bytes1 = [0u8; 0xf8];
    bytes1[0x04] = 0xf8;
    bytes1[0x08] = 0x01;
    bytes1[0x20..0x30].fill(0xff);
    bytes1[0x3a] = 0x10;
    bytes1[0x3c..0x40].copy_from_slice(&window_id.to_le_bytes());

    let mut bytes2 = bytes1;
    bytes2[0x08] = 0x02;

    (bytes1, bytes2)
}

/// Builds the 20-byte remote Accessibility token accepted by `_AXUIElementCreateWithRemoteToken`.
/// Layout: `[pid: i32][0: i32]["coco" (0x636f636f): i32][element_id: u64]`.
pub fn build_remote_ax_token(pid: i32, element_id: u64) -> [u8; 20] {
    let mut token = [0u8; 20];
    token[0..4].copy_from_slice(&pid.to_ne_bytes());
    token[4..8].copy_from_slice(&0i32.to_ne_bytes());
    token[8..12].copy_from_slice(&0x636f_636fi32.to_ne_bytes());
    token[12..20].copy_from_slice(&element_id.to_ne_bytes());
    token
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_key_window_packets_match_expected_layout() {
        let wid: u32 = 0x1234_5678;
        let (p1, p2) = build_make_key_window_packets(wid);
        assert_eq!(p1.len(), 0xf8);
        assert_eq!(p2.len(), 0xf8);
        assert_eq!(p1[0x04], 0xf8);
        assert_eq!(p2[0x04], 0xf8);
        assert_eq!(p1[0x08], 0x01);
        assert_eq!(p2[0x08], 0x02);
        assert_eq!(p1[0x3a], 0x10);
        assert_eq!(p2[0x3a], 0x10);
        assert!(p1[0x20..0x30].iter().all(|&b| b == 0xff));
        assert!(p2[0x20..0x30].iter().all(|&b| b == 0xff));
        assert_eq!(&p1[0x3c..0x40], &wid.to_le_bytes());
        assert_eq!(&p2[0x3c..0x40], &wid.to_le_bytes());
        assert_eq!(p1[0x00], 0x00);
        assert_eq!(p1[0xf7], 0x00);
    }

    #[test]
    fn remote_ax_token_matches_expected_layout() {
        let pid: i32 = 4321;
        let elem_id: u64 = 77;
        let tok = build_remote_ax_token(pid, elem_id);
        assert_eq!(tok.len(), 20);
        assert_eq!(&tok[0..4], &pid.to_ne_bytes());
        assert_eq!(&tok[4..8], &0i32.to_ne_bytes());
        assert_eq!(&tok[8..12], &0x636f_636fi32.to_ne_bytes());
        assert_eq!(&tok[12..20], &elem_id.to_ne_bytes());
    }
}
