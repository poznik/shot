//! A private, read-only review of the capture and the locally recognized text. Wrapping and
//! pagination affect only the view. Copy always takes the original string.

use std::fmt::Write as _;
use std::ops::Range;

use super::form::{Act, Form, Keyed, Kind, Slot};
use super::{Input, Key, widgets};
use crate::draw::{self, IntSize, Pixmap};
use crate::geom::{Point, Rect};
use crate::hotkey::Key as Hot;
use crate::image::{BgrxMut, BgrxView, Decoded};
use crate::text;
use crate::theme::{Palette, RADIUS_MD, TYPE_BODY, TYPE_CAPTION, TYPE_TITLE, scaled, stroke};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Idle,
    Redraw,
    Copy,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Previous,
    Next,
    Cancel,
    Copy,
}

impl Button {
    fn label(self) -> &'static str {
        match self {
            Self::Previous => "Назад",
            Self::Next => "Дальше",
            Self::Cancel => "Отмена",
            Self::Copy => "Скопировать весь текст",
        }
    }
}

pub struct Recognition {
    image: Pixmap,
    text: String,
    /// Only allocated when the UI font cannot faithfully display every character.
    readable: Option<String>,
    dark: bool,
    scale: f32,
    form: Form<Button>,
    left: Rect,
    right: Rect,
    thumbnail: Option<Pixmap>,
    zoom: Option<Point>,
    lines: Vec<Range<usize>>,
    per_page: usize,
    page: usize,
    failed: bool,
    canvas: Option<Pixmap>,
    /// The cached frame contains the thumbnail. Native zoom is composited afterwards.
    frame_valid: bool,
}

impl Recognition {
    /// Physical client size on a given screen.
    pub fn size(scale: f32, work: Rect) -> (u32, u32) {
        (
            scaled(900.0, scale).min(work.width).max(1) as u32,
            scaled(540.0, scale).min(work.height).max(1) as u32,
        )
    }

