//! Explicit, session-only capture state. The remembered rectangle never owns pixels.

use std::io::{self, Cursor};
use std::time::{Duration, Instant};

use shot_core::geom::Rect;
use shot_core::image::{BgrxView, Decoded, comparison, comparison_fits, decode_png};
use shot_core::naming::LocalTime;
use shot_core::overlay::{Target, TargetKind};
use shot_core::tray::CaptureMode;
use shot_platform::sys::{Monitor, Notifier};

use crate::app::{BASE_DPI, keep_last};
use crate::editor::Source;
use crate::job::Job;

pub const LIFETIME: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug)]
pub struct Region {
    pub target: Target,
    pub private: bool,
    screens: Vec<Monitor>,
}

impl Region {
    pub fn new(target: Target, screens: &[Monitor], private: bool) -> Self {
        Self {
            target,
            private,
            screens: screens.to_vec(),
        }
    }

    pub fn matches(&self, screens: &[Monitor]) -> bool {
        let t = self.target;
        screens.len() == self.screens.len()
            && self.screens.iter().zip(screens).all(|(a, b)| {
                a.id != 0
                    && a.id == b.id
                    && a.rect == b.rect
                    && a.scale == b.scale
                    && a.primary == b.primary
            })
            && screens
                .get(t.monitor)
                .is_some_and(|m| m.rect.intersect(&t.rect) == Some(t.rect))
    }

    /// Show the previous selection as a guide after a display change. A click
    /// on the guide confirms it, and dragging selects a different rectangle.
    pub fn guide(&self, screens: &[Monitor]) -> Option<Rect> {
        let old = self.screens.get(self.target.monitor)?;
        let screen = screens
            .iter()
            .find(|m| m.id == old.id)
            .or_else(|| screens.iter().find(|m| m.primary))?;
        let relative = self.target.rect.offset(-old.rect.x, -old.rect.y);
        let bounds = screen.rect;
        if bounds.is_empty() || relative.is_empty() {
            return None;
        }
        // Keep a useful guide even when the previous rectangle was entirely
        // beyond the edge of a smaller replacement screen. Never capture this
        // adjusted rectangle without the user's explicit confirmation.
        let width = relative.width.min(bounds.width);
        let height = relative.height.min(bounds.height);
        Some(Rect::new(
            bounds.x + relative.x.clamp(0, bounds.width - width),
            bounds.y + relative.y.clamp(0, bounds.height - height),
            width,
            height,
        ))
    }
}

pub struct Before {
    pub area: Region,
    pub source: Source,
    pub expires: Instant,
}

#[derive(Default)]
pub struct Regions {
    pub last: Option<Region>,
    pub before: Option<Before>,
    pub processing: Option<Job<Comparison>>,
    // The selection overlay can delay polling an already encoded "Before".
    // Its retention clock starts at capture, never at the next idle event.
    encoding_expires: Option<Instant>,
}

pub enum Comparison {
    Before(Before),
    Pair(Decoded, LocalTime, Instant),
}

impl Regions {
    pub fn start(
        &mut self,
        area: Region,
        image: Decoded,
        time: LocalTime,
        wake: Notifier,
    ) -> io::Result<()> {
        self.before = None;
        let expires = Instant::now() + LIFETIME;
        self.processing = Some(Job::start(
            "shot-before",
            move || {
                let dpi = image.dpi.unwrap_or(BASE_DPI);
                if !comparison_fits(image.width, image.height, dpi / BASE_DPI) {
                    return Err(io::Error::other("comparison dimensions"));
                }
                let frame = view(&image);
                let source = keep_last(frame, dpi, time)
                    .ok_or_else(|| io::Error::other("comparison too large"))?;
                Ok(Comparison::Before(Before {
                    area,
                    source,
                    expires,
                }))
            },
            move || wake.notify(),
        )?);
        self.encoding_expires = Some(expires);
        Ok(())
    }

    pub fn finish(&mut self, image: Decoded, time: LocalTime, wake: Notifier) -> io::Result<()> {
        let clicked = Instant::now();
        let before = self
            .before
            .as_ref()
            .filter(|b| b.expires > clicked)
            .ok_or_else(|| io::Error::other("comparison expired"))?;
        let Source::Memory { png, .. } = before.source.clone() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.processing = Some(Job::start(
            "shot-compare",
            move || {
                let original = decode_png(Cursor::new(png))?;
                let scale = image.dpi.unwrap_or(BASE_DPI) / BASE_DPI;
                let pair = comparison(&original, &image, scale)
                    .ok_or_else(|| io::Error::other("comparison dimensions"))?;
                Ok(Comparison::Pair(pair, time, clicked))
            },
            move || wake.notify(),
        )?);
        Ok(())
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.before
            .as_ref()
            .map(|b| b.expires)
            .or(self.encoding_expires)
    }

