//! Frames of the screen through ScreenCaptureKit (macOS 14+), into bitmaps in `IOSurface`s.
//!
//! The list of displays and windows SCK captures (`SCShareableContent`) costs tens of milliseconds
//! to fetch, so it is fetched ahead: at start, whenever the screens change and when Shot makes a
//! window to leave out of captures (see [`capture_filter`]). The shot itself is one `SCScreenshotManager`
//! request per display; the main thread waits for its answer, and the frame is copied out of SCK's
//! buffer on SCK's own queue.
//!
//! SCK converts the pixels to sRGB on the GPU, so files and the clipboard hold what they hold on
//! Windows and need no profile of the display. Every bitmap is tagged sRGB, and the compositor
//! matches the overlay back to the display: the frozen screen looks as the live one did, save for
//! the rare colors of a wide-gamut display that sRGB lacks.
//!
//! With `SHOT_DEV` set the frames are synthetic, never the screen: for driving Shot over ssh.

use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, msg_send};
use objc2_core_foundation::{CFString, CFType};
use objc2_core_graphics::{CGColorSpace, CGPreflightScreenCaptureAccess, kCGColorSpaceSRGB};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
use objc2_io_surface::{
    IOSurface, IOSurfaceLockOptions, IOSurfacePropertyKeyBytesPerElement,
    IOSurfacePropertyKeyBytesPerRow, IOSurfacePropertyKeyHeight, IOSurfacePropertyKeyPixelFormat,
    IOSurfacePropertyKeyWidth, IOSurfacePurgeabilityState, kIOSurfaceColorSpace,
};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCScreenshotManager, SCShareableContent,
    SCStreamConfiguration, SCWindow,
};
use shot_core::geom::Rect;
use shot_core::image::{BgrxMut, BgrxView};

use super::Error;
use super::monitors::screens;

const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// How long a request to SCK may take before the capture gives up.
const PATIENCE: Duration = Duration::from_secs(3);

/// A 32-bit BGRX image placed at `rect` of the virtual desktop: a captured monitor, or a canvas
/// the overlay is drawn into. It lives in an `IOSurface`, which an overlay window shows without a
/// copy; the memory goes back to the OS on drop.
pub struct Bitmap {
    pub(crate) rect: Rect,
    surface: Retained<IOSurface>,
    base: NonNull<u8>,
    stride: usize,
    len: usize,
    /// Locked for the CPU: from creation until a window shows it, and again while the overlay
    /// draws a change into it.
    locked: Cell<bool>,
}

// SAFETY: an `IOSurface` may be used from any thread; the bitmap is owned and used by one thread
// at a time (the saving thread gets it whole).
unsafe impl Send for Bitmap {}

impl Bitmap {
    /// A bitmap of `rect`'s size. The OS hands out zeroed pages on first touch.
    pub fn new(rect: Rect) -> Result<Self, Error> {
        if rect.is_empty() {
            return Err(Error::new("an empty bitmap"));
        }
        let (w, h) = (rect.width as usize, rect.height as usize);
        let keys = unsafe {
            [
                IOSurfacePropertyKeyWidth,
                IOSurfacePropertyKeyHeight,
                IOSurfacePropertyKeyBytesPerElement,
                IOSurfacePropertyKeyBytesPerRow,
                IOSurfacePropertyKeyPixelFormat,
            ]
        };
        let values = [
            NSNumber::new_usize(w),
            NSNumber::new_usize(h),
            NSNumber::new_usize(4),
            NSNumber::new_usize(w * 4),
            NSNumber::new_u32(BGRA),
        ];
        let props = NSDictionary::from_retained_objects(&keys, &values);
        // SAFETY: the keys are `NSString`s; the values are what IOSurface expects for them.
        let props: Retained<NSDictionary<NSString, AnyObject>> =
            unsafe { Retained::cast_unchecked(props) };
        let surface = IOSurface::initWithProperties(IOSurface::alloc(), &props)
            .ok_or_else(|| Error::new(format!("no IOSurface of {w}x{h}")))?;
        if let Some(srgb) = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
            .and_then(|space| space.property_list())
        {
            // SAFETY: CF objects are Objective-C objects, the key a `CFString` bridged to
            // `NSString`, and the value the form IOSurface documents for it.
            unsafe {
                let key = &*(kIOSurfaceColorSpace as *const CFString).cast::<NSString>();
                surface.setAttachment_forKey(&*(&*srgb as *const CFType).cast::<AnyObject>(), key);
            }
        }
        let stride = surface.bytesPerRow() as usize;
        let len = stride
            .checked_mul(h)
            .filter(|&n| stride >= w * 4 && n <= surface.allocationSize().max(0) as usize)
            .ok_or_else(|| Error::new("invalid IOSurface row layout"))?;
        if surface.lockWithOptions_seed(IOSurfaceLockOptions(0), std::ptr::null_mut()) != 0 {
            return Err(Error::new("cannot lock the IOSurface"));
        }
        let base = surface.baseAddress().cast::<u8>();
        Ok(Bitmap {
            rect,
            surface,
            base,
            stride,
            len,
            locked: Cell::new(true),
        })
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    pub fn view(&self) -> BgrxView<'_> {
        // SAFETY: the surface is `stride * height` bytes at `base` and lives as long as `self`.
        let data = unsafe { std::slice::from_raw_parts(self.base.as_ptr(), self.len) };
        BgrxView {
            width: self.rect.width as u32,
            height: self.rect.height as u32,
            stride: self.stride,
            data,
        }
    }