    pub fn new(image: Decoded, text: String, dark: bool) -> Option<Self> {
        let size = IntSize::from_wh(image.width, image.height)?;
        let image = Pixmap::from_vec(image.data, size)?;
        if text.trim().is_empty() || text.contains('\0') {
            return None;
        }
        Some(Self {
            image,
            readable: readable(&text),
            text,
            dark,
            scale: 1.0,
            form: Form::new(),
            left: Rect::default(),
            right: Rect::default(),
            thumbnail: None,
            zoom: None,
            lines: Vec::new(),
            per_page: 1,
            page: 0,
            failed: false,
            canvas: None,
            frame_valid: false,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn copy_failed(&mut self) {
        self.failed = true;
        self.frame_valid = false;
    }

    fn pages(&self) -> usize {
        self.lines.len().div_ceil(self.per_page).max(1)
    }

    fn show(&mut self, page: usize) {
        self.frame_valid = false;
        let last = self.pages() - 1;
        self.page = page.min(last);
        for slot in &mut self.form.slots {
            slot.enabled = match slot.id {
                Button::Previous => self.page > 0,
                Button::Next => self.page < last,
                _ => true,
            };
        }
    }

    fn resize(&mut self, width: u32, height: u32, scale: f32) {
        let anchor = self
            .lines
            .get(self.page * self.per_page)
            .map_or(0, |r| r.start);
        let (w, h) = (width as i32, height as i32);
        let s = scale.min(width as f32 / 560.0).min(height as f32 / 270.0);
        self.scale = s;
        let px = |x| scaled(x, s);
        let pad = px(20.0);
        let gap = px(16.0);
        let pane_w = (w - pad * 2 - gap) / 2;
        self.left = Rect::new(pad, px(52.0), pane_w, h - px(144.0));
        self.right = self.left.offset(pane_w + gap, 0);
        self.zoom = None;
        let inner = self.left.inflate(-px(10.0));
        let image = BgrxView {
            width: self.image.width(),
            height: self.image.height(),
            stride: self.image.width() as usize * 4,
            data: self.image.data(),
        };
        let fit = (inner.width as f32 / image.width as f32)
            .min(inner.height as f32 / image.height as f32)
            .min(2.0);
        let span = |n: u32| ((n as f32 * fit).round() as u32).max(1);
        self.thumbnail = draw::thumbnail(&image, span(image.width), span(image.height));

        let text = self.right.inflate(-px(14.0));
        self.lines = wrap(
            self.readable.as_deref().unwrap_or(&self.text),
            s,
            text.width as f32,
        );
        self.per_page = (text.height / px(TYPE_BODY.line_height).max(1)).max(1) as usize;
        let line = self
            .lines
            .partition_point(|r| r.start <= anchor)
            .saturating_sub(1);
        let button_h = px(widgets::BUTTON_H);
        let y = h - pad - button_h;
        let button = |id: Button, x: i32| {
            let primary = id == Button::Copy;
            let rect = Rect::new(x, y, widgets::button_width(id.label(), s), button_h);
            Slot::new(id, Kind::Button { primary }, rect)
        };
        let mut slots = Vec::new();
        if self.pages() > 1 {
            let prev = button(Button::Previous, pad);
            let next = button(Button::Next, prev.rect.right() + px(8.0));
            slots.extend([prev, next]);
        }
        let copy = button(
            Button::Copy,
            w - pad - widgets::button_width(Button::Copy.label(), s),
        );
        let cancel = button(
            Button::Cancel,
            copy.rect.x - px(8.0) - widgets::button_width(Button::Cancel.label(), s),
        );
        slots.extend([cancel, copy]);
        // The layout may remove navigation buttons or move Copy under the cursor.
        // Invalidate any press and keyboard focus from before the DPI change.
        self.form = Form::new();
        self.form.slots = slots;
        self.show(line / self.per_page);
    }

    pub fn event(&mut self, input: Input) -> Action {
        let button = match input {
            Input::Close
            | Input::Key {
                key: Key::Escape, ..
            } => return Action::Close,
            Input::Resize {
                width,
                height,
                scale,
            } => {
                self.resize(width, height, scale);
                return Action::Redraw;
            }
            Input::Theme { dark } => {
                self.dark = dark;
                self.frame_valid = false;
                return Action::Redraw;
            }
            Input::Key {
                key: Key::Hot(Hot::Char('C')),
                mods,
            } if (mods.ctrl || (cfg!(target_os = "macos") && mods.meta))
                && !(mods.ctrl && mods.meta)
                && !mods.shift
                && !mods.alt =>
            {
                return Action::Copy;
            }
            Input::Key { key, mods } => match self.form.key(key, mods) {
                Keyed::Used(Some(Act::Press(button))) => button,
                Keyed::Used(_) => {
                    self.frame_valid = false;
                    return Action::Redraw;
                }
                Keyed::Unused if mods.plain() => match key {
                    Key::Hot(Hot::Right | Hot::Down | Hot::PageDown) => Button::Next,
                    Key::Hot(Hot::Left | Hot::Up | Hot::PageUp) => Button::Previous,
                    Key::Hot(Hot::Home | Hot::End) => {
                        self.show(if key == Key::Hot(Hot::Home) {
                            0
                        } else {
                            self.pages() - 1
                        });
                        return Action::Redraw;
                    }
                    _ => return Action::Idle,
                },
                Keyed::Unused => return Action::Idle,
            },
            Input::KeyUp { .. } => return Action::Idle,
            _ => {
                let state = |f: &Form<Button>| (f.hover, f.pressed, f.focus, f.ring);
                let before = state(&self.form);
                let zoom = self.zoom;
                match input {
                    Input::Down { x, y }
                        if self.can_zoom() && self.left.contains(x as i32, y as i32) =>
                    {
                        self.zoom = Some(Point::new(x as i32, y as i32));
                    }
                    Input::Move { x, y } if self.zoom.is_some() => {
                        self.zoom = Some(self.left.clamp(Point::new(x as i32, y as i32)));
                    }
                    Input::Up { .. } | Input::Blur => self.zoom = None,
                    _ => {}
                }
                let act = self.form.pointer(input);
                if matches!(input, Input::Down { .. } | Input::Blur) {
                    // Enter/Space can confirm only a visibly focused keyboard action.
                    // A canceled pointer press must not leave an invisible Copy target.
                    self.form.focus = None;
                    self.form.ring = false;
                }
                let changed = before != state(&self.form);
                if changed {
                    self.frame_valid = false;
                }
                match act {
                    Some(Act::Press(button)) => button,
                    _ if !changed && zoom == self.zoom => {
                        return Action::Idle;
                    }
                    _ => return Action::Redraw,
                }
            }
        };
        match button {
            Button::Cancel => return Action::Close,
            Button::Copy => return Action::Copy,
            Button::Previous => self.show(self.page.saturating_sub(1)),
            Button::Next => self.show(self.page + 1),
        }
        Action::Redraw
    }

    fn can_zoom(&self) -> bool {
        self.thumbnail
            .as_ref()
            .is_some_and(|p| p.width() < self.image.width() || p.height() < self.image.height())
    }

    fn image_position(&self, thumb: &Pixmap) -> (Rect, i32, i32) {
        let target = self.left.inflate(-scaled(10.0, self.scale));
        let x = target.x + (target.width - thumb.width() as i32) / 2;
        let y = target.y + (target.height - thumb.height() as i32) / 2;
        (target, x, y)
    }

    fn draw_zoom(&self, dst: &mut BgrxMut<'_>) {
        if let (Some(mouse), Some(thumb)) = (self.zoom, self.thumbnail.as_ref()) {
            let (target, x, y) = self.image_position(thumb);
            // Hold to inspect at native resolution. Reaching either edge of the thumbnail
            // must also reveal the first or last pixel of an arbitrarily wide capture.
            let offset = |point: i32, start: i32, size: u32, room: i32, actual: u32| {
                let span = room - actual as i32;
                let ratio =
                    ((point - start) as f32 / size.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0);
                if span >= 0 {
                    span / 2
                } else {
                    (ratio * span as f32).round() as i32
                }
            };
            let x = target.x + offset(mouse.x, x, thumb.width(), target.width, self.image.width());
            let y = target.y
                + offset(
                    mouse.y,
                    y,
                    thumb.height(),
                    target.height,
                    self.image.height(),
                );
            // Both buffers are opaque BGRA. Copy only the visible rows; the
            // 1:1 image covers the whole thumbnail, even for narrow strips.
            let bounds = Rect::new(0, 0, dst.width as i32, dst.height as i32);
            let shown = Rect::new(x, y, self.image.width() as i32, self.image.height() as i32);
            let Some(clip) = target.intersect(&shown).and_then(|r| r.intersect(&bounds)) else {
                return;
            };
            for row in clip.y..clip.bottom() {
                let i =
                    ((row - y) as usize * self.image.width() as usize + (clip.x - x) as usize) * 4;
                let data = dst.span(row, clip.x, clip.right());
                data.copy_from_slice(&self.image.data()[i..i + data.len()]);
            }
        }
    }

    pub fn draw(&mut self, dst: &mut BgrxMut<'_>) {
        let p = Palette::of(self.dark);
        if self.frame_valid
            && let Some(base) = &self.canvas
            && (base.width(), base.height()) == (dst.width, dst.height)
        {
            widgets::present(dst, base, p);
            self.draw_zoom(dst);
            return;
        }
        let Some(mut out) = widgets::canvas(&mut self.canvas, dst.width, dst.height, p) else {
            return;
        };
        let s = self.scale;
        for (pane, title, fill) in [
            (self.left, "Оригинал", p.surface_sunken),
            (self.right, "Распознанный текст", p.surface_raised),
        ] {
            widgets::label(
                &mut out,
                TYPE_TITLE,
                s,
                title,
                pane.x,
                scaled(20.0, s),
                p.text_primary,
            );
            let a = widgets::area(pane);
            draw::fill_round_rect(&mut out, a, RADIUS_MD * s, fill);
            draw::border_inside(
                &mut out,
                a,
                RADIUS_MD * s,
                stroke(1.0, s) as f32,
                p.border_default,
            );
        }
        if let Some(thumb) = &self.thumbnail {
            let (_, x, y) = self.image_position(thumb);
            widgets::sprite(&mut out, thumb, x, y);
        }
        let text = self.right.inflate(-scaled(14.0, s));
        let first = self.page * self.per_page;
        for (i, line) in self
            .lines
            .iter()
            .skip(first)
            .take(self.per_page)
            .enumerate()
        {
            let y = text.y + i as i32 * scaled(TYPE_BODY.line_height, s);
            widgets::label(
                &mut out,
                TYPE_BODY,
                s,
                &self.readable.as_deref().unwrap_or(&self.text)[line.clone()],
                text.x,
                y,
                p.text_primary,
            );
        }
        let y = self.left.bottom() + scaled(if self.readable.is_some() { 3. } else { 9. }, s);
        if self.readable.is_some() {
            widgets::label(
                &mut out,
                TYPE_CAPTION,
                s,
                "Коды [U+…] видны только здесь. Скопируются исходные символы.",
                self.left.x,
                y + scaled(TYPE_BODY.line_height, s),
                p.text_secondary,
            );
        }
        if self.failed {
            widgets::label(
                &mut out,
                TYPE_BODY,
                s,
                "Не удалось скопировать. Повторите попытку.",
                self.left.x,
                y,
                p.danger,
            );
        } else if self.can_zoom() {
            widgets::label(
                &mut out,
                TYPE_BODY,
                s,
                "Нажмите на снимок и удерживайте",
                self.left.x,
                y,
                p.text_secondary,
            );
        }
        if self.pages() > 1 {
            let label = format!("Страница {} из {}", self.page + 1, self.pages());
            let x = self.right.right() - text::width(TYPE_BODY, s, &label).ceil() as i32;
            widgets::label(&mut out, TYPE_BODY, s, &label, x, y, p.text_secondary);
        }
        for slot in &self.form.slots {
            widgets::button(
                &mut out,
                slot.rect,
                slot.id.label(),
                slot.id == Button::Copy,
                self.form.look(slot.id),
                p,
                s,
            );
        }
        widgets::present(dst, &out, p);
        self.draw_zoom(dst);
        self.canvas = Some(out);
        self.frame_valid = true;
    }
}

/// Inter's missing glyph is blank. Make unsupported and invisible characters
/// auditable without substituting anything in the string sent to the clipboard.
fn readable(text: &str) -> Option<String> {
    let mut display: Option<String> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let line_break = c == '\n' || (c == '\r' && chars.peek().is_some_and(|&(_, c)| c == '\n'));
        let invisible = matches!(
            c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}'
        );
        if line_break
            || c == ' '
            || (!c.is_control()
                && !c.is_whitespace()
                && !invisible
                && text::supports(TYPE_BODY.weight, c))
        {
            if let Some(s) = &mut display {
                s.push(c);
            }
        } else {
            let s = display.get_or_insert_with(|| text[..i].to_owned());
            write!(s, "[U+{:04X}]", c as u32).unwrap();
        }
    }
    display
}

/// Keep explicit line breaks, including blank lines. Long identifiers without whitespace must
/// also be visible in full. Ranges refer to UTF-8 boundaries in the displayed text.
fn wrap(text: &str, scale: f32, room: f32) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut offset = 0;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let mut start = 0;
        let mut width = 0.0;
        let mut boundary = None;
        for (i, c) in line.char_indices() {
            let advance = text::width(TYPE_BODY, scale, c.encode_utf8(&mut [0; 4]));
            while i > start && width + advance > room {
                let split = boundary.take().unwrap_or(i);
                lines.push(offset + start..offset + split);
                start = split;
                width = text::width(TYPE_BODY, scale, &line[start..i]);
            }
            width += advance;
            if c.is_whitespace() {
                boundary = Some(i + c.len_utf8());
            }
        }
        lines.push(offset + start..offset + line.len());
        offset += raw.len() + 1;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Mods;

