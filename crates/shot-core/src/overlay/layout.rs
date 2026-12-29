//! Where each overlay element sits on one monitor (DES-002 "Geometry" and "Placement"), and
//! which pixels change between two layouts.

use crate::geom::{Point, Rect};
use crate::text;
use crate::theme::{TYPE_CAPTION, TYPE_LABEL, scaled, stroke};

use super::selection::{Selection, TargetKind};

// Logical px at 100% scale.
const AREA_FRAME: f32 = 1.0;
const WINDOW_FRAME: f32 = 2.0;
const FRAME_HALO: f32 = 1.0;
const CROSSHAIR_GAP: f32 = 3.0;
const CROSSHAIR_ARM: f32 = 8.0;
const CROSSHAIR_WIDTH: f32 = 1.0;
const CROSSHAIR_HALO: f32 = 1.0;
const LABEL_OFFSET: f32 = 16.0;
const LABEL_EDGE: f32 = 8.0;
pub(super) const LABEL_HEIGHT: f32 = 20.0;
pub(super) const LABEL_PAD_X: f32 = 6.0;
pub(super) const LABEL_PAD_Y: f32 = 2.0;
pub(super) const HINT_HEIGHT: f32 = 32.0;
pub(super) const HINT_PAD_X: f32 = 14.0;
pub(super) const HINT_PAD_Y: f32 = 8.0;
pub(super) const HINT_KEY_GAP: f32 = 6.0;
pub(super) const HINT_PAIR_GAP: f32 = 16.0;
const HINT_EDGE: f32 = 24.0;
const HINT_AVOID: f32 = 96.0;
const MAGNIFIER_CELL: f32 = 8.0;
const MAGNIFIER_GAP: f32 = 4.0;
pub(super) const CELLS: i32 = 13;

/// Key hint pairs: the key in `type.label`, the action in `type.caption`.
pub(super) type Hints = &'static [(&'static str, &'static str)];
pub(super) const HINT: Hints = &[
    ("Клик", "окно"),
    ("Протянуть", "область"),
    ("Space", "весь экран"),
    ("M", "лупа"),
    ("Esc", "отмена"),
];

/// Everything drawn on one monitor, in that monitor's own pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    /// The undimmed rect. It may lie partly or wholly off this monitor.
    pub target: Rect,
    /// Frame width directly outside the target, then the halo outside the frame.
    pub frame: i32,
    pub halo: i32,
    pub crosshair: Option<Crosshair>,
    pub label: Option<Label>,
    pub magnifier: Option<Magnifier>,
    pub hint: Option<Hint>,
}

/// One square per source pixel. `source` is the center pixel in this monitor's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Magnifier {
    pub rect: Rect,
    pub source: Point,
    pub cell: i32,
    pub stroke: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Crosshair {
    pub hot: Point,
    pub gap: i32,
    pub arm: i32,
    pub width: i32,
    pub halo: i32,
}

impl Crosshair {
    /// Right, left, down, up.
    pub fn arms(&self) -> [Rect; 4] {
        let Crosshair {
            hot,
            gap,
            arm,
            width,
            ..
        } = *self;
        let top = hot.y - (width - 1) / 2;
        let left = hot.x - (width - 1) / 2;
        [
            Rect::new(hot.x + gap, top, arm, width),
            Rect::new(hot.x - gap - arm + 1, top, arm, width),
            Rect::new(left, hot.y + gap, width, arm),
            Rect::new(left, hot.y - gap - arm + 1, width, arm),
        ]
    }

    pub fn bounds(&self) -> Rect {
        let r = self.gap + self.arm + self.width + self.halo;
        Rect::new(self.hot.x - r, self.hot.y - r, 2 * r + 1, 2 * r + 1)
    }
}

/// The size label: what it says and where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Label {
    pub rect: Rect,
    pub size: (i32, i32),
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Hint {
    pub rect: Rect,
    pub scale: f32,
}

