use crate::config::CaptureBackend;
use crate::macos::ffi::{
    cf_const, CFArrayGetCount, CFArrayGetValueAtIndex, CFURLCreateFromFileSystemRepresentation,
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpaceCreateDeviceRGB,
    CGColorSpaceRelease, CGContextDrawImage, CGContextRelease, CGContextSetInterpolationQuality,
    CGImageDestinationAddImage, CGImageDestinationCreateWithURL, CGImageDestinationFinalize,
    OwnedCF, OwnedCGImage, PrivateApis, K_CGS_CAPTURE_BEST_RESOLUTION,
    K_CGS_CAPTURE_IGNORE_GLOBAL_CLIP_SHAPE, K_CGS_CAPTURE_NOMINAL_RESOLUTION,
    K_CG_BITMAP_RGBA8_PREMULTIPLIED, K_CG_INTERPOLATION_MEDIUM,
};
use crate::macos::permissions::has_screen_recording_permission;
use crate::state::WindowId;
use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::AnyThread;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub cg_image: OwnedCGImage,
    pub width: usize,
    pub height: usize,
    pub captured_at: Instant,
    pub backend: &'static str,
}

struct CaptureJob {
    wids: Vec<WindowId>,
    backend: CaptureBackend,
    target_w: usize,
    target_h: usize,
    on_updated: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct CacheState {
    items: HashMap<WindowId, Thumbnail>,
    in_flight: HashSet<WindowId>,
}

#[derive(Default)]
struct WorkerQueue {
    jobs: VecDeque<CaptureJob>,
    started: bool,
}

#[derive(Clone)]
pub struct ThumbnailCache {
    inner: Arc<Mutex<CacheState>>,
    generation: Arc<AtomicU64>,
    concurrency: Arc<AtomicUsize>,
    worker: Arc<(Mutex<WorkerQueue>, Condvar)>,
}

struct SendSCWindow(Retained<SCWindow>);
// Safety: Objective-C SCWindow is retained and read-only when building SCContentFilter.
unsafe impl Send for SendSCWindow {}

impl ThumbnailCache {
    pub fn new(concurrency: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CacheState::default())),
            generation: Arc::new(AtomicU64::new(0)),
            concurrency: Arc::new(AtomicUsize::new(concurrency.max(1))),
            worker: Arc::new((Mutex::new(WorkerQueue::default()), Condvar::new())),
        }
    }

    pub fn set_concurrency(&self, concurrency: usize) {
        self.concurrency.store(concurrency.max(1), Ordering::Release);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Borrows the cached thumbnail map under lock without cloning every `CGImage` entry.
    pub fn with_items<R>(&self, f: impl FnOnce(&HashMap<WindowId, Thumbnail>) -> R) -> R {
        match self.inner.lock() {
            Ok(guard) => f(&guard.items),
            Err(_) => f(&HashMap::new()),
        }
    }

    pub fn prune(&self, removed: &[WindowId]) {
        if removed.is_empty() {
            return;
        }
        if let Ok(mut g) = self.inner.lock() {
            let mut changed = false;
            for id in removed {
                changed |= g.items.remove(id).is_some();
                g.in_flight.remove(id);
            }
            if changed {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    /// Enqueues a batch of windows for asynchronous capture on a single lazy persistent worker
    /// thread (zero thread-spawn churn, zero idle wakeups).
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
            let Ok(mut g) = self.inner.lock() else { return };
            let now = Instant::now();
            wids.into_iter()
                .filter(|wid| {
                    if g.in_flight.contains(wid)
                        || g.items
                            .get(wid)
                            .is_some_and(|e| now.duration_since(e.captured_at) < Duration::from_secs(2))
                    {
                        return false;
                    }
                    g.in_flight.insert(*wid)
                })
                .collect()
        };

        if to_capture.is_empty() {
            return;
        }

        let (lock, cvar) = &*self.worker;
        let Ok(mut q) = lock.lock() else { return };
        q.jobs.push_back(CaptureJob {
            wids: to_capture,
            backend,
            target_w,
            target_h,
            on_updated,
        });
        if !q.started {
            q.started = true;
            let cache = self.clone();
            let _ = std::thread::Builder::new()
                .name("alttab-rs-capture".to_string())
                .spawn(move || cache.worker_loop());
        }
        cvar.notify_one();
    }

    fn worker_loop(self) {
        let (lock, cvar) = &*self.worker;
        loop {
            let job = {
                let Ok(mut q) = lock.lock() else { return };
                while q.jobs.is_empty() {
                    q = match cvar.wait(q) {
                        Ok(guard) => guard,
                        Err(_) => return,
                    };
                }
                q.jobs.pop_front().expect("non-empty queue")
            };

            autoreleasepool(|_| {
                let concurrency = self.concurrency.load(Ordering::Acquire);
                let results =
                    capture_batch(&job.wids, job.backend, job.target_w, job.target_h, concurrency);

                let mut any_updated = false;
                if let Ok(mut g) = self.inner.lock() {
                    for wid in &job.wids {
                        g.in_flight.remove(wid);
                    }
                    for (wid, outcome) in results {
                        match outcome {
                            Ok(thumb) => {
                                log::debug!(
                                    "Captured wid={wid} via {} ({}x{})",
                                    thumb.backend,
                                    thumb.width,
                                    thumb.height
                                );
                                g.items.insert(wid, thumb);
                                any_updated = true;
                            }
                            Err(err) => log::warn!("Capture failed for wid={wid}: {err}"),
                        }
                    }
                    if any_updated {
                        self.generation.fetch_add(1, Ordering::AcqRel);
                    }
                }
                if any_updated {
                    (job.on_updated)();
                }
            });
        }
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
    let mut results = HashMap::new();
    if backend == CaptureBackend::IconOnly || wids.is_empty() {
        return results;
    }

    let mut need_sck = Vec::new();
    let mut sl_errors = HashMap::new();

    match backend {
        CaptureBackend::IconOnly => return results,
        CaptureBackend::SkyLight => {
            for &wid in wids {
                results.insert(wid, capture_skylight(wid, target_w, target_h));
            }
            return results;
        }
        CaptureBackend::ScreenCaptureKit => need_sck.extend_from_slice(wids),
        CaptureBackend::Auto => {
            for &wid in wids {
                match capture_skylight(wid, target_w, target_h) {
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

    let mut sck_results = capture_screencapturekit_batch(&need_sck, target_w, target_h, concurrency);
    for wid in need_sck {
        let outcome = match sck_results.remove(&wid) {
            Some(Ok(thumb)) => Ok(thumb),
            other => {
                let sck_err = match other {
                    Some(Err(e)) => e,
                    _ => "no result returned".to_string(),
                };
                match sl_errors.remove(&wid) {
                    Some(sl_err) => Err(format!("SkyLight: {sl_err} | ScreenCaptureKit: {sck_err}")),
                    None => Err(format!("ScreenCaptureKit: {sck_err}")),
                }
            }
        };
        results.insert(wid, outcome);
    }
    results
}

fn compute_retina_dims(frame_w: f64, frame_h: f64, target_w: usize, target_h: usize) -> (usize, usize) {
    let max_w = (target_w * 2).max(160) as f64;
    let max_h = (target_h * 2).max(100) as f64;
    if frame_w <= 1.0 || frame_h <= 1.0 {
        return (max_w as usize, max_h as usize);
    }
    let scale = (max_w / frame_w).min(max_h / frame_h);
    (
        (frame_w * scale).round().max(1.0) as usize,
        (frame_h * scale).round().max(1.0) as usize,
    )
}

/// Downscales an oversized `CGImage` to Retina thumbnail dimensions (`<= 2x target_w x 2x target_h`)
/// so the full-resolution WindowServer `IOSurface` backing can be released immediately.
fn downscale_cg_image(src: OwnedCGImage, target_w: usize, target_h: usize) -> OwnedCGImage {
    let (src_w, src_h) = (src.width(), src.height());
    let (out_w, out_h) = compute_retina_dims(src_w as f64, src_h as f64, target_w, target_h);
    if src_w <= out_w && src_h <= out_h {
        return src;
    }

    unsafe {
        let color_space = CGColorSpaceCreateDeviceRGB();
        if color_space.is_null() {
            return src;
        }
        let ctx = CGBitmapContextCreate(
            ptr::null_mut(),
            out_w,
            out_h,
            8,
            0,
            color_space,
            K_CG_BITMAP_RGBA8_PREMULTIPLIED,
        );
        CGColorSpaceRelease(color_space);
        if ctx.is_null() {
            return src;
        }
        CGContextSetInterpolationQuality(ctx, K_CG_INTERPOLATION_MEDIUM);
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(out_w as f64, out_h as f64));
        CGContextDrawImage(ctx, rect, src.as_ptr());
        let scaled_ptr = CGBitmapContextCreateImage(ctx);
        CGContextRelease(ctx);
        OwnedCF::from_owned(scaled_ptr).map(OwnedCGImage).unwrap_or(src)
    }
}

pub fn capture_skylight(wid: WindowId, target_w: usize, target_h: usize) -> Result<Thumbnail, String> {
    let apis = PrivateApis::get();
    let (Some(conn_fn), Some(capture_fn)) = (apis.cgs_main_connection_id, apis.cgs_hw_capture_window_list) else {
        return Err("CGSHWCaptureWindowList or CGSMainConnectionID unavailable".to_string());
    };

    unsafe {
        let cid = conn_fn();
        if cid == 0 {
            return Err("CGSMainConnectionID returned 0".to_string());
        }
        const OPTION_SETS: [(u32, &str); 4] = [
            (K_CGS_CAPTURE_IGNORE_GLOBAL_CLIP_SHAPE | K_CGS_CAPTURE_NOMINAL_RESOLUTION, "ignore_clip|nominal"),
            (K_CGS_CAPTURE_NOMINAL_RESOLUTION, "nominal"),
            (K_CGS_CAPTURE_BEST_RESOLUTION, "best"),
            (0, "default"),
        ];
        let mut attempts = Vec::with_capacity(OPTION_SETS.len());
        for (opts, label) in OPTION_SETS {
            let Some(arr) = OwnedCF::from_owned(capture_fn(cid, &wid, 1, opts)) else {
                attempts.push(format!("{label}=null"));
                continue;
            };
            if CFArrayGetCount(arr.as_ptr()) <= 0 {
                attempts.push(format!("{label}=empty"));
                continue;
            }
            let Some(img_cf) = OwnedCF::retain(CFArrayGetValueAtIndex(arr.as_ptr(), 0)) else {
                attempts.push(format!("{label}=null_item"));
                continue;
            };
            let raw_img = OwnedCGImage(img_cf);
            if raw_img.width() > 0 && raw_img.height() > 0 {
                let cg_image = downscale_cg_image(raw_img, target_w, target_h);
                let (width, height) = (cg_image.width(), cg_image.height());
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
        Err(format!("CGSHWCaptureWindowList returned no image ({})", attempts.join(", ")))
    }
}

fn format_nserror(err_ptr: *mut NSError) -> String {
    if err_ptr.is_null() {
        return "unknown error".to_string();
    }
    let err = unsafe { &*err_ptr };
    format!("{} (domain={}, code={})", err.localizedDescription(), err.domain(), err.code())
}

fn fetch_sc_windows(target_wids: &HashSet<WindowId>) -> Result<HashMap<WindowId, SendSCWindow>, String> {
    let (tx, rx) = mpsc::channel();
    let wanted = target_wids.clone();

    let block = RcBlock::new(move |content_ptr: *mut SCShareableContent, err_ptr: *mut NSError| {
        if !err_ptr.is_null() {
            let _ = tx.send(Err(format!("SCShareableContent failed: {}", format_nserror(err_ptr))));
            return;
        }
        if content_ptr.is_null() {
            let _ = tx.send(Err("SCShareableContent returned null".to_string()));
            return;
        }
        let mut found = HashMap::new();
        for win in unsafe { (&*content_ptr).windows() }.iter() {
            let wid = unsafe { win.windowID() };
            if wanted.contains(&wid) {
                if let Some(retained) = unsafe { Retained::retain(&*win as *const _ as *mut SCWindow) } {
                    found.insert(wid, SendSCWindow(retained));
                }
            }
        }
        let _ = tx.send(Ok(found));
    });

    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true,
            false,
            &block,
        );
    }

    rx.recv_timeout(Duration::from_millis(3000))
        .unwrap_or_else(|_| Err("SCShareableContent timed out after 3000ms".to_string()))
}

fn capture_single_sc_window(sc_win: &SCWindow, target_w: usize, target_h: usize) -> Result<Thumbnail, String> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |img_ptr: *mut CGImage, err_ptr: *mut NSError| {
        let outcome = if !err_ptr.is_null() {
            Err(format!("SCScreenshotManager failed: {}", format_nserror(err_ptr)))
        } else if img_ptr.is_null() {
            Err("SCScreenshotManager returned null image".to_string())
        } else {
            unsafe { OwnedCF::retain(img_ptr as *const c_void) }
                .map(OwnedCGImage)
                .ok_or_else(|| "Failed to retain CGImage".to_string())
        };
        let _ = tx.send(outcome);
    });

    unsafe {
        let frame = sc_win.frame();
        let (out_w, out_h) = compute_retina_dims(frame.size.width, frame.size.height, target_w, target_h);
        let filter = SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), sc_win);
        let cfg = SCStreamConfiguration::new();
        cfg.setWidth(out_w);
        cfg.setHeight(out_h);
        cfg.setShowsCursor(false);
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &cfg, Some(&block));
    }

    let cg_image = rx
        .recv_timeout(Duration::from_millis(2500))
        .unwrap_or_else(|_| Err("SCScreenshotManager timed out after 2500ms".to_string()))?;

    let (width, height) = (cg_image.width(), cg_image.height());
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
    if !has_screen_recording_permission() {
        return wids
            .iter()
            .map(|&wid| (wid, Err("Screen Recording permission not granted".to_string())))
            .collect();
    }

    let wanted: HashSet<WindowId> = wids.iter().copied().collect();
    let mut sc_windows = match fetch_sc_windows(&wanted) {
        Ok(map) => map,
        Err(err) => return wids.iter().map(|&wid| (wid, Err(err.clone()))).collect(),
    };

    let mut out = HashMap::with_capacity(wids.len());
    let mut work = Vec::new();
    for &wid in wids {
        match sc_windows.remove(&wid) {
            Some(sc_win) => work.push((wid, sc_win)),
            None => {
                out.insert(wid, Err("window not found in SCShareableContent.windows()".to_string()));
            }
        }
    }
    if work.is_empty() {
        return out;
    }

    let worker_count = concurrency.max(1).min(work.len());
    let queue = Mutex::new(work);
    let results = Mutex::new(out);

    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| loop {
                let Some((wid, sc_win)) = queue.lock().ok().and_then(|mut g| g.pop()) else {
                    break;
                };
                let res = autoreleasepool(|_| capture_single_sc_window(&sc_win.0, target_w, target_h));
                if let Ok(mut guard) = results.lock() {
                    guard.insert(wid, res);
                }
            });
        }
    });

    results.into_inner().unwrap_or_default()
}