    pub fn view_mut(&mut self) -> BgrxMut<'_> {
        // SAFETY: as in `view`; `&mut self` makes the borrow unique.
        let data = unsafe { std::slice::from_raw_parts_mut(self.base.as_ptr(), self.len) };
        BgrxMut {
            width: self.rect.width as u32,
            height: self.rect.height as u32,
            stride: self.stride,
            data,
        }
    }

    /// The surface, for a layer to show.
    pub(crate) fn surface(&self) -> &IOSurface {
        &self.surface
    }

    /// Before the CPU draws into it.
    pub(crate) fn lock(&self) -> Result<(), Error> {
        if !self.locked.get() {
            if self
                .surface
                .lockWithOptions_seed(IOSurfaceLockOptions(0), std::ptr::null_mut())
                != 0
            {
                return Err(Error::new("cannot lock the IOSurface"));
            }
            self.locked.set(true);
        }
        Ok(())
    }

    /// After the CPU drew into it: the change is there for the compositor.
    pub(crate) fn unlock(&self) {
        if self.locked.replace(false) {
            self.surface
                .unlockWithOptions_seed(IOSurfaceLockOptions(0), std::ptr::null_mut());
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        self.unlock();
        // The window server may keep the last surface a hidden overlay showed until the panel is
        // shown again, and the memory counts as Shot's: 30 MB for a Retina screen. Emptied, the
        // surface gives it back now, whoever still holds it.
        let _: i32 = unsafe {
            msg_send![&*self.surface, setPurgeable: IOSurfacePurgeabilityState::PurgeableEmpty,
                oldState: std::ptr::null_mut::<IOSurfacePurgeabilityState>()]
        };
    }
}

/// `SCShareableContent` handed between SCK's queue and the main thread.
struct Content(Retained<SCShareableContent>);

// SAFETY: SCK's objects are immutable snapshots, safe to pass between threads.
unsafe impl Send for Content {}

/// Asynchronous lookups may complete out of order. An older response cannot describe
/// newly created previews and must never replace a newer snapshot.
struct Cache<T> {
    generation: u64,
    content: Option<T>,
}

impl<T> Cache<T> {
    const fn new() -> Self {
        Self {
            generation: 0,
            content: None,
        }
    }

    fn invalidate(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.content = None;
        self.generation
    }

    fn install(&mut self, generation: u64, content: T) -> bool {
        if generation != self.generation {
            return false;
        }
        self.content = Some(content);
        true
    }
}

fn cache() -> std::sync::MutexGuard<'static, Cache<Content>> {
    static CONTENT: Mutex<Cache<Content>> = Mutex::new(Cache::new());
    CONTENT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether Shot may capture the screen; asking does not prompt the user.
pub(crate) fn may_capture() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Fetches the list of displays and windows in the background, for the next capture; nothing
/// without the right to capture (fetching it would ask the user).
pub(crate) fn refresh_displays() {
    let generation = cache().invalidate();
    if dev() || !may_capture() {
        return;
    }
    fetch(move |content| {
        if let Some(content) = content {
            cache().install(generation, content);
        }
    });
}