impl Layout {
    #[cfg(test)]
    pub fn new(selection: &Selection, monitor: usize, show_hint: bool, magnify: bool) -> Self {
        Self::for_hints(selection, monitor, show_hint.then_some(HINT), magnify)
    }
    pub fn for_hints(
        selection: &Selection,
        monitor: usize,
        hints: Option<Hints>,
        magnify: bool,
    ) -> Self {
        let monitors = selection.monitors();
        let m = &monitors[monitor];
        let origin = (-m.rect.x, -m.rect.y);
        let target = selection.target();
        // The frame belongs to the target, so it keeps one width where it spills onto a
        // neighbour with another scale.
        let ts = monitors[target.monitor].scale;
        let frame = match target.kind {
            TargetKind::Area => AREA_FRAME,
            TargetKind::Window | TargetKind::Monitor => WINDOW_FRAME,
        };
        let mut layout = Layout {
            target: target.rect.offset(origin.0, origin.1),
            frame: stroke(frame, ts),
            halo: stroke(FRAME_HALO, ts),
            crosshair: None,
            label: None,
            magnifier: None,
            hint: None,
        };
        let cursor = selection.cursor_monitor();
        // A drag is clamped to its starting monitor. Show its actual endpoint even if
        // the cursor has crossed onto another display or a gap between displays.
        let endpoint = if magnify && selection.dragging() {
            target.monitor
        } else {
            cursor
        };
        if cursor != monitor && endpoint != monitor {
            return layout;
        }

        let s = m.scale;
        let hot = selection.hot();
        let hot = Point::new(hot.x + origin.0, hot.y + origin.1);
        layout.crosshair = (cursor == monitor).then_some(Crosshair {
            hot,
            gap: scaled(CROSSHAIR_GAP, s),
            arm: scaled(CROSSHAIR_ARM, s),
            width: stroke(CROSSHAIR_WIDTH, s),
            halo: stroke(CROSSHAIR_HALO, s),
        });

        if cursor == monitor
            && let Some(pairs) = hints
        {
            layout.hint = hint(m.work.offset(origin.0, origin.1), hot, s, pairs);
        }
        if endpoint != monitor {
            return layout;
        }

        let size = (target.rect.width, target.rect.height);
        let (w, h) = (label_width(size, s), scaled(LABEL_HEIGHT, s));
        let (offset, edge) = (scaled(LABEL_OFFSET, s), scaled(LABEL_EDGE, s));
        let mut x = hot.x + offset;
        if x + w > m.rect.width - edge {
            x = hot.x - offset - w;
        }
        let mut y = hot.y + offset;
        if y + h > m.rect.height - edge {
            y = hot.y - offset - h;
        }
        layout.label = Some(Label {
            rect: Rect::new(x, y, w, h),
            size,
            scale: s,
        });

        if magnify {
            let bounds = Rect::new(0, 0, m.rect.width, m.rect.height);
            let end = selection.endpoint();
            let sample = Point::new(end.x + origin.0, end.y + origin.1);
            layout.place_magnifier(bounds.clamp(sample), bounds.inflate(-edge));
        }
        layout
    }

    /// Keep the size label with the lens. Prefer bottom right, then flip at the edges.
    /// On small displays slide the group along an edge or shrink the cells as needed.
    fn place_magnifier(&mut self, source: Point, bounds: Rect) {
        let Some(mut label) = self.label else { return };
        let s = label.scale;
        let pad = stroke(1.0, s);
        let gap = scaled(MAGNIFIER_GAP, s);
        let offset = scaled(LABEL_OFFSET, s);
        // Even at the middle of a very narrow display, one side has this much room.
        let available = bounds.width / 2 - offset;
        if label.rect.width > available {
            label.scale = (s * (available - 2) as f32 / label.rect.width as f32).max(0.75);
            label.rect.width = label_width(label.size, label.scale);
            label.rect.height = scaled(LABEL_HEIGHT, label.scale);
        }
        let min_cell = (2 * pad + 1).max(4);
        for cell in (min_cell..=scaled(MAGNIFIER_CELL, s)).rev() {
            let side = CELLS * cell + 4 * pad;
            let w = side.max(label.rect.width);
            let h = side + gap + label.rect.height;
            if w > bounds.width || h > bounds.height {
                continue;
            }
            let xs = [source.x + offset, source.x - offset - w];
            let ys = [source.y + offset, source.y - offset - h];
            let candidates = [
                (xs[0], ys[0]),
                (xs[1], ys[0]),
                (xs[0], ys[1]),
                (xs[1], ys[1]),
            ];
            let Some((group, _)) = candidates
                .into_iter()
                .filter_map(|(x, y)| {
                    let gx = x.clamp(bounds.x, bounds.right() - w);
                    let gy = y.clamp(bounds.y, bounds.bottom() - h);
                    let group = Rect::new(gx, gy, w, h);
                    let clear = gx >= source.x + offset
                        || group.right() <= source.x - offset
                        || gy >= source.y + offset
                        || group.bottom() <= source.y - offset;
                    clear.then_some((group, (gx, gy) != (x, y)))
                })
                .min_by_key(|(group, slid)| {
                    let overlaps = self
                        .hint
                        .is_some_and(|hint| hint.rect.intersect(group).is_some());
                    (overlaps, *slid)
                })
            else {
                continue;
            };
            self.hint = self
                .hint
                .filter(|hint| hint.rect.intersect(&group).is_none());
            self.magnifier = Some(Magnifier {
                rect: Rect::new(group.x + (w - side) / 2, group.y, side, side),
                source,
                cell,
                stroke: pad,
            });
            label.rect.x = group.x + (w - label.rect.width) / 2;
            label.rect.y = group.y + side + gap;
            self.label = Some(label);
            return;
        }
    }

