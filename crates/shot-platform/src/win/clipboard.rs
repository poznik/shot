//! Clipboard through Win32 directly.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::sleep;
use std::time::Duration;

use shot_core::image::BgrxView;
use windows::Win32::Foundation::{
    E_FAIL, E_INVALIDARG, ERROR_SUCCESS, GlobalFree, HANDLE, HGLOBAL, HWND, SetLastError,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER};
use windows::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT, CLIPBOARD_FORMAT};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_QS_SENDMESSAGE, PeekMessageW, QS_SENDMESSAGE,
    WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{Error, w};

const HELPER_ARG: &str = "--shot-clipboard-dib";
const DIRECT_LIMIT: usize = 4 * 1024 * 1024;
const MAX_TRANSFER: usize = 512 * 1024 * 1024;
const WRITER_TIMEOUT_MS: u32 = 2000;
// Only binaries that actually support the helper entry point may relaunch themselves.
static HAS_HELPER: AtomicBool = AtomicBool::new(false);

/// Both processes use the same boot clock. A helper delayed during startup may not
/// publish an old request after the caller has reported a failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Transfer {
    sequence: u32,
    started: u32,
}

impl Transfer {
    fn remaining(self, now: u32) -> Option<u32> {
        let elapsed = now.wrapping_sub(self.started);
        (elapsed < WRITER_TIMEOUT_MS).then(|| WRITER_TIMEOUT_MS - elapsed)
    }

    fn valid(self, now: u32, sequence: u32) -> bool {
        self.sequence == sequence && self.remaining(now).is_some()
    }
}

/// Owner of clipboard data. `SetClipboardData` fails without an owner window, so this keeps a
/// message-only window.
pub struct Clipboard {
    owner: HWND,
    prepared: RefCell<Option<Receiver<Child>>>,
}

fn launch_writer() -> std::io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .arg(HELPER_ARG)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Shot owns the allocation up to and including a failed SetClipboardData call.
struct Block(HGLOBAL);

