#![allow(non_camel_case_types, non_snake_case, dead_code)]

use objc2_core_foundation::CGRect;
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
pub type CFURLRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFRunLoopRef = *mut c_void;
pub type CFRunLoopSourceRef = *mut c_void;
pub type CFMachPortRef = *mut c_void;
pub type AXUIElementRef = *const c_void;
pub type AXObserverRef = *const c_void;
pub type CGImageRef = *const c_void;
pub type CGImageDestinationRef = *mut c_void;
pub type CGEventTapProxy = *mut c_void;
pub type CGEventRef = *mut c_void;
pub type DispatchQueue = *mut c_void;
pub type DispatchSource = *mut c_void;
pub type DispatchSourceType = *const c_void;

pub type AXError = i32;
pub type OSStatus = i32;
pub type CGSConnectionID = u32;
pub type CGWindowID = u32;
pub type CGSWindowCaptureOptions = u32;

pub const K_AX_ERROR_SUCCESS: AXError = 0;
pub const K_AX_ERROR_NOTIFICATION_ALREADY_REGISTERED: AXError = -25209;
pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub const K_CF_NUMBER_SINT32_TYPE: isize = 3;
pub const K_CF_NUMBER_SINT64_TYPE: isize = 4;
pub const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
pub const K_SLPS_MODE_USER_GENERATED: u32 = 0x200;

pub const K_CGS_CAPTURE_BEST_RESOLUTION: CGSWindowCaptureOptions = 1 << 8;
pub const K_CGS_CAPTURE_NOMINAL_RESOLUTION: CGSWindowCaptureOptions = 1 << 9;
pub const K_CGS_CAPTURE_IGNORE_GLOBAL_CLIP_SHAPE: CGSWindowCaptureOptions = 1 << 11;

pub const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;
pub const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
pub const K_CG_NULL_WINDOW_ID: u32 = 0;

/// `CGInterpolationQuality::kCGInterpolationMedium` (`CoreGraphics/CGContext.h`).
pub const K_CG_INTERPOLATION_MEDIUM: c_int = 4;
/// `kCGImageAlphaPremultipliedLast (1) | kCGBitmapByteOrder32Big (4 << 12)`.
pub const K_CG_BITMAP_RGBA8_PREMULTIPLIED: u32 = 1 | (4 << 12);
pub const DISPATCH_TIME_NOW: u64 = 0;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessSerialNumber {
    pub high_long_of_psn: u32,
    pub low_long_of_psn: u32,
}

pub type AXObserverCallback =
    unsafe extern "C" fn(AXObserverRef, AXUIElementRef, CFStringRef, *mut c_void);

pub type CGEventTapCallBack =
    unsafe extern "C" fn(CGEventTapProxy, u32, CGEventRef, *mut c_void) -> CGEventRef;

#[repr(C)]
pub struct CFRunLoopSourceContext {
    pub version: isize,
    pub info: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    pub release: Option<unsafe extern "C" fn(*const c_void)>,
    pub copy_description: Option<unsafe extern "C" fn(*const c_void) -> CFStringRef>,
    pub equal: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> u8>,
    pub hash: Option<unsafe extern "C" fn(*const c_void) -> usize>,
    pub schedule: Option<unsafe extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
    pub cancel: Option<unsafe extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
    pub perform: Option<unsafe extern "C" fn(*mut c_void)>,
}

impl Default for CFRunLoopSourceContext {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFBooleanTrue: CFBooleanRef;
    pub static kCFBooleanFalse: CFBooleanRef;
    pub static kCFRunLoopCommonModes: CFStringRef;
    pub static kCFTypeArrayCallBacks: c_void;
    pub static kCFTypeDictionaryKeyCallBacks: c_void;
    pub static kCFTypeDictionaryValueCallBacks: c_void;

    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFEqual(cf1: CFTypeRef, cf2: CFTypeRef) -> u8;
    pub fn CFGetTypeID(cf: CFTypeRef) -> usize;

    pub fn CFArrayGetCount(arr: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: isize) -> *const c_void;
    pub fn CFArrayCreate(
        alloc: CFAllocatorRef,
        values: *const *const c_void,
        count: isize,
        cbs: *const c_void,
    ) -> CFArrayRef;

    pub fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    pub fn CFDictionaryCreate(
        alloc: CFAllocatorRef,
        keys: *const *const c_void,
        vals: *const *const c_void,
        count: isize,
        key_cbs: *const c_void,
        val_cbs: *const c_void,
    ) -> CFDictionaryRef;

