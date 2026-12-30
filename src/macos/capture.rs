use crate::config::CaptureBackend;
use crate::macos::ffi::{
    CFArrayGetCount, CFArrayGetValueAtIndex, CGBitmapContextCreate, CGColorSpaceCreateDeviceRGB,
    CGColorSpaceRelease, CGContextDrawImage, CGContextRelease, CGPointC, CGRectC, CGSizeC,
    OwnedCF, OwnedCGImage, PrivateApis, K_CGS_CAPTURE_BEST_RESOLUTION,
    K_CGS_CAPTURE_IGNORE_GLOBAL_CLIP_SHAPE, K_CGS_CAPTURE_NOMINAL_RESOLUTION,
};
use crate::macos::permissions::has_screen_recording_permission;
use crate::state::WindowId;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_graphics::CGImage;
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub cg_image: OwnedCGImage,
    pub width: usize,
    pub height: usize,
    pub captured_at: Instant,
    pub backend: &'static str,
}

#[derive(Clone)]
pub struct ThumbnailCache {
    inner: Arc<Mutex<CacheState>>,
    concurrency: Arc<AtomicUsize>,
}

#[derive(Default)]
struct CacheState {
    items: HashMap<WindowId, Thumbnail>,
    in_flight: HashSet<WindowId>,
}

struct SendSCWindow(Retained<SCWindow>);
// Safety: Objective-C SCWindow is retained and only read on the caller thread to construct SCContentFilter.
unsafe impl Send for SendSCWindow {}

impl ThumbnailCache {
    pub fn new(concurrency: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CacheState::default())),
            concurrency: Arc::new(AtomicUsize::new(concurrency.max(1))),
        }
    }

    pub fn set_concurrency(&self, concurrency: usize) {
        self.concurrency
            .store(concurrency.max(1), Ordering::Release);
    }

    pub fn get(&self, wid: WindowId) -> Option<Thumbnail> {
        self.inner.lock().ok()?.items.get(&wid).cloned()
    }

    pub fn snapshot(&self) -> HashMap<WindowId, Thumbnail> {
        self.inner
            .lock()
            .map(|g| g.items.clone())
            .unwrap_or_default()
    }

    pub fn insert(&self, wid: WindowId, thumb: Thumbnail) {
        if let Ok(mut g) = self.inner.lock() {
            g.items.insert(wid, thumb);
        }
    }

    pub fn prune(&self, removed: &[WindowId]) {
        if removed.is_empty() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            for id in removed {
                g.items.remove(id);
                g.in_flight.remove(id);
            }
        }
    }

    /// Captures a batch of windows asynchronously, deduplicating in-flight requests.
    /// Fetches `SCShareableContent` at most once per batch when falling back to ScreenCaptureKit.
    pub fn refresh_async(
        &self,
        wids: Vec<WindowId>,
        backend: CaptureBackend,
        target_w: usize,
        target_h: usize,
        on_updated: Arc<dyn Fn() + Send + Sync>,
    ) {
        if backend == CaptureBackend::IconOnly || wids.is_empty() || !has_screen_recording_permission() {
            return;
        }

        let to_capture: Vec<WindowId> = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            let now = Instant::now();
            wids.into_iter()
                .filter(|wid| {
                    if g.in_flight.contains(wid) {
                        return false;
                    }
                    // Avoid re-capturing fresh thumbnails within 2 seconds.
                    if let Some(existing) = g.items.get(wid) {
                        if now.duration_since(existing.captured_at) < Duration::from_secs(2) {
                            return false;
                        }
                    }
                    g.in_flight.insert(*wid);
                    true
                })
                .collect()
        };

        if to_capture.is_empty() {
            return;
        }

        let cache = self.clone();
        let concurrency = self.concurrency.load(Ordering::Acquire);
        let _ = std::thread::Builder::new()
            .name("alttab-rs-capture".to_string())
            .spawn(move || {
                let results = capture_batch(&to_capture, backend, target_w, target_h, concurrency);
                let mut any_updated = false;
                if let Ok(mut g) = cache.inner.lock() {
                    for wid in &to_capture {
                        g.in_flight.remove(wid);
                    }
                    for (wid, outcome) in results {
                        match outcome {
                            Ok(thumb) => {
                                log::info!(
                                    "Captured wid={wid} via {} ({}x{})",
                                    thumb.backend,
                                    thumb.width,
                                    thumb.height
                                );
                                g.items.insert(wid, thumb);
                                any_updated = true;
                            }
                            Err(err) => {
                                log::warn!("Capture failed for wid={wid}: {err}");
                            }
                        }
                    }
                }
                if any_updated {
                    on_updated();
                }
            });
    }
}