fn fetch(done: impl Fn(Option<Content>) + Send + Sync + 'static) {
    let block = RcBlock::new(move |content: *mut SCShareableContent, _: *mut NSError| {
        // SAFETY: SCK hands a valid object or null.
        let content = unsafe { Retained::retain(content) };
        done(content.map(Content));
    });
    unsafe {
        // Hidden windows too: the cards made ahead are hidden until a capture shows them.
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, false, &block,
        )
    };
}

/// Use the prefetched snapshot only when it accounts for every window to exclude.
fn capture_filter(id: u32) -> Result<Retained<SCContentFilter>, Error> {
    let mut excluded = super::preview::visible_windows();
    excluded.extend(super::editor::private_windows());
    excluded.extend(super::form::private_windows());
    let find = |content: &Content, fresh: bool| {
        let displays = unsafe { content.0.displays() };
        let display = displays.iter().find(|d| unsafe { d.displayID() } == id)?;
        // NSWindowSharingNone alone is insufficient on recent macOS versions.
        let all = unsafe { content.0.windows() };
        let windows: Option<Vec<Retained<SCWindow>>> = excluded
            .iter()
            .map(|&number| all.iter().find(|w| unsafe { w.windowID() } == number))
            .collect();
        if let Some(windows) = windows {
            return Some(unsafe {
                SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &NSArray::from_retained_slice(&windows),
                )
            });
        }
        if !fresh {
            return None;
        }
        // Some versions omit non-shareable panels altogether. Exclude Shot itself
        // instead, keeping ordinary Shot windows such as the editor in the picture.
        // Cards, shadows and overlays all sit strictly above the status bar level.
        let pid = std::process::id() as i32;
        let own = unsafe { content.0.applications() }
            .iter()
            .find(|app| unsafe { app.processID() } == pid)?;
        let keep: Vec<_> = all
            .iter()
            .filter(|w| unsafe {
                w.windowLayer() <= objc2_app_kit::NSStatusWindowLevel
                    && !excluded.contains(&w.windowID())
                    && w.owningApplication()
                        .is_some_and(|app| app.processID() == pid)
            })
            .collect();
        Some(unsafe {
            SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::from_slice(&[&*own]),
                &NSArray::from_retained_slice(&keep),
            )
        })
    };
    let generation = {
        let mut cache = cache();
        if let Some(d) = cache.content.as_ref().and_then(|c| find(c, false)) {
            return Ok(d);
        }
        cache.invalidate()
    };
    let (tx, rx) = mpsc::sync_channel(1);
    fetch(move |content| {
        let _ = tx.send(content);
    });
    let content = receive(rx, PATIENCE, "ScreenCaptureKit did not list the displays")?
        .ok_or_else(|| Error::new("ScreenCaptureKit lists no displays"))?;
    let found = find(&content, true).ok_or_else(|| {
        Error::new(format!(
            "ScreenCaptureKit cannot identify display {id} or exclude all private windows"
        ))
    })?;
    if !cache().install(generation, content) {
        return Err(Error::new("displays changed while preparing the capture"));
    }
    Ok(found)
}

// On timeout the receiver goes away. A later response is owned by the sender's
// SendError and dropped there, even when it contains a whole display's pixels.
fn receive<T>(rx: mpsc::Receiver<T>, timeout: Duration, error: &'static str) -> Result<T, Error> {
    rx.recv_timeout(timeout).map_err(|_| Error::new(error))
}

/// With `SHOT_DEV`, synthetic frames stand in for the screen.
pub(crate) fn dev() -> bool {
    std::env::var_os("SHOT_DEV").is_some()
}

/// Captures each rectangle of the virtual desktop, each a whole monitor. `_capture_blt` is for
/// Windows.
pub fn capture_rects(rects: &[Rect], _capture_blt: bool) -> Result<Vec<Bitmap>, Error> {
    if !super::permission::screen_permission() {
        return Err(Error::new("no Screen Recording permission"));
    }
    if dev() {
        return rects.iter().map(|r| synthetic(*r)).collect();
    }
    let screens = screens();
    rects
        .iter()
        .map(|r| {
            let screen = screens
                .iter()
                .find(|s| s.monitor.rect == *r)
                .ok_or_else(|| Error::new("no screen at that place"))?;
            let filter = capture_filter(screen.display)?;
            shoot(&filter, *r)
        })
        .collect()
}