    pub fn CFStringCreateWithCString(alloc: CFAllocatorRef, s: *const c_char, enc: u32) -> CFStringRef;
    pub fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, size: isize, enc: u32) -> bool;
    pub fn CFStringGetLength(s: CFStringRef) -> isize;
    pub fn CFStringGetMaximumSizeForEncoding(len: isize, enc: u32) -> isize;
    pub fn CFStringGetTypeID() -> usize;

    pub fn CFNumberCreate(alloc: CFAllocatorRef, ty: isize, val: *const c_void) -> CFNumberRef;
    pub fn CFNumberGetValue(num: CFNumberRef, ty: isize, val: *mut c_void) -> bool;
    pub fn CFNumberGetTypeID() -> usize;

    pub fn CFBooleanGetValue(b: CFBooleanRef) -> bool;
    pub fn CFBooleanGetTypeID() -> usize;

    pub fn CFDataCreate(alloc: CFAllocatorRef, bytes: *const u8, len: isize) -> CFDataRef;
    pub fn CFURLCreateFromFileSystemRepresentation(
        alloc: CFAllocatorRef,
        buf: *const u8,
        len: isize,
        is_dir: bool,
    ) -> CFURLRef;

    pub fn CFRunLoopGetMain() -> CFRunLoopRef;
    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopAddSource(rl: CFRunLoopRef, src: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopRemoveSource(rl: CFRunLoopRef, src: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopRun();
    pub fn CFRunLoopStop(rl: CFRunLoopRef);
    pub fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    pub fn CFRunLoopSourceCreate(
        alloc: CFAllocatorRef,
        order: isize,
        ctx: *mut CFRunLoopSourceContext,
    ) -> CFRunLoopSourceRef;
    pub fn CFRunLoopSourceSignal(src: CFRunLoopSourceRef);
    pub fn CFMachPortCreateRunLoopSource(
        alloc: CFAllocatorRef,
        port: CFMachPortRef,
        order: isize,
    ) -> CFRunLoopSourceRef;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub static kAXTrustedCheckOptionPrompt: CFStringRef;

    pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut i32) -> AXError;
    pub fn AXUIElementCopyAttributeValue(
        el: AXUIElementRef,
        attr: CFStringRef,
        val: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementSetAttributeValue(
        el: AXUIElementRef,
        attr: CFStringRef,
        val: CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, secs: f32) -> AXError;
    pub fn AXObserverCreate(pid: i32, cb: AXObserverCallback, out: *mut AXObserverRef) -> AXError;
    pub fn AXObserverAddNotification(
        obs: AXObserverRef,
        el: AXUIElementRef,
        notif: CFStringRef,
        refcon: *mut c_void,
    ) -> AXError;
    pub fn AXObserverRemoveNotification(
        obs: AXObserverRef,
        el: AXUIElementRef,
        notif: CFStringRef,
    ) -> AXError;
    pub fn AXObserverGetRunLoopSource(obs: AXObserverRef) -> CFRunLoopSourceRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub static kCGWindowNumber: CFStringRef;
    pub static kCGWindowOwnerPID: CFStringRef;
    pub static kCGWindowLayer: CFStringRef;
    pub static kCGWindowAlpha: CFStringRef;
    pub static kCGWindowOwnerName: CFStringRef;
    pub static kCGWindowName: CFStringRef;
    pub static kCGWindowBounds: CFStringRef;

    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGRequestScreenCaptureAccess() -> bool;
    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
    pub fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
    pub fn CGImageGetWidth(image: CGImageRef) -> usize;
    pub fn CGImageGetHeight(image: CGImageRef) -> usize;
    pub fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    pub fn CGColorSpaceRelease(space: *mut c_void);
    pub fn CGBitmapContextCreate(
        data: *mut c_void,
        w: usize,
        h: usize,
        bpc: usize,
        bpr: usize,
        space: *mut c_void,
        info: u32,
    ) -> *mut c_void;
    pub fn CGBitmapContextCreateImage(c: *mut c_void) -> CGImageRef;
    pub fn CGContextSetInterpolationQuality(c: *mut c_void, quality: c_int);
    pub fn CGContextDrawImage(c: *mut c_void, rect: CGRect, image: CGImageRef);
    pub fn CGContextRelease(c: *mut c_void);
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        cb: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub fn CGEventGetFlags(event: CGEventRef) -> u64;
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    pub fn CGImageDestinationCreateWithURL(
        url: CFURLRef,
        uti: CFStringRef,
        count: usize,
        opts: CFDictionaryRef,
    ) -> CGImageDestinationRef;
    pub fn CGImageDestinationAddImage(
        idst: CGImageDestinationRef,
        img: CGImageRef,
        props: CFDictionaryRef,
    );
    pub fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> bool;
}

extern "C" {
    pub static mut _dispatch_main_q: c_void;
    pub static _dispatch_source_type_signal: c_void;

    pub fn dispatch_time(when: u64, delta: i64) -> u64;
    pub fn dispatch_after_f(
        when: u64,
        queue: DispatchQueue,
        ctx: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    pub fn dispatch_source_create(
        kind: DispatchSourceType,
        handle: usize,
        mask: usize,
        queue: DispatchQueue,
    ) -> DispatchSource;
    pub fn dispatch_source_set_event_handler_f(
        src: DispatchSource,
        handler: unsafe extern "C" fn(*mut c_void),
    );
    pub fn dispatch_set_context(obj: *mut c_void, ctx: *mut c_void);
    pub fn dispatch_resume(obj: *mut c_void);
}

#[inline]
pub fn dispatch_main_queue() -> DispatchQueue {
    ptr::addr_of_mut!(_dispatch_main_q)
}

#[inline]
pub fn dispatch_source_type_signal() -> DispatchSourceType {
    ptr::addr_of!(_dispatch_source_type_signal)
}

/// Owned CoreFoundation object wrapper calling `CFRelease` on drop.
#[derive(Debug)]
pub struct OwnedCF(pub CFTypeRef);

unsafe impl Send for OwnedCF {}
unsafe impl Sync for OwnedCF {}

impl OwnedCF {
    /// # Safety
    /// `ptr` must be null or a valid retained CoreFoundation object (+1 retain).
    pub unsafe fn from_owned(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    /// # Safety
    /// `ptr` must be null or a valid CoreFoundation object.
    pub unsafe fn retain(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then(|| Self(CFRetain(ptr)))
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
    let ptr =
        unsafe { CFStringCreateWithCString(ptr::null(), c.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
    unsafe { OwnedCF::from_owned(ptr).expect("CFStringCreateWithCString failed") }
}

/// Returns a lazily cached immortal `CFStringRef` for a static literal (zero per-call allocs).
macro_rules! cf_const {
    ($lit:literal) => {{
        static CELL: ::std::sync::OnceLock<$crate::macos::ffi::OwnedCF> =
            ::std::sync::OnceLock::new();
        CELL.get_or_init(|| $crate::macos::ffi::cf_string($lit))
            .as_ptr()
    }};
}
pub(crate) use cf_const;

/// # Safety
/// `a` and `b` must be null or valid CoreFoundation references.
#[inline]
pub unsafe fn cf_equal(a: CFTypeRef, b: CFTypeRef) -> bool {
    !a.is_null() && !b.is_null() && CFEqual(a, b) != 0
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_string_to_rust(ptr: CFStringRef) -> Option<String> {
    if ptr.is_null() || CFGetTypeID(ptr) != CFStringGetTypeID() {
        return None;
    }
    let max_size = CFStringGetMaximumSizeForEncoding(CFStringGetLength(ptr), K_CF_STRING_ENCODING_UTF8) + 1;
    let mut buf = vec![0u8; max_size.max(1) as usize];
    CFStringGetCString(ptr, buf.as_mut_ptr() as *mut c_char, buf.len() as isize, K_CF_STRING_ENCODING_UTF8)
        .then(|| CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned())
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_number_i64(ptr: CFNumberRef) -> Option<i64> {
    if ptr.is_null() || CFGetTypeID(ptr) != CFNumberGetTypeID() {
        return None;
    }
    let mut val = 0i64;
    CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, &mut val as *mut i64 as *mut c_void)
        .then_some(val)
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_number_f64(ptr: CFNumberRef) -> Option<f64> {
    if ptr.is_null() || CFGetTypeID(ptr) != CFNumberGetTypeID() {
        return None;
    }
    let mut val = 0.0f64;
    CFNumberGetValue(ptr, K_CF_NUMBER_FLOAT64_TYPE, &mut val as *mut f64 as *mut c_void)
        .then_some(val)
}

/// # Safety
/// `ptr` must be null or a valid CoreFoundation reference.
pub unsafe fn cf_bool(ptr: CFBooleanRef) -> Option<bool> {
    (!ptr.is_null() && CFGetTypeID(ptr) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(ptr))
}

pub fn cf_number_from_u32(val: u32) -> OwnedCF {
    let v = val as i32;
    let ptr = unsafe { CFNumberCreate(ptr::null(), K_CF_NUMBER_SINT32_TYPE, &v as *const i32 as *const c_void) };
    unsafe { OwnedCF::from_owned(ptr).expect("CFNumberCreate failed") }
}

pub fn cf_array_of_ptrs(values: &[*const c_void]) -> OwnedCF {
    let ptr = unsafe {
        CFArrayCreate(ptr::null(), values.as_ptr(), values.len() as isize, &kCFTypeArrayCallBacks)
    };
    unsafe { OwnedCF::from_owned(ptr).expect("CFArrayCreate failed") }
}

pub fn cf_data_from_bytes(bytes: &[u8]) -> OwnedCF {
    let ptr = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), bytes.len() as isize) };
    unsafe { OwnedCF::from_owned(ptr).expect("CFDataCreate failed") }
}

/// # Safety
/// `dict` must be null or a valid `CFDictionaryRef`, and `key` a valid `CFStringRef`.
#[inline]
pub unsafe fn dict_get_cf(dict: CFDictionaryRef, key: CFStringRef) -> *const c_void {
    if dict.is_null() { ptr::null() } else { CFDictionaryGetValue(dict, key) }
}

unsafe fn load_sym<T: Copy>(primary: *mut c_void, fallback: *mut c_void, name: &CStr) -> Option<T> {
    let sym = if !primary.is_null() { libc::dlsym(primary, name.as_ptr()) } else { ptr::null_mut() };
    let sym = if sym.is_null() && !fallback.is_null() { libc::dlsym(fallback, name.as_ptr()) } else { sym };
    (!sym.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, T>(&sym))
}

macro_rules! define_private_apis {
    (@handle skylight, $sl:ident, $as:ident) => { $sl };
    (@handle app_services, $sl:ident, $as:ident) => { $as };
    ($( $field:ident : $handle:ident => $sym:literal : $ty:ty ),* $(,)?) => {
        /// Dynamically loaded private macOS APIs (SkyLight & HIServices).
        pub struct PrivateApis { $( pub $field: Option<$ty>, )* }
        unsafe impl Send for PrivateApis {}
        unsafe impl Sync for PrivateApis {}

        impl PrivateApis {
            pub fn get() -> &'static PrivateApis {
                static INSTANCE: OnceLock<PrivateApis> = OnceLock::new();
                INSTANCE.get_or_init(|| unsafe {
                    let sl = libc::dlopen(
                        c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight".as_ptr(),
                        libc::RTLD_LAZY | libc::RTLD_LOCAL,
                    );
                    let app_srv = libc::dlopen(
                        c"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices".as_ptr(),
                        libc::RTLD_LAZY | libc::RTLD_LOCAL,
                    );
                    PrivateApis {
                        $(
                            $field: {
                                let name = std::ffi::CString::new($sym).expect("valid C symbol");
                                load_sym(define_private_apis!(@handle $handle, sl, app_srv), libc::RTLD_DEFAULT, &name)
                            },
                        )*
                    }
                })
            }

            pub fn symbol_report(&self) -> BTreeMap<String, bool> {
                BTreeMap::from([ $( ($sym.to_string(), self.$field.is_some()), )* ])
            }
        }
    };
}

define_private_apis! {
    cgs_main_connection_id: skylight => "CGSMainConnectionID" : unsafe extern "C" fn() -> CGSConnectionID,
    cgs_copy_spaces_for_windows: skylight => "CGSCopySpacesForWindows" : unsafe extern "C" fn(CGSConnectionID, c_int, CFArrayRef) -> CFArrayRef,
    cgs_copy_managed_display_spaces: skylight => "CGSCopyManagedDisplaySpaces" : unsafe extern "C" fn(CGSConnectionID) -> CFArrayRef,
    cgs_hw_capture_window_list: skylight => "CGSHWCaptureWindowList" : unsafe extern "C" fn(CGSConnectionID, *const CGWindowID, c_int, CGSWindowCaptureOptions) -> CFArrayRef,
    slps_set_front_process_with_options: skylight => "_SLPSSetFrontProcessWithOptions" : unsafe extern "C" fn(*mut ProcessSerialNumber, CGWindowID, u32) -> OSStatus,
    slps_post_event_record_to: skylight => "SLPSPostEventRecordTo" : unsafe extern "C" fn(*mut ProcessSerialNumber, *const u8) -> OSStatus,
    get_process_for_pid: app_services => "GetProcessForPID" : unsafe extern "C" fn(i32, *mut ProcessSerialNumber) -> OSStatus,
    ax_ui_element_get_window: app_services => "_AXUIElementGetWindow" : unsafe extern "C" fn(AXUIElementRef, *mut CGWindowID) -> AXError,
    ax_ui_element_create_with_remote_token: app_services => "_AXUIElementCreateWithRemoteToken" : unsafe extern "C" fn(CFDataRef) -> AXUIElementRef,
    sls_window_query_windows: skylight => "SLSWindowQueryWindows" : unsafe extern "C" fn(CGSConnectionID, CFArrayRef, c_int) -> CFTypeRef,
    sls_window_query_result_copy_windows: skylight => "SLSWindowQueryResultCopyWindows" : unsafe extern "C" fn(CFTypeRef) -> CFTypeRef,
    sls_window_iterator_advance: skylight => "SLSWindowIteratorAdvance" : unsafe extern "C" fn(CFTypeRef) -> bool,
    sls_window_iterator_get_window_id: skylight => "SLSWindowIteratorGetWindowID" : unsafe extern "C" fn(CFTypeRef) -> CGWindowID,
    sls_window_iterator_get_parent_id: skylight => "SLSWindowIteratorGetParentID" : unsafe extern "C" fn(CFTypeRef) -> CGWindowID,
    sls_window_iterator_get_attributes: skylight => "SLSWindowIteratorGetAttributes" : unsafe extern "C" fn(CFTypeRef) -> u64,
    sls_window_iterator_get_tags: skylight => "SLSWindowIteratorGetTags" : unsafe extern "C" fn(CFTypeRef) -> u64,
    sls_window_iterator_copy_title: skylight => "SLSWindowIteratorCopyTitle" : unsafe extern "C" fn(CFTypeRef) -> CFStringRef,
}

/// Builds the pair of 248-byte (`0xf8`) event records sent via `SLPSPostEventRecordTo`
/// to make a specific `CGWindowID` the key window without raising all windows of its app.
pub fn build_make_key_window_packets(window_id: u32) -> ([u8; 0xf8], [u8; 0xf8]) {
    let mut b1 = [0u8; 0xf8];
    b1[0x04] = 0xf8;
    b1[0x08] = 0x01;
    b1[0x20..0x30].fill(0xff);
    b1[0x3a] = 0x10;
    b1[0x3c..0x40].copy_from_slice(&window_id.to_le_bytes());
    let mut b2 = b1;
    b2[0x08] = 0x02;
    (b1, b2)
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
        assert_eq!((p1.len(), p2.len(), p1[0x04], p2[0x04]), (0xf8, 0xf8, 0xf8, 0xf8));
        assert_eq!((p1[0x08], p2[0x08], p1[0x3a], p2[0x3a]), (0x01, 0x02, 0x10, 0x10));
        assert!(p1[0x20..0x30].iter().all(|&b| b == 0xff));
        assert!(p2[0x20..0x30].iter().all(|&b| b == 0xff));
        assert_eq!(&p1[0x3c..0x40], &wid.to_le_bytes());
        assert_eq!(&p2[0x3c..0x40], &wid.to_le_bytes());
        assert_eq!((p1[0x00], p1[0xf7]), (0x00, 0x00));
    }

    #[test]
    fn remote_ax_token_matches_expected_layout() {
        let tok = build_remote_ax_token(4321, 77);
        assert_eq!(tok.len(), 20);
        assert_eq!(&tok[0..4], &4321i32.to_ne_bytes());
        assert_eq!(&tok[4..8], &0i32.to_ne_bytes());
        assert_eq!(&tok[8..12], &0x636f_636fi32.to_ne_bytes());
        assert_eq!(&tok[12..20], &77u64.to_ne_bytes());
    }

    #[test]
    fn private_apis_macro_reports_all_17_symbols() {
        let report = PrivateApis::get().symbol_report();
        assert_eq!(report.len(), 17);
        assert!(report.contains_key("CGSMainConnectionID"));
        assert!(report.contains_key("SLSWindowIteratorCopyTitle"));
        assert!(report.contains_key("_AXUIElementCreateWithRemoteToken"));
    }
}
