//! The preview card (`docs/design/overlay-preview.md`, "Preview"): its geometry, how it looks in
//! each state, and the stack of cards with their timers. The platform shows each card in a window
//! that never takes the focus, and passes in the clock and the cursor.

use std::io;
use std::time::{Duration, Instant};

use tiny_skia::{Paint, Pixmap};

use crate::canvas::skia_color;
use crate::draw::{self, Area};
use crate::geom::{Point, Rect};
use crate::icons::{self, Icon};
use crate::image::BgrxView;
use crate::text;
use crate::theme::{
    Color, FADE_MS, OVERLAY_LABEL_BG, Palette, RADIUS_LG, RADIUS_MD, SHADOW_LG, TYPE_CAPTION,
    scaled, stroke,
};

const CARD_W: f32 = 248.0;
const NOTICE_W: f32 = 324.0;
const NOTICE_H: f32 = 42.0;
const PAD: f32 = 4.0;
const BOX_W: f32 = 240.0;
const BOX_MIN_H: f32 = 64.0;
const STATUS_H: f32 = 28.0;
const RETRY_H: f32 = 34.0;
const STATUS_LEFT: f32 = 8.0;
const ICON: f32 = 16.0;
const ICON_GAP: f32 = 6.0;
const CLOSE: f32 = 24.0;
const CLOSE_INSET: f32 = 8.0;
const CLOSE_HIT: f32 = 32.0;
/// From the work area's side and bottom edges, and the closest a card may come to its top.
const MARGIN: f32 = 16.0;
const GAP: f32 = 8.0;
const WHITE: Color = Color::hex(0xFFFF_FFFF);

/// Where the parts of one card lie, in physical px from its top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub width: i32,
    pub height: i32,
    pub scale: f32,
    /// The thumbnail box.
    pub frame: Rect,
    /// The image inside the box: contained, centered, never above 1 : 1.
    pub image: Rect,
}

impl Geometry {
    /// The card of a `w` × `h` capture on a monitor with `scale`. The box height follows the
    /// image at the box width, but no larger than 1 : 1, kept within 64–240.
    pub fn of(w: u32, h: u32, scale: f32) -> Self {
        let (w, h) = (w.max(1) as f32, h.max(1) as f32);
        let pad = scaled(PAD, scale);
        let box_w = scaled(BOX_W, scale);
        let shown_h = h * (box_w as f32 / w).min(1.0);
        let box_h = (shown_h.round() as i32).clamp(scaled(BOX_MIN_H, scale), scaled(BOX_W, scale));
        let k = (box_w as f32 / w).min(box_h as f32 / h).min(1.0);
        let (iw, ih) = (
            ((w * k).round() as i32).max(1),
            ((h * k).round() as i32).max(1),
        );
        Self {
            width: scaled(CARD_W, scale),
            height: pad + box_h + scaled(STATUS_H, scale),
            scale,
            frame: Rect::new(pad, pad, box_w, box_h),
            image: Rect::new(pad + (box_w - iw) / 2, pad + (box_h - ih) / 2, iw, ih),
        }
    }

    fn close_center(&self) -> (f32, f32) {
        let s = self.scale;
        let r = CLOSE / 2.0 * s;
        (self.width as f32 - CLOSE_INSET * s - r, CLOSE_INSET * s + r)
    }

    /// The point, in the card's own px, falls on the close button's hit area.
    pub fn on_close(&self, x: i32, y: i32) -> bool {
        let (cx, cy) = self.close_center();
        let half = CLOSE_HIT / 2.0 * self.scale;
        (x as f32 + 0.5 - cx).abs() <= half && (y as f32 + 0.5 - cy).abs() <= half
    }
}

/// The bottom corner of the work area the cards stack in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Keep pending captures and their windows in the same column after a display
/// change. Prefer the previous work area, then overlap, then the nearest corner.
pub fn display_for(
    previous: Rect,
    side: Side,
    displays: impl IntoIterator<Item = (Rect, f32)>,
) -> Option<(Rect, f32)> {
    let x = match side {
        Side::Left => previous.x,
        Side::Right => previous.right() - 1,
    };
    nearest_display(previous, Point::new(x, previous.bottom() - 1), displays)
}

fn nearest_display(
    previous: Rect,
    anchor: Point,
    displays: impl IntoIterator<Item = (Rect, f32)>,
) -> Option<(Rect, f32)> {
    displays
        .into_iter()
        .filter(|(work, scale)| !work.is_empty() && scale.is_finite() && *scale > 0.0)
        .max_by_key(|(work, _)| {
            (
                *work == previous,
                work.intersect(&previous).map_or(0, |r| r.area()),
                -work.distance_sq(anchor),
            )
        })
}

/// What the card says under the thumbnail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Pending(&'static str),
    Info(&'static str),
    Warning(&'static str),
    CopiedAndSaved,
    Copied,
    /// Saved into `folder`, as the user knows it (`Pictures\Shot`).
    Saved {
        folder: String,
    },
    Failed {
        reason: &'static str,
    },
}

impl Status {
    /// Only a failure stays until the user closes it.
    pub fn stays(&self) -> bool {
        matches!(self, Status::Failed { .. } | Status::Warning(_))
    }
}

/// The reason a save failed, as the card says it after `Не сохранено: `.
pub fn failure_reason(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::PermissionDenied => "нет доступа к папке",
        io::ErrorKind::NotFound => "папка не найдена",
        io::ErrorKind::StorageFull => "диск заполнен",
        io::ErrorKind::ReadOnlyFilesystem => "диск только для чтения",
        _ => "ошибка записи",
    }
}

/// Available only while we still have the original capture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Recovery {
    Copy,
    Save,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CardAction {
    Open,
    Close,
    Pin,
    Retry,
    ChooseFolder,
    Ignore,
}

/// One card's content.
pub struct Card {
    pub geometry: Geometry,
    /// The capture scaled to `geometry.image`.
    pub thumb: Pixmap,
    pub status: Status,
    /// What a click does, shown on hover instead of the status; `None` when a click only closes
    /// the card.
    pub action: Option<&'static str>,
    /// None for notices and unavailable captures. A pinned card always
    /// shows its unpin action; all other cards show it only on hover.
    pub pin: Option<bool>,
    recovery: Option<Recovery>,
    monitor: Option<String>,
    capture_size: (u32, u32),
    /// Only allocated on a DPI change. Always resample the first thumbnail
    /// so repeated display changes don't progressively blur the image.
    first_thumb: Option<Box<Pixmap>>,
}

impl Card {
    pub fn new(
        image: &BgrxView,
        scale: f32,
        status: Status,
        action: Option<&'static str>,
    ) -> Option<Self> {
        let geometry = Geometry::of(image.width, image.height, scale);
        let thumb = draw::thumbnail(
            image,
            geometry.image.width as u32,
            geometry.image.height as u32,
        )?;
        Some(Self {
            geometry,
            thumb,
            status,
            action,
            pin: None,
            recovery: None,
            monitor: None,
            capture_size: (image.width, image.height),
            first_thumb: None,
        })
    }

