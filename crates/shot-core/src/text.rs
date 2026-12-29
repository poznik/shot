//! One-line text in the embedded Inter (`assets/fonts`, built by `tools/fonts.py`).
//!
//! Run `python tools/fonts.py` (fontTools) after changing the two TTF subsets. Only the
//! generated metrics and contours are embedded; tiny-skia fills them. There is no shaping
//! or kerning. Digits are tabular. The macOS modifier signs missing in Inter are drawn
//! here as strokes (`docs/design/settings.md`, "Hotkey caps").

use std::sync::OnceLock;

use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use crate::icons::add_path_data;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    SemiBold,
}

/// A type token: font size and line height in logical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeStyle {
    pub weight: Weight,
    pub size: f32,
    pub line_height: f32,
}

/// The UI's Latin and Cyrillic letters fit here. Precompute their indexes so measuring
/// each line does not require a binary search per letter.
const FAST_RANGE: usize = 0x460;

/// Fixed tables produced by tools/fonts.py, split at compile time. The index is sorted by
/// Unicode code point and holds the advance and the half-open point range for each glyph.
struct Font {
    em: f32,
    ascent: f32,
    descent: f32,
    stem: f32,
    fast: [u16; FAST_RANGE],
    index: &'static [[u8; 8]],
    points: &'static [[u8; 4]],
}

impl Font {
    const fn new(data: &'static [u8]) -> Self {
        let (header, data) = data.split_at(12);
        let h = header.as_chunks::<2>().0;
        let count = u16::from_le_bytes(h[0]) as usize;
        let (index, points) = data.split_at(count * 8);
        let index = index.as_chunks::<8>().0;
        let (points, tail) = points.as_chunks::<4>();
        assert!(count > 0 && tail.is_empty());
        assert!(u16::from_le_bytes(h[4]) as f32 == CAP_HEIGHT);
        let mut fast = [0; FAST_RANGE];
        let mut prev = 0;
        let mut i = 0;
        while i < count {
            let [a, b, _, _, c, d, e, f] = index[i];
            let code = u16::from_le_bytes([a, b]) as usize;
            let start = u16::from_le_bytes([c, d]) as usize;
            let end = u16::from_le_bytes([e, f]) as usize;
            assert!(if i == 0 { code == 0 } else { code > prev });
            assert!(start <= end && end <= points.len());
            if code < FAST_RANGE {
                fast[code] = i as u16;
            }
            prev = code;
            i += 1;
        }
        Self {
            em: u16::from_le_bytes(h[1]) as f32,
            ascent: i16::from_le_bytes(h[2]) as f32,
            descent: i16::from_le_bytes(h[3]) as f32,
            stem: u16::from_le_bytes(h[5]) as f32,
            fast,
            index,
            points,
        }
    }

    fn lookup(&self, c: char) -> Option<usize> {
        if let Some(&i) = self.fast.get(c as usize) {
            return (i != 0).then_some(usize::from(i));
        }
        let code = u16::try_from(c as u32).ok()?;
        self.index
            .binary_search_by_key(&code, |r| u16::from_le_bytes([r[0], r[1]]))
            .ok()
    }

    fn glyph(&self, c: char) -> Glyph {
        let i = match self.lookup(c) {
            Some(i) => i,
            None if let Some(sign) = Sign::of(c) => return Glyph::Sign(sign),
            None => 0, // .notdef, including characters outside the BMP
        };
        let [_, _, a, b, c, d, e, f] = self.index[i];
        let start = usize::from(u16::from_le_bytes([c, d]));
        let end = usize::from(u16::from_le_bytes([e, f]));
        Glyph::Font {
            advance: f32::from(u16::from_le_bytes([a, b])),
            points: &self.points[start..end],
        }
    }
}

fn font(weight: Weight) -> &'static Font {
    static FONTS: [Font; 2] = [
        Font::new(include_bytes!("../assets/fonts/Inter-Regular.bin")),
        Font::new(include_bytes!("../assets/fonts/Inter-SemiBold.bin")),
    ];
    &FONTS[weight as usize]
}