/// Captures multiple windows, fetching `SCShareableContent` at most once per batch.
pub fn capture_batch(
    wids: &[WindowId],
    backend: CaptureBackend,
    target_w: usize,
    target_h: usize,
    concurrency: usize,
) -> HashMap<WindowId, Result<Thumbnail, String>> {
    let mut results: HashMap<WindowId, Result<Thumbnail, String>> = HashMap::new();
    if backend == CaptureBackend::IconOnly || wids.is_empty() {
        return results;
    }

    let mut need_sck: Vec<WindowId> = Vec::new();
    let mut sl_errors: HashMap<WindowId, String> = HashMap::new();

    match backend {
        CaptureBackend::IconOnly => return results,
        CaptureBackend::SkyLight => {
            for &wid in wids {
                results.insert(wid, capture_skylight(wid));
            }
            return results;
        }
        CaptureBackend::ScreenCaptureKit => {
            need_sck.extend_from_slice(wids);
        }
        CaptureBackend::Auto => {
            for &wid in wids {
                match capture_skylight(wid) {
                    Ok(thumb) => {
                        results.insert(wid, Ok(thumb));
                    }
                    Err(err) => {
                        sl_errors.insert(wid, err);
                        need_sck.push(wid);
                    }
                }
            }
        }
    }

    if need_sck.is_empty() {
        return results;
    }

    let sck_results = capture_screencapturekit_batch(&need_sck, target_w, target_h, concurrency);
    for wid in need_sck {
        let outcome = match sck_results.get(&wid) {
            Some(Ok(thumb)) => Ok(thumb.clone()),
            Some(Err(sck_err)) => {
                if let Some(sl_err) = sl_errors.get(&wid) {
                    Err(format!("SkyLight: {sl_err} | ScreenCaptureKit: {sck_err}"))
                } else {
                    Err(format!("ScreenCaptureKit: {sck_err}"))
                }
            }
            None => {
                let sck_err = "no result returned";
                if let Some(sl_err) = sl_errors.get(&wid) {
                    Err(format!("SkyLight: {sl_err} | ScreenCaptureKit: {sck_err}"))
                } else {
                    Err(format!("ScreenCaptureKit: {sck_err}"))
                }
            }
        };
        results.insert(wid, outcome);
    }

    results
}

pub fn capture_window(
    wid: WindowId,
    backend: CaptureBackend,
    target_w: usize,
    target_h: usize,
) -> Result<Thumbnail, String> {
    capture_batch(&[wid], backend, target_w, target_h, 1)
        .remove(&wid)
        .unwrap_or_else(|| Err("capture returned no result".to_string()))
}

pub fn capture_skylight(wid: WindowId) -> Result<Thumbnail, String> {
    let apis = PrivateApis::get();
    let (Some(conn_fn), Some(capture_fn)) =
        (apis.cgs_main_connection_id, apis.cgs_hw_capture_window_list)
    else {
        return Err("CGSHWCaptureWindowList or CGSMainConnectionID unavailable".to_string());
    };

    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return Err("CGSMainConnectionID returned 0".to_string());
        }
        let option_sets: [(u32, &str); 4] = [
            (
                K_CGS_CAPTURE_IGNORE_GLOBAL_CLIP_SHAPE | K_CGS_CAPTURE_NOMINAL_RESOLUTION,
                "ignore_clip|nominal",
            ),
            (K_CGS_CAPTURE_NOMINAL_RESOLUTION, "nominal"),
            (K_CGS_CAPTURE_BEST_RESOLUTION, "best"),
            (0, "default"),
        ];
        let mut attempts = Vec::with_capacity(option_sets.len());
        for (opts, label) in option_sets {
            let raw_arr = capture_fn(cid, &wid, 1, opts);
            let Some(arr) = OwnedCF::from_owned(raw_arr) else {
                attempts.push(format!("{label}=null"));
                continue;
            };
            let count = CFArrayGetCount(arr.as_ptr());
            if count <= 0 {
                attempts.push(format!("{label}=empty"));
                continue;
            }
            let img_ptr = CFArrayGetValueAtIndex(arr.as_ptr(), 0);
            let Some(img_cf) = OwnedCF::retain(img_ptr) else {
                attempts.push(format!("{label}=null_item"));
                continue;
            };
            let cg_image = OwnedCGImage(img_cf);
            let width = cg_image.width();
            let height = cg_image.height();
            if width > 0 && height > 0 {
                return Ok(Thumbnail {
                    cg_image,
                    width,
                    height,
                    captured_at: Instant::now(),
                    backend: "skylight",
                });
            }
            attempts.push(format!("{label}=0x0"));
        }
        Err(format!(
            "CGSHWCaptureWindowList returned no image ({})",
            attempts.join(", ")
        ))
    }
}