    /// A compact warning when there is no capture to show.
    pub fn notice(scale: f32, message: &'static str) -> Option<Self> {
        let mut geometry = Geometry::of(1, 1, scale);
        geometry.width = scaled(NOTICE_W, scale);
        geometry.height = scaled(NOTICE_H, scale);
        geometry.frame = Rect::new(0, 0, 0, 0);
        Some(Self {
            geometry,
            thumb: Pixmap::new(1, 1)?,
            status: Status::Warning(message),
            action: None,
            pin: None,
            recovery: None,
            monitor: None,
            capture_size: (0, 0),
            first_thumb: None,
        })
    }

    /// Use the same one-based order as the capture batch, never the current stack slot.
    pub fn identify_monitor(&mut self, number: usize, image: &BgrxView) {
        self.monitor = Some(format!(
            "Экран {number} · {} × {}",
            image.width, image.height
        ));
    }

    /// Fit a thumbnail delivered at the old DPI, including any recovery buttons.
    /// A small remote desktop can require less than the normal OS scale.
    pub fn fit(&mut self, work: Rect, scale: f32) -> bool {
        if work.is_empty() || !scale.is_finite() || scale <= 0.0 {
            return false;
        }
        if self.geometry.frame.is_empty() {
            let scale = scale
                .min(work.width as f32 / (NOTICE_W + MARGIN))
                .min(work.height as f32 / (NOTICE_H + MARGIN));
            if self.geometry.scale == scale {
                return false;
            }
            self.geometry.scale = scale;
            self.geometry.width = scaled(NOTICE_W, scale);
            self.geometry.height = scaled(NOTICE_H, scale);
            return true;
        }
        let (w, h) = self.capture_size;
        let g = Geometry::of(w, h, scale);
        let margin = scaled(MARGIN, scale);
        let extra = if self.recovery.is_some() {
            RETRY_H
        } else {
            0.0
        };
        let scale = if g.width + margin <= work.width
            && g.height + scaled(extra, scale) + margin <= work.height
        {
            scale
        } else {
            let max_h = BOX_W + STATUS_H + PAD + MARGIN + extra;
            scale
                .min((work.width - 1) as f32 / (CARD_W + MARGIN))
                .min((work.height - 2) as f32 / max_h)
        };
        if scale <= 0.0 || self.geometry.scale == scale {
            return false;
        }
        let geometry = Geometry::of(w, h, scale);
        let width = geometry.image.width as u32;
        let height = geometry.image.height as u32;
        if self.thumb.width() != width || self.thumb.height() != height {
            let first = self.first_thumb.as_deref().unwrap_or(&self.thumb);
            if first.width() == width && first.height() == height {
                self.thumb = *self.first_thumb.take().expect("retained thumbnail");
            } else {
                let view = BgrxView {
                    width: first.width(),
                    height: first.height(),
                    stride: first.width() as usize * 4,
                    data: first.data(),
                };
                let Some(thumb) = draw::thumbnail(&view, width, height) else {
                    return false;
                };
                let previous = std::mem::replace(&mut self.thumb, thumb);
                self.first_thumb.get_or_insert_with(|| Box::new(previous));
            }
        }
        self.geometry = geometry;
        self.set_recovery(self.recovery);
        true
    }

    pub fn set_recovery(&mut self, recovery: Option<Recovery>) {
        let g = &mut self.geometry;
        if g.frame.is_empty() {
            return;
        }
        self.recovery = recovery;
        let extra = if recovery.is_some() {
            scaled(RETRY_H, g.scale)
        } else {
            0
        };
        g.height = g.frame.bottom() + scaled(STATUS_H, g.scale) + extra;
    }

    fn buttons(&self) -> impl Iterator<Item = (Rect, &'static str, CardAction)> {
        let g = self.geometry;
        let pad = scaled(8.0, g.scale);
        let width = g.width - 2 * pad;
        let half = (width - pad) / 2;
        let two = matches!(self.recovery, Some(Recovery::Save | Recovery::Both));
        let button = |x, w| {
            Rect::new(
                x,
                g.height - scaled(RETRY_H, g.scale),
                w,
                scaled(26.0, g.scale),
            )
        };
        let label = match self.recovery {
            Some(Recovery::Copy) => "Скопировать снова",
            Some(Recovery::Save) => "Сохранить",
            _ => "Повторить",
        };
        [
            self.recovery.map(|_| {
                (
                    button(pad, if two { half } else { width }),
                    label,
                    CardAction::Retry,
                )
            }),
            two.then(|| {
                (
                    button(g.width - pad - half, half),
                    "Другая папка",
                    CardAction::ChooseFolder,
                )
            }),
        ]
        .into_iter()
        .flatten()
    }

    /// Place the button below the monitor badge, inside the thumbnail.
    /// Even the shortest frame leaves the close button's hit area clear.
    fn pin_button(&self, hover: bool) -> Option<(Rect, &'static str)> {
        let pinned = self.pin?;
        if !pinned && !hover || self.geometry.frame.is_empty() {
            return None;
        }
        let label = if pinned {
            "Открепить"
        } else {
            "Закрепить"
        };
        let g = self.geometry;
        let s = g.scale;
        let width = text::width(TYPE_CAPTION, s, label).ceil() as i32 + scaled(20.0, s);
        let height = scaled(CLOSE, s);
        let x = g.width - scaled(CLOSE_INSET, s) - width;
        let y = g.frame.bottom() - scaled(PAD, s) - height;
        Some((Rect::new(x, y, width, height), label))
    }

    pub fn hit(&self, at: Point, hover: bool) -> CardAction {
        if !(0..self.geometry.width).contains(&at.x) || !(0..self.geometry.height).contains(&at.y) {
            return CardAction::Ignore;
        }
        if self.geometry.on_close(at.x, at.y) {
            return CardAction::Close;
        }
        if let Some((button, _)) = self.pin_button(hover)
            && button.contains(at.x, at.y)
        {
            return CardAction::Pin;
        }
        if self.recovery.is_some() {
            for (bounds, _, action) in self.buttons() {
                if bounds.contains(at.x, at.y) {
                    return action;
                }
            }
            if at.y >= self.geometry.frame.bottom() + scaled(STATUS_H, self.geometry.scale) {
                return CardAction::Ignore;
            }
        }
        if self.action.is_some() {
            CardAction::Open
        } else {
            CardAction::Close
        }
    }