    /// The pixels that differ between `self` and `new`, as non-empty rects inside `bounds`.
    pub fn damage(&self, new: &Layout, bounds: Rect) -> Vec<Rect> {
        let mut out = Vec::new();
        if (self.target, self.frame, self.halo) != (new.target, new.frame, new.halo) {
            // Inside both targets the frame shows through in both; outside both outer edges
            // it is dimmed in both. Everything else may change.
            let keep = self.target.intersect(&new.target).unwrap_or_default();
            for l in [self, new] {
                out.extend(l.target.inflate(l.frame + l.halo).subtract(&keep));
            }
        }
        if self.crosshair != new.crosshair {
            out.extend(self.crosshair.map(|c| c.bounds()));
            out.extend(new.crosshair.map(|c| c.bounds()));
        }
        if self.label != new.label {
            out.extend(self.label.map(|l| l.rect));
            out.extend(new.label.map(|l| l.rect));
        }
        if self.magnifier != new.magnifier {
            out.extend(self.magnifier.map(|m| m.rect));
            out.extend(new.magnifier.map(|m| m.rect));
        }
        if self.hint != new.hint {
            out.extend(self.hint.map(|h| h.rect));
            out.extend(new.hint.map(|h| h.rect));
        }
        let mut out: Vec<Rect> = out.iter().filter_map(|r| r.intersect(&bounds)).collect();
        coalesce(&mut out);
        out
    }
}

fn hint(work: Rect, hot: Point, s: f32, pairs: Hints) -> Option<Hint> {
    let available = work.width - 2 * scaled(LABEL_EDGE, s);
    let width = hint_width(s, pairs);
    let (s, w) = if width > available {
        // Leave room for rounding the gaps and paddings at fractional scale.
        let smaller = (available - 8) as f32 / hint_width(1.0, pairs) as f32;
        if smaller < 0.75 {
            return None;
        }
        (smaller, hint_width(smaller, pairs))
    } else {
        (s, width)
    };
    let h = scaled(HINT_HEIGHT, s);
    let edge = scaled(HINT_EDGE, s);
    if w > available || h + 2 * edge > work.height {
        return None;
    }
    let x = work.x + (work.width - w) / 2;
    let bottom = Rect::new(x, work.bottom() - edge - h, w, h);
    let avoid = scaled(HINT_AVOID, s) as i64;
    let rect = if bottom.distance_sq(hot) <= avoid * avoid {
        Rect::new(x, work.y + edge, w, h)
    } else {
        bottom
    };
    Some(Hint { rect, scale: s })
}