impl Block {
    fn new(
        size: usize,
        fill: impl FnOnce(&mut [u8]) -> windows::core::Result<()>,
    ) -> windows::core::Result<Self> {
        if size == 0 || size > isize::MAX as usize {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            let block = Self(GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size)?);
            let ptr = GlobalLock(block.0).cast::<u8>();
            if ptr.is_null() {
                return Err(Error::new(E_FAIL, "GlobalLock(write)"));
            }
            let result = fill(std::slice::from_raw_parts_mut(ptr, size));
            // GlobalUnlock returns zero on the last successful unlock too.
            SetLastError(ERROR_SUCCESS);
            if let Err(e) = GlobalUnlock(block.0)
                && e.code().is_err()
            {
                return Err(e);
            }
            result.map(|_| block)
        }
    }

    fn image(img: BgrxView<'_>) -> windows::core::Result<Self> {
        let size = dib_size(img)?;
        Self::dib(img.width, img.height, size, |pixels| {
            write_pixels(img, pixels);
            Ok(())
        })
    }

    fn dib(
        width: u32,
        height: u32,
        size: usize,
        fill: impl FnOnce(&mut [u8]) -> windows::core::Result<()>,
    ) -> windows::core::Result<Self> {
        let header = size_of::<BITMAPINFOHEADER>();
        Self::new(size, |data| {
            let info = BITMAPINFOHEADER {
                biSize: header as u32,
                biWidth: width as i32,
                biHeight: height as i32, // positive: bottom-up
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: (size - header) as u32,
                ..Default::default()
            };
            unsafe {
                data.as_mut_ptr()
                    .cast::<BITMAPINFOHEADER>()
                    .write_unaligned(info)
            };
            fill(&mut data[header..])
        })
    }

    fn transfer(self, format: CLIPBOARD_FORMAT) -> windows::core::Result<()> {
        unsafe { SetClipboardData(format.0.into(), Some(HANDLE(self.0.0)))? };
        // Only Windows can release it now, even if CloseClipboard fails.
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

impl Clipboard {
    /// Call before the instance lock. A helper only accepts a bounded DIB from an input pipe.
    /// It never opens the app, creates files or starts another helper.
    pub fn run_helper() -> Option<i32> {
        let mut args = std::env::args_os().skip(1);
        if args.next().is_none_or(|arg| arg != HELPER_ARG) {
            HAS_HELPER.store(true, Ordering::Relaxed);
            return None;
        }
        let input = std::io::stdin();
        if args.next().is_some()
            || unsafe { GetFileType(HANDLE(input.as_raw_handle())) } != FILE_TYPE_PIPE
        {
            return Some(1);
        }
        let result = read_image(&mut input.lock())
            .and_then(|(request, block)| Self::new()?.publish(CF_DIB, block, Some(request)));
        Some(i32::from(result.is_err()))
    }

    pub fn new() -> windows::core::Result<Self> {
        let owner = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?
        };
        Ok(Self {
            owner,
            prepared: RefCell::new(None),
        })
    }

    /// Start loading the writer while the user is choosing a region. No clipboard access
    /// or pixels until a large selection is confirmed. Never wait here or on cancellation.
    pub fn prepare_image(&self) {
        if !HAS_HELPER.load(Ordering::Relaxed) || self.prepared.borrow().is_some() {
            return;
        }
        let (ready, pending) = channel();
        let started = std::thread::Builder::new().spawn(move || {
            if let Ok(child) = launch_writer() {
                // If selection already ended the failed send drops Child, closing stdin.
                let _ = ready.send(child);
            }
        });
        if started.is_ok() {
            self.prepared.replace(Some(pending));
        }
    }

    /// A waiting writer sees EOF before the header and exits without opening the clipboard.
    pub fn discard_prepared(&self) {
        self.prepared.take();
    }

    /// Puts the image on the clipboard as `CF_DIB` with bottom-up rows and opaque alpha: the
    /// variant every application reads correctly (top-down DIBs and zero alpha confuse some).
    ///
    /// Windows retains the original allocation in the writer until the clipboard changes.
    /// Large images use a short-lived writer so the resident app stays within the idle budget.
    ///
    /// `_dpi` stays out: Windows applications size a `CF_DIB` at 96 dpi whatever it says.
    pub fn set_image(&self, img: BgrxView, dpi: f32) -> windows::core::Result<()> {
        self.set_if_current(img, dpi, self.revision())
    }

    pub fn revision(&self) -> u64 {
        u64::from(unsafe { GetClipboardSequenceNumber() })
    }

    /// Retry only if no newer copy has replaced the clipboard since the user asked.
    pub fn set_if_current(
        &self,
        img: BgrxView<'_>,
        _dpi: f32,
        revision: u64,
    ) -> windows::core::Result<()> {
        let prepared = self.prepared.take();
        let sequence = u32::try_from(revision).map_err(|_| Error::from(E_INVALIDARG))?;
        let request = Transfer {
            sequence,
            started: unsafe { GetTickCount() },
        };
        let size = dib_size(img)?;
        if HAS_HELPER.load(Ordering::Relaxed) && size > DIRECT_LIMIT {
            if size > MAX_TRANSFER {
                return Err(E_INVALIDARG.into());
            }
            let child = prepared
                .and_then(|rx| rx.try_recv().ok())
                .and_then(|mut child| matches!(child.try_wait(), Ok(None)).then_some(child));
            return self.send_image(img, request, child);
        }
        drop(prepared);
        self.publish(CF_DIB, Block::image(img)?, Some(request))
    }

    fn send_image(
        &self,
        img: BgrxView<'_>,
        request: Transfer,
        prepared: Option<Child>,
    ) -> windows::core::Result<()> {
        let Some(mut child) = prepared.or_else(|| launch_writer().ok()) else {
            // A restricted environment may not permit a second process.
            return self.publish(CF_DIB, Block::image(img)?, Some(request));
        };
        // A synchronous pipe write can block while the child is still loading. Keep the
        // deadline on the UI thread, which can close the only reader even in that case.
        std::thread::scope(|scope| {
            let mut pipe = child.stdin.take().expect("piped stdin");
            let sender = std::thread::Builder::new()
                .spawn_scoped(scope, move || write_image(&mut pipe, img, request));
            let result = self.wait_for_writer(&mut child, request);
            if result.is_err() {
                // Only this operation's disposable writer, never another Shot process.
                // Closing its pipe releases any blocked write before the scope ends.
                let _ = child.kill();
            }
            result?;
            if !sender.is_ok_and(|s| s.join().is_ok_and(|r| r.is_ok())) {
                return Err(Error::new(E_FAIL, "Clipboard transfer failed"));
            }
            Ok(())
        })
    }

    fn wait_for_writer(&self, child: &mut Child, request: Transfer) -> windows::core::Result<()> {
        let process = HANDLE(child.as_raw_handle());
        // EmptyClipboard synchronously notifies our previous owner window. Service sent
        // messages only: keep queued user input for the app's own loop.
        loop {
            let Some(timeout) = request.remaining(unsafe { GetTickCount() }) else {
                return Err(Error::new(E_FAIL, "Clipboard writer timed out"));
            };
            let event = unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&[process]),
                    timeout,
                    QS_SENDMESSAGE,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if event == WAIT_OBJECT_0 {
                if child.wait().is_ok_and(|s| s.success()) {
                    return Ok(());
                }
                return Err(Error::new(E_FAIL, "Clipboard writer failed"));
            }
            if event == WAIT_TIMEOUT {
                return Err(Error::new(E_FAIL, "Clipboard writer timed out"));
            }
            if event.0 != WAIT_OBJECT_0.0 + 1 {
                return Err(Error::from_thread());
            }
            let _ = unsafe {
                PeekMessageW(
                    &mut MSG::default(),
                    Some(self.owner),
                    0,
                    0,
                    PM_NOREMOVE | PM_QS_SENDMESSAGE,
                )
            };
        }
    }

    /// Copies the selected text without rendering an image or closing the editor.
    pub fn set_text(&self, text: &str) -> windows::core::Result<()> {
        let units = clipboard_text(text)?;
        let block = Block::new(size_of_val(units.as_slice()), |data| {
            for (dst, unit) in data.as_chunks_mut::<2>().0.iter_mut().zip(units) {
                *dst = unit.to_le_bytes();
            }
            Ok(())
        })?;
        self.publish(CF_UNICODETEXT, block, None)
    }

    /// Prepare all bytes before opening or clearing the clipboard.
    fn publish(
        &self,
        format: CLIPBOARD_FORMAT,
        block: Block,
        request: Option<Transfer>,
    ) -> windows::core::Result<()> {
        self.open()?;
        unsafe {
            // Never replace a newer copy made while the helper was starting.
            let result = if request
                .is_some_and(|r| !r.valid(GetTickCount(), GetClipboardSequenceNumber()))
            {
                Err(Error::new(E_FAIL, "Clipboard changed"))
            } else {
                EmptyClipboard().and_then(|_| block.transfer(format))
            };
            result.and(CloseClipboard())
        }
    }

    /// Another application may hold the clipboard for a moment; retry briefly.
    fn open(&self) -> windows::core::Result<()> {
        let mut attempt = 0;
        loop {
            match unsafe { OpenClipboard(Some(self.owner)) } {
                Ok(()) => return Ok(()),
                Err(e) if attempt >= 10 => return Err(e),
                Err(_) => {
                    attempt += 1;
                    sleep(Duration::from_millis(5));
                }
            }
        }
    }
}