    /// The card as its window shows it: premultiplied BGRA with transparent rounded corners.
    pub fn render(&self, palette: &Palette, hover: bool) -> Option<Pixmap> {
        let g = &self.geometry;
        let s = g.scale;
        let mut pixmap = Pixmap::new(g.width as u32, g.height as u32)?;
        let card = Area::new(0.0, 0.0, g.width as f32, g.height as f32);
        let radius = RADIUS_LG * s;
        draw::fill_round_rect(&mut pixmap, card, radius, palette.surface_base);

        let line = stroke(1.0, s) as f32;
        let compact = g.frame.width == 0;
        if !compact {
            let frame = area(g.frame);
            let inner_radius = RADIUS_MD * s;
            draw::fill_round_rect(&mut pixmap, frame, inner_radius, palette.surface_sunken);
            draw::draw_clipped(
                &mut pixmap,
                &self.thumb,
                g.image.x,
                g.image.y,
                frame,
                inner_radius,
            );
            draw::border_inside(
                &mut pixmap,
                frame,
                inner_radius,
                line,
                palette.border_default,
            );
        }
        if let Some(label) = &self.monitor {
            let inset = (8.0 * s).round();
            let pad = (7.0 * s).round();
            let h = (CLOSE * s).round();
            let label = fit_right(label, g.width as f32 - 3.0 * inset - h - 2.0 * pad, s);
            let w = (text::width(TYPE_CAPTION, s, &label) + 2.0 * pad).ceil();
            draw::fill_round_rect(
                &mut pixmap,
                Area::new(inset, inset, w, h),
                RADIUS_MD * s,
                OVERLAY_LABEL_BG,
            );
            let mut paint = Paint::default();
            paint.set_color(skia_color(WHITE));
            paint.anti_alias = true;
            let y = inset + (h - TYPE_CAPTION.line_height * s) / 2.0;
            text::draw(
                &mut pixmap,
                TYPE_CAPTION,
                s,
                &label,
                inset + pad,
                y.round(),
                &paint,
            );
        }
        let (icon, label, color, icon_color) = match (
            &self.status,
            (hover && !self.status.stays())
                .then_some(self.action)
                .flatten(),
        ) {
            (Status::Warning(message), None) => (
                Icon::Alert,
                message.to_string(),
                palette.danger,
                palette.danger,
            ),
            (Status::Info(message), _) => (
                Icon::Check,
                message.to_string(),
                palette.text_secondary,
                palette.success,
            ),
            (Status::Pending(message), _) => (
                Icon::Save,
                message.to_string(),
                palette.text_secondary,
                palette.icon_secondary,
            ),
            (Status::Failed { reason }, None) => (
                Icon::Alert,
                format!("Не сохранено: {reason}"),
                palette.danger,
                palette.danger,
            ),
            (_, Some(action)) => (
                Icon::Edit,
                action.to_string(),
                palette.accent_text,
                palette.accent_text,
            ),
            (Status::CopiedAndSaved, None) => (
                Icon::Check,
                "Скопировано и сохранено".to_string(),
                palette.text_secondary,
                palette.success,
            ),
            (Status::Copied, None) => (
                Icon::Copy,
                "Скопировано в буфер".to_string(),
                palette.text_secondary,
                palette.icon_secondary,
            ),
            (Status::Saved { folder }, None) => (
                Icon::Save,
                format!("Сохранено в {folder}"),
                palette.text_secondary,
                palette.icon_secondary,
            ),
        };
        let row_top = (g.frame.bottom()) as f32;
        let row_h = if compact {
            g.height
        } else {
            scaled(STATUS_H, s)
        } as f32;
        let icon_size = (ICON * s).round();
        let left = (STATUS_LEFT * s).round();
        icons::draw(
            &mut pixmap,
            icon,
            left,
            (row_top + (row_h - icon_size) / 2.0).round(),
            icon_size,
            s,
            icon_color,
        );
        let text_x = left + icon_size + (ICON_GAP * s).round();
        let room = g.width as f32 - text_x - left - if compact { CLOSE_HIT * s } else { 0.0 };
        let label = match &self.status {
            Status::Saved { folder } if !hover || self.action.is_none() => {
                fit_left("Сохранено в ", folder, room, s)
            }
            _ => fit_right(&label, room, s),
        };
        let mut paint = Paint::default();
        paint.set_color(skia_color(color));
        paint.anti_alias = true;
        let text_top = row_top + (row_h - TYPE_CAPTION.line_height * s) / 2.0;
        text::draw(
            &mut pixmap,
            TYPE_CAPTION,
            s,
            &label,
            text_x,
            text_top,
            &paint,
        );

        let pin = self
            .pin_button(hover)
            .map(|(r, label)| (r, label, CardAction::Pin));
        for (bounds, label, action) in self.buttons().chain(pin) {
            let (bg, fg) = match action {
                CardAction::Pin if self.pin == Some(false) => (OVERLAY_LABEL_BG, WHITE),
                CardAction::Retry | CardAction::Pin => {
                    (palette.accent_solid, palette.text_on_accent)
                }
                _ => (palette.accent_subtle, palette.accent_text),
            };
            draw::fill_round_rect(&mut pixmap, area(bounds), RADIUS_MD * s, bg);
            if action == CardAction::Pin {
                draw::border_inside(&mut pixmap, area(bounds), RADIUS_MD * s, line, WHITE);
            }
            let x =
                bounds.x as f32 + (bounds.width as f32 - text::width(TYPE_CAPTION, s, label)) / 2.0;
            let y = bounds.y as f32 + (bounds.height as f32 - TYPE_CAPTION.line_height * s) / 2.0;
            paint.set_color(skia_color(fg));
            text::draw(
                &mut pixmap,
                TYPE_CAPTION,
                s,
                label,
                x.round(),
                y.round(),
                &paint,
            );
        }
        let border = if hover {
            palette.border_strong
        } else {
            palette.border_default
        };
        draw::border_inside(&mut pixmap, card, radius, line, border);

        if hover || self.status.stays() || self.pin == Some(true) {
            let (cx, cy) = g.close_center();
            draw::fill_circle(&mut pixmap, cx, cy, CLOSE / 2.0 * s, OVERLAY_LABEL_BG);
            let size = (ICON * s).round();
            icons::draw(
                &mut pixmap,
                Icon::Close,
                (cx - size / 2.0).round(),
                (cy - size / 2.0).round(),
                size,
                s,
                WHITE,
            );
        }
        Some(pixmap)
    }

    /// The card's shadow in its own sprite, and the card's top-left corner in it.
    pub fn render_shadow(&self, palette: &Palette) -> Option<(Pixmap, Point)> {
        let g = &self.geometry;
        let (pixmap, x, y) = draw::shadow(
            g.width as f32,
            g.height as f32,
            RADIUS_LG * g.scale,
            SHADOW_LG,
            palette.dark,
            g.scale,
        )?;
        Some((pixmap, Point::new(x, y)))
    }
}

fn area(r: Rect) -> Area {
    Area::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32)
}

fn fits(text: &str, room: f32, scale: f32) -> bool {
    text::width(TYPE_CAPTION, scale, text) <= room
}

/// `prefix` and `tail`, the tail cut from the left with `…` until it fits in `room`.
fn fit_left(prefix: &str, tail: &str, room: f32, scale: f32) -> String {
    let whole = format!("{prefix}{tail}");
    if fits(&whole, room, scale) {
        return whole;
    }
    let chars: Vec<char> = tail.chars().collect();
    (1..chars.len())
        .map(|cut| format!("{prefix}…{}", chars[cut..].iter().collect::<String>()))
        .find(|t| fits(t, room, scale))
        .unwrap_or_else(|| format!("{prefix}…"))
}

/// `text` cut from the right with `…` until it fits in `room`.
fn fit_right(text: &str, room: f32, scale: f32) -> String {
    if fits(text, room, scale) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    (1..chars.len())
        .rev()
        .map(|n| format!("{}…", chars[..n].iter().collect::<String>().trim_end()))
        .find(|t| fits(t, room, scale))
        .unwrap_or_else(|| "…".to_string())
}

/// The cards on screen, oldest first, and their timers.
#[derive(Default)]
pub struct Stack {
    cards: Vec<Entry>,
    /// The cursor is over one of the cards: timers and the layout wait.
    hover: bool,
    pinned: Option<u64>,
    next_id: u64,
}