/// Saves a `CGImage` directly as PNG using macOS's native `ImageIO.framework`.
pub fn save_cg_image_as_png(cg_image: &OwnedCGImage, path: &Path) -> Result<(usize, usize), String> {
    let (width, height) = (cg_image.width(), cg_image.height());
    if width == 0 || height == 0 {
        return Err("CGImage has zero dimensions".to_string());
    }

    let path_bytes = path.as_os_str().as_encoded_bytes();
    unsafe {
        let Some(url) = OwnedCF::from_owned(CFURLCreateFromFileSystemRepresentation(
            ptr::null(),
            path_bytes.as_ptr(),
            path_bytes.len() as isize,
            false,
        )) else {
            return Err(format!("Failed to build CFURL for {}", path.display()));
        };

        let Some(dest) = OwnedCF::from_owned(CGImageDestinationCreateWithURL(
            url.as_ptr(),
            cf_const!("public.png"),
            1,
            ptr::null(),
        ) as *const c_void)
        else {
            return Err(format!("CGImageDestinationCreateWithURL failed for {}", path.display()));
        };

        CGImageDestinationAddImage(dest.as_ptr() as *mut c_void, cg_image.as_ptr(), ptr::null());
        if !CGImageDestinationFinalize(dest.as_ptr() as *mut c_void) {
            return Err(format!("CGImageDestinationFinalize failed for {}", path.display()));
        }
    }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_cg_image(w: usize, h: usize) -> OwnedCGImage {
        unsafe {
            let cs = CGColorSpaceCreateDeviceRGB();
            let ctx = CGBitmapContextCreate(ptr::null_mut(), w, h, 8, 0, cs, K_CG_BITMAP_RGBA8_PREMULTIPLIED);
            CGColorSpaceRelease(cs);
            let img = CGBitmapContextCreateImage(ctx);
            CGContextRelease(ctx);
            OwnedCGImage(OwnedCF::from_owned(img).expect("synthetic CGImage"))
        }
    }

    #[test]
    fn compute_retina_dims_preserves_aspect_and_caps_at_2x_target() {
        assert_eq!(compute_retina_dims(1470.0, 923.0, 240, 150), (478, 300));
        assert_eq!(compute_retina_dims(2000.0, 500.0, 240, 150), (480, 120));
        assert_eq!(compute_retina_dims(0.0, 0.0, 240, 150), (480, 300));
    }

    #[test]
    fn downscale_and_native_imageio_png_export_work() {
        let big = synthetic_cg_image(960, 600);
        let scaled = downscale_cg_image(big, 240, 150);
        assert_eq!((scaled.width(), scaled.height()), (480, 300));

        // Small image must not be upscaled
        let small = synthetic_cg_image(120, 80);
        let kept = downscale_cg_image(small, 240, 150);
        assert_eq!((kept.width(), kept.height()), (120, 80));

        // Native ImageIO PNG output check
        let path = std::env::temp_dir().join(format!("alttab_rs_png_test_{}.png", std::process::id()));
        let dims = save_cg_image_as_png(&kept, &path).expect("ImageIO PNG write");
        assert_eq!(dims, (120, 80));
        let bytes = std::fs::read(&path).expect("read PNG");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "valid PNG signature");
        let _ = std::fs::remove_file(&path);
    }
}