    fn model(text: &str) -> Recognition {
        let image = Decoded {
            width: 800,
            height: 100,
            data: vec![255; 800 * 100 * 4],
            dpi: None,
        };
        let mut m = Recognition::new(image, text.to_owned(), false).unwrap();
        m.resize(720, 340, 1.0);
        m
    }

    fn key(k: Hot) -> Input {
        Input::Key {
            key: Key::Hot(k),
            mods: Mods::default(),
        }
    }

    #[test]
    fn canceled_click_or_blur_leaves_no_hidden_copy_action() {
        let mut m = model("Проверка");
        let r = m.form.slot(Button::Copy).unwrap().rect;
        let (x, y) = (r.x as f32 + 5., r.y as f32 + 5.);
        for cancel in [
            Input::Up { x: 3., y: 3. },
            Input::Blur,
            Input::Resize {
                width: 720,
                height: 340,
                scale: 1.,
            },
        ] {
            m.event(Input::Down { x, y });
            assert_ne!(m.event(cancel), Action::Copy);
            assert_ne!(m.event(Input::Up { x, y }), Action::Copy);
            for k in [Hot::Enter, Hot::Space] {
                assert_eq!(m.event(key(k)), Action::Idle);
            }
        }
        // Keyboard access still works when Copy actually has the visible focus ring.
        m.event(key(Hot::Tab));
        m.event(key(Hot::Tab));
        assert!(m.form.ring);
        assert_eq!(m.event(key(Hot::Enter)), Action::Copy);
        m.event(Input::Blur);
        assert_eq!(m.event(key(Hot::Enter)), Action::Idle);
    }