struct Entry {
    id: u64,
    width: i32,
    height: i32,
    work: Rect,
    side: Side,
    scale: f32,
    /// The card's top-left corner on screen.
    at: Point,
    shown: Instant,
    timer: Timer,
    /// Reset to this interval on unpin. Failed cards still have no timeout.
    timeout: Option<Duration>,
    /// When the card began to fade out.
    leaving: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Timer {
    Runs { until: Instant },
    Paused { left: Duration },
    Never,
}

impl Timer {
    fn start(now: Instant, timeout: Option<Duration>, hover: bool) -> Self {
        match timeout {
            None => Self::Never,
            Some(left) if hover => Self::Paused { left },
            Some(left) => Self::Runs { until: now + left },
        }
    }
}

/// A card as it is now on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub id: u64,
    pub at: Point,
    /// Opacity of the whole card, for the fades.
    pub alpha: u8,
}

const FADE: Duration = Duration::from_millis(FADE_MS);
/// How often a fade redraws.
pub const FRAME: Duration = Duration::from_millis(16);

impl Stack {
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn pinned(&self) -> Option<u64> {
        self.pinned
    }

    /// Reflow once, after all cards have their new dimensions. Laying out
    /// mid-move could evict a recovery card that would have fitted at its new DPI.
    /// Return the ids whose windows need fresh pixels and shadows.
    pub fn relocate_cards<'a>(
        &mut self,
        cards: impl IntoIterator<Item = (u64, &'a mut Card)>,
        displays: impl IntoIterator<Item = (Rect, f32)> + Clone,
    ) -> Vec<u64> {
        let mut changed = Vec::new();
        for (id, card) in cards {
            let Some(entry) = self.cards.iter_mut().find(|e| e.id == id) else {
                continue;
            };
            let target = if self.pinned == Some(id) {
                nearest_display(entry.work, entry.at, displays.clone())
            } else {
                display_for(entry.work, entry.side, displays.clone())
            };
            let Some((work, scale)) = target else {
                continue;
            };
            if !card.fit(work, scale) && entry.work == work {
                continue;
            }
            entry.work = work;
            entry.scale = card.geometry.scale;
            entry.width = card.geometry.width;
            entry.height = card.geometry.height;
            changed.push(id);
        }
        if !changed.is_empty() {
            self.layout();
        }
        changed
    }

    pub fn relocate_pin(
        &mut self,
        card: &mut Card,
        displays: impl IntoIterator<Item = (Rect, f32)> + Clone,
    ) -> bool {
        self.pinned
            .is_some_and(|id| !self.relocate_cards([(id, card)], displays).is_empty())
    }

    /// Move at most one card to the upper corner. Unpinning restarts the
    /// ordinary timeout, regardless of how long the card stayed pinned.
    pub fn pin(&mut self, id: Option<u64>, now: Instant) {
        if id == self.pinned || id.is_some_and(|id| !self.cards.iter().any(|e| e.id == id)) {
            return;
        }
        for entry in &mut self.cards {
            if Some(entry.id) == id {
                entry.timer = Timer::Never;
                entry.leaving = None;
            } else if Some(entry.id) == self.pinned {
                entry.timer = Timer::start(now, entry.timeout, self.hover);
            }
        }
        self.pinned = id;
        self.layout();
    }

    /// Adds a `width` × `height` card in the bottom corner of `work` on `side` and moves the
    /// others there up. It hides after `timeout`, or stays when `None`. When the column reaches
    /// the top of the work area, the oldest cards there are dropped.
    pub fn add(
        &mut self,
        now: Instant,
        (width, height): (i32, i32),
        work: Rect,
        side: Side,
        scale: f32,
        timeout: Option<Duration>,
    ) -> u64 {
        self.next_id += 1;
        let timer = Timer::start(now, timeout, self.hover);
        self.cards.push(Entry {
            id: self.next_id,
            width,
            height,
            work,
            side,
            scale,
            at: Point::new(0, 0),
            shown: now,
            timer,
            timeout,
            leaving: None,
        });
        self.layout();
        self.next_id
    }

    /// A displaced recovery card can come back without pushing a newer card off-screen.
    pub fn has_room(&self, height: i32, work: Rect, side: Side, scale: f32) -> bool {
        let margin = scaled(MARGIN, scale);
        // The first non-pinned card only needs its bottom margin, as in layout().
        let mut top = work.y;
        let mut bottom = work.bottom() - margin;
        let mut beside = false;
        for e in self
            .cards
            .iter()
            .filter(|e| e.work == work && e.side == side)
        {
            let gap = scaled(GAP, e.scale);
            if Some(e.id) == self.pinned {
                top = e.at.y + e.height + gap;
                beside = work.width >= 2 * margin + e.width + gap + scaled(CARD_W, scale);
            } else {
                top = top.max(work.y + margin);
                bottom = bottom.min(e.at.y - gap);
            }
        }
        bottom - height >= top || (beside && bottom == work.bottom() - margin)
    }

    /// Adding actions to a visible card can exceed the remaining screen
    /// height even when the pending thumbnail fitted at the current DPI.
    pub fn resize_recovery(&mut self, id: u64, card: &mut Card, scale: f32, now: Instant) {
        if let Some(e) = self.cards.iter_mut().find(|e| e.id == id) {
            card.fit(e.work, scale);
            e.width = card.geometry.width;
            e.scale = card.geometry.scale;
            self.resize(id, card.geometry.height, now, None);
        }
    }

    /// Reflow the column after a failure adds actions or a successful retry removes them.
    pub fn resize(&mut self, id: u64, height: i32, now: Instant, timeout: Option<Duration>) {
        if let Some(index) = self.cards.iter().position(|e| e.id == id) {
            let e = &self.cards[index];
            let ceiling = self
                .cards
                .iter()
                .find(|other| {
                    Some(other.id) == self.pinned && other.work == e.work && other.side == e.side
                })
                .map_or(e.work.y + scaled(MARGIN, e.scale), |p| {
                    p.at.y + p.height + scaled(GAP, p.scale)
                });
            // Expanding a failed card at the top must not evict the only recovery controls.
            let would_drop = Some(id) != self.pinned
                && height > e.height
                && e.at.y + e.height - height < ceiling;
            let e = &mut self.cards[index];
            e.height = height;
            e.timeout = timeout;
            e.timer = Timer::start(now, timeout.filter(|_| Some(id) != self.pinned), self.hover);
            e.leaving = None;
            if would_drop {
                let failed = self.cards.remove(index);
                self.cards.push(failed);
            }
            self.layout();
        }
    }

    /// Pause an unfinished transfer without losing the normal timeout.
    /// Pinning and then unpinning the card must still restart that timeout.
    pub fn hold(&mut self, id: u64) {
        if let Some(e) = self.cards.iter_mut().find(|e| e.id == id) {
            e.timer = Timer::Never;
            e.leaving = None;
        }
    }

    /// The card stays until it is closed: its save failed.
    pub fn keep(&mut self, id: u64) {
        if let Some(e) = self.cards.iter_mut().find(|e| e.id == id) {
            e.timer = Timer::Never;
            e.timeout = None;
            e.leaving = None;
        }
    }

    /// Fades the card out.
    pub fn close(&mut self, now: Instant, id: u64) {
        if let Some(e) = self.cards.iter_mut().find(|e| e.id == id) {
            e.leaving.get_or_insert(now);
        }
    }

