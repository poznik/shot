//! The clipboard: `NSPasteboard`. An image goes on as TIFF at once, since an uncompressed file is
//! a copy with the bytes reordered, and as PNG a moment later, encoded in the background from the
//! TIFF's own pixels: AppKit reads either, Chromium and the web prefer PNG. Both carry the
//! density, so a capture pastes into documents at its size on screen, and the TIFF carries the
//! sRGB profile, without which AppKit would take it for generic RGB.
//!
//! The pasteboard server keeps its own copy, and AppKit keeps the data it was given until the
//! clipboard changes: 22 MB of a full-screen TIFF would stay in Shot (as on Windows, WIN-006), and
//! megabytes of its PNG. So both are written into files mapped into memory and deleted at once:
//! the pages of a file do not count as Shot's memory, and the system takes them back when it
//! needs them.
//!
//! With `SHOT_DEV` set the image goes to a pasteboard of its own, `com.poznik.shot.dev`, and the
//! user's stays as it was.

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

use block2::RcBlock;

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::{NSArray, NSData, NSString, ns_string};
use shot_core::image::{
    BgrxView, Compression, TIFF_PIXELS_AT, encode_rgb_png, encode_tiff, tiff_len, write_tiff,
};

use super::pump::{post, register};
use super::{Error, capture};

pub struct Clipboard {
    srgb: Vec<u8>,
    /// Puts the PNG on, on the main thread.
    key: isize,
}

struct Job {
    tiff: Data,
    width: u32,
    height: u32,
    dpi: f32,
    key: isize,
}

/// One encoder at a time, and at most one waiting image. Only the most recent
/// pasteboard write can use its PNG, even if a previous encoder is still busy.
struct Encoder<T> {
    active: bool,
    waiting: Option<Job>,
    count: isize,
    ready: Option<T>,
}

impl<T> Encoder<T> {
    const fn new() -> Self {
        Self {
            active: false,
            waiting: None,
            count: 0,
            ready: None,
        }
    }

    fn begin(&mut self, count: isize) {
        self.count = count;
        self.waiting = None;
        self.ready = None;
    }

    fn complete(&mut self, count: isize, png: T) -> bool {
        if self.count != count {
            return false;
        }
        self.ready = Some(png);
        true
    }

    fn take(&mut self, current: isize) -> Option<T> {
        self.ready.take().filter(|_| self.count == current)
    }
}

fn encoder() -> std::sync::MutexGuard<'static, Encoder<Data>> {
    static PNG: Mutex<Encoder<Data>> = Mutex::new(Encoder::new());
    PNG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Data handed between the main thread and the one that encodes the PNG.
struct Data(Retained<NSData>);

// SAFETY: an `NSData` is immutable; Apple documents immutable Foundation objects as safe to use
// from any thread.
unsafe impl Send for Data {}

impl Clipboard {
    pub fn new() -> Result<Self, Error> {
        let srgb = unsafe { CGColorSpace::with_name(Some(kCGColorSpaceSRGB)) }
            .and_then(|space| CGColorSpace::icc_data(Some(&space)))
            .map(|data| data.to_vec())
            .unwrap_or_default();
        let key = register(Rc::new(add_png));
        Ok(Clipboard { srgb, key })
    }

    /// A selected fragment of an active text object, without an image representation.
    pub fn set_text(&self, text: &str) -> Result<(), Error> {
        let board = board();
        let count = board.clearContents();
        encoder().begin(count);
        if board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }) {
            Ok(())
        } else {
            Err(Error::new("the pasteboard refused the text"))
        }
    }

    /// Puts the image on the clipboard; `dpi` is the monitor's scale times 72.
    pub fn set_image(&self, img: BgrxView, dpi: f32) -> Result<(), Error> {
        self.set_if_current(img, dpi, self.revision())
    }

    pub fn revision(&self) -> u64 {
        board().changeCount() as u64
    }

    /// Record the revision when the user requests the copy. Reading or decoding the
    /// capture may take long enough for another application to replace the pasteboard.
    pub fn set_if_current(&self, img: BgrxView, dpi: f32, revision: u64) -> Result<(), Error> {
        let len = tiff_len(img.width, img.height, self.srgb.len());
        let tiff = mapped(len, |bytes| write_tiff(img, dpi, Some(&self.srgb), bytes))
            .unwrap_or_else(|| NSData::from_vec(encode_tiff(img, dpi, Some(&self.srgb))));
        let board = board();
        // Check after preparing the TIFF, immediately before taking ownership.
        let count = clear_if_current(revision, board.changeCount(), || board.clearContents())?;
        encoder().begin(count);
        if !board.setData_forType(Some(&tiff), unsafe { NSPasteboardTypeTIFF }) {
            return Err(Error::new("the pasteboard refused the image"));
        }
        let mut state = encoder();
        state.waiting = Some(Job {
            tiff: Data(tiff),
            width: img.width,
            height: img.height,
            dpi,
            key: self.key,
        });
        if !state.active {
            match thread::Builder::new()
                .name("clipboard PNG".into())
                .spawn(encode_pending)
            {
                Ok(_) => state.active = true,
                Err(e) => {
                    // The TIFF already belongs to the pasteboard.
                    state.waiting = None;
                    eprintln!("clipboard: cannot start the PNG encoder: {e}");
                }
            }
        }
        Ok(())
    }
}

