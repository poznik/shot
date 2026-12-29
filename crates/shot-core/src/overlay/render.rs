//! The overlay as the platform drives it: input in; damaged rects and their pixels out.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use crate::canvas::{self, skia_color};
use crate::geom::{Point, Rect};
use crate::image::{BgrxMut, BgrxView};
use crate::text;
use crate::theme::{
    Color, LIGHT, OVERLAY_CROSSHAIR, OVERLAY_CROSSHAIR_HALO, OVERLAY_DIM, OVERLAY_FRAME,
    OVERLAY_FRAME_HALO, OVERLAY_LABEL_BG, OVERLAY_LABEL_TEXT, OVERLAY_LABEL_TEXT_DIM, RADIUS_MD,
    RADIUS_XS, TYPE_CAPTION, TYPE_LABEL, scaled,
};

use super::layout::{
    CELLS, HINT, HINT_HEIGHT, HINT_KEY_GAP, HINT_PAD_X, HINT_PAD_Y, HINT_PAIR_GAP, Hints,
    LABEL_PAD_X, LABEL_PAD_Y, Label, Layout, Magnifier, hint_width, label_text,
};
use super::selection::{Event, Outcome, Selection};

/// A rect to redraw on one monitor, in that monitor's own pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damage {
    pub monitor: usize,
    pub rect: Rect,
}

/// What one input changed.
#[derive(Debug, Default, PartialEq)]
pub struct Update {
    pub outcome: Option<Outcome>,
    pub damage: Vec<Damage>,
}

pub struct Overlay {
    selection: Selection,
    hints: Option<Hints>,
    reselect: bool,
    guide: Option<Rect>,
    magnify: bool,
    layouts: Vec<Layout>,
    label: Option<(Label, Pixmap)>,
    hint: Option<(f32, Pixmap)>,
}

impl Overlay {
    /// `show_hint` is true for the first five captures.
    pub fn new(selection: Selection, show_hint: bool) -> Self {
        Self::with_hints(selection, show_hint.then_some(HINT))
    }

    pub fn for_capture(
        selection: Selection,
        show_hint: bool,
        mode: crate::tray::CaptureMode,
    ) -> Self {
        use crate::tray::CaptureMode;
        let hints: Hints = match mode {
            CaptureMode::Quick | CaptureMode::Repeat | CaptureMode::After => {
                return Self::new(selection, show_hint);
            }
            CaptureMode::Edit => &[
                ("Сначала правки", "без автосохранения"),
                ("Space", "этот экран"),
                ("M", "лупа"),
                ("Esc", "отмена"),
            ],
            CaptureMode::Before => &[
                ("Сравнение", "выберите область «До»"),
                ("Space", "этот экран"),
                ("Esc", "отмена"),
            ],
            CaptureMode::Text => &[
                ("Распознать текст", "выделите фрагмент"),
                ("Space", "этот экран"),
                ("Esc", "отмена"),
            ],
        };
        Self::with_hints(selection, Some(hints))
    }

    /// Only a new drag or a click inside the old frame can confirm changed geometry.
    pub fn reselect(
        selection: Selection,
        guide: Option<Rect>,
        mode: crate::tray::CaptureMode,
    ) -> Self {
        let hints: Hints = match mode {
            crate::tray::CaptureMode::Before => &[
                ("Экраны изменились", "выберите «До» заново"),
                ("Esc", "отмена"),
            ],
            crate::tray::CaptureMode::Edit => &[
                ("Сначала правки", "экраны изменились, выделите заново"),
                ("Esc", "отмена"),
            ],
            _ => &[("Экраны изменились", "выделите заново"), ("Esc", "отмена")],
        };
        let mut overlay = Self::with_hints(selection, Some(hints));
        overlay.reselect = true;
        overlay.guide = guide;
        overlay
    }