    /// The cursor came onto a card or left the stack: timers pause or resume with the time they
    /// had left, and the stack closes the gaps once the cursor is gone.
    pub fn hover(&mut self, now: Instant, hover: bool) {
        if hover == self.hover {
            return;
        }
        self.hover = hover;
        for e in &mut self.cards {
            e.timer = match e.timer {
                Timer::Runs { until } if hover => Timer::Paused {
                    left: until.saturating_duration_since(now),
                },
                Timer::Paused { left } if !hover => Timer::Runs { until: now + left },
                t => t,
            };
        }
        if !hover {
            self.layout();
        }
    }

    /// Starts the fades that are due and drops the cards that have faded out.
    pub fn update(&mut self, now: Instant) {
        for e in &mut self.cards {
            if let Timer::Runs { until } = e.timer
                && until <= now
            {
                e.leaving.get_or_insert(until);
            }
        }
        let before = self.cards.len();
        self.cards.retain(|e| {
            e.leaving
                .is_none_or(|t| now.saturating_duration_since(t) < FADE)
        });
        if self
            .pinned
            .is_some_and(|id| !self.cards.iter().any(|e| e.id == id))
        {
            self.pinned = None;
        }
        if self.cards.len() != before && !self.hover {
            self.layout();
        }
    }

    /// When [`Self::update`] has something to do next: the next fade frame or hide time.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        self.cards
            .iter()
            .filter_map(|e| {
                if e.leaving.is_some() || now.saturating_duration_since(e.shown) + FRAME < FADE {
                    return Some(now + FRAME);
                }
                match e.timer {
                    Timer::Runs { until } => Some(until),
                    _ => None,
                }
            })
            .min()
    }

    pub fn placed(&self, now: Instant) -> impl Iterator<Item = Placed> + '_ {
        self.cards.iter().map(move |e| {
            // The first frame is already one step in: a card shown at opacity 0 would wait a
            // timer tick to become visible.
            let fade_in =
                (now.saturating_duration_since(e.shown) + FRAME).as_secs_f32() / FADE.as_secs_f32();
            let fade_out = e.leaving.map_or(1.0, |t| {
                1.0 - now.saturating_duration_since(t).as_secs_f32() / FADE.as_secs_f32()
            });
            Placed {
                id: e.id,
                at: e.at,
                alpha: (fade_in.min(fade_out).clamp(0.0, 1.0) * 255.0).round() as u8,
            }
        })
    }

    /// Stacks each work area's cards upward from their bottom corner, newest at the bottom, and
    /// drops the oldest ones that do not fit. Cards in the two corners of one work area are two
    /// columns.
    fn layout(&mut self) {
        let mut keep = vec![true; self.cards.len()];
        let mut bottoms: Vec<(Rect, Side, i32)> = Vec::new();
        let pinned = self
            .cards
            .iter_mut()
            .find(|e| Some(e.id) == self.pinned)
            .map(|e| {
                let margin = scaled(MARGIN, e.scale);
                let x = match e.side {
                    Side::Left => e.work.x + margin,
                    Side::Right => e.work.right() - margin - e.width,
                };
                e.at = Point::new(x, e.work.y + margin);
                (
                    e.work,
                    e.side,
                    e.at.y + e.height + scaled(GAP, e.scale),
                    e.width,
                )
            });
        for i in (0..self.cards.len()).rev() {
            let e = &mut self.cards[i];
            if Some(e.id) == self.pinned {
                continue;
            }
            let s = e.scale;
            let margin = scaled(MARGIN, s);
            let slot = match bottoms
                .iter_mut()
                .find(|(w, side, _)| *w == e.work && *side == e.side)
            {
                Some(slot) => slot,
                None => {
                    bottoms.push((e.work, e.side, e.work.bottom() - margin));
                    bottoms.last_mut().expect("just pushed")
                }
            };
            let first = slot.2 == e.work.bottom() - margin;
            let top = slot.2 - e.height;
            let pin = pinned.filter(|(work, side, ..)| *work == e.work && *side == e.side);
            let ceiling = pin.map_or(e.work.y + margin, |(_, _, limit, _)| limit);
            if !first && top < ceiling {
                keep[i] = false;
                continue;
            }
            // On a very short display the newest card may be taller than
            // the remaining column. Keep it accessible beside the pin.
            let inset = if first
                && top < ceiling
                && let Some((_, _, _, width)) = pin
            {
                (width + scaled(GAP, s)).min((e.work.width - 2 * margin - e.width).max(0))
            } else {
                0
            };
            let x = match e.side {
                Side::Left => e.work.x + margin + inset,
                Side::Right => e.work.right() - margin - e.width - inset,
            };
            e.at = Point::new(x, top);
            slot.2 = top - scaled(GAP, s);
        }
        let mut keep = keep.into_iter();
        self.cards.retain(|_| keep.next().unwrap_or(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(w: u32, h: u32) -> ((i32, i32), (i32, i32)) {
        let g = Geometry::of(w, h, 1.0);
        (
            (g.frame.width, g.frame.height),
            (g.image.width, g.image.height),
        )
    }

    #[test]
    fn a_late_failure_stops_a_fade() {
        let now = Instant::now();
        let mut stack = Stack::default();
        let id = stack.add(
            now,
            (248, 160),
            Rect::new(0, 0, 800, 600),
            Side::Right,
            1.0,
            Some(Duration::from_secs(1)),
        );
        stack.close(now, id);
        stack.keep(id);
        stack.update(now + Duration::from_secs(30));
        assert_eq!(stack.placed(now + Duration::from_secs(30)).count(), 1);
        for dark in [true, false] {
            for scale in [1.0, 2.0] {
                let card = Card::notice(scale, "Снимки сохраняются").unwrap();
                assert!(card.render(Palette::of(dark), true).is_some());
            }
        }
    }

    #[test]
    fn thumbnail_rule_matches_the_design_table() {
        assert_eq!(sizes(1920, 1080), ((240, 135), (240, 135)));
        assert_eq!(sizes(1080, 1920), ((240, 240), (135, 240)));
        assert_eq!(sizes(3440, 600), ((240, 64), (240, 42)));
        assert_eq!(sizes(90, 40), ((240, 64), (90, 40)));
        let g = Geometry::of(1920, 1080, 1.0);
        assert_eq!((g.width, g.height), (248, 167));
        // Centered in its box.
        assert_eq!(Geometry::of(90, 40, 1.0).image, Rect::new(79, 16, 90, 40));
    }

    #[test]
    fn scales_with_the_monitor() {
        let g = Geometry::of(1920, 1080, 1.25);
        assert_eq!((g.width, g.frame.width), (310, 300));
        assert!(g.on_close(310 - 10 - 15, 10 + 15));
        assert!(!g.on_close(150, 100));
    }

    #[test]
    fn display_labels_keep_the_original_resolution_through_recovery_and_rescaling() {
        let data = vec![40; 640 * 960 * 4];
        let image = BgrxView {
            data: &data,
            width: 640,
            height: 960,
            stride: 640 * 4,
        };
        for scale in [1.0, 1.5, 2.0] {
            let mut card = Card::new(&image, scale, Status::Copied, Some("Открыть")).unwrap();
            let thumb = card.thumb.clone();
            assert!(card.monitor.is_none());
            card.identify_monitor(2, &image);
            card.set_recovery(Some(Recovery::Save));
            card.status = Status::Failed {
                reason: "диск заполнен",
            };
            for dark in [true, false] {
                assert!(card.render(Palette::of(dark), true).is_some());
            }
            assert_eq!(card.monitor.as_deref(), Some("Экран 2 · 640 × 960"));
            assert!(thumb.data() == card.thumb.data());
            assert!(fits("Экран 12 · 11520 × 6480", 186.0 * scale, scale));
            assert_eq!(card.hit(Point::new(26, 22), true), CardAction::Open);
        }
    }

    #[test]
    fn recovery_buttons_match_their_hit_areas_and_keep_the_warning_on_hover() {
        let data = [80; 4];
        let image = BgrxView {
            data: &data,
            width: 1,
            height: 1,
            stride: 4,
        };
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut card = Card::new(
                &image,
                scale,
                Status::Warning("Буфер недоступен"),
                Some("Открыть · потяните в чат"),
            )
            .unwrap();
            let original = card.geometry;
            assert!(fits(card.action.unwrap(), 209.0 * scale, scale));
            for mode in [Recovery::Copy, Recovery::Save, Recovery::Both] {
                card.set_recovery(Some(mode));
                assert_eq!(card.geometry.image, original.image);
                assert_eq!(card.hit(Point::new(5, 5), true), CardAction::Open);
                assert_eq!(
                    card.hit(Point::new(original.width - 12, 12), true),
                    CardAction::Close
                );
                assert_eq!(
                    card.hit(Point::new(0, original.height), true),
                    CardAction::Ignore
                );
                assert_eq!(
                    card.buttons().count(),
                    if mode == Recovery::Copy { 1 } else { 2 }
                );
                for (bounds, label, action) in card.buttons() {
                    assert!(fits(label, bounds.width as f32 - 6.0 * scale, scale));
                    assert_eq!(
                        card.hit(Point::new(bounds.x + bounds.width / 2, bounds.y + 1), true),
                        action
                    );
                }
                for dark in [true, false] {
                    let p = Palette::of(dark);
                    let normal = card.render(p, false).unwrap();
                    let hover = card.render(p, true).unwrap();
                    // The hover border changes color. Compare the body of the status row.
                    for y in original.frame.bottom()..original.height {
                        let start = ((y * original.width + 4) * 4) as usize;
                        let end = (((y + 1) * original.width - 4) * 4) as usize;
                        assert!(normal.data()[start..end] == hover.data()[start..end]);
                    }
                }
            }
            card.set_recovery(None);
            assert_eq!(card.geometry, original);
        }
    }

    #[test]
    fn pin_hit_area_follows_visibility_without_covering_monitor_or_close() {
        let image = BgrxView {
            data: &[8; 4],
            width: 1,
            height: 1,
            stride: 4,
        };
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut card = Card::new(&image, scale, Status::Copied, Some("Открыть")).unwrap();
            card.identify_monitor(2, &image);
            assert!(card.pin_button(true).is_none());
            card.pin = Some(false);
            let (button, label) = card.pin_button(true).unwrap();
            assert_eq!(label, "Закрепить");
            let at = Point::new(button.x + button.width / 2, button.y + button.height / 2);
            assert_eq!(card.hit(at, false), CardAction::Open);
            assert_eq!(card.hit(at, true), CardAction::Pin);
            assert!(button.y >= scaled(CLOSE_INSET + CLOSE, scale));
            assert!(!card.geometry.on_close(button.right() - 1, button.y));
            assert!(button.bottom() < card.geometry.frame.bottom());
            assert_eq!(
                card.hit(Point::new(button.x - 1, at.y), true),
                CardAction::Open
            );
            card.pin = Some(true);
            let (active, label) = card.pin_button(false).unwrap();
            assert_eq!(label, "Открепить");
            assert_eq!(card.hit(at, false), CardAction::Pin);
            let (x, y) = card.geometry.close_center();
            assert_eq!(
                card.hit(Point::new(x as i32, y as i32), false),
                CardAction::Close
            );
            for dark in [true, false] {
                let palette = Palette::of(dark);
                let pinned = card.render(palette, false).unwrap();
                card.pin = Some(false);
                let plain = card.render(palette, false).unwrap();
                let hovered = card.render(palette, true).unwrap();
                let start =
                    ((active.y + active.height / 2) * card.geometry.width + active.x) as usize * 4;
                let line = start..start + active.width as usize * 4;
                assert!(plain.data()[line.clone()] != hovered.data()[line.clone()]);
                assert!(plain.data()[line.clone()] != pinned.data()[line]);
                card.pin = Some(true);
            }
        }
    }

    #[test]
    fn a_pin_follows_work_area_and_dpi_without_losing_its_thumbnail_or_timer() {
        let mut data = vec![255; 480 * 288 * 4];
        for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[0] = i as u8;
        }
        let image = BgrxView {
            data: &data,
            width: 480,
            height: 288,
            stride: 480 * 4,
        };
        let mut card = Card::new(&image, 2.0, Status::Copied, Some("Открыть")).unwrap();
        card.pin = Some(true);
        card.identify_monitor(2, &image);
        let original = card.thumb.clone();
        let mut stack = Stack::default();
        let now = Instant::now();
        let left = Rect::new(-2048, -200, 2048, 1280);
        let right = Rect::new(0, 0, 1280, 680);
        let id = stack.add(
            now,
            (card.geometry.width, card.geometry.height),
            left,
            Side::Right,
            2.0,
            Some(Duration::from_secs(3)),
        );
        stack.pin(Some(id), now);
        assert!(!stack.relocate_pin(&mut card, []));
        assert!(!stack.relocate_pin(&mut card, [(right, 1.0), (left, 2.0)]));
        let raised = Rect::new(-2048, -160, 2048, 1240);
        assert!(stack.relocate_pin(&mut card, [(right, 1.0), (raised, 2.0)]));
        assert_eq!(stack.placed(now).next().unwrap().at, Point::new(-528, -128));
        let distant = right.offset(1500, 0);
        assert!(stack.relocate_pin(&mut card, [(distant, 1.5), (right, 1.0)]));
        assert_eq!(card.geometry, Geometry::of(480, 288, 1.0));
        assert_eq!((card.thumb.width(), card.thumb.height()), (240, 144));
        let later = now + Duration::from_secs(60);
        stack.update(later);
        assert_eq!(stack.pinned(), Some(id));
        assert_eq!(stack.placed(later).next().unwrap().at, Point::new(1016, 16));
        assert!(stack.relocate_pin(&mut card, [(right, 1.25)]));
        assert_eq!(card.thumb.width(), 300);
        assert!(stack.relocate_pin(&mut card, [(left, 2.0)]));
        assert!(card.thumb.data() == original.data());
        assert_eq!(card.monitor.as_deref(), Some("Экран 2 · 480 × 288"));
        let tiny = Rect::new(0, 0, 320, 240);
        assert!(stack.relocate_pin(&mut card, [(tiny, 2.0)]));
        let at = stack.placed(later).next().unwrap().at;
        assert!(tiny.contains(at.x, at.y));
        assert!(tiny.contains(
            at.x + card.geometry.width - 1,
            at.y + card.geometry.height - 1
        ));
        stack.pin(None, later);
        assert!(!stack.relocate_pin(&mut card, [(left, 2.0)]));
        assert_eq!(
            stack.next_deadline(later),
            Some(later + Duration::from_secs(3))
        );
    }

    #[test]
    fn display_change_moves_pending_and_failed_cards_together_and_preserves_actions() {
        let data = [70, 90, 110, 255].repeat(480 * 480);
        let image = BgrxView {
            data: &data,
            width: 480,
            height: 480,
            stride: 480 * 4,
        };
        let mut waiting = Card::new(&image, 2., Status::Pending("…"), Some("Открыть")).unwrap();
        let mut failed = Card::new(&image, 2., Status::Warning("Ошибка"), Some("Открыть")).unwrap();
        failed.set_recovery(Some(Recovery::Both));
        let mut stack = Stack::default();
        let now = Instant::now();
        let before = Rect::new(-1920, -50, 1920, 1400);
        let after = Rect::new(0, 0, 1024, 670);
        let mut add =
            |g: Geometry| stack.add(now, (g.width, g.height), before, Side::Left, g.scale, None);
        let first = add(failed.geometry);
        let second = add(waiting.geometry);
        let moved = stack.relocate_cards(
            [(first, &mut failed), (second, &mut waiting)],
            [(Rect::default(), 0.), (after, 1.)],
        );
        assert_eq!(moved, [first, second]);
        assert_eq!(stack.placed(now).count(), 2);
        assert_eq!(failed.hit(Point::new(20, 285), true), CardAction::Retry);
        assert_eq!(
            failed.hit(Point::new(180, 285), true),
            CardAction::ChooseFolder
        );
        for placed in stack.placed(now) {
            let g = if placed.id == first {
                failed.geometry
            } else {
                waiting.geometry
            };
            assert_eq!(g.scale, 1.);
            assert!(after.contains(placed.at.x, placed.at.y));
            assert!(after.contains(placed.at.x + g.width - 1, placed.at.y + g.height - 1));
        }
        // A short work area fits the thumbnail, then the job fails.
        let smaller = Rect::new(0, 0, 640, 290);
        stack.relocate_cards(
            [(first, &mut failed), (second, &mut waiting)],
            [(smaller, 1.)],
        );
        waiting.set_recovery(Some(Recovery::Save));
        stack.resize_recovery(second, &mut waiting, 1., now);
        stack.update(now + Duration::from_secs(60));
        let at = stack.placed(now).find(|p| p.id == second).unwrap().at;
        let g = waiting.geometry;
        assert!(g.scale < 1.);
        assert!(smaller.contains(at.x, at.y));
        assert!(smaller.contains(at.x + g.width - 1, at.y + g.height - 1));
        assert_eq!(
            waiting.hit(Point::new(20, g.height - 16), false),
            CardAction::Retry
        );
    }

    #[test]
    fn unpin_restarts_a_late_drag_but_does_not_expire_a_failure() {
        let now = Instant::now();
        let mut stack = Stack::default();
        let work = Rect::new(0, 0, 1200, 900);
        let timeout = Duration::from_secs(3);
        let held = stack.add(now, (248, 140), work, Side::Left, 1., Some(timeout));
        let failed = stack.add(now, (248, 140), work, Side::Left, 1., Some(timeout));
        stack.hold(held);
        stack.keep(failed);
        let later = now + timeout * 3;
        stack.update(later);
        assert_eq!(stack.placed(later).count(), 2);
        stack.pin(Some(held), later);
        stack.pin(None, later);
        stack.update(later + timeout + FADE);
        assert_eq!(
            stack
                .placed(later + timeout + FADE)
                .map(|p| p.id)
                .collect::<Vec<_>>(),
            [failed]
        );
    }

    #[test]
    fn replacing_one_pin_restarts_its_original_timer_after_hover() {
        let mut stack = Stack::default();
        let now = Instant::now();
        let work = Rect::new(-1200, -900, 1200, 900);
        let timeout = Duration::from_secs(5);
        let first = stack.add(now, (248, 140), work, Side::Left, 1.0, Some(timeout));
        stack.pin(Some(first), now);
        let later = now + 20 * timeout;
        stack.update(later);
        assert_eq!(stack.pinned(), Some(first));
        assert_eq!(stack.next_deadline(later), None);
        assert_eq!(
            stack.placed(later).next().unwrap().at,
            Point::new(-1184, -884)
        );
        let second = stack.add(later, (248, 140), work, Side::Right, 1.0, Some(timeout));
        stack.hover(later, true);
        stack.pin(Some(second), later);
        stack.pin(Some(9999), later);
        assert_eq!(stack.pinned(), Some(second));
        let leave = later + 2 * timeout;
        stack.update(leave);
        assert_eq!(stack.placed(leave).count(), 2);
        stack.hover(leave, false);
        assert_eq!(stack.next_deadline(leave), Some(leave + timeout));
        stack.update(leave + timeout + FADE);
        assert_eq!(stack.placed(leave + timeout + FADE).count(), 1);
        let end = leave + 2 * timeout;
        stack.close(end, second);
        stack.update(end + FADE);
        assert!(stack.is_empty());
        assert_eq!(stack.pinned(), None);
    }

    #[test]
    fn pin_reserves_its_column_and_survives_overflow_and_retry() {
        let mut stack = Stack::default();
        let now = Instant::now();
        let work = Rect::new(0, 0, 1024, 600);
        let first = stack.add(now, (248, 272), work, Side::Right, 1.0, None);
        stack.pin(Some(first), now);
        let second = stack.add(now, (248, 272), work, Side::Right, 1.0, None);
        assert!(!stack.has_room(42, work, Side::Right, 1.0));
        assert!(stack.has_room(272, work, Side::Left, 1.0));
        let latest = stack.add(now, (248, 272), work, Side::Right, 1.0, None);
        assert!(!stack.placed(now).any(|p| p.id == second));
        stack.resize(latest, 306, now, None);
        let pinned = stack.placed(now).find(|p| p.id == first).unwrap();
        let latest = stack.placed(now).find(|p| p.id == latest).unwrap();
        assert!(latest.at.x + 248 < pinned.at.x);
        let timeout = Duration::from_secs(3);
        stack.resize(first, 200, now, Some(timeout));
        stack.update(now + 2 * timeout);
        assert_eq!(stack.pinned(), Some(first));
        assert_eq!(stack.next_deadline(now + 2 * timeout), None);
        stack.pin(None, now + 2 * timeout);
        assert_eq!(
            stack.next_deadline(now + 2 * timeout),
            Some(now + 3 * timeout)
        );
        stack.update(now + 3 * timeout + FADE);
        assert!(
            stack
                .placed(now + 3 * timeout + FADE)
                .all(|p| p.id != first)
        );
    }

    #[test]
    fn displaced_recovery_waits_for_space_in_its_own_column() {
        let mut stack = Stack::default();
        let now = Instant::now();
        let work = Rect::new(-800, -600, 800, 600);
        let id = stack.add(now, (248, 272), work, Side::Left, 1.0, None);
        assert!(stack.has_room(272, work, Side::Left, 1.0));
        assert!(!stack.has_room(306, work, Side::Left, 1.0));
        assert!(stack.has_room(306, work, Side::Right, 1.0));
        stack.close(now, id);
        stack.update(now + Duration::from_secs(1));
        assert!(stack.has_room(306, work, Side::Left, 1.0));
    }

    #[test]
    fn adding_actions_to_the_oldest_card_cannot_evict_it() {
        let mut stack = Stack::default();
        let now = Instant::now();
        let work = Rect::new(0, 0, 800, 330);
        let first = stack.add(now, (248, 140), work, Side::Left, 1.0, None);
        stack.add(now, (248, 140), work, Side::Left, 1.0, None);
        stack.resize(first, 174, now, None);
        assert!(stack.placed(now).any(|p| p.id == first));
    }

    #[test]
    fn resizing_a_retry_reflows_the_stack_and_restarts_the_timer_only_on_success() {
        let mut stack = Stack::default();
        let now = Instant::now();
        let work = Rect::new(-1200, 0, 1200, 960);
        let id = stack.add(now, (248, 140), work, Side::Left, 1.0, None);
        let second = stack.add(now, (248, 140), work, Side::Left, 1.0, None);
        stack.resize(second, 174, now, None);
        let first = stack.placed(now).find(|p| p.id == id).unwrap();
        let last = stack.placed(now).find(|p| p.id == second).unwrap();
        assert_eq!(last.at.y - first.at.y, 148);
        assert_eq!(last.at.y + 174, 944);
        stack.hover(now, true);
        stack.resize(second, 140, now, Some(Duration::from_secs(3)));
        let later = now + Duration::from_secs(30);
        stack.update(later);
        assert_eq!(stack.placed(later).count(), 2);
        stack.hover(later, false);
        stack.update(later + Duration::from_secs(4));
        stack.update(later + Duration::from_secs(5));
        assert_eq!(stack.placed(later + Duration::from_secs(5)).count(), 1);
    }

    #[test]
    fn renders_every_state() {
        let data = vec![128u8; 64 * 32 * 4];
        let view = BgrxView {
            width: 64,
            height: 32,
            stride: 256,
            data: &data,
        };
        for status in [
            Status::Warning("Буфер недоступен"),
            Status::Pending("Сохранение…"),
            Status::CopiedAndSaved,
            Status::Copied,
            Status::Saved {
                folder: r"C:\a very long folder name\that does not fit\into the card\Shot".into(),
            },
            Status::Failed {
                reason: "нет доступа к папке",
            },
        ] {
            let card = Card::new(&view, 1.5, status, Some("Открыть в редакторе")).unwrap();
            for hover in [false, true] {
                let p = card.render(&crate::theme::LIGHT, hover).unwrap();
                // Rounded corners are clear, the body is opaque.
                assert_eq!(p.pixel(0, 0).unwrap().alpha(), 0);
                assert_eq!(p.pixel(p.width() / 2, p.height() - 3).unwrap().alpha(), 255);
            }
        }
    }

    #[test]
    fn long_texts_are_cut() {
        let room = 150.0;
        let t = fit_left("Сохранено в ", r"C:\Users\someone\Pictures\Shot", room, 1.0);
        assert!(
            t.starts_with("Сохранено в …") && t.ends_with(r"\Shot"),
            "{t}"
        );
        assert!(fits(&t, room, 1.0));
        let t = fit_right("Не сохранено: диск только для чтения", room, 1.0);
        assert!(t.ends_with('…') && fits(&t, room, 1.0), "{t}");
    }

    const WORK: Rect = Rect::new(0, 0, 1000, 600);

    fn ats(stack: &Stack, now: Instant) -> Vec<(u64, Point)> {
        stack.placed(now).map(|p| (p.id, p.at)).collect()
    }

    #[test]
    fn stacks_upward_and_drops_the_oldest() {
        let now = Instant::now();
        let mut s = Stack::default();
        let five = Some(Duration::from_secs(5));
        let a = s.add(now, (248, 167), WORK, Side::Right, 1.0, five);
        assert_eq!(ats(&s, now), [(a, Point::new(736, 417))]);
        let b = s.add(now, (248, 167), WORK, Side::Right, 1.0, five);
        assert_eq!(
            ats(&s, now),
            [(a, Point::new(736, 242)), (b, Point::new(736, 417))]
        );
        let c = s.add(now, (248, 167), WORK, Side::Right, 1.0, five);
        let d = s.add(now, (248, 167), WORK, Side::Right, 1.0, five);
        // A fourth card would cross 16 px from the top: the oldest goes.
        assert_eq!(
            ats(&s, now),
            [
                (b, Point::new(736, 67)),
                (c, Point::new(736, 242)),
                (d, Point::new(736, 417))
            ]
        );
        assert!(a < b);
    }

    #[test]
    fn the_left_corner_is_a_column_of_its_own() {
        let now = Instant::now();
        let mut s = Stack::default();
        let five = Some(Duration::from_secs(5));
        let work = Rect::new(-1000, 40, 1000, 600);
        let a = s.add(now, (248, 167), work, Side::Left, 1.0, five);
        assert_eq!(ats(&s, now), [(a, Point::new(-984, 457))]);
        // A card on the right starts at the bottom; the left column stays as it was.
        let b = s.add(now, (248, 167), work, Side::Right, 1.0, five);
        let c = s.add(now, (248, 167), work, Side::Left, 1.0, five);
        assert_eq!(
            ats(&s, now),
            [
                (a, Point::new(-984, 282)),
                (b, Point::new(-264, 457)),
                (c, Point::new(-984, 457))
            ]
        );
    }

    #[test]
    fn hover_pauses_timers_and_the_layout() {
        let t0 = Instant::now();
        let mut s = Stack::default();
        let a = s.add(
            t0,
            (248, 167),
            WORK,
            Side::Right,
            1.0,
            Some(Duration::from_secs(5)),
        );
        let b = s.add(
            t0,
            (248, 100),
            WORK,
            Side::Right,
            1.0,
            Some(Duration::from_secs(1)),
        );
        assert_eq!(s.next_deadline(t0), Some(t0 + FRAME));
        assert_eq!(
            s.placed(t0 + FADE).map(|p| p.alpha).collect::<Vec<_>>(),
            [255, 255]
        );

        s.hover(t0 + Duration::from_millis(500), true);
        s.close(t0 + Duration::from_millis(600), b);
        s.update(t0 + Duration::from_secs(10));
        // b is gone; a waits where it was, its timer paused.
        assert_eq!(ats(&s, t0), [(a, Point::new(736, 309))]);
        assert_eq!(s.next_deadline(t0 + Duration::from_secs(10)), None);

        let back = t0 + Duration::from_secs(20);
        s.hover(back, false);
        assert_eq!(ats(&s, back), [(a, Point::new(736, 417))]);
        assert_eq!(
            s.next_deadline(back),
            Some(back + Duration::from_millis(4500))
        );
        s.update(back + Duration::from_millis(4500) + FADE);
        assert!(s.is_empty());
    }

    #[test]
    fn a_failed_card_stays() {
        let t0 = Instant::now();
        let mut s = Stack::default();
        let a = s.add(
            t0,
            (248, 167),
            WORK,
            Side::Right,
            1.0,
            Some(Duration::from_secs(5)),
        );
        s.keep(a);
        s.update(t0 + Duration::from_secs(60));
        assert_eq!(s.placed(t0).count(), 1);
        assert_eq!(s.next_deadline(t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn failure_reasons() {
        let e = io::Error::from(io::ErrorKind::PermissionDenied);
        assert_eq!(failure_reason(&e), "нет доступа к папке");
    }
}