fn clear_if_current(
    expected: u64,
    current: isize,
    clear: impl FnOnce() -> isize,
) -> Result<isize, Error> {
    if current as u64 != expected {
        return Err(Error::new("the pasteboard changed"));
    }
    Ok(clear())
}

fn encode_pending() {
    loop {
        let (count, job) = {
            let mut state = encoder();
            let Some(job) = state.waiting.take() else {
                state.active = false;
                return;
            };
            (state.count, job)
        };
        autoreleasepool(|_| {
            let Job {
                tiff,
                width,
                height,
                dpi,
                key,
            } = job;
            // SAFETY: the retained TIFF is immutable for the whole conversion.
            let bytes = unsafe { tiff.0.as_bytes_unchecked() };
            let rgb = &bytes[TIFF_PIXELS_AT..TIFF_PIXELS_AT + width as usize * height as usize * 3];
            let mut png = Vec::new();
            if encode_rgb_png(width, height, rgb, &mut png, Compression::Fast, Some(dpi)).is_ok() {
                let png = mapped(png.len(), |bytes| bytes.copy_from_slice(&png))
                    .unwrap_or_else(|| NSData::from_vec(png));
                if encoder().complete(count, Data(png)) {
                    post(key);
                }
            }
        });
    }
}

/// Adds the PNG unless something else went on the clipboard meanwhile.
fn add_png() {
    let board = board();
    let count = board.changeCount();
    let Some(png) = encoder().take(count) else {
        return;
    };
    let png_type = unsafe { NSPasteboardTypePNG };
    unsafe { board.addTypes_owner(&NSArray::from_slice(&[png_type]), None::<&AnyObject>) };
    board.setData_forType(Some(&png.0), png_type);
}

/// Read only on an explicit paste in a text object. Keep conversion to UTF-8 bounded
/// and avoid splitting a surrogate pair at the end of the prefix.
pub(super) fn pasted_text() -> Option<String> {
    let value = board().stringForType(unsafe { NSPasteboardTypeString })?;
    const LIMIT: usize = 16_384;
    let text = if value.length() > LIMIT {
        let high = (0xD800..=0xDBFF).contains(&value.characterAtIndex(LIMIT - 1));
        value
            .substringToIndex(LIMIT - usize::from(high))
            .to_string()
    } else {
        value.to_string()
    };
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// `len` bytes that `fill` writes, in a mapped file; `None` when there is no file to map, and the
/// data stays in memory.
fn mapped(len: usize, fill: impl FnOnce(&mut [u8])) -> Option<Retained<NSData>> {
    match Mapping::new(len) {
        Ok(mut map) => {
            fill(map.bytes());
            Some(map.into_data())
        }
        Err(e) => {
            eprintln!("clipboard: no mapped file ({e}); the image stays in memory");
            None
        }
    }
}

fn board() -> Retained<NSPasteboard> {
    if capture::dev() {
        NSPasteboard::pasteboardWithName(ns_string!("com.poznik.shot.dev"))
    } else {
        NSPasteboard::generalPasteboard()
    }
}

/// A deleted file mapped into memory.
struct Mapping {
    ptr: NonNull<c_void>,
    len: usize,
}

impl Mapping {
    fn new(len: usize) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "shot-clipboard-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        fs::remove_file(&path)?;
        file.set_len(len as u64)?;
        // SAFETY: a fresh shared mapping of the whole file, which outlives `file`.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let ptr = NonNull::new(ptr).ok_or_else(|| io::Error::other("null mapping"))?;
        Ok(Mapping { ptr, len })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping is `len` bytes, readable and writable, and only `self` refers to it.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr().cast(), self.len) }
    }

    /// An `NSData` over the mapping, which unmaps it when freed.
    fn into_data(self) -> Retained<NSData> {
        let (ptr, len) = (self.ptr, self.len);
        std::mem::forget(self);
        let unmap = RcBlock::new(|ptr: NonNull<c_void>, len: usize| {
            // SAFETY: the mapping made in `new`, freed once, by the data that owned it.
            unsafe { libc::munmap(ptr.as_ptr(), len) };
        });
        // SAFETY: the bytes stay valid until the deallocator runs.
        unsafe {
            NSData::initWithBytesNoCopy_length_deallocator(NSData::alloc(), ptr, len, Some(&unmap))
        }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `new`, not handed to an `NSData`.
        unsafe { libc::munmap(self.ptr.as_ptr(), self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_retry_cannot_clear_a_newer_pasteboard() {
        assert!(clear_if_current(5, 6, || panic!("new contents cleared")).is_err());
        assert_eq!(clear_if_current(6, 6, || 7).unwrap(), 7);
    }

    #[test]
    fn late_png_cannot_replace_the_latest_image() {
        let mut e = Encoder::new();
        e.begin(17);
        e.begin(18);
        assert!(e.complete(18, "B"));
        assert!(!e.complete(17, "A"));
        assert_eq!(e.take(18), Some("B"));
        assert_eq!(e.take(18), None);
    }

    #[test]
    fn changed_pasteboard_discards_the_pending_image() {
        let mut e = Encoder::new();
        e.begin(4);
        assert!(e.complete(4, "A"));
        e.begin(5);
        assert_eq!(e.take(5), None);
        assert!(e.complete(5, "B"));
        assert_eq!(e.take(6), None);
        assert_eq!(e.take(5), None);
    }
}