/// Send bottom-up strips, overlapping conversion with the child's read into its final HGLOBAL.
/// The five words before the pixels are the signature, size, clipboard sequence and start time.
fn write_image(
    output: &mut impl Write,
    img: BgrxView<'_>,
    request: Transfer,
) -> std::io::Result<()> {
    let header = [
        *b"SHD2",
        img.width.to_le_bytes(),
        img.height.to_le_bytes(),
        request.sequence.to_le_bytes(),
        request.started.to_le_bytes(),
    ];
    output.write_all(header.as_flattened())?;
    let row = img.width as usize * 4;
    let lines = (256 * 1024 / row).max(1).min(img.height as usize);
    let mut buffer = vec![0; row * lines];
    let mut remaining = img.height as usize;
    while remaining > 0 {
        let count = lines.min(remaining);
        remaining -= count;
        let strip = BgrxView {
            height: count as u32,
            data: &img.data[remaining * img.stride..],
            ..img
        };
        let bytes = &mut buffer[..count * row];
        write_pixels(strip, bytes);
        output.write_all(bytes)?;
    }
    Ok(())
}

fn read_image(input: &mut impl Read) -> windows::core::Result<(Transfer, Block)> {
    let mut header = [[0u8; 4]; 5];
    input
        .read_exact(header.as_flattened_mut())
        .map_err(|_| Error::from(E_INVALIDARG))?;
    let [magic, width, height, sequence, started] = header;
    let (width, height) = (u32::from_le_bytes(width), u32::from_le_bytes(height));
    let pixels = u64::from(width) * u64::from(height);
    let fixed = size_of::<BITMAPINFOHEADER>();
    if magic != *b"SHD2" || pixels == 0 || pixels > ((MAX_TRANSFER - fixed) / 4) as u64 {
        return Err(E_INVALIDARG.into());
    }
    let size = fixed + pixels as usize * 4;
    let block = Block::dib(width, height, size, |data| {
        input
            .read_exact(data)
            .map_err(|_| Error::from(E_INVALIDARG))
    })?;
    Ok((
        Transfer {
            sequence: u32::from_le_bytes(sequence),
            started: u32::from_le_bytes(started),
        },
        block,
    ))
}