/// Merges rects whose union costs no more pixels than drawing both.
fn coalesce(rects: &mut Vec<Rect>) {
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let u = rects[i].union(&rects[j]);
                if u.area() <= rects[i].area() + rects[j].area() {
                    rects[i] = u;
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
}

pub(super) fn label_text(size: (i32, i32)) -> [String; 3] {
    [size.0.to_string(), " × ".to_string(), size.1.to_string()]
}

fn label_width(size: (i32, i32), s: f32) -> i32 {
    let text: f32 = label_text(size)
        .iter()
        .map(|t| text::width(TYPE_LABEL, s, t))
        .sum();
    text.ceil() as i32 + 2 * scaled(LABEL_PAD_X, s)
}

pub(super) fn hint_width(s: f32, hints: Hints) -> i32 {
    let pairs: f32 = hints
        .iter()
        .map(|(key, action)| {
            text::width(TYPE_LABEL, s, key)
                + scaled(HINT_KEY_GAP, s) as f32
                + text::width(TYPE_CAPTION, s, action)
        })
        .sum();
    let gaps = (hints.len() - 1) as i32 * scaled(HINT_PAIR_GAP, s);
    pairs.ceil() as i32 + gaps + 2 * scaled(HINT_PAD_X, s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{Event, Monitor};

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);

    fn selection(cursor: Point, scale: f32) -> Selection {
        let monitor = Monitor {
            rect: SCREEN,
            work: Rect::new(0, 0, 1920, 1032),
            scale,
        };
        Selection::new(
            vec![monitor],
            vec![Rect::new(200, 200, 600, 400)],
            4,
            cursor,
        )
    }

    #[test]
    fn crosshair_leaves_the_hot_spot_clear() {
        let l = Layout::new(&selection(Point::new(100, 100), 1.0), 0, false, false);
        let [right, left, down, up] = l.crosshair.unwrap().arms();
        assert_eq!(right, Rect::new(103, 100, 8, 1));
        assert_eq!(left, Rect::new(90, 100, 8, 1));
        assert_eq!(down, Rect::new(100, 103, 1, 8));
        assert_eq!(up, Rect::new(100, 90, 1, 8));
    }

    #[test]
    fn label_flips_near_the_right_and_bottom_edges() {
        let label = |p: Point| {
            Layout::new(&selection(p, 1.0), 0, false, false)
                .label
                .unwrap()
        };
        let l = label(Point::new(100, 100));
        assert_eq!((l.rect.x, l.rect.y, l.rect.height), (116, 116, 20));
        assert_eq!(l.size, (1920, 1080));

        let l = label(Point::new(1900, 1070));
        assert_eq!(l.rect.right(), 1900 - 16);
        assert_eq!(l.rect.bottom(), 1070 - 16);
    }

    #[test]
    fn frame_widths_follow_the_target_and_scale() {
        let mut s = selection(Point::new(300, 300), 1.5);
        let l = Layout::new(&s, 0, false, false);
        assert_eq!((l.frame, l.halo), (3, 2));
        s.handle(Event::Press(Point::new(300, 300)));
        s.handle(Event::Move(Point::new(400, 400)));
        let l = Layout::new(&s, 0, false, false);
        assert_eq!((l.frame, l.halo), (2, 2));
        assert_eq!(l.target, Rect::new(300, 300, 101, 101));
        assert_eq!(l.label.unwrap().rect.height, 30);
    }

    #[test]
    fn hint_moves_up_when_the_cursor_comes_near() {
        let hint = |p: Point| {
            Layout::new(&selection(p, 1.0), 0, true, false)
                .hint
                .unwrap()
                .rect
        };
        let low = hint(Point::new(960, 500));
        assert_eq!(low.bottom(), 1032 - 24);
        assert_eq!(low.height, 32);
        assert_eq!(low.x, (1920 - low.width) / 2);

        assert_eq!(hint(Point::new(960, low.y - 97)), low);
        let high = hint(Point::new(960, low.y - 96));
        assert_eq!(high.y, 24);
        assert_eq!(hint(Point::new(low.right() + 50, 1079)), high);
    }

    #[test]
    fn lens_stays_clear_of_the_cursor_and_hint_on_small_and_scaled_monitors() {
        for (w, h, scale) in [
            (320, 200, 2.0),
            (400, 640, 1.25),
            (640, 400, 1.5),
            (800, 600, 2.0),
        ] {
            let rect = Rect::new(0, 0, w, h);
            let monitor = Monitor {
                rect,
                work: rect,
                scale,
            };
            for x in [0, w / 4, w / 2, w * 3 / 4, w - 1] {
                for y in [0, h / 4, h / 2, h * 3 / 4, h - 1] {
                    let hot = Point::new(x, y);
                    let s = Selection::new(vec![monitor], vec![], 4, hot);
                    let layout = Layout::new(&s, 0, true, true);
                    let lens = layout.magnifier.unwrap();
                    let label = layout.label.unwrap().rect;
                    let group = lens.rect.union(&label);
                    assert_eq!(group.intersect(&rect), Some(group));
                    assert!(
                        group
                            .intersect(&layout.crosshair.unwrap().bounds())
                            .is_none()
                    );
                    assert!(lens.rect.intersect(&label).is_none());
                    if let Some(hint) = layout.hint {
                        assert_eq!(hint.rect.intersect(&rect), Some(hint.rect));
                        assert!(hint.rect.intersect(&group).is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn a_small_drag_step_damages_little() {
        let mut s = selection(Point::new(500, 500), 1.0);
        s.handle(Event::Press(Point::new(500, 500)));
        s.handle(Event::Move(Point::new(1500, 900)));
        let before = Layout::new(&s, 0, true, false);
        s.handle(Event::Move(Point::new(1503, 902)));
        let after = Layout::new(&s, 0, true, false);
        let damage = before.damage(&after, SCREEN);
        let area: i64 = damage.iter().map(Rect::area).sum();
        assert!(area < 20_000, "{area} px in {damage:?}");
        assert_eq!(after.damage(&after, SCREEN), []);
    }
}