/// Whether the embedded font or a drawn modifier sign can represent this character.
pub(crate) fn supports(weight: Weight, c: char) -> bool {
    font(weight).lookup(c).is_some() || Sign::of(c).is_some()
}

/// A sign Inter has no glyph for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sign {
    Control,
    Option,
    Shift,
    Command,
}

const SIGNS: [Sign; 4] = [Sign::Control, Sign::Option, Sign::Shift, Sign::Command];

/// Inter's cap height in font units: the signs stand on the baseline and reach it.
const CAP_HEIGHT: f32 = 1490.0;
/// Space on each side of a sign, in font units.
const SIGN_BEARING: f32 = 100.0;

impl Sign {
    fn of(c: char) -> Option<Sign> {
        match c {
            '\u{2303}' => Some(Sign::Control),
            '\u{2325}' => Some(Sign::Option),
            '\u{21E7}' => Some(Sign::Shift),
            '\u{2318}' => Some(Sign::Command),
            _ => None,
        }
    }

    /// The center line as SVG path data in font units, y down from the cap height, and the width
    /// it takes with the stroke.
    fn shape(self) -> (&'static str, f32) {
        match self {
            Sign::Control => ("M 140 700 L 560 120 L 980 700", 1120.0),
            Sign::Option => (
                "M 140 120 L 510 120 L 880 1370 L 1280 1370 M 910 120 L 1280 120",
                1420.0,
            ),
            Sign::Shift => (
                "M 710 120 L 1280 690 L 1000 690 L 1000 1370 L 420 1370 L 420 690 L 140 690 Z",
                1420.0,
            ),
            // A square with a loop at each corner: lines through the corners, three quarters of
            // a circle around each.
            Sign::Command => (
                "M 584 524 L 584 302 A 222 222 0 1 0 362 524 L 1249 524 A 222 222 0 1 0 1027 302 \
                 L 1027 1189 A 222 222 0 1 0 1249 967 L 362 967 A 222 222 0 1 0 584 1189 Z",
                1611.0,
            ),
        }
    }

    fn advance(self) -> f32 {
        self.shape().1 + 2.0 * SIGN_BEARING
    }

    /// The filled outline in the units of `shape`, stroked as thick as the stems of `weight`;
    /// the outlines of `⇧` and `⌘` thinner, or they fill up.
    fn outline(self, weight: Weight) -> &'static Path {
        static OUTLINES: OnceLock<[Vec<Path>; 2]> = OnceLock::new();
        let outlines = OUTLINES.get_or_init(|| {
            [Weight::Regular, Weight::SemiBold].map(|weight| {
                let stem = font(weight).stem;
                SIGNS
                    .iter()
                    .map(|sign| {
                        let mut pb = PathBuilder::new();
                        add_path_data(&mut pb, sign.shape().0).expect("sign path parses");
                        let stroke = Stroke {
                            width: match sign {
                                Sign::Shift | Sign::Command => stem * 0.7,
                                Sign::Control | Sign::Option => stem,
                            },
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Stroke::default()
                        };
                        let center = pb.finish().expect("sign path is not empty");
                        center.stroke(&stroke, 1.0).expect("sign strokes")
                    })
                    .collect()
            })
        });
        let i = SIGNS.iter().position(|s| *s == self).unwrap_or(0);
        &outlines[weight as usize][i]
    }
}

/// What a character is drawn with: Inter's glyph, or one of the signs where Inter has none.
enum Glyph {
    Font {
        advance: f32,
        points: &'static [[u8; 4]],
    },
    Sign(Sign),
}

/// Advance width of `text` in font units.
fn advance_units(font: &Font, text: &str) -> f32 {
    text.chars()
        .map(|c| match font.glyph(c) {
            Glyph::Font { advance, .. } => advance,
            Glyph::Sign(sign) => sign.advance(),
        })
        .sum()
}

/// Physical px per font unit.
fn units(font: &Font, style: TypeStyle, scale: f32) -> f32 {
    style.size * scale / font.em
}

/// Advance width of `text` in physical px.
pub fn width(style: TypeStyle, scale: f32, text: &str) -> f32 {
    let font = font(style.weight);
    advance_units(font, text) * units(font, style, scale)
}