    #[test]
    fn unsupported_and_invisible_characters_are_shown_but_copied_unchanged() {
        let original = "Привет\t🙂\u{200B}\u{202e}ABC\r\n\nТест";
        let m = model(original);
        assert_eq!(m.text(), original);
        let display = m.readable.as_deref().unwrap();
        assert_eq!(
            display,
            "Привет[U+0009][U+1F642][U+200B][U+202E]ABC\r\n\nТест"
        );
        assert!(
            display
                .chars()
                .all(|c| matches!(c, '\n' | '\r') || text::supports(TYPE_BODY.weight, c))
        );
        assert_eq!(readable("Пример 123://example.test/\r\n\n  Текст"), None);
    }

    #[test]
    fn zoom_reads_exact_edges_and_only_changes_the_image_pane() {
        let mut m = model(&"OCR line\n".repeat(90));
        let (w, h) = (720, 340);
        let stride = w * 4 + 8;
        let frame = |m: &mut Recognition| {
            let mut data = vec![0; stride * h];
            m.draw(&mut BgrxMut {
                width: w as u32,
                height: h as u32,
                stride,
                data: &mut data,
            });
            data
        };
        let origin = [1, 2, 3, 255];
        let edge = [4, 5, 6, 255];
        m.image.data_mut()[..4].copy_from_slice(&origin);
        m.image.data_mut()[800 * 100 * 4 - 4..].copy_from_slice(&edge);
        let base = frame(&mut m);
        let (r, x, y) = m.image_position(m.thumbnail.as_ref().unwrap());
        let y0 = r.y + (r.height - 100) / 2;
        let start = y0 as usize * stride + r.x as usize * 4;
        m.event(Input::Down {
            x: x as f32,
            y: y as f32,
        });
        let left = frame(&mut m);
        assert_eq!(&left[start..start + 4], &origin);
        let last = (y0 + 99) as usize * stride + r.right() as usize * 4;
        m.event(Input::Move {
            x: r.right() as f32,
            y: r.bottom() as f32,
        });
        let right = frame(&mut m);
        assert_eq!(&right[last - 4..last], &edge);
        for row in 0..h {
            let i = row * stride + m.right.x as usize * 4;
            assert_eq!(right[i..(row + 1) * stride], base[i..(row + 1) * stride]);
        }
        m.event(Input::Blur);
        assert_eq!(frame(&mut m), base);
        m.event(key(Hot::End));
        assert!(frame(&mut m) != base);
        m.event(key(Hot::Home));
        assert_eq!(frame(&mut m), base);
        m.copy_failed();
        assert!(frame(&mut m) != base);
    }