    fn with_hints(selection: Selection, hints: Option<Hints>) -> Self {
        let layouts = (0..selection.monitors().len())
            .map(|i| Layout::for_hints(&selection, i, hints, false))
            .collect();
        Self {
            selection,
            hints,
            magnify: false,
            reselect: false,
            guide: None,
            layouts,
            label: None,
            hint: None,
        }
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Applies one input and reports the rects to redraw with [`Overlay::render`].
    pub fn handle(&mut self, event: Event) -> Update {
        if event == Event::ToggleMagnifier {
            self.magnify = !self.magnify;
        }
        let outcome = self.selection.handle(event).and_then(|result| {
            use super::selection::TargetKind;
            match result {
                Outcome::AllMonitors if self.reselect => None,
                Outcome::Capture(mut t) if self.reselect && t.kind != TargetKind::Area => {
                    if Some(t.rect) != self.guide {
                        return None;
                    }
                    t.kind = TargetKind::Area;
                    Some(Outcome::Capture(t))
                }
                _ => Some(result),
            }
        });
        let mut damage = Vec::new();
        for (i, m) in self.selection.monitors().iter().enumerate() {
            let new = Layout::for_hints(&self.selection, i, self.hints, self.magnify);
            let bounds = Rect::new(0, 0, m.rect.width, m.rect.height);
            let rects = self.layouts[i].damage(&new, bounds);
            damage.extend(rects.into_iter().map(|rect| Damage { monitor: i, rect }));
            self.layouts[i] = new;
        }
        Update { outcome, damage }
    }

    /// Draws the `clip` part of one monitor into `canvas`: the frozen `frame` of that monitor,
    /// which has the canvas's size, and every overlay layer over it.
    pub fn render(&mut self, monitor: usize, frame: &BgrxView, canvas: &mut BgrxMut, clip: Rect) {
        debug_assert_eq!((frame.width, frame.height), (canvas.width, canvas.height));
        let bounds = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
        let Some(clip) = clip.intersect(&bounds) else {
            return;
        };
        let l = self.layouts[monitor];

        // Frozen frame, dimmed outside the target.
        if let Some(inner) = l.target.intersect(&clip) {
            canvas::copy(canvas, frame, inner);
        }
        for part in clip.subtract(&l.target) {
            canvas::copy_under(canvas, frame, part, OVERLAY_DIM);
        }

        let screen = self.selection.monitors()[monitor].rect;
        if let Some(guide) = self.guide.and_then(|r| r.intersect(&screen)) {
            for part in ring(guide.offset(-screen.x, -screen.y), l.frame) {
                fill(canvas, part, clip, OVERLAY_LABEL_TEXT);
            }
        }

        // Frame and halo outside the target.
        for r in ring(l.target, l.frame) {
            fill(canvas, r, clip, OVERLAY_FRAME);
        }
        for r in ring(l.target.inflate(l.frame), l.halo) {
            fill(canvas, r, clip, OVERLAY_FRAME_HALO);
        }

        if let Some(hint) = l.hint {
            let at = Point::new(hint.rect.x, hint.rect.y);
            canvas::draw_sprite(canvas, self.hint_sprite(hint.scale), at, clip);
        }
        if let Some(lens) = l.magnifier {
            draw_magnifier(canvas, frame, lens, clip);
        }
        if let Some(label) = l.label {
            let at = Point::new(label.rect.x, label.rect.y);
            canvas::draw_sprite(canvas, self.label_sprite(label), at, clip);
        }
        if let Some(c) = l.crosshair {
            // Arms and their halos never overlap each other, so the order is free.
            for arm in c.arms() {
                fill(canvas, arm.inflate(c.halo), clip, OVERLAY_CROSSHAIR_HALO);
                fill(canvas, arm, clip, OVERLAY_CROSSHAIR);
            }
        }
    }

    fn label_sprite(&mut self, label: Label) -> &Pixmap {
        if self
            .label
            .as_ref()
            .is_none_or(|(l, _)| (l.size, l.scale) != (label.size, label.scale))
        {
            self.label = Some((label, draw_label(label)));
        }
        &self.label.as_ref().expect("just drawn").1
    }

    fn hint_sprite(&mut self, scale: f32) -> &Pixmap {
        if self.hint.as_ref().is_none_or(|(s, _)| *s != scale) {
            self.hint = Some((scale, draw_hint(scale, self.hints.expect("hint layout"))));
        }
        &self.hint.as_ref().expect("just drawn").1
    }
}

/// Draw the original BGRX pixels at integer zoom. Always read the immutable frame so
/// neither the dim nor a previous lens nor the outline can leak into the sample.
fn draw_magnifier(canvas: &mut BgrxMut, frame: &BgrxView, lens: Magnifier, clip: Rect) {
    let Some(clip) = clip.intersect(&lens.rect) else {
        return;
    };
    let Magnifier {
        rect,
        source,
        cell,
        stroke,
    } = lens;
    let area = rect.inflate(-2 * stroke);
    let dark = Color {
        a: 255,
        ..OVERLAY_LABEL_BG
    };
    // Missing neighbours at the edge use a solid backdrop. Never repeat an edge pixel.
    fill(canvas, rect, clip, dark);
    for r in ring(area, stroke) {
        fill(canvas, r, clip, OVERLAY_FRAME);
    }
    let Some(clip) = clip.intersect(&area) else {
        return;
    };
    for iy in 0..CELLS {
        let sy = source.y + iy - CELLS / 2;
        if !(0..frame.height as i32).contains(&sy) {
            continue;
        }
        let row = frame.row(sy as u32).as_chunks::<4>().0;
        for ix in 0..CELLS {
            let sx = source.x + ix - CELLS / 2;
            let Some(&[b, g, r, _]) = row.get(sx as usize) else {
                continue;
            };
            let pixel = Rect::new(area.x + ix * cell, area.y + iy * cell, cell, cell);
            fill(canvas, pixel, clip, Color { r, g, b, a: 255 });
        }
    }

    // A one-physical-pixel grid. The two contrasting rings sit *outside* the center cell.
    let grid = Color::hex(0x8080_8038);
    for i in 1..CELLS {
        let x = area.x + i * cell;
        let y = area.y + i * cell;
        fill(canvas, Rect::new(x, area.y, 1, area.height), clip, grid);
        fill(canvas, Rect::new(area.x, y, area.width, 1), clip, grid);
    }
    let mid = (CELLS / 2) * cell;
    let center = Rect::new(area.x + mid, area.y + mid, cell, cell);
    let [b, g, r, _] = frame.row(source.y as u32).as_chunks::<4>().0[source.x as usize];
    fill(canvas, center, clip, Color { r, g, b, a: 255 });
    for r in ring(center, stroke) {
        fill(canvas, r, clip, LIGHT.accent_solid);
    }
    for r in ring(center.inflate(stroke), stroke) {
        fill(canvas, r, clip, OVERLAY_FRAME);
    }
}

/// The band of width `w` directly outside `r`.
fn ring(r: Rect, w: i32) -> impl Iterator<Item = Rect> {
    r.inflate(w).subtract(&r)
}

fn fill(canvas: &mut BgrxMut, rect: Rect, clip: Rect, color: Color) {
    if let Some(r) = rect.intersect(&clip) {
        canvas::fill(canvas, r, color);
    }
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(skia_color(color));
    paint
}

/// Cubic Bézier control distance for a quarter circle of radius 1.
const KAPPA: f32 = 0.552_284_8;

fn fill_rounded(pixmap: &mut Pixmap, radius: f32, color: Color) {
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    let r = radius.min(w / 2.0).min(h / 2.0);
    let c = r * (1.0 - KAPPA);
    let mut p = PathBuilder::new();
    p.move_to(r, 0.0);
    p.line_to(w - r, 0.0);
    p.cubic_to(w - c, 0.0, w, c, w, r);
    p.line_to(w, h - r);
    p.cubic_to(w, h - c, w - c, h, w - r, h);
    p.line_to(r, h);
    p.cubic_to(c, h, 0.0, h - c, 0.0, h - r);
    p.line_to(0.0, r);
    p.cubic_to(0.0, c, c, 0.0, r, 0.0);
    p.close();
    if let Some(path) = p.finish() {
        let paint = paint(color);
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_label(label: Label) -> Pixmap {
    let s = label.scale;
    let (w, h) = (label.rect.width as u32, label.rect.height as u32);
    let mut pixmap = Pixmap::new(w, h).expect("label has a size");
    fill_rounded(&mut pixmap, scaled(RADIUS_XS, s) as f32, OVERLAY_LABEL_BG);
    let top = scaled(LABEL_PAD_Y, s) as f32;
    let mut x = scaled(LABEL_PAD_X, s) as f32;
    let [width, times, height] = label_text(label.size);
    for (text, color) in [
        (width, OVERLAY_LABEL_TEXT),
        (times, OVERLAY_LABEL_TEXT_DIM),
        (height, OVERLAY_LABEL_TEXT),
    ] {
        x = text::draw(&mut pixmap, TYPE_LABEL, s, &text, x, top, &paint(color));
    }
    pixmap
}

fn draw_hint(s: f32, hints: Hints) -> Pixmap {
    let (w, h) = (hint_width(s, hints) as u32, scaled(HINT_HEIGHT, s) as u32);
    let mut pixmap = Pixmap::new(w, h).expect("hint has a size");
    fill_rounded(&mut pixmap, scaled(RADIUS_MD, s) as f32, OVERLAY_LABEL_BG);
    let top = scaled(HINT_PAD_Y, s) as f32;
    // The caption's shorter line box is centered on the key's.
    let lines = scaled(TYPE_LABEL.line_height, s) - scaled(TYPE_CAPTION.line_height, s);
    let caption_top = top + lines as f32 / 2.0;
    let (key, action) = (paint(OVERLAY_LABEL_TEXT), paint(OVERLAY_LABEL_TEXT_DIM));
    let mut x = scaled(HINT_PAD_X, s) as f32;
    for (i, (key_text, action_text)) in hints.iter().enumerate() {
        if i > 0 {
            x += scaled(HINT_PAIR_GAP, s) as f32;
        }
        x = text::draw(&mut pixmap, TYPE_LABEL, s, key_text, x, top, &key);
        x += scaled(HINT_KEY_GAP, s) as f32;
        x = text::draw(
            &mut pixmap,
            TYPE_CAPTION,
            s,
            action_text,
            x,
            caption_top,
            &action,
        );
    }
    pixmap
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::Monitor;

    /// A frame with a different value in every channel of nearby pixels.
    fn pattern(width: i32, height: i32) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                data.extend([(x * 3) as u8, (y * 5) as u8, (x ^ y) as u8, 0]);
            }
        }
        data
    }