    pub fn expire(&mut self, now: Instant) {
        if self
            .encoding_expires
            .is_some_and(|deadline| now >= deadline)
        {
            self.processing = None;
            self.encoding_expires = None;
        }
        if self.before.as_ref().is_some_and(|b| now >= b.expires) {
            self.before = None;
        }
    }

    pub fn poll(&mut self) -> Option<io::Result<Comparison>> {
        let result = self.processing.as_ref()?.poll()?;
        self.processing = None;
        self.encoding_expires = None;
        Some(result)
    }

    pub fn plan(&self, requested: CaptureMode, screens: &[Monitor]) -> Plan {
        use CaptureMode::*;
        match requested {
            Repeat => match &self.last {
                None => Plan::Stop,
                Some(area) if area.matches(screens) => {
                    Plan::Direct(if area.private { Edit } else { Quick }, area.target)
                }
                Some(area) => {
                    Plan::Reselect(if area.private { Edit } else { Quick }, area.guide(screens))
                }
            },
            After => match &self.before {
                Some(before) if before.area.matches(screens) => {
                    Plan::Direct(After, before.area.target)
                }
                Some(before) => Plan::Reselect(Before, before.area.guide(screens)),
                None => Plan::Stop,
            },
            other => Plan::Choose(other),
        }
    }