fn shoot(filter: &SCContentFilter, rect: Rect) -> Result<Bitmap, Error> {
    let config = unsafe { SCStreamConfiguration::new() };
    unsafe {
        config.setWidth(rect.width as usize);
        config.setHeight(rect.height as usize);
        config.setPixelFormat(BGRA);
        config.setShowsCursor(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        config.setColorSpaceName(kCGColorSpaceSRGB);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let block = RcBlock::new(move |sample: *mut CMSampleBuffer, error: *mut NSError| {
        // SCK owns the sample for this callback. Allocate and populate our surface
        // here, so no pointer into the waiting thread's memory crosses the timeout.
        // SAFETY: SCK hands valid objects or null.
        let result = autoreleasepool(|_| match unsafe { sample.as_ref() } {
            Some(sample) => copy_frame(rect, sample),
            None => Err(Error::new(match unsafe { error.as_ref() } {
                Some(e) => e.localizedDescription().to_string(),
                None => "ScreenCaptureKit returned nothing".into(),
            })),
        });
        let _ = tx.send(result);
    });
    unsafe {
        SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
            filter,
            &config,
            Some(&block),
        )
    };
    receive(rx, PATIENCE, "ScreenCaptureKit did not answer")?
}

fn copy_frame(rect: Rect, sample: &CMSampleBuffer) -> Result<Bitmap, Error> {
    // SAFETY: SCK hands the callback a sample containing a pixel buffer.
    let buffer =
        unsafe { sample.image_buffer() }.ok_or_else(|| Error::new("no image in the answer"))?;
    let (w, h) = (
        CVPixelBufferGetWidth(&buffer),
        CVPixelBufferGetHeight(&buffer),
    );
    if w != rect.width as usize
        || h != rect.height as usize
        || CVPixelBufferGetPixelFormatType(&buffer) != BGRA
    {
        return Err(Error::new("unexpected capture size or pixel format"));
    }
    let mut bitmap = Bitmap::new(rect)?;
    let read_only = CVPixelBufferLockFlags::ReadOnly;
    if unsafe { CVPixelBufferLockBaseAddress(&buffer, read_only) } != 0 {
        return Err(Error::new("cannot read the captured image"));
    }
    let src = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
    let src_stride = CVPixelBufferGetBytesPerRow(&buffer);
    let valid = !src.is_null() && src_stride >= w * 4;
    if valid {
        let dst = bitmap.view_mut();
        for (y, row) in dst.data.chunks_exact_mut(dst.stride).enumerate() {
            // SAFETY: this is a locked packed BGRA buffer of w×h with a full row
            // at each offset. The destination is a separate, newly allocated surface.
            let pixels = unsafe { std::slice::from_raw_parts(src.add(y * src_stride), w * 4) };
            row[..pixels.len()].copy_from_slice(pixels);
        }
    }
    unsafe { CVPixelBufferUnlockBaseAddress(&buffer, read_only) };
    if !valid {
        return Err(Error::new("invalid capture row layout"));
    }
    Ok(bitmap)
}

/// A frame that is plainly not the screen: diagonal bands and a grid every 100 pixels.
fn synthetic(rect: Rect) -> Result<Bitmap, Error> {
    let mut bitmap = Bitmap::new(rect)?;
    let view = bitmap.view_mut();
    for y in 0..view.height as usize {
        let row = &mut view.data[y * view.stride..][..view.width as usize * 4];
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let grid = x % 100 == 0 || y % 100 == 0;
            let band = ((x + y) / 160 % 2) as u8;
            let v = if grid { 40 } else { 150 + 50 * band };
            *px = [v, v.saturating_sub(30), v.saturating_sub(70), 255];
        }
    }
    Ok(bitmap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn late_capture_is_released_by_the_callback() {
        let (tx, rx) = mpsc::sync_channel(1);
        assert!(receive(rx, Duration::ZERO, "timed out").is_err());
        let frame = Arc::new([0u8; 64]);
        let observer = Arc::downgrade(&frame);
        let _ = tx.send(frame);
        assert!(observer.upgrade().is_none());
    }

    #[test]
    fn newest_request_wins_even_if_the_earlier_one_finishes_last() {
        let mut cache = Cache::new();
        let first = cache.invalidate();
        let second = cache.invalidate();
        assert!(cache.install(second, "with previews"));
        assert!(!cache.install(first, "old"));
        assert_eq!(cache.content, Some("with previews"));
        cache.invalidate();
        assert!(cache.content.is_none());
        assert!(!cache.install(second, "stale"));
    }
}
