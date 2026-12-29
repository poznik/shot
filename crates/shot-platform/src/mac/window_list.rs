//! The windows on screen at the hotkey, for the overlay to snap to (SPEC §3.1). Their frames come
//! from the window server with no permission; their names would need Screen Recording and are not
//! read.

use objc2::runtime::AnyObject;
use objc2_core_foundation::CFArray;
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowAlpha,
    kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString};
use shot_core::geom::Rect;

use super::monitors::{Screen, screens};

/// Window levels kept: normal windows, floating ones, modal panels, the menu bar and open menus.
/// Left out: the Dock, which spreads one transparent window over the whole screen, the menu-bar
/// icons, and everything at the screen saver's level and above (Shot's own overlay among them).
const LEVELS: [i32; 5] = [0, 3, 8, 24, 101];

/// The first list a process asks for costs ~27 ms, the next ones under 1: the first is asked for
/// at start, on a thread of its own.
pub(crate) fn warm_up() {
    std::thread::spawn(|| {
        let _ = CGWindowListCopyWindowInfo(
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
            kCGNullWindowID,
        );
    });
}

/// Rects of the windows a user sees, from the front to the back, in physical pixels.
///
/// Left out besides the levels above: Shot's own windows, fully transparent ones, and windows
/// above the normal level that cover a whole screen (backdrops of system helpers).
pub fn window_rects() -> Vec<Rect> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
        return Vec::new();
    };
    // SAFETY: a CFArray of CFDictionary with CFString keys is toll-free bridged to these.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(&*list as *const CFArray).cast() };
    let screens = screens();
    let Some(main) = screens.first() else {
        return Vec::new();
    };
    let top = main.frame.origin.y + main.frame.size.height;
    let own = std::process::id() as i32;
    let number = |dict: &NSDictionary<NSString, AnyObject>, key: &NSString| {
        dict.objectForKey(key)
            .and_then(|v| v.downcast::<NSNumber>().ok())
    };
    let mut rects = Vec::new();
    for dict in list.iter() {
        // SAFETY: the keys are the window server's constant strings, toll-free bridged.
        let key = |k: &objc2_core_foundation::CFString| unsafe {
            &*(k as *const objc2_core_foundation::CFString).cast::<NSString>()
        };
        let layer = number(&dict, key(unsafe { kCGWindowLayer })).map_or(-1, |n| n.intValue());
        let pid = number(&dict, key(unsafe { kCGWindowOwnerPID })).map_or(0, |n| n.intValue());
        let alpha = number(&dict, key(unsafe { kCGWindowAlpha })).map_or(1.0, |n| n.doubleValue());
        if !LEVELS.contains(&layer) || pid == own || alpha <= 0.0 {
            continue;
        }
        let Some(frame) = frame_of(&dict, top) else {
            continue;
        };
        if frame.size.width < 1.0 || frame.size.height < 1.0 {
            continue;
        }
        rects.extend(window_parts(&screens, frame, layer));
    }
    rects
}

/// The frame of window `number`, of any process, in AppKit's points.
pub(crate) fn window_frame(number: isize) -> Option<NSRect> {
    let list = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionIncludingWindow,
        u32::try_from(number).ok()?,
    )?;
    // SAFETY: as in `window_rects`.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(&*list as *const CFArray).cast() };
    let main = screens().first().copied()?;
    let top = main.frame.origin.y + main.frame.size.height;
    list.iter().next().and_then(|dict| frame_of(&dict, top))
}

/// Where the window `dict` tells of is, in AppKit's points; `top` is the top of the main screen.
fn frame_of(dict: &NSDictionary<NSString, AnyObject>, top: f64) -> Option<NSRect> {
    // SAFETY: the key is the window server's constant string, toll-free bridged.
    let key =
        unsafe { &*(kCGWindowBounds as *const objc2_core_foundation::CFString).cast::<NSString>() };
    let bounds = dict
        .objectForKey(key)
        .and_then(|v| v.downcast::<NSDictionary>().ok())?;
    let field = |name: &str| {
        bounds
            .objectForKey(&NSString::from_str(name))
            .and_then(|v| v.downcast::<NSNumber>().ok())
            .map_or(0.0, |n| n.doubleValue())
    };
    let (x, y, w, h) = (field("X"), field("Y"), field("Width"), field("Height"));
    // The window server counts from the top-left of the main screen, AppKit from its bottom.
    Some(NSRect::new(NSPoint::new(x, top - y - h), NSSize::new(w, h)))
}

/// Clip in points first. Neighbouring screens may differ in scale and may have
/// a gap in virtual pixels even when their point frames meet at the edge.
fn window_parts(screens: &[Screen], frame: NSRect, layer: i32) -> impl Iterator<Item = Rect> + '_ {
    screens.iter().filter_map(move |s| {
        let f = s.frame;
        let x = f.origin.x.max(frame.origin.x);
        let y = f.origin.y.max(frame.origin.y);
        let w = (f.origin.x + f.size.width).min(frame.origin.x + frame.size.width) - x;
        let h = (f.origin.y + f.size.height).min(frame.origin.y + frame.size.height) - y;
        if w <= 0.0 || h <= 0.0 || (layer != 0 && w >= f.size.width && h >= f.size.height) {
            return None;
        }
        let visible = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let rect = s.rect_to_pixels(visible);
        (!rect.is_empty()).then_some(rect)
    })
}

#[cfg(test)]
mod tests {
    use super::super::Monitor;
    use super::*;

    fn screen(x: i32, scale: i32) -> Screen {
        let rect = Rect::new(x * 2, 0, 1920 * scale, 1080 * scale);
        Screen {
            frame: NSRect::new(NSPoint::new(f64::from(x), 0.0), NSSize::new(1920.0, 1080.0)),
            monitor: Monitor {
                id: 1,
                rect,
                work: rect,
                scale: scale as f32,
                primary: x == 0,
            },
            display: scale as u32,
        }
    }

    #[test]
    fn crossing_the_retina_boundary_maps_both_parts_in_their_own_pixels() {
        let screens = [screen(-1920, 1), screen(0, 2)];
        let frame = NSRect::new(NSPoint::new(-100.0, 880.0), NSSize::new(300.0, 100.0));
        assert_eq!(
            window_parts(&screens, frame, 0).collect::<Vec<_>>(),
            [Rect::new(-2020, 100, 100, 100), Rect::new(0, 200, 400, 200)]
        );
    }

    #[test]
    fn excludes_helper_backdrops_but_keeps_full_screen_apps() {
        let screens = [screen(0, 2)];
        let frame = screens[0].frame;
        assert_eq!(window_parts(&screens, frame, 3).count(), 0);
        assert_eq!(
            window_parts(&screens, frame, 0).next(),
            Some(screens[0].monitor.rect)
        );
    }
}