    pub fn selected(&mut self, mode: CaptureMode, target: Target, screens: &[Monitor]) {
        if matches!(mode, CaptureMode::Quick | CaptureMode::Edit) && target.kind == TargetKind::Area
        {
            self.last = Some(Region::new(target, screens, mode == CaptureMode::Edit));
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    /// An expired menu action must not become a regular capture.
    Stop,
    Direct(CaptureMode, Target),
    Choose(CaptureMode),
    Reselect(CaptureMode, Option<Rect>),
}

pub fn view(image: &Decoded) -> BgrxView<'_> {
    BgrxView {
        data: &image.data,
        width: image.width,
        height: image.height,
        stride: image.width as usize * 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen() -> Monitor {
        let rect = Rect::new(-1440, 0, 1440, 2560);
        Monitor {
            id: 111,
            rect,
            work: rect,
            primary: true,
            scale: 1.5,
        }
    }
    fn target() -> Target {
        Target {
            kind: TargetKind::Area,
            rect: Rect::new(-1320, 260, 150, 160),
            monitor: 0,
        }
    }

    #[test]
    #[ignore = "synthetic release timings"]
    fn capture_mode_timings() {
        use shot_core::{
            geom::Point,
            overlay::{Monitor as Screen, Overlay, Selection},
        };
        use std::hint::black_box;
        fn time(n: usize, label: &str, mut work: impl FnMut()) {
            let mut ms = Vec::new();
            for _ in 0..3 {
                work();
            }
            for _ in 0..n {
                let t = Instant::now();
                work();
                ms.push(t.elapsed().as_secs_f64() * 1000.);
            }
            ms.sort_by(f64::total_cmp);
            println!(
                "{label} n={n}, median {:.5}, p95 {:.5} ms",
                ms[n / 2],
                ms[n * 95 / 100]
            );
        }
        let m = screen();
        let selection = Selection::new(
            vec![Screen {
                rect: m.rect,
                work: m.work,
                scale: m.scale,
            }],
            vec![],
            4,
            Point::new(-200, 100),
        );
        let mut regions = Regions::default();
        time(20000, "quick mode and overlay", || {
            black_box(regions.plan(CaptureMode::Quick, &[m]));
            black_box(Overlay::for_capture(
                selection.clone(),
                true,
                CaptureMode::Quick,
            ));
        });
        time(20000, "remember coordinates and validate repeat", || {
            regions.selected(CaptureMode::Quick, target(), &[m]);
            black_box(regions.plan(CaptureMode::Repeat, &[m]));
        });
        let (w, h) = (1920, 1080);
        let mut data = vec![0; w * h * 4];
        for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [(i / w / 20) as u8, (i % w / 20) as u8, 128, 255];
        }
        let frame = BgrxView {
            width: w as u32,
            height: h as u32,
            stride: w * 4,
            data: &data,
        };
        time(100, "private crop", || {
            black_box(crate::app::opaque(frame, BASE_DPI));
        });
        let stamp = shot_platform::sys::local_time();
        time(40, "bounded PNG", || {
            black_box(keep_last(frame, BASE_DPI, stamp).unwrap());
        });
        let Some(Source::Memory { png, .. }) = keep_last(frame, BASE_DPI, stamp) else {
            panic!()
        };
        let next = crate::app::opaque(frame, BASE_DPI);
        time(40, "decode and compare", || {
            let decoded = decode_png(Cursor::new(&png)).unwrap();
            black_box(comparison(&decoded, &next, 1.).unwrap());
        });
    }

    #[test]
    fn private_and_comparison_crops_copy_only_the_selected_pixels() {
        let mut raw = vec![240; 4 * 8 * 4];
        raw[36..44].copy_from_slice(&[2, 3, 7, 0, 1, 6, 9, 34]);
        let frame = BgrxView {
            width: 8,
            height: 4,
            stride: 32,
            data: &raw,
        };
        let area = frame.crop(Rect::new(1, 1, 2, 1));
        let img = crate::app::opaque(area, BASE_DPI);
        assert_eq!(img.data, [2, 3, 7, 255, 1, 6, 9, 255]);
        let Some(Source::Memory { png, .. }) =
            keep_last(view(&img), BASE_DPI, shot_platform::sys::local_time())
        else {
            panic!()
        };
        let decoded = decode_png(Cursor::new(png)).unwrap();
        assert_eq!(decoded.data, img.data);
        assert_eq!(decoded.width, 2);
    }

    #[test]
    fn repeat_requires_the_same_monitors_and_never_relaxes_privacy() {
        let mut r = Regions::default();
        let m = screen();
        use CaptureMode::*;
        assert_eq!(r.plan(Repeat, &[m]), Plan::Stop);
        r.selected(Edit, target(), &[m]);
        assert_eq!(r.plan(Repeat, &[m]), Plan::Direct(Edit, target()));
        let mut moved = m;
        moved.rect.x = 800;
        for layout in [
            vec![moved],
            vec![Monitor { scale: 1.25, ..m }],
            vec![Monitor { id: 112, ..m }],
            vec![m, moved],
        ] {
            assert!(matches!(r.plan(Repeat, &layout), Plan::Reselect(Edit, _)));
        }
        let guide = r.last.as_ref().unwrap().guide(&[moved]);
        assert_eq!(guide, Some(Rect::new(920, 260, 150, 160)));
        r.selected(Quick, target(), &[m]);
        assert_eq!(r.plan(Repeat, &[m]), Plan::Direct(Quick, target()));
    }

    #[test]
    fn a_smaller_replacement_display_still_has_a_visible_guide() {
        let old = screen();
        let bounds = Rect::new(0, 0, 800, 600);
        let replacement = Monitor {
            id: 301,
            rect: bounds,
            work: bounds,
            ..old
        };
        let mut r = Regions::default();
        for (rect, guide) in [
            (
                Rect::new(-200, 2000, 150, 160),
                Rect::new(650, 440, 150, 160),
            ),
            (Rect::new(-1300, 1000, 1200, 1000), bounds),
        ] {
            r.selected(CaptureMode::Edit, Target { rect, ..target() }, &[old]);
            assert_eq!(
                r.plan(CaptureMode::Repeat, &[replacement]),
                Plan::Reselect(CaptureMode::Edit, Some(guide))
            );
        }
    }

    #[test]
    fn deferred_first_frame_expires_even_if_selection_keeps_the_ui_busy() {
        let deadline = Instant::now() + LIFETIME;
        let mut regions = Regions {
            processing: Some(Job::completed(Err(io::ErrorKind::TimedOut.into()))),
            encoding_expires: Some(deadline),
            ..Default::default()
        };
        assert_eq!(regions.deadline(), Some(deadline));
        regions.expire(deadline - Duration::from_secs(1));
        assert!(regions.processing.is_some());
        regions.expire(deadline);
        assert!(regions.poll().is_none());
        assert!(regions.deadline().is_none());
    }

    #[test]
    fn expired_or_invalid_pairs_never_take_a_new_screenshot_automatically() {
        let m = screen();
        let now = Instant::now();
        let mut r = Regions {
            before: Some(Before {
                area: Region::new(target(), &[m], true),
                source: Source::Memory {
                    png: vec![0].into(),
                    time: shot_platform::sys::local_time(),
                },
                expires: now + LIFETIME,
            }),
            ..Default::default()
        };
        assert_eq!(
            r.plan(CaptureMode::After, &[m]),
            Plan::Direct(CaptureMode::After, target())
        );
        assert!(matches!(
            r.plan(CaptureMode::After, &[Monitor { id: 55, ..m }]),
            Plan::Reselect(CaptureMode::Before, _)
        ));
        r.expire(now + LIFETIME);
        assert!(r.before.is_none());
        assert_eq!(r.plan(CaptureMode::After, &[m]), Plan::Stop);
    }
}
