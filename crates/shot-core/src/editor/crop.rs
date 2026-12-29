//! Crop and redaction gestures use the same inclusive source pixels. The view and
//! objects keep their original coordinates, including when a crop is undone.

use super::{Change, Drag, Edit, Editor, Pt, Tool, View};
use crate::canvas;
use crate::geom::Rect;
use crate::image::BgrxMut;
use crate::theme::{OVERLAY_DIM, OVERLAY_FRAME, OVERLAY_FRAME_HALO, stroke};
use tiny_skia::Pixmap;

pub(super) fn full(image: &Pixmap) -> Rect {
    Rect::new(0, 0, image.width() as i32, image.height() as i32)
}

/// The source pixels under one physical display pixel. The pointer can be fractional on
/// macOS, so take the display cell before mapping it. At 150%, for example, column 1 shows
/// source pixel 1 (the cell's center), although its left edge is still in source pixel 0.
pub(super) fn footprint(view: &View, x: f32, y: f32) -> Rect {
    let bounds = view.crop();
    let shown = view.shown();
    let span = |position: f32, origin: i32, src: i32, dst: i32| {
        let d = (position.floor() as i32 - origin).clamp(0, dst - 1);
        if src <= dst {
            (super::backdrop::sample(d, dst, src as usize) as i32, 1)
        } else {
            // Downsampling combines several pixels. Include the entire cell, without adding
            // an extra row or column when the far edge is exactly on an integer boundary.
            let (d, src, dst) = (i64::from(d), i64::from(src), i64::from(dst));
            let start = d * src / dst;
            let end = ((d + 1) * src - 1) / dst;
            (start as i32, (end - start + 1) as i32)
        }
    };
    let (x, w) = span(x, shown.x, bounds.width, shown.width);
    let (y, h) = span(y, shown.y, bounds.height, shown.height);
    Rect::new(bounds.x + x, bounds.y + y, w, h)
}

pub(super) fn corners(rect: Rect) -> (Pt, Pt) {
    (
        Pt::new(rect.x as f32, rect.y as f32),
        Pt::new(rect.right() as f32, rect.bottom() as f32),
    )
}

/// Match the backdrop in both directions. An enlarged pixel is covered iff its center samples
/// a covered source pixel. When reduced, cover every cell that may include a protected pixel.
pub(super) fn raster_span(a: f32, b: f32, zoom: f32) -> (i32, i32) {
    if zoom > 1.0 {
        ((a - 0.5).ceil() as i32, (b - 0.5).ceil() as i32)
    } else {
        (a.floor() as i32, b.ceil() as i32)
    }
}

fn shown(view: &View, rect: Rect) -> Rect {
    let (a, b) = corners(rect);
    let (x0, y0) = view.to_window(a);
    let (x1, y1) = view.to_window(b);
    let (x, right) = raster_span(x0, x1, view.zoom());
    let (y, bottom) = raster_span(y0, y1, view.zoom());
    Rect::new(x, y, right - x, bottom - y)
}

impl Editor {
    pub(super) fn finish_crop(&mut self, rect: Rect) {
        let previous = self.view.crop();
        if rect == previous || (rect.width == 1 && rect.height == 1) {
            return;
        }
        self.history.record(
            Change {
                index: 0,
                edit: Edit::Crop(previous),
                selected: self.selected.take(),
            },
            None,
        );
        self.hovered = None;
        self.view.set_crop(rect);
        self.tool = Tool::Select;
    }

    pub(super) fn crop_preview(&self) -> Option<Rect> {
        match self.drag {
            Drag::Crop { rect, .. } => Some(shown(&self.view, rect)),
            _ => None,
        }
    }

    /// Once the dim is in place only the band between the two frames can change.
    pub(super) fn damage_crop(&mut self, old: Option<Rect>) {
        let new = self.crop_preview();
        if old == new {
            return;
        }
        let margin = 2 * stroke(1.0, self.scale());
        match (old, new) {
            (Some(a), Some(b)) => {
                let keep = a.intersect(&b).unwrap_or_default();
                for r in [a, b] {
                    self.damage.extend(r.inflate(margin).subtract(&keep));
                }
            }
            _ => self.damage.push(self.view.shown().inflate(margin)),
        }
    }

    pub(super) fn draw_crop(&self, out: &mut BgrxMut, region: Rect) {
        let Some(rect) = self.crop_preview() else {
            return;
        };
        let image = self.view.shown();
        let offset = |r: Rect| r.offset(-region.x, -region.y);
        let line = stroke(1.0, self.scale());
        for r in image.subtract(&rect) {
            canvas::fill(out, offset(r), OVERLAY_DIM);
        }
        let mut inner = rect;
        for color in [OVERLAY_FRAME, OVERLAY_FRAME_HALO] {
            let outer = inner.inflate(line);
            for r in outer.subtract(&inner) {
                canvas::fill(out, offset(r), color);
            }
            inner = outer;
        }
    }
}
