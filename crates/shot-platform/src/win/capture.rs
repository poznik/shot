//! Pixel buffers in GDI DIB sections, and screen capture into them with `BitBlt`.

use std::ptr::null_mut;

use shot_core::geom::Rect;
use shot_core::image::{BgrxMut, BgrxView};
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ROP_CODE,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::core::Error;

/// A 32-bit top-down DIB section with a memory DC, placed at `rect` of the virtual screen: a
/// captured monitor, or a canvas the overlay is drawn into. The memory belongs to the OS and goes
/// back to it on drop; the memory DC can be blitted from directly (no extra copy to paint it).
pub struct Bitmap {
    pub(crate) rect: Rect,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

// SAFETY: a bitmap has a single owner and GDI writes finish before the pixels are handed off.
// The worker reads the DIB, never the creating thread's screen DC.
unsafe impl Send for Bitmap {}

impl Bitmap {
    /// A bitmap of `rect`'s size. The OS hands out zeroed pages on first touch.
    pub fn new(rect: Rect) -> windows::core::Result<Self> {
        let max_pixels = (isize::MAX as usize).min(u32::MAX as usize) / 4;
        if rect.is_empty() || rect.area() > max_pixels as i64 {
            return Err(E_INVALIDARG.into());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: rect.width,
                biHeight: -rect.height, // negative: rows top to bottom
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::new(E_FAIL, "CreateCompatibleDC"));
            }
            let mut bits = null_mut();
            let bitmap = match CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let old = SelectObject(dc, bitmap.into());
            if old.is_invalid() || bits.is_null() {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bitmap.into());
                return Err(Error::new(E_FAIL, "Cannot select the DIB section"));
            }
            Ok(Self {
                rect,
                dc,
                bitmap,
                old,
                bits: bits as *mut u8,
            })
        }
    }

    /// Bounds of the allocation, fixed when the DIB was created.
    pub fn rect(&self) -> Rect {
        self.rect
    }

    fn stride(&self) -> usize {
        self.rect.width as usize * 4
    }

    pub fn view(&self) -> BgrxView<'_> {
        let stride = self.stride();
        // SAFETY: the DIB section is `stride * height` bytes and lives as long as `self`.
        let data =
            unsafe { std::slice::from_raw_parts(self.bits, stride * self.rect.height as usize) };
        BgrxView {
            width: self.rect.width as u32,
            height: self.rect.height as u32,
            stride,
            data,
        }
    }

    pub fn view_mut(&mut self) -> BgrxMut<'_> {
        let stride = self.stride();
        // SAFETY: as in `view`; `&mut self` makes the borrow unique.
        let data = unsafe {
            std::slice::from_raw_parts_mut(self.bits, stride * self.rect.height as usize)
        };
        BgrxMut {
            width: self.rect.width as u32,
            height: self.rect.height as u32,
            stride,
            data,
        }
    }

    /// Memory DC with the bitmap selected, for `BitBlt` into a window.
    pub fn dc(&self) -> HDC {
        self.dc
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Captures each rectangle of the virtual screen. `capture_blt` also asks GDI for layered windows;
/// under DWM they are in the composed image anyway, and the flag makes the cursor flicker.
pub fn capture_rects(rects: &[Rect], capture_blt: bool) -> windows::core::Result<Vec<Bitmap>> {
    let rop = if capture_blt {
        SRCCOPY | CAPTUREBLT
    } else {
        SRCCOPY
    };
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(Error::new(E_FAIL, "GetDC(screen)"));
        }
        let result = rects
            .iter()
            .map(|r| capture_rect(screen, *r, rop))
            .collect();
        ReleaseDC(None, screen);
        result
    }
}

unsafe fn capture_rect(screen: HDC, rect: Rect, rop: ROP_CODE) -> windows::core::Result<Bitmap> {
    let capture = Bitmap::new(rect)?;
    unsafe {
        BitBlt(
            capture.dc,
            0,
            0,
            rect.width,
            rect.height,
            Some(screen),
            rect.x,
            rect.y,
            rop,
        )?;
        // The CPU and the PNG worker read from the DIB directly. A successful BitBlt may
        // still be in the calling thread's GDI batch.
        if !GdiFlush().as_bool() {
            return Err(Error::new(E_FAIL, "GdiFlush(capture)"));
        }
    }
    Ok(capture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_bounds_never_reach_gdi() {
        for (w, h) in [(0, 1), (10, -1), (1, i32::MIN), (65536, 65536)] {
            assert!(Bitmap::new(Rect::new(0, 0, w, h)).is_err());
        }
    }

    #[test]
    fn surface_size_and_stride_match_the_allocation() {
        let rect = Rect::new(-100, 50, 5, 3);
        let mut bitmap = Bitmap::new(rect).unwrap();
        assert_eq!(bitmap.rect(), rect);
        bitmap.view_mut().data.fill(23);
        let view = bitmap.view();
        assert_eq!((view.stride, view.data.len()), (20, 60));
        assert_eq!(view.row(2), [23; 20]);
    }
}