    struct Screen {
        frame: Vec<u8>,
        canvas: Vec<u8>,
        width: i32,
        height: i32,
    }

    impl Screen {
        fn new(rect: Rect) -> Self {
            let frame = pattern(rect.width, rect.height);
            let canvas = vec![0; frame.len()];
            Self {
                frame,
                canvas,
                width: rect.width,
                height: rect.height,
            }
        }

        fn draw(&mut self, overlay: &mut Overlay, monitor: usize, clip: Rect) {
            let (w, h) = (self.width as u32, self.height as u32);
            let frame = BgrxView {
                width: w,
                height: h,
                stride: w as usize * 4,
                data: &self.frame,
            };
            let mut canvas = BgrxMut {
                width: w,
                height: h,
                stride: w as usize * 4,
                data: &mut self.canvas,
            };
            overlay.render(monitor, &frame, &mut canvas, clip);
        }

        fn full(&mut self, overlay: &mut Overlay, monitor: usize) {
            self.draw(overlay, monitor, Rect::new(0, 0, self.width, self.height));
        }
    }

    #[test]
    fn crossing_between_backing_scales_keeps_the_lens_and_selection_on_the_projected_row() {
        let screen = |rect, scale| Monitor {
            rect,
            work: rect,
            scale,
        };
        let monitors = vec![
            screen(Rect::new(0, 0, 800, 600), 2.),
            screen(Rect::new(800, 0, 400, 300), 1.),
        ];
        let start = Point::new(700, 400);
        let selection = Selection::new(monitors, vec![], 4, start);
        let mut overlay = Overlay::new(selection, false);
        overlay.handle(Event::ToggleMagnifier);
        overlay.handle(Event::Press(start));
        let drag = |released| Event::ProjectedDrag {
            cursor: Point::new(820, 200),
            endpoint: Point::new(840, 400),
            released,
        };
        overlay.handle(drag(false));
        assert_eq!(overlay.selection().cursor_monitor(), 1);
        assert_eq!(
            overlay.layouts[1].crosshair.unwrap().hot,
            Point::new(20, 200)
        );
        assert_eq!(
            overlay.layouts[0].magnifier.unwrap().source,
            Point::new(799, 400)
        );
        let Some(Outcome::Capture(t)) = overlay.handle(drag(true)).outcome else {
            panic!()
        };
        assert_eq!(t.monitor, 0);
        assert_eq!(t.rect, Rect::new(700, 400, 100, 1));
    }

