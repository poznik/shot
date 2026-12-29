//! Windows.Media.Ocr, invoked only on the worker that owns this request.

use shot_core::image::BgrxView;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::HSTRING;

use crate::ocr::{RecognitionError, grayscale, languages};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: the guard lives on the calling thread, after a successful RoInitialize.
        unsafe { RoUninitialize() };
    }
}

impl From<windows::core::Error> for RecognitionError {
    fn from(_: windows::core::Error) -> Self {
        Self::Failed
    }
}

/// Read a captured region on a worker thread. An empty string means no text was found.
pub fn recognize(image: BgrxView<'_>) -> Result<String, RecognitionError> {
    // SAFETY: this is a worker thread. Balance both S_OK and S_FALSE after dropping WinRT objects.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _apartment = Apartment;
    let mut tags = Vec::new();
    // The projected IntoIterator unwraps First() and treats an error mid-stream
    // as end-of-input. Check each element explicitly, also for the result below.
    let languages_view = OcrEngine::AvailableRecognizerLanguages()?;
    for i in 0..languages_view.Size()? {
        tags.push(languages_view.GetAt(i)?.LanguageTag()?.to_string_lossy());
    }
    let tags = languages(tags)?;
    let mut gray = grayscale(image, OcrEngine::MaxImageDimension()?)?;
    let Some((width, height)) =
        trim_blank_margins(&mut gray, image.width as usize, image.height as usize)
    else {
        return Ok(String::new());
    };
    let writer = DataWriter::new()?;
    writer.WriteBytes(&gray[..width * height])?;
    drop(gray);
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        width as i32,
        height as i32,
    )?;
    // A Windows engine accepts one language. The Russian model also reads Latin text,
    // whereas English alone often converts Cyrillic to lookalike Latin characters.
    // Try the next installed model only if the first is unusable or finds no text.
    let mut empty = false;
    for tag in tags {
        if let Ok(text) = read(&bitmap, &tag) {
            if !text.trim().is_empty() {
                return Ok(text);
            }
            empty = true;
        }
    }
    if empty {
        Ok(String::new())
    } else {
        Err(RecognitionError::Failed)
    }
}

/// Windows OCR can miss whole lines on sparse 8K frames. Reduce its input only
/// if at least half the area is a perfectly uniform outer margin. Keep a border
/// for context, every differing sample at native resolution, and the original
/// BGRA frame untouched for review. grayscale() already checked dimensions.
fn trim_blank_margins(gray: &mut [u8], w: usize, h: usize) -> Option<(usize, usize)> {
    const PAD: usize = 32;
    if w.max(h) <= 4096 {
        return Some((w, h));
    }
    let bg = gray[0];
    let blank = vec![bg; w];
    let mut rows = gray.chunks_exact(w);
    let first = rows.position(|row| row != blank)?;
    let end = gray.chunks_exact(w).rposition(|row| row != blank)? + 1;
    let (mut left, mut right) = (w, 0);
    for row in gray[first * w..end * w].chunks_exact(w) {
        if row[..left] != blank[..left] {
            left = row[..left].iter().take_while(|&&v| v == bg).count();
        }
        if row[right..] != blank[right..] {
            right = w - row[right..].iter().rev().take_while(|&&v| v == bg).count();
        }
        if left == 0 && right == w {
            break;
        }
    }
    let x = left.saturating_sub(PAD);
    let y = first.saturating_sub(PAD);
    let width = w.min(right + PAD) - x;
    let height = h.min(end + PAD) - y;
    if width * height > gray.len() / 2 {
        return Some((w, h));
    }
    for i in 0..height {
        let start = (y + i) * w + x;
        gray.copy_within(start..start + width, i * width);
    }
    Some((width, height))
}

fn read(bitmap: &SoftwareBitmap, tag: &str) -> Result<String, RecognitionError> {
    let lang = Language::CreateLanguage(&HSTRING::from(tag))?;
    let engine = OcrEngine::TryCreateFromLanguage(&lang)?;
    let result = engine.RecognizeAsync(bitmap)?.join()?;
    let lines = result.Lines()?;
    read_lines(lines.Size()?, |i| lines.GetAt(i)?.Text())
}

/// Never publish a partial page or silently substitute malformed UTF-16.
fn read_lines(
    count: u32,
    mut line: impl FnMut(u32) -> windows::core::Result<HSTRING>,
) -> Result<String, RecognitionError> {
    let mut text = String::new();
    for i in 0..count {
        if i != 0 {
            text.push('\n');
        }
        let value = line(i)?;
        for ch in char::decode_utf16(value.iter().copied()) {
            let ch = ch.map_err(|_| RecognitionError::Failed)?;
            if ch == '\0' {
                return Err(RecognitionError::Failed);
            }
            text.push(ch);
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_large_frames_keep_even_single_level_differences_in_order() {
        for (w, h) in [(5000, 100), (100, 5000)] {
            let mut gray = vec![152; w * h];
            assert_eq!(trim_blank_margins(&mut gray, w, h), None);
            let start = (h / 2) * w + w / 2;
            gray[start] = 151;
            gray[start + 3] = 0;
            gray[start + 2 * w - 3] = 153;
            let source = gray.clone();
            let (width, height) = trim_blank_margins(&mut gray, w, h).unwrap();
            assert_eq!((width, height), (71, 67));
            for y in 0..height {
                let from = start + y * w - 32 * w - 35;
                assert_eq!(&gray[y * width..][..width], &source[from..][..width]);
            }
        }
    }

    #[test]
    fn large_frames_with_content_at_opposite_edges_keep_their_full_extent() {
        let (w, h) = (5000, 100);
        let mut gray = vec![255; w * h];
        gray[w - 1] = 0;
        gray[w * (h - 1)] = 0;
        let original = gray.clone();
        assert_eq!(trim_blank_margins(&mut gray, w, h), Some((w, h)));
        assert_eq!(gray, original);
        assert_eq!(trim_blank_margins(&mut [0; 9], 3, 3), Some((3, 3)));
    }

    #[test]
    fn line_read_errors_never_return_a_partial_review() {
        let lines = ["Путь  12", "", "Error 123 ✅"];
        assert_eq!(
            read_lines(3, |i| Ok(HSTRING::from(lines[i as usize]))).unwrap(),
            lines.join("\n")
        );
        let failed = read_lines(3, |i| {
            if i == 1 {
                Err(windows::core::Error::empty())
            } else {
                Ok(HSTRING::from("partial"))
            }
        });
        assert_eq!(failed, Err(RecognitionError::Failed));
        for bad in [&[0xd800u16][..], &[65, 0, 66]] {
            assert_eq!(
                read_lines(1, |_| Ok(HSTRING::from_wide(bad))),
                Err(RecognitionError::Failed)
            );
        }
    }
}
