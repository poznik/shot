//! A second process checks both DIBs and the native bitmap, one pixel at a time.
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5};

use super::{Result, pixel};

pub(super) fn check(w: u32, h: u32, frame: u8) -> Result<()> {
    for attempt in 0..=20 {
        match unsafe { OpenClipboard(None) } {
            Ok(()) => break,
            Err(e) if attempt == 20 => return Err(e.into()),
            _ => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    let result = check_open(w, h, frame);
    unsafe { CloseClipboard()? };
    result
}

fn check_open(w: u32, h: u32, frame: u8) -> Result<()> {
    for (name, format) in [("CF_DIB", CF_DIB), ("CF_DIBV5", CF_DIBV5)] {
        let handle = unsafe { GetClipboardData(format.0.into())? };
        let mem = HGLOBAL(handle.0);
        let size = unsafe { GlobalSize(mem) };
        if size < size_of::<BITMAPINFOHEADER>() || size > (w * h * 4) as usize + 65536 {
            return Err(format!("invalid {name} allocation {size}").into());
        }
        let ptr = unsafe { GlobalLock(mem) }.cast::<u8>();
        if ptr.is_null() {
            return Err("cannot lock DIB".into());
        }
        let checked = verify_dib(
            unsafe { std::slice::from_raw_parts(ptr, size) },
            w,
            h,
            frame,
        );
        let _ = unsafe { GlobalUnlock(mem) };
        let (bpp, opaque) = checked?;
        if opaque != (w * h) as usize {
            return Err(format!("{name}: unexpected transparent pixels").into());
        }
        println!(
            "read pid={} frame={frame} {name} bytes={size} bpp={bpp} opaque={opaque} pixels=OK",
            std::process::id()
        );
    }

    let handle = unsafe { GetClipboardData(CF_BITMAP.0.into())? };
    let mut bm = BITMAP::default();
    let len = size_of::<BITMAP>() as i32;
    if unsafe { GetObjectW(HGDIOBJ(handle.0), len, Some((&raw mut bm).cast())) } != len
        || bm.bmWidth != w as i32
        || bm.bmHeight != h as i32
    {
        return Err("invalid bitmap dimensions".into());
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bytes = vec![0u8; (w * h * 4) as usize];
    let lines = unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return Err("GetDC failed".into());
        }
        let lines = GetDIBits(
            dc,
            HBITMAP(handle.0),
            0,
            h,
            Some(bytes.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        lines
    };
    if lines != h as i32 {
        return Err("incomplete GetDIBits".into());
    }
    let opaque = compare(&bytes, w, h, 4, false, frame)?;
    println!(
        "read pid={} frame={frame} CF_BITMAP bpp={} opaque={opaque} pixels=OK",
        std::process::id(),
        bm.bmBitsPixel
    );
    Ok(())
}

fn verify_dib(data: &[u8], w: u32, h: u32, frame: u8) -> Result<(u16, usize)> {
    let header = size_of::<BITMAPINFOHEADER>();
    let info = unsafe {
        data[..header]
            .as_ptr()
            .cast::<BITMAPINFOHEADER>()
            .read_unaligned()
    };
    if (info.biSize as usize) < header
        || info.biWidth != w as i32
        || info.biHeight.unsigned_abs() != h
        || !matches!(info.biBitCount, 24 | 32)
        || info.biPlanes != 1
        || info.biClrUsed != 0
        || ![BI_RGB.0, BI_BITFIELDS.0].contains(&info.biCompression)
    {
        return Err(format!("unexpected DIB {info:?}").into());
    }
    let mut start = info.biSize as usize;
    if info.biCompression == BI_BITFIELDS.0 {
        if data.get(header..header + 12) != Some(&[0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0]) {
            return Err("unexpected color masks".into());
        }
        start = start.max(header + 12);
    }
    let bytes = data.get(start..).ok_or("short DIB header")?;
    let count = compare(
        bytes,
        w,
        h,
        usize::from(info.biBitCount / 8),
        info.biHeight > 0,
        frame,
    )?;
    Ok((info.biBitCount, count))
}

fn compare(bytes: &[u8], w: u32, h: u32, bpp: usize, bottom_up: bool, frame: u8) -> Result<usize> {
    let row = w as usize * bpp;
    let stride = row.next_multiple_of(4);
    if bytes.len() < stride * h as usize {
        return Err("short pixel buffer".into());
    }
    let mut opaque = 0;
    for y in 0..h {
        let start = (if bottom_up { h - 1 - y } else { y }) as usize * stride;
        for (x, px) in bytes[start..start + row].chunks_exact(bpp).enumerate() {
            if px[..3] != pixel(x as u32, y, frame) {
                return Err(format!("wrong RGB at ({x},{y}) in frame {frame}").into());
            }
            if bpp == 3 || px[3] == 255 {
                opaque += 1;
            }
        }
    }
    Ok(opaque)
}