    #[test]
    fn changed_displays_require_a_drag_or_confirmation_inside_the_guide() {
        let rect = Rect::new(-900, 20, 900, 600);
        let guide = Rect::new(-840, 90, 120, 100);
        let outside = Point::new(-150, 150);
        let inside = Point::new(-800, 100);
        let monitors = vec![Monitor {
            rect,
            work: rect,
            scale: 1.,
        }];
        let selection = Selection::new(monitors, vec![guide], 4, outside);
        let mut overlay = Overlay::reselect(selection, Some(guide), crate::tray::CaptureMode::Edit);
        for event in [
            Event::Space,
            Event::Press(outside),
            Event::Release(outside),
            Event::Press(inside),
        ] {
            assert_eq!(overlay.handle(event).outcome, None);
        }
        let Some(Outcome::Capture(t)) = overlay.handle(Event::Release(inside)).outcome else {
            panic!()
        };
        assert_eq!(t.rect, guide);
        assert_eq!(t.kind, super::super::TargetKind::Area);
        overlay.handle(Event::Press(outside));
        let Some(Outcome::Capture(t)) = overlay.handle(Event::Release(inside)).outcome else {
            panic!()
        };
        assert_ne!(t.rect, guide);
    }

    #[test]
    fn redrawing_damage_matches_a_full_redraw() {
        let monitors = vec![
            Monitor {
                rect: Rect::new(0, 0, 800, 500),
                work: Rect::new(0, 0, 800, 460),
                scale: 1.0,
            },
            Monitor {
                rect: Rect::new(-400, -100, 400, 640),
                work: Rect::new(-400, -100, 400, 640),
                scale: 1.25,
            },
        ];
        let windows = vec![Rect::new(50, 40, 300, 200), Rect::new(-150, 100, 500, 300)];
        let p = Point::new;
        let events = [
            Event::Move(p(60, 50)),
            Event::Move(p(200, 300)),
            Event::ToggleMagnifier,
            Event::Move(p(500, 450)),
            Event::Move(p(799, 499)),
            Event::Move(p(-100, 200)),
            Event::Move(p(-300, 500)),
            Event::Move(p(-400, -100)),
            Event::Move(p(780, 480)),
            Event::ToggleMagnifier,
            Event::Press(p(700, 100)),
            Event::Move(p(702, 101)),
            Event::ToggleMagnifier,
            Event::Move(p(650, 140)),
            Event::Move(p(300, 420)),
            Event::Move(p(-200, 440)),
            Event::Move(p(-300, 442)),
            Event::ToggleMagnifier,
            Event::ToggleMagnifier,
            Event::Move(p(10, 495)),
            Event::Move(p(795, 5)),
            Event::ToggleMagnifier,
        ];
        let mut overlay = Overlay::new(
            Selection::new(monitors.clone(), windows, 4, p(400, 30)),
            true,
        );
        let mut screens: Vec<Screen> = monitors.iter().map(|m| Screen::new(m.rect)).collect();
        for (i, screen) in screens.iter_mut().enumerate() {
            screen.full(&mut overlay, i);
        }
        for event in events {
            let update = overlay.handle(event);
            for d in &update.damage {
                screens[d.monitor].draw(&mut overlay, d.monitor, d.rect);
            }
            for (i, screen) in screens.iter_mut().enumerate() {
                let mut fresh = Screen::new(monitors[i].rect);
                fresh.full(&mut overlay, i);
                assert!(
                    screen.canvas == fresh.canvas,
                    "monitor {i} differs after {event:?}"
                );
            }
        }
    }