/// Fills `text` into `pixmap` with its line box's top-left corner at (`x`, `top`), the baseline
/// snapped to a whole pixel. Returns the pen position after the last glyph.
pub fn draw(
    pixmap: &mut Pixmap,
    style: TypeStyle,
    scale: f32,
    text: &str,
    x: f32,
    top: f32,
    paint: &Paint,
) -> f32 {
    let font = font(style.weight);
    let k = units(font, style, scale);
    let ascent = font.ascent * k;
    let descent = font.descent * k;
    let half_leading = (style.line_height * scale - (ascent - descent)) / 2.0;
    let baseline = (top + half_leading + ascent).round();

    let mut path = PathBuilder::new();
    let pen = push_text(&mut path, style.weight, k, text, x, baseline);
    if let Some(path) = path.finish() {
        pixmap.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
    }
    pen
}

/// Appends the outlines of `text`, `k` px per font unit, its baseline starting at (`x`,
/// `baseline`). Returns the pen position after the last glyph.
fn push_text(
    path: &mut PathBuilder,
    weight: Weight,
    k: f32,
    text: &str,
    x: f32,
    baseline: f32,
) -> f32 {
    let font = font(weight);
    let mut pen = x;
    for c in text.chars() {
        match font.glyph(c) {
            Glyph::Font { advance, points } => {
                add_outline(path, points, pen, baseline, k);
                pen += advance * k;
            }
            Glyph::Sign(sign) => {
                let t = Transform::from_row(
                    k,
                    0.0,
                    0.0,
                    k,
                    pen + SIGN_BEARING * k,
                    baseline - CAP_HEIGHT * k,
                );
                if let Some(outline) = sign.outline(weight).clone().transform(t) {
                    path.push_path(&outline);
                }
                pen += sign.advance() * k;
            }
        }
    }
    pen
}

/// Advance width of `text` at `size` physical px.
pub fn advance(weight: Weight, size: f32, text: &str) -> f32 {
    let font = font(weight);
    advance_units(font, text) * size / font.em
}

/// Height of capitals and digits above the baseline at `size` px: what centers a label
/// vertically.
pub fn cap_height(weight: Weight, size: f32) -> f32 {
    CAP_HEIGHT * (size / font(weight).em)
}

/// The outline of `text` at `size` px, its baseline starting at (`x`, `baseline`) and not snapped
/// to pixels: for drawing through a transform, as annotations are.
pub fn outline(weight: Weight, size: f32, text: &str, x: f32, baseline: f32) -> Option<Path> {
    let font = font(weight);
    let k = size / font.em;
    let mut path = PathBuilder::new();
    push_text(&mut path, weight, k, text, x, baseline);
    path.finish()
}

