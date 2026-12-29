//! Shared input checks for the two local OCR engines. Neither errors nor diagnostics contain
//! captured pixels, recognized text or exception descriptions from the OS.

use std::fmt;

use shot_core::image::BgrxView;
use shot_core::{hotkey::Key as Hot, ui::Key};

/// A held key can repeat into a newly foregrounded review. Allow paging
/// to repeat, but require a new key press to publish text or close the form.
pub(crate) fn repeated_action(key: Key) -> bool {
    matches!(
        key,
        Key::Escape | Key::Hot(Hot::Char('C' | 'W') | Hot::Enter | Hot::Space)
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecognitionError {
    NoLanguage,
    InvalidImage,
    Failed,
}

impl fmt::Display for RecognitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoLanguage => "В системе нет распознавания для русского или английского языка",
            Self::InvalidImage => "Выберите меньшую область с текстом",
            Self::Failed => "Не удалось распознать текст",
        })
    }
}

impl std::error::Error for RecognitionError {}

/// Keep the OS's actual BCP-47 identifiers, including regional variants. One model per language.
pub(crate) fn languages(
    tags: impl IntoIterator<Item = String>,
) -> Result<Vec<String>, RecognitionError> {
    let mut ru = None;
    let mut en = None;
    for tag in tags {
        let code = tag.split('-').next().unwrap_or_default();
        if code.eq_ignore_ascii_case("ru") {
            ru.get_or_insert(tag);
        } else if code.eq_ignore_ascii_case("en") {
            en.get_or_insert(tag);
        }
    }
    if ru.is_none() && en.is_none() {
        return Err(RecognitionError::NoLanguage);
    }
    Ok(ru.into_iter().chain(en).collect())
}

/// One byte per pixel, without row padding or unselected neighbors of a crop. Both engines
/// accept Gray8. The limit fits a full 8K display and bounds intermediate image copies.
pub(crate) fn grayscale(
    image: BgrxView<'_>,
    max_dimension: u32,
) -> Result<Vec<u8>, RecognitionError> {
    const MAX_PIXELS: u64 = 32 * 1024 * 1024;
    let (w, h) = (image.width, image.height);
    let count = u64::from(w) * u64::from(h);
    if count == 0 || count > MAX_PIXELS || w.max(h) > max_dimension {
        return Err(RecognitionError::InvalidImage);
    }
    let row = w as usize * 4;
    let end = (h as usize - 1)
        .checked_mul(image.stride)
        .and_then(|n| n.checked_add(row));
    if image.stride < row || end.is_none_or(|n| n > image.data.len()) {
        return Err(RecognitionError::InvalidImage);
    }
    let mut gray = Vec::new();
    gray.try_reserve_exact(count as usize)
        .map_err(|_| RecognitionError::Failed)?;
    for y in 0..h {
        gray.extend(image.row(y).as_chunks::<4>().0.iter().map(|&[b, g, r, _]| {
            ((77 * u16::from(r) + 150 * u16::from(g) + 29 * u16::from(b) + 128) >> 8) as u8
        }));
    }
    Ok(gray)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shot_core::draw::Pixmap;
    use shot_core::text::{self, TypeStyle, Weight};

    #[test]
    fn a_held_key_cannot_copy_or_confirm_a_new_review() {
        for key in [Hot::Char('C'), Hot::Char('W'), Hot::Enter, Hot::Space] {
            assert!(repeated_action(Key::Hot(key)));
        }
        assert!(repeated_action(Key::Escape));
        assert!(!repeated_action(Key::Hot(Hot::PageDown)));
    }

    #[test]
    fn uses_only_locally_supported_languages() {
        let select = |tags: &[&str]| languages(tags.iter().map(|s| s.to_string()));
        assert_eq!(select(&[]), Err(RecognitionError::NoLanguage));
        assert_eq!(select(&["fr", "es-MX"]), Err(RecognitionError::NoLanguage));
        assert_eq!(
            select(&["en-GB", "en-US", "ru", "fr"]).unwrap(),
            ["ru", "en-GB"]
        );
        assert_eq!(select(&["EN-US"]).unwrap(), ["EN-US"]);
        assert_eq!(select(&["ru-RU"]).unwrap(), ["ru-RU"]);
    }

    #[test]
    fn ignores_padding_and_the_unused_fourth_byte() {
        let img = BgrxView {
            width: 1,
            height: 2,
            stride: 8,
            data: &[255, 255, 255, 0, 9, 8, 7, 6, 0, 0, 255, 255],
        };
        assert_eq!(grayscale(img, 2).unwrap(), [255, 77]);
        assert_eq!(grayscale(img, 1), Err(RecognitionError::InvalidImage));
        for bad in [
            BgrxView { width: 0, ..img },
            BgrxView { height: 0, ..img },
            BgrxView { stride: 3, ..img },
            BgrxView {
                stride: usize::MAX,
                ..img
            },
            BgrxView {
                data: &img.data[..11],
                ..img
            },
            BgrxView {
                width: u32::MAX,
                height: u32::MAX,
                ..img
            },
        ] {
            assert_eq!(
                grayscale(bad, u32::MAX),
                Err(RecognitionError::InvalidImage)
            );
        }
    }

    #[test]
    fn local_engine_reads_synthetic_pixels_without_a_window() {
        let mut sample = Pixmap::new(560, 180).unwrap();
        sample.data_mut().fill(255);
        let style = TypeStyle {
            weight: Weight::Regular,
            size: 44.0,
            line_height: 60.0,
        };
        for (text, top) in [("Error 12345", 20.0), ("Ошибка 67890", 95.0)] {
            text::draw(
                &mut sample,
                style,
                1.0,
                text,
                30.0,
                top,
                &Default::default(),
            );
        }
        let result = crate::sys::recognize(BgrxView {
            width: 503,
            height: sample.height(),
            stride: sample.width() as usize * 4,
            data: sample.data(),
        });
        // Windows Server (including some CI images) may have no OCR packs installed.
        #[cfg(windows)]
        if result == Err(RecognitionError::NoLanguage) {
            eprintln!("Windows has no local Russian or English OCR language pack");
            return;
        }
        let text = result.unwrap();
        assert!(text.contains("12345"), "synthetic result {text:?}");
        assert!(text.contains("67890"), "synthetic result {text:?}");
        assert!(text.contains('\n'), "synthetic result {text:?}");
    }
}