fn format_nserror(err_ptr: *mut NSError) -> String {
    if err_ptr.is_null() {
        return "unknown error".to_string();
    }
    let err = unsafe { &*err_ptr };
    format!(
        "{} (domain={}, code={})",
        err.localizedDescription(),
        err.domain(),
        err.code()
    )
}

fn compute_retina_dims(frame_w: f64, frame_h: f64, target_w: usize, target_h: usize) -> (usize, usize) {
    let max_w = (target_w * 2).max(160) as f64;
    let max_h = (target_h * 2).max(100) as f64;
    if frame_w <= 1.0 || frame_h <= 1.0 {
        return (max_w as usize, max_h as usize);
    }
    let scale = (max_w / frame_w).min(max_h / frame_h);
    let out_w = (frame_w * scale).round().max(1.0) as usize;
    let out_h = (frame_h * scale).round().max(1.0) as usize;
    (out_w, out_h)
}

fn fetch_sc_windows(target_wids: &HashSet<WindowId>) -> Result<HashMap<WindowId, SendSCWindow>, String> {
    let (content_tx, content_rx) =
        mpsc::channel::<Result<HashMap<WindowId, SendSCWindow>, String>>();
    let wanted = target_wids.clone();

    let content_block = RcBlock::new(
        move |content_ptr: *mut SCShareableContent, err_ptr: *mut NSError| {
            if !err_ptr.is_null() {
                let _ = content_tx.send(Err(format!(
                    "SCShareableContent failed: {}",
                    format_nserror(err_ptr)
                )));
                return;
            }
            if content_ptr.is_null() {
                let _ = content_tx.send(Err("SCShareableContent returned null".to_string()));
                return;
            }
            let content = unsafe { &*content_ptr };
            let windows = unsafe { content.windows() };
            let mut found = HashMap::new();
            for win in windows.iter() {
                let wid = unsafe { win.windowID() };
                if wanted.contains(&wid) {
                    if let Some(retained) = unsafe { Retained::retain(&*win as *const _ as *mut SCWindow) } {
                        found.insert(wid, SendSCWindow(retained));
                    }
                }
            }
            let _ = content_tx.send(Ok(found));
        },
    );

    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true,
            false,
            &content_block,
        );
    }

    match content_rx.recv_timeout(Duration::from_millis(3000)) {
        Ok(res) => res,
        Err(_) => Err("SCShareableContent timed out after 3000ms".to_string()),
    }
}

pub fn capture_screencapturekit(
    wid: WindowId,
    target_w: usize,
    target_h: usize,
) -> Result<Thumbnail, String> {
    capture_screencapturekit_batch(&[wid], target_w, target_h, 1)
        .remove(&wid)
        .unwrap_or_else(|| Err("no result returned".to_string()))
}

fn capture_single_sc_window(
    sc_win: &SCWindow,
    target_w: usize,
    target_h: usize,
) -> Result<Thumbnail, String> {
    let (img_tx, img_rx) = mpsc::channel::<Result<OwnedCGImage, String>>();
    let img_block = RcBlock::new(move |img_ptr: *mut CGImage, err_ptr: *mut NSError| {
        if !err_ptr.is_null() {
            let _ = img_tx.send(Err(format!(
                "SCScreenshotManager failed: {}",
                format_nserror(err_ptr)
            )));
            return;
        }
        if img_ptr.is_null() {
            let _ = img_tx.send(Err("SCScreenshotManager returned null image".to_string()));
            return;
        }
        match unsafe { OwnedCF::retain(img_ptr as *const c_void) }.map(OwnedCGImage) {
            Some(owned) => {
                let _ = img_tx.send(Ok(owned));
            }
            None => {
                let _ = img_tx.send(Err("Failed to retain CGImage".to_string()));
            }
        }
    });

    unsafe {
        let frame = sc_win.frame();
        let (out_w, out_h) = compute_retina_dims(frame.size.width, frame.size.height, target_w, target_h);
        let filter =
            SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), sc_win);
        let cfg = SCStreamConfiguration::new();
        cfg.setWidth(out_w);
        cfg.setHeight(out_h);
        cfg.setShowsCursor(false);

        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &cfg,
            Some(&img_block),
        );
    }

    let cg_image = match img_rx.recv_timeout(Duration::from_millis(2500)) {
        Ok(Ok(img)) => img,
        Ok(Err(err)) => return Err(err),
        Err(_) => return Err("SCScreenshotManager timed out after 2500ms".to_string()),
    };

    let width = cg_image.width();
    let height = cg_image.height();
    if width == 0 || height == 0 {
        return Err("SCScreenshotManager returned 0x0 image".to_string());
    }

    Ok(Thumbnail {
        cg_image,
        width,
        height,
        captured_at: Instant::now(),
        backend: "screencapturekit",
    })
}