/// Points are signed coordinates in half font units, with the operation in the low two
/// bits of x. A new move closes the previous contour. Inter has only quadratic curves.
fn add_outline(path: &mut PathBuilder, points: &[[u8; 4]], pen: f32, baseline: f32, k: f32) {
    let mut control = (0.0, 0.0);
    let k = k * 0.5;
    for (i, &[a, b, c, d]) in points.iter().enumerate() {
        let tagged = i16::from_le_bytes([a, b]);
        let x = pen + f32::from(tagged >> 2) * k;
        let y = baseline - f32::from(i16::from_le_bytes([c, d])) * k;
        match tagged & 3 {
            0 => {
                if i > 0 {
                    path.close();
                }
                path.move_to(x, y);
            }
            1 => path.line_to(x, y),
            2 => control = (x, y),
            _ => path.quad_to(control.0, control.1, x, y),
        }
    }
    if !points.is_empty() {
        path.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::{Key, Os, modifier_caps};
    use crate::theme::TYPE_LABEL;

    #[test]
    fn caption_lines_and_shortcuts_keep_their_inter_metrics() {
        // Reference widths in font units from the two TTF subsets. A line break in a
        // caption starts a fresh line with its own advance.
        for (weight, expected) in [
            (Weight::Regular, [5908, 7569, 8908]),
            (Weight::SemiBold, [5937, 7776, 8900]),
        ] {
            for (text, units) in ["Шаг 4", "Готово!", "⌃⌥⇧⌘F2"].into_iter().zip(expected)
            {
                for size in [8.0, 24.0, 48.0, 256.0] {
                    assert_eq!(advance(weight, size, text), units as f32 * size / 2048.0);
                }
            }
            // A non-BMP character must not alias a supported Cyrillic letter (U+0410).
            assert_eq!(advance(weight, 2048.0, "\u{10410}"), 1344.0);
            assert!(outline(weight, 24.0, "\u{10410}", 0.0, 0.0).is_none());
        }
    }

    #[test]
    fn generated_glyphs_have_complete_quadratic_contours() {
        for weight in [Weight::Regular, Weight::SemiBold] {
            let font = font(weight);
            for (i, row) in font.index.iter().enumerate().skip(1) {
                let c = char::from_u32(u16::from_le_bytes([row[0], row[1]]).into()).unwrap();
                assert_eq!(font.lookup(c), Some(i));
                let Glyph::Font { points, .. } = font.glyph(c) else {
                    panic!("expected embedded glyph for {c:?}");
                };
                let mut control = false;
                for (j, point) in points.iter().enumerate() {
                    let op = point[0] & 3;
                    assert!(j > 0 || op == 0, "missing initial move for {c:?}");
                    assert_eq!(op == 3, control, "incomplete quadratic for {c:?}");
                    control = op == 2;
                }
                assert!(!control, "missing quadratic endpoint for {c:?}");
            }
        }
    }

    #[test]
    fn every_character_of_a_hotkey_is_drawn() {
        for os in [Os::Windows, Os::MacOs] {
            let mut text = modifier_caps([true; 4], os).concat();
            for key in Key::all() {
                text.push_str(&key.name());
            }
            for weight in [Weight::Regular, Weight::SemiBold] {
                let f = font(weight);
                for c in text.chars() {
                    assert!(
                        f.lookup(c).is_some() || Sign::of(c).is_some(),
                        "{c:?} is missing"
                    );
                }
            }
        }
    }

    #[test]
    fn signs_stay_in_their_box_and_ink() {
        for weight in [Weight::Regular, Weight::SemiBold] {
            for sign in SIGNS {
                let b = sign.outline(weight).bounds();
                let width = sign.shape().1;
                assert!(
                    b.left() >= 0.0
                        && b.right() <= width
                        && b.top() >= -40.0
                        && b.bottom() <= CAP_HEIGHT + 40.0,
                    "{sign:?} {weight:?}: {b:?}"
                );
            }
        }
        for c in ['\u{2303}', '\u{2325}', '\u{21E7}', '\u{2318}'] {
            let text = c.to_string();
            let mut pixmap = Pixmap::new(40, 40).unwrap();
            let mut paint = Paint::default();
            paint.set_color_rgba8(0, 0, 0, 255);
            let pen = draw(&mut pixmap, TYPE_LABEL, 2.0, &text, 0.0, 0.0, &paint);
            assert_eq!(pen, width(TYPE_LABEL, 2.0, &text));
            let inked = pixmap.pixels().iter().filter(|p| p.alpha() > 128).count();
            assert!(inked > 20, "{c:?}: {inked}");
        }
    }

    #[test]
    fn capitals_are_about_three_quarters_of_the_size() {
        let cap = cap_height(Weight::SemiBold, 100.0);
        assert!((70.0..76.0).contains(&cap), "{cap}");
    }

    #[test]
    fn digits_are_tabular() {
        let w = width(TYPE_LABEL, 1.0, "0");
        for d in "123456789".chars() {
            assert_eq!(width(TYPE_LABEL, 1.0, &d.to_string()), w);
        }
        assert_eq!(width(TYPE_LABEL, 2.0, "1920"), 8.0 * w);
    }

    #[test]
    fn latin_cyrillic_and_signs_have_glyphs() {
        for weight in [Weight::Regular, Weight::SemiBold] {
            let f = font(weight);
            for c in "Space Esc Клик Протянуть область весь экран отмена 0123456789 × ·".chars()
            {
                assert!(f.lookup(c).is_some(), "{c:?} is missing");
            }
        }
    }
}
