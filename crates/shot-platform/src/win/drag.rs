//! Dragging a file out of a window, as from Explorer: the editor's drag-out button (SPEC §3.3).
//! The shell makes the data object of the file itself, so every drop target that takes files
//! from Explorer — a folder, the desktop, a chat — takes it from Shot too.

use std::cell::Cell;
use std::path::Path;

use shot_core::image::BgrxView;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    DROPEFFECT_COPY, DROPEFFECT_NONE, IDropSource, OleInitialize, ReleaseStgMedium,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_LBUTTON;
use windows::Win32::UI::Shell::{
    BHID_DataObject, CFSTR_PERFORMEDDROPEFFECT, CLSID_DragDropHelper, IDataObjectAsyncCapability,
    IDragSourceHelper, IShellItem, SHCreateItemFromParsingName, SHDRAGIMAGE, SHDoDragDrop,
};
use windows::core::{HSTRING, Interface};

use super::editor::pressed;

/// What the drag shows under the cursor: opaque BGRA rows, top first.
pub(super) struct DragImage {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl DragImage {
    pub(super) fn new(image: BgrxView) -> Self {
        let mut data = Vec::with_capacity(image.width as usize * image.height as usize * 4);
        for y in 0..image.height {
            for px in image.row(y).as_chunks::<4>().0 {
                data.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        DragImage {
            width: image.width,
            height: image.height,
            data,
        }
    }

    /// A bottom-up DIB section: the drag helper shows a top-down one upside down.
    fn bitmap(&self) -> windows::core::Result<HBITMAP> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width as i32,
                biHeight: self.height as i32,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)? };
        let row = self.width as usize * 4;
        let out = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), self.data.len()) };
        for (y, src) in self.data.chunks_exact(row).enumerate() {
            let to = (self.height as usize - 1 - y) * row;
            out[to..to + row].copy_from_slice(src);
        }
        Ok(bitmap)
    }
}

thread_local! {
    static OLE: Cell<bool> = const { Cell::new(false) };
}

/// Drags the file at `path` out of `hwnd` until it is dropped or dropped off, with `image` under
/// the cursor; true when a target took it, with what told so, for the log. Call it while the left button is down; it returns
/// once the drag is over. The file is copied, never moved: the original stays where it is.
pub(super) fn drag_file(
    hwnd: HWND,
    path: &Path,
    image: Option<&DragImage>,
) -> windows::core::Result<(bool, String)> {
    // Released before the drag got its turn: a drag would drop at once, on this window.
    if !pressed(VK_LBUTTON) {
        return Ok((false, "released before the drag".into()));
    }
    // Once per thread, kept: a drop target may still read the data object after the drag.
    if !OLE.get() {
        unsafe { OleInitialize(None)? };
        OLE.set(true);
    }
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None)? };
    let data: IDataObject = unsafe { item.BindToHandler(None, &BHID_DataObject)? };
    if let Some(image) = image {
        // No image is no reason to give up the drag: the shell shows the file's icon instead.
        let _ = set_image(&data, image);
    }
    let effect = unsafe { SHDoDragDrop(Some(hwnd), &data, None::<&IDropSource>, DROPEFFECT_COPY)? };
    // Explorer copies onto the desktop or a folder on a thread of its own, and then the drag
    // itself reports no effect: the copy under way, or the effect the target wrote into the data
    // object, tells that it took the file.
    let (copying, performed) = (copying(&data), performed(&data));
    let dropped = effect != DROPEFFECT_NONE || copying || performed;
    let how = format!(
        "effect {}, copying {copying}, performed {performed}",
        effect.0
    );
    Ok((dropped, how))
}

/// The drop target goes on reading the data object after the drag, on a thread of its own.
fn copying(data: &IDataObject) -> bool {
    data.cast::<IDataObjectAsyncCapability>()
        .and_then(|a| unsafe { a.InOperation() })
        .is_ok_and(|b| b.as_bool())
}

/// The drop target wrote a performed effect other than none into the data object.
fn performed(data: &IDataObject) -> bool {
    let format = unsafe { RegisterClipboardFormatW(CFSTR_PERFORMEDDROPEFFECT) };
    let Ok(cf) = u16::try_from(format) else {
        return false;
    };
    let request = FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let Ok(mut medium) = (unsafe { data.GetData(&request) }) else {
        return false;
    };
    let mut effect = DROPEFFECT_NONE.0;
    unsafe {
        if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            let h = medium.u.hGlobal;
            let p = GlobalLock(h).cast::<u32>();
            if !p.is_null() {
                if GlobalSize(h) >= size_of::<u32>() {
                    effect = p.read_unaligned();
                }
                let _ = GlobalUnlock(h);
            }
        }
        ReleaseStgMedium(&mut medium);
    }
    effect != DROPEFFECT_NONE.0
}

fn set_image(data: &IDataObject, image: &DragImage) -> windows::core::Result<()> {
    let helper: IDragSourceHelper =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)? };
    let bitmap = image.bitmap()?;
    let (w, h) = (image.width as i32, image.height as i32);
    let shdi = SHDRAGIMAGE {
        sizeDragImage: SIZE { cx: w, cy: h },
        // The cursor at the middle of the bottom edge: the image is carried above it.
        ptOffset: POINT { x: w / 2, y: h },
        hbmpDragImage: bitmap,
        crColorKey: COLORREF(0xFFFF_FFFF),
    };
    let result = unsafe { helper.InitializeFromBitmap(&shdi, data) };
    // The helper owns the bitmap only once it took it.
    if result.is_err() {
        let _ = unsafe { DeleteObject(bitmap.into()) };
    }
    result
}