fn capture_screencapturekit_batch(
    wids: &[WindowId],
    target_w: usize,
    target_h: usize,
    concurrency: usize,
) -> HashMap<WindowId, Result<Thumbnail, String>> {
    let mut out = HashMap::new();
    if !has_screen_recording_permission() {
        for &wid in wids {
            out.insert(
                wid,
                Err("Screen Recording permission not granted".to_string()),
            );
        }
        return out;
    }
    let wanted: HashSet<WindowId> = wids.iter().copied().collect();

    let sc_windows = match fetch_sc_windows(&wanted) {
        Ok(map) => map,
        Err(err) => {
            for &wid in wids {
                out.insert(wid, Err(err.clone()));
            }
            return out;
        }
    };

    let mut work: Vec<(WindowId, SendSCWindow)> = Vec::new();
    for &wid in wids {
        if let Some(sc_win) = sc_windows.get(&wid) {
            work.push((wid, SendSCWindow(sc_win.0.clone())));
        } else {
            out.insert(
                wid,
                Err("window not found in SCShareableContent.windows()".to_string()),
            );
        }
    }

    if work.is_empty() {
        return out;
    }

    let worker_count = concurrency.max(1).min(work.len());
    let queue = Arc::new(Mutex::new(work));
    let results = Arc::new(Mutex::new(out));

    let mut handles = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let q = Arc::clone(&queue);
        let r = Arc::clone(&results);
        handles.push(std::thread::spawn(move || loop {
            let next = q.lock().ok().and_then(|mut g| g.pop());
            let Some((wid, sc_win)) = next else {
                break;
            };
            let res = capture_single_sc_window(&sc_win.0, target_w, target_h);
            if let Ok(mut guard) = r.lock() {
                guard.insert(wid, res);
            }
        }));
    }

    for h in handles {
        let _ = h.join();
    }

    Arc::try_unwrap(results)
        .map(|m| m.into_inner().unwrap_or_default())
        .unwrap_or_default()
}

/// Renders a `CGImage` into an RGBA buffer and saves it as a PNG file.
pub fn save_cg_image_as_png(cg_image: &OwnedCGImage, path: &Path) -> Result<(usize, usize), String> {
    let width = cg_image.width();
    let height = cg_image.height();
    if width == 0 || height == 0 {
        return Err("CGImage has zero dimensions".to_string());
    }

    let bytes_per_row = width * 4;
    let mut rgba = vec![0u8; bytes_per_row * height];

    // kCGImageAlphaPremultipliedLast (1) | kCGBitmapByteOrder32Big (4 << 12)
    let bitmap_info: u32 = 1 | (4 << 12);

    unsafe {
        let color_space = CGColorSpaceCreateDeviceRGB();
        if color_space.is_null() {
            return Err("CGColorSpaceCreateDeviceRGB returned null".to_string());
        }
        let ctx = CGBitmapContextCreate(
            rgba.as_mut_ptr() as *mut c_void,
            width,
            height,
            8,
            bytes_per_row,
            color_space,
            bitmap_info,
        );
        CGColorSpaceRelease(color_space);
        if ctx.is_null() {
            return Err("CGBitmapContextCreate returned null".to_string());
        }
        let rect = CGRectC {
            origin: CGPointC { x: 0.0, y: 0.0 },
            size: CGSizeC {
                width: width as f64,
                height: height as f64,
            },
        };
        CGContextDrawImage(ctx, rect, cg_image.as_ptr());
        CGContextRelease(ctx);
    }

    let img_buf = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| "Failed to construct RgbaImage buffer".to_string())?;
    img_buf
        .save(path)
        .map_err(|e| format!("Failed to save PNG to {}: {e}", path.display()))?;

    Ok((width, height))
}