fn clipboard_text(text: &str) -> windows::core::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(E_INVALIDARG.into());
    }
    let mut units = Vec::new();
    for unit in text.encode_utf16() {
        if unit == 10 && units.last() != Some(&13) {
            units.push(13);
        }
        units.push(unit);
    }
    units.push(0);
    Ok(units)
}

fn dib_size(img: BgrxView<'_>) -> windows::core::Result<usize> {
    let row = u64::from(img.width) * 4;
    let pixels = row
        .checked_mul(u64::from(img.height))
        .ok_or_else(|| Error::from(E_INVALIDARG))?;
    let header = size_of::<BITMAPINFOHEADER>();
    let too_large = pixels > u64::from(u32::MAX) || pixels > (isize::MAX as usize - header) as u64;
    if pixels == 0
        || too_large
        || row > img.stride as u64
        || (img.height as usize - 1)
            .checked_mul(img.stride)
            .and_then(|start| start.checked_add(row as usize))
            .is_none_or(|end| end > img.data.len())
    {
        return Err(E_INVALIDARG.into());
    }
    Ok(header + pixels as usize)
}

fn write_pixels(img: BgrxView<'_>, pixels: &mut [u8]) {
    let row = img.width as usize * 4;
    for (dst, y) in pixels.chunks_exact_mut(row).zip((0..img.height).rev()) {
        dst.copy_from_slice(img.row(y));
        for px in dst.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
}

/// Read only on an explicit paste into an active caption. Never scan past GlobalSize, or retain
/// a clipboard pointer while sending the text to the editor (which may call Win32 itself).
pub(super) fn read_text(hwnd: HWND) -> windows::core::Result<String> {
    unsafe {
        OpenClipboard(Some(hwnd))?;
        let result = GetClipboardData(CF_UNICODETEXT.0.into()).and_then(|handle| {
            let mem = HGLOBAL(handle.0);
            let units = (GlobalSize(mem) / 2).min(16 * 1024);
            let ptr = GlobalLock(mem).cast::<u16>();
            if ptr.is_null() {
                return Err(Error::new(E_FAIL, "GlobalLock(text)"));
            }
            let text = paste_text(std::slice::from_raw_parts(ptr, units));
            let _ = GlobalUnlock(mem);
            Ok(text)
        });
        let _ = CloseClipboard();
        result
    }
}

fn paste_text(units: &[u16]) -> String {
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        self.discard_prepared();
        let _ = unsafe { DestroyWindow(self.owner) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Memory::GlobalFlags;

    #[test]
    fn a_sent_message_cannot_reset_the_writer_deadline() {
        let started = u32::MAX - 100;
        let request = Transfer {
            started,
            sequence: 42,
        };
        for elapsed in [0, 1, 100, 101, 500, 1999] {
            let now = started.wrapping_add(elapsed);
            assert_eq!(request.remaining(now), Some(2000 - elapsed));
            assert!(request.valid(now, 42));
            assert!(!request.valid(now, 43));
        }
        assert_eq!(request.remaining(started.wrapping_add(2000)), None);
        assert!(!request.valid(started.wrapping_add(2010), 42));
    }

    #[test]
    fn writer_matches_the_direct_dib_across_partial_strips() {
        let (width, height) = (1000u32, 131u32);
        let stride = width as usize * 4 + 8;
        // End exactly at the last pixel of a crop. There is no padding after its last row.
        let data = (0..stride * height as usize - 8)
            .map(|i| (i ^ (i >> 7)) as u8)
            .collect::<Vec<_>>();
        let img = BgrxView {
            width,
            height,
            stride,
            data: &data,
        };
        let mut bytes = Vec::new();
        let request = Transfer {
            sequence: 173,
            started: 927,
        };
        write_image(&mut bytes, img, request).unwrap();
        let (decoded, received) = read_image(&mut &bytes[..]).unwrap();
        assert_eq!(decoded, request);
        let expected = Block::image(img).unwrap();
        let contents = |block: &Block| unsafe {
            let src = GlobalLock(block.0).cast::<u8>();
            assert!(!src.is_null());
            let data = std::slice::from_raw_parts(src, dib_size(img).unwrap()).to_vec();
            let _ = GlobalUnlock(block.0);
            data
        };
        assert!(contents(&received) == contents(&expected));
    }

    #[test]
    fn writer_rejects_truncated_or_oversized_input_before_publish() {
        let mut bytes = [
            *b"SHD2",
            1u32.to_le_bytes(),
            1u32.to_le_bytes(),
            [0; 4],
            [0; 4],
            [35; 4],
        ];
        for n in [0, 15, 16, 19, 20, 23] {
            assert!(read_image(&mut &bytes.as_flattened()[..n]).is_err());
        }
        for (signature, w, h) in [
            (*b"junk", 1, 1),
            (*b"SHD2", 0, 1),
            (*b"SHD2", 65536, 65536),
            (*b"SHD2", u32::MAX, u32::MAX),
        ] {
            bytes[0] = signature;
            bytes[1] = w.to_le_bytes();
            bytes[2] = h.to_le_bytes();
            assert!(read_image(&mut bytes.as_flattened()).is_err());
        }
    }

    #[test]
    fn prepare_block_and_unlock_it_without_opening_the_clipboard() {
        assert!(Block::new(0, |_| unreachable!()).is_err());
        let block = Block::image(BgrxView {
            width: 2,
            height: 1,
            stride: 8,
            data: &[1, 2, 3, 0, 4, 5, 6, 0],
        })
        .unwrap();
        unsafe {
            assert_eq!(GlobalFlags(block.0) & 0xff, 0, "block still locked");
            let header = size_of::<BITMAPINFOHEADER>();
            assert!(GlobalSize(block.0) >= header + 8);
            let ptr = GlobalLock(block.0).cast::<u8>();
            assert!(!ptr.is_null());
            let info = ptr.cast::<BITMAPINFOHEADER>().read_unaligned();
            assert_eq!(info.biSize as usize, header);
            assert_eq!(
                (
                    info.biWidth,
                    info.biHeight,
                    info.biBitCount,
                    info.biSizeImage
                ),
                (2, 1, 32, 8)
            );
            assert_eq!(
                std::slice::from_raw_parts(ptr.add(header), 8),
                [1, 2, 3, 255, 4, 5, 6, 255]
            );
            let _ = GlobalUnlock(block.0);
        }
    }

    #[test]
    fn clipboard_rows_are_bottom_up_and_opaque_even_for_crops() {
        let img = BgrxView {
            width: 1,
            height: 2,
            stride: 8,
            data: &[1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0],
        };
        assert_eq!(dib_size(img).unwrap(), size_of::<BITMAPINFOHEADER>() + 8);
        let mut pixels = [0; 8];
        write_pixels(img, &mut pixels);
        assert_eq!(pixels, [4, 5, 6, 255, 1, 2, 3, 255]);
        assert!(dib_size(BgrxView { data: &[], ..img }).is_err());
        assert!(dib_size(BgrxView { height: 0, ..img }).is_err());
        assert!(
            dib_size(BgrxView {
                width: u32::MAX,
                height: u32::MAX,
                ..img
            })
            .is_err()
        );
    }

    #[test]
    fn selected_text_round_trips_with_windows_line_endings() {
        let units = clipboard_text("Я\nA\r\n🚀").unwrap();
        assert_eq!(String::from_utf16(&units).unwrap(), "Я\r\nA\r\n🚀\0");
        assert_eq!(paste_text(&units), "Я\nA\n🚀");
        assert!(clipboard_text("a\0b").is_err());
    }

    #[test]
    fn paste_stops_at_nul_and_preserves_unicode() {
        let text: Vec<_> = "Текст: A!\r\n🚀\0ignore".encode_utf16().collect();
        assert_eq!(paste_text(&text), "Текст: A!\n🚀");
        assert_eq!(paste_text(&[0x41, 0x42]), "AB");
    }
}
