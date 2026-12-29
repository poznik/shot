//! Text is one annotation, including its line breaks and style. A typing
//! session, whether creating or correcting a caption, is one undo step.
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use super::objects::{Bounds, Object, Pt, Shape};
use super::{Button, Change, Edit, Editor, Key, Notice, Request, Target};
use crate::geom::Rect;
use crate::text::{self, Weight};

const MAX_CHARS: usize = 4096;
const MIN_SIZE: u16 = 8;
const MAX_SIZE: u16 = 256;
const FONT: Weight = Weight::SemiBold;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextStyle {
    /// Logical px on the monitor that supplied the capture.
    pub size: u16,
    pub outline: bool,
    pub shadow: bool,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: 24,
            outline: true,
            shadow: false,
        }
    }
}

impl TextStyle {
    fn press(&mut self, button: Button) {
        match button {
            Button::Smaller => self.size = self.size.saturating_sub(2).max(MIN_SIZE),
            Button::Size => self.size = Self::default().size,
            Button::Larger => self.size = (self.size + 2).min(MAX_SIZE),
            Button::Outline => self.outline = !self.outline,
            Button::Shadow => self.shadow = !self.shadow,
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Caption {
    /// Top-left of the line box, in image px. Unchanged text is shared
    /// between the gesture, the annotation and its history.
    pub at: Pt,
    pub text: Arc<String>,
    pub style: TextStyle,
}

impl Caption {
    pub(super) fn size(&self, k: f32) -> f32 {
        self.style.size as f32 * k
    }

    pub(super) fn line_height(&self, k: f32) -> f32 {
        self.size(k) * 1.25
    }

    pub(super) fn margin(&self, k: f32) -> f32 {
        // Ink overhang, outline, shadow and selection.
        self.size(k) * 0.4 + 2.0
    }

    pub(super) fn bounds(&self, k: f32) -> Bounds {
        let size = self.size(k);
        let mut width = 0.0_f32;
        let mut lines = 0;
        for line in self.text.split('\n') {
            width = width.max(text::advance(FONT, size, line));
            lines += 1;
        }
        let extent = Pt::new(width.max(size * 0.32), lines as f32 * self.line_height(k));
        Bounds::of(self.at, self.at + extent)
    }

    pub(super) fn resize(&mut self, to: Pt, k: f32) {
        let v = self.bounds(k).max - self.at;
        let d = to - self.at;
        let scale = (d.x * v.x + d.y * v.y) / (v.x * v.x + v.y * v.y);
        self.style.size =
            ((self.style.size as f32 * scale).round() as u16).clamp(MIN_SIZE, MAX_SIZE);
    }

    /// Keep a new or fully visible caption in frame. A crop can deliberately hide part
    /// of an existing caption. Editing it must not pull the hidden prefix or suffix back.
    fn keep_visible(&mut self, image: Rect, k: f32, before: Option<Bounds>) {
        let rect = self.bounds(k);
        if before.is_none_or(|b| b.min.x >= image.x as f32 && b.max.x <= image.right() as f32) {
            self.at.x = self
                .at
                .x
                .min(image.right() as f32 - rect.width())
                .max(image.x as f32);
        }
        if before.is_none_or(|b| b.min.y >= image.y as f32 && b.max.y <= image.bottom() as f32) {
            self.at.y = self
                .at
                .y
                .min(image.bottom() as f32 - rect.height())
                .max(image.y as f32);
        }
    }

    /// The UTF-8 boundary nearest the click, measured with the same font as the export.
    fn position(&self, p: Pt, k: f32) -> usize {
        let row = ((p.y - self.at.y) / self.line_height(k)).floor() as usize;
        let mut start = 0;
        for (i, line) in self.text.split('\n').enumerate() {
            if i == row {
                let mut x = self.at.x;
                for (offset, c) in line.char_indices() {
                    let advance = text::advance(FONT, self.size(k), c.encode_utf8(&mut [0; 4]));
                    if p.x < x + advance * 0.5 {
                        return start + offset;
                    }
                    x += advance;
                }
                return start + line.len();
            }
            start += line.len() + 1;
        }
        self.text.len()
    }

    pub(super) fn caret(&self, byte: usize, k: f32) -> Pt {
        let prefix = &self.text[..byte];
        let last = prefix.rsplit('\n').next().unwrap_or_default();
        let row = prefix.bytes().filter(|&b| b == b'\n').count();
        self.at
            + Pt::new(
                text::advance(FONT, self.size(k), last),
                row as f32 * self.line_height(k),
            )
    }

    fn adjacent(&self, byte: usize, key: Key, k: f32) -> usize {
        match key {
            Key::Left | Key::Backspace => self.text[..byte]
                .char_indices()
                .next_back()
                .map_or(0, |(n, _)| n),
            Key::Right | Key::Delete => {
                byte + self.text[byte..].chars().next().map_or(0, char::len_utf8)
            }
            Key::Up | Key::Down => {
                let mut p = self.caret(byte, k);
                if key == Key::Up && p.y <= self.at.y {
                    return 0;
                }
                p.y += self.line_height(k) * if key == Key::Up { -0.5 } else { 1.5 };
                self.position(p, k)
            }
            _ => byte,
        }
    }
}

#[derive(Debug)]
pub(super) struct Writing {
    before: Change,
    /// Both offsets always point at UTF-8 boundaries.
    pub(super) caret: usize,
    anchor: usize,
}

impl Writing {
    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn move_to(&mut self, byte: usize, extend: bool) {
        self.caret = byte;
        if !extend {
            self.anchor = byte;
        }
    }
}

impl Editor {
    pub(super) fn selected_caption(&self) -> Option<&Caption> {
        match &self.objects.get(self.selected?)?.shape {
            Shape::Text(caption) => Some(caption),
            _ => None,
        }
    }

    pub(super) fn begin_text(&mut self, x: f32, y: f32, target: Target) {
        let p = self.view.to_image(x, y);
        if let Target::Object(index) = target
            && self.selected == Some(index)
            && let Some(writing) = &mut self.writing
            && let Shape::Text(caption) = &self.objects[index].shape
        {
            writing.move_to(caption.position(p, self.k), self.shift);
            return;
        }
        self.finish_text();
        // Committing an empty entry may have removed it and shifted indices.
        let (before, caret) = if let Target::Object(index) = self.target(x, y)
            && let Shape::Text(caption) = &self.objects[index].shape
        {
            (self.before_edit(index), caption.position(p, self.k))
        } else {
            if p != self.clamp_to_image(p) {
                return;
            }
            let before = self.before_insert();
            let mut caption = Caption {
                at: p,
                text: Arc::default(),
                style: self.text_style,
            };
            caption.at.y = (p.y - caption.line_height(self.k) / 2.0).max(0.0);
            caption.keep_visible(self.view.crop(), self.k, None);
            self.objects.push(Object {
                shape: Shape::Text(caption),
                color: self.color,
                width: self.width,
            });
            (before, 0)
        };
        self.selected = Some(before.index);
        self.writing = Some(Writing {
            before,
            caret,
            anchor: caret,
        });
    }

    pub(super) fn text_changed(&self) -> bool {
        let Some(w) = &self.writing else { return false };
        match &w.before.edit {
            Edit::Replace(o) => self.objects[w.before.index] != *o,
            _ => self
                .selected_caption()
                .is_some_and(|c| !c.text.trim().is_empty()),
        }
    }

    pub(super) fn extend_text_selection(&mut self, p: Pt) {
        if let Some(w) = &mut self.writing
            && let Shape::Text(c) = &self.objects[w.before.index].shape
        {
            w.move_to(c.position(p, self.k), true);
        }
    }

    pub(super) fn finish_text(&mut self) {
        let changed = self.text_changed();
        let Some(Writing { mut before, .. }) = self.writing.take() else {
            return;
        };
        if self
            .selected_caption()
            .is_some_and(|c| c.text.trim().is_empty())
        {
            self.objects.remove(before.index);
            self.selected = None;
            self.hovered = None;
            // An empty new caption never reaches the history. Erasing all
            // the text in an existing one is an undoable deletion.
            if let Edit::Replace(old) = before.edit {
                before.edit = Edit::Insert(old);
                self.history.record(before, None);
            }
        } else if changed {
            self.history.record(before, None);
        }
    }

    pub(super) fn text_property(&mut self, b: Button) {
        let k = self.k;
        let image = self.view.crop();
        let mut style = self.selected_caption().map_or(self.text_style, |c| c.style);
        style.press(b);
        self.text_style = style;
        self.edit_selected(|o| {
            if let Shape::Text(c) = &mut o.shape {
                let before = c.bounds(k);
                c.style = style;
                c.keep_visible(image, k, Some(before));
            }
        });
    }

    /// Paste in one redraw. Ignore control characters and normalize line breaks
    /// before measuring the size limit. An oversized paste leaves the selection intact.
    pub fn insert_text(&mut self, text: &str, now: Instant) {
        let Some(w) = &self.writing else { return };
        let Some(c) = self.selected_caption() else {
            return;
        };
        let range = w.selection();
        let remaining = MAX_CHARS.saturating_sub(
            c.text[..range.start].chars().count() + c.text[range.end..].chars().count(),
        );
        let mut chars = text.chars().peekable();
        let mut insert = String::new();
        let mut left = remaining;
        while let Some(c) = chars.next() {
            let c = match c {
                '\r' => {
                    chars.next_if_eq(&'\n');
                    '\n'
                }
                '\t' => ' ',
                '\n' => '\n',
                _ if c.is_control() => continue,
                _ => c,
            };
            if left == 0 {
                self.show(Notice::TextLimit, now);
                return;
            }
            insert.push(c);
            left -= 1;
        }
        if !insert.is_empty() {
            self.replace_selection(&insert);
            self.refresh(now);
        }
    }

    fn replace_selection(&mut self, text: &str) {
        let image = self.view.crop();
        let Some(w) = &mut self.writing else { return };
        let Shape::Text(c) = &mut self.objects[w.before.index].shape else {
            return;
        };
        let range = w.selection();
        if range.is_empty() && text.is_empty() {
            return;
        }
        let before = c.bounds(self.k);
        let caret = range.start + text.len();
        Arc::make_mut(&mut c.text).replace_range(range, text);
        w.move_to(caret, false);
        c.keep_visible(image, self.k, Some(before));
    }

    pub(super) fn text_key(&mut self, key: Key, ctrl: bool, shift: bool, now: Instant) -> bool {
        let Some(w) = &mut self.writing else {
            return false;
        };
        let Shape::Text(c) = &self.objects[w.before.index].shape else {
            return false;
        };
        match key {
            Key::Escape => {
                if let Some(w) = self.writing.take() {
                    self.restore(w.before);
                }
            }
            Key::Enter if shift => self.insert_text("\n", now),
            Key::Enter => self.finish_text(),
            Key::Char('a') if ctrl => {
                w.anchor = 0;
                w.caret = c.text.len();
            }
            Key::Char('c') if ctrl && !w.selection().is_empty() => {
                self.requests
                    .push(Request::CopyText(c.text[w.selection()].to_owned()));
            }
            Key::Backspace | Key::Delete => {
                if w.selection().is_empty() {
                    w.anchor = c.adjacent(w.caret, key, self.k);
                }
                self.replace_selection("");
            }
            Key::Left | Key::Right | Key::Up | Key::Down => {
                let r = w.selection();
                let next = match key {
                    Key::Left if ctrl => 0,
                    Key::Right if ctrl => c.text.len(),
                    Key::Left if !shift && !r.is_empty() => r.start,
                    Key::Right if !shift && !r.is_empty() => r.end,
                    _ => c.adjacent(w.caret, key, self.k),
                };
                w.move_to(next, shift);
            }
            Key::Char('s' | 'c' | 'z' | 'y' | '0' | '1') if ctrl => return false,
            _ => {}
        }
        true
    }
}