    #[test]
    fn magnifier_samples_the_frozen_pixel_at_every_corner_and_clears_on_toggle() {
        let rect = Rect::new(-920, 30, 800, 600);
        for scale in [1.0, 1.5, 2.0] {
            let m = Monitor {
                rect,
                work: rect,
                scale,
            };
            for (x, y) in [(0, 0), (799, 0), (0, 599), (799, 599), (390, 310)] {
                let hot = Point::new(rect.x + x, rect.y + y);
                let selection = Selection::new(vec![m], vec![], 4, hot);
                let mut overlay = Overlay::new(selection, true);
                let mut screen = Screen::new(rect);
                screen.full(&mut overlay, 0);
                let original = screen.canvas.clone();
                for d in overlay.handle(Event::ToggleMagnifier).damage {
                    screen.draw(&mut overlay, 0, d.rect);
                }
                let lens = overlay.layouts[0].magnifier.unwrap();
                assert_eq!(lens.source, Point::new(x, y));
                let px = |bytes: &[u8], x, y| {
                    let start = ((y * rect.width + x) * 4) as usize;
                    [bytes[start], bytes[start + 1], bytes[start + 2]]
                };
                let center = lens.rect.inflate(-(lens.rect.width - lens.cell) / 2);
                for cy in center.y..center.bottom() {
                    for cx in center.x..center.right() {
                        assert_eq!(px(&screen.canvas, cx, cy), px(&screen.frame, x, y));
                    }
                }
                let cx = center.x + lens.cell / 2;
                let cy = center.y + lens.cell / 2;
                for dir in [-1, 1] {
                    let expected = if (0..rect.width).contains(&(x + dir)) {
                        px(&screen.frame, x + dir, y)
                    } else {
                        [OVERLAY_LABEL_BG.b, OVERLAY_LABEL_BG.g, OVERLAY_LABEL_BG.r]
                    };
                    assert_eq!(px(&screen.canvas, cx + dir * lens.cell, cy), expected);
                }
                for d in overlay.handle(Event::ToggleMagnifier).damage {
                    screen.draw(&mut overlay, 0, d.rect);
                }
                assert_eq!(overlay.layouts[0].magnifier, None);
                assert!(screen.canvas == original);
            }
        }
    }