    #[test]
    fn dense_review_cache_agrees_with_a_full_draw_after_theme_and_copy_failure() {
        let input = "Ж1\u{200B}λA5_Имя".repeat(12_000);
        let mut m = model(&input);
        assert!(m.pages() > 500);
        let draw = |m: &mut Recognition| {
            let mut data = vec![0; 720 * 340 * 4];
            m.draw(&mut BgrxMut {
                data: &mut data,
                width: 720,
                height: 340,
                stride: 720 * 4,
            });
            data
        };
        let verify = |m: &mut Recognition| {
            let previous = draw(m);
            assert!(m.frame_valid);
            assert!(draw(m) == previous);
            m.frame_valid = false;
            assert!(draw(m) == previous);
            previous
        };
        let mut previous = draw(&mut m);
        for dark in [true, false] {
            m.event(Input::Theme { dark });
            let base = verify(&mut m);
            assert!(base != previous);
            m.event(Input::Down { x: 69., y: 100. });
            assert!(verify(&mut m) != base);
            m.event(Input::Move { x: 290., y: 120. });
            verify(&mut m);
            m.event(key(Hot::End));
            let end = verify(&mut m);
            if !m.failed {
                m.copy_failed();
                assert!(verify(&mut m) != end);
            }
            m.event(Input::Blur);
            m.event(key(Hot::Home));
            previous = verify(&mut m);
            assert_eq!(m.text(), input);
        }
    }