    #[test]
    fn crossing_displays_uses_the_captured_corner_without_changing_the_result() {
        let left = Rect::new(-800, -50, 800, 600);
        let right = Rect::new(0, 0, 900, 600);
        let monitors = vec![
            Monitor {
                rect: left,
                work: left,
                scale: 1.0,
            },
            Monitor {
                rect: right,
                work: right,
                scale: 2.0,
            },
        ];
        let p = Point::new;
        for (start, end, monitor) in [
            (p(-600, 210), p(300, 140), 0),
            (p(700, 90), p(-250, 400), 1),
        ] {
            let selection = Selection::new(monitors.clone(), vec![], 4, start);
            let mut plain = Overlay::new(selection.clone(), false);
            let mut zoom = Overlay::new(selection, false);
            assert!(zoom.handle(Event::ToggleMagnifier).outcome.is_none());
            for event in [Event::Press(start), Event::Move(end)] {
                assert_eq!(plain.handle(event).outcome, zoom.handle(event).outcome);
            }
            let bounds = monitors[monitor].rect;
            let corner = bounds.clamp(end);
            assert_eq!(
                zoom.layouts[monitor].magnifier.unwrap().source,
                p(corner.x - bounds.x, corner.y - bounds.y)
            );
            assert_eq!(zoom.layouts[1 - monitor].magnifier, None);
            assert!(zoom.handle(Event::ToggleMagnifier).outcome.is_none());
            assert!(zoom.handle(Event::ToggleMagnifier).outcome.is_none());
            let release = Event::Release(end);
            assert_eq!(plain.handle(release).outcome, zoom.handle(release).outcome);
        }
    }

    #[test]
    fn dim_keeps_the_target_clear() {
        let rect = Rect::new(0, 0, 64, 48);
        let monitor = Monitor {
            rect,
            work: rect,
            scale: 1.0,
        };
        let window = Rect::new(10, 10, 20, 20);
        let selection = Selection::new(vec![monitor], vec![window], 4, Point::new(15, 15));
        let mut overlay = Overlay::new(selection, false);
        let mut screen = Screen::new(rect);
        screen.full(&mut overlay, 0);

        let px = |s: &Screen, x: i32, y: i32| {
            let i = ((y * s.width + x) * 4) as usize;
            [s.canvas[i], s.canvas[i + 1], s.canvas[i + 2]]
        };
        let src = |s: &Screen, x: i32, y: i32| {
            let i = ((y * s.width + x) * 4) as usize;
            [s.frame[i], s.frame[i + 1], s.frame[i + 2]]
        };
        // Inside the window, away from the crosshair: untouched.
        assert_eq!(px(&screen, 28, 28), src(&screen, 28, 28));
        // The 2 px frame, then the halo, then the dim.
        assert_eq!(px(&screen, 9, 20), [255, 255, 255]);
        assert_eq!(px(&screen, 8, 20), [255, 255, 255]);
        let dim = |v: u8| (v as f32 * 140.0 / 255.0).round() as u8;
        let halo = |v: u8| (dim(v) as f32 * 153.0 / 255.0).round() as u8;
        assert_eq!(px(&screen, 7, 20), src(&screen, 7, 20).map(halo));
        assert_eq!(px(&screen, 50, 40), src(&screen, 50, 40).map(dim));
    }
}