    #[test]
    fn wraps_identifiers_preserving_spaces_and_empty_lines() {
        let long = format!("  URL   https://пример.рф/{}", "AaБВ!".repeat(200));
        let input = format!("{long}\r\n\n  конец");
        let lines = wrap(&input, 1.25, 127.0);
        assert!(lines.len() > 5);
        let parts: Vec<_> = lines.iter().map(|r| &input[r.clone()]).collect();
        assert!(
            parts
                .iter()
                .all(|s| text::width(TYPE_BODY, 1.25, s) <= 127.01)
        );
        assert_eq!(parts[..parts.len() - 2].concat(), long);
        assert_eq!(parts[parts.len() - 2..], ["", "  конец"]);
    }

    #[test]
    fn copy_is_explicit_and_includes_every_page_after_resize_or_failure() {
        let text = "Текст на нескольких страницах\n".repeat(80);
        let mut m = model(&text);
        assert!(m.pages() > 2);
        assert_eq!(m.event(key(Hot::Enter)), Action::Idle);
        assert_eq!(m.event(key(Hot::Char('C'))), Action::Idle);
        assert_eq!(m.event(key(Hot::PageDown)), Action::Redraw);
        assert_eq!(m.page, 1);
        m.event(key(Hot::End));
        assert_eq!(m.page, m.pages() - 1);
        m.resize(640, 290, 1.5);
        assert!(m.page > 0 && m.page < m.pages());
        assert_eq!(
            m.event(Input::Key {
                key: Key::Hot(Hot::Char('C')),
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            }),
            Action::Copy
        );
        m.copy_failed();
        let r = m.form.slot(Button::Copy).unwrap().rect;
        let (x, y) = ((r.x + 5) as f32, (r.y + 5) as f32);
        assert_ne!(m.event(Input::Down { x, y }), Action::Copy);
        assert_eq!(m.event(Input::Up { x, y }), Action::Copy);
        assert_eq!(m.text(), text);
        assert_eq!(
            m.event(Input::Key {
                key: Key::Escape,
                mods: Mods::default()
            }),
            Action::Close
        );
    }

    #[test]
    fn compact_dark_and_light_reviews_fit_and_release_zoom() {
        let mut m = model(&"Текст\n".repeat(100));
        for (w, h, dpi, dark) in [(640, 320, 2.0, true), (1190, 650, 1.25, false)] {
            let work = Rect::new(0, 0, w, h);
            let (width, height) = Recognition::size(dpi, work);
            assert!(width <= w as u32 && height <= h as u32);
            m.event(Input::Theme { dark });
            m.event(Input::Resize {
                width,
                height,
                scale: dpi,
            });
            let mut end = 0;
            for slot in &m.form.slots {
                assert!(slot.rect.x >= end && slot.rect.right() <= width as i32);
                assert!(slot.rect.y > m.right.bottom() && slot.rect.bottom() <= height as i32);
                end = slot.rect.right();
            }
            assert_eq!(m.event(Input::Down { x: 120.0, y: 120.0 }), Action::Redraw);
            assert!(m.zoom.is_some());
            let stride = width as usize * 4;
            let mut data = vec![0; stride * height as usize];
            m.draw(&mut BgrxMut {
                width,
                height,
                stride,
                data: &mut data,
            });
            assert!(data.iter().any(|b| *b != 0));
            assert_ne!(m.event(Input::Blur), Action::Copy);
            assert_eq!(m.zoom, None);
        }
    }
}
