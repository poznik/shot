//! Overlay windows (SPEC §3.1, §5.4): one borderless panel per screen, created hidden at start and
//! shown at the hotkey over the frozen frame. Each shows a canvas `shot-core` draws, an
//! `IOSurface` the compositor reads in place: a change is drawn into it and announced, never
//! copied. The panels sit above the menu bar and the Dock, on every Space and over full-screen
//! apps.
//!
//! The overlay does not activate Shot: the app the user works in stays active, and the panel
//! takes the keyboard as a non-activating panel does. The mouse and the keys reach the app through
//! [`intercept`], which the event pump asks before AppKit sees an event; the system cursor is
//! hidden, since `shot-core` draws the crosshair.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationDidChangeScreenParametersNotification, NSBackingStoreType, NSColor,
    NSEvent, NSEventModifierFlags, NSEventType, NSPanel, NSResponder, NSScreenSaverWindowLevel,
    NSStatusWindowLevel, NSTrackingArea, NSTrackingAreaOptions, NSWindow,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowOcclusionState,
    NSWindowStyleMask,
};
use objc2_core_graphics::{CGDisplayHideCursor, CGDisplayShowCursor, CGError};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize,
    ns_string,
};
use objc2_quartz_core::CATransaction;
use shot_core::geom::{Point, Rect};
use shot_core::overlay::Event;

use super::monitors::{Screen, screen_at, screens};
use super::pump::{self, Intercepted, push_and_wake};
use super::{Bitmap, Error, capture};

const KEY_ESCAPE: u16 = 53;
const KEY_SPACE: u16 = 49;
const KEY_M: u16 = 0x2E;

thread_local! {
    /// The screens while the overlay is shown and waiting for a choice: input to the panels
    /// becomes overlay events only then.
    static WAITING: RefCell<Option<Tracking>> = const { RefCell::new(None) };
}

struct Tracking {
    screens: Vec<Screen>,
    pressed: Cell<Option<Screen>>,
}

impl Tracking {
    fn mouse(&self, kind: NSEventType, p: NSPoint) -> Event {
        let Some(&screen) = screen_at(&self.screens, p) else {
            return Event::Cancel;
        };
        let pixel = |s: Screen| {
            let (x, y) = s.to_pixels(p);
            Point::new(x.floor() as i32, y.floor() as i32)
        };
        let f = screen.frame;
        let on_screen = (f.origin.x..=f.origin.x + f.size.width).contains(&p.x)
            && (f.origin.y..=f.origin.y + f.size.height).contains(&p.y);
        let cursor = if on_screen {
            screen.monitor.rect.clamp(pixel(screen))
        } else {
            pixel(screen)
        };
        if kind == NSEventType::LeftMouseDown {
            self.pressed.set(Some(screen));
            return Event::Press(cursor);
        }
        let released = kind == NSEventType::LeftMouseUp;
        let origin = if released {
            self.pressed.take()
        } else {
            self.pressed.get()
        };
        if let Some(origin) = origin
            && origin.monitor.rect != screen.monitor.rect
        {
            // The common desktop has artificial gaps at mixed backing scales.
            // Measure the drag in its first screen's pixels even after crossing.
            return Event::ProjectedDrag {
                cursor,
                endpoint: pixel(origin),
                released,
            };
        }
        if released {
            Event::Release(cursor)
        } else {
            Event::Move(cursor)
        }
    }
}

fn waiting() -> bool {
    WAITING.with_borrow(|w| w.is_some())
}

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, objc2_foundation::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ShotOverlayPanel"]
    struct Panel;

    unsafe impl NSObjectProtocol for Panel {}

    impl Panel {
        /// A borderless window refuses the keyboard unless it says otherwise.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        /// The keyboard went elsewhere (another app came forward): the overlay closes, as
        /// `Esc` would.
        #[unsafe(method(resignKeyWindow))]
        fn resign_key(&self) {
            let _: () = unsafe { msg_send![super(self), resignKeyWindow] };
            if waiting() {
                push_and_wake(pump::Event::Overlay(Event::Cancel));
            }
        }
    }
);

pub struct OverlayWindows {
    windows: Vec<Window>,
    cursor_hidden: bool,
    screens_changed: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

struct Window {
    panel: Retained<Panel>,
    /// What the panel shows, placed at its monitor. `Some` exactly while the panel is shown.
    canvas: Option<Bitmap>,
}

impl Drop for OverlayWindows {
    fn drop(&mut self) {
        // The notification center retains block observers until unregistered.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(self.screens_changed.as_ref());
        }
        if self.windows.iter().any(|w| w.canvas.is_some()) {
            self.hide();
        }
    }
}

impl OverlayWindows {
    /// Creates a hidden panel for each of `monitors`, kept off the hotkey path.
    pub fn new(monitors: &[Rect]) -> Result<Self, Error> {
        allow_hiding_the_cursor();
        // A screen plugged, unplugged or rearranged: the overlay closes, and the displays are
        // listed again for the next capture.
        let block = RcBlock::new(|_: NonNull<NSNotification>| {
            if waiting() {
                push_and_wake(pump::Event::Overlay(Event::Cancel));
            }
            capture::refresh_displays();
            push_and_wake(pump::Event::DisplaysChanged);
        });
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None::<&AnyObject>,
                None,
                &block,
            )
        };
        capture::refresh_displays();
        super::window_list::warm_up();
        let mut overlay = OverlayWindows {
            windows: Vec::new(),
            cursor_hidden: false,
            screens_changed: observer,
        };
        overlay.ensure(monitors)?;
        Ok(overlay)
    }

    /// Makes sure there is a panel for each of `monitors`, after a screen was plugged in.
    pub fn ensure(&mut self, monitors: &[Rect]) -> Result<(), Error> {
        let mtm = MainThreadMarker::new().ok_or_else(|| Error::new("not the main thread"))?;
        while self.windows.len() < monitors.len() {
            self.windows.push(Window {
                panel: create(mtm),
                canvas: None,
            });
        }
        Ok(())
    }

    /// Shows panel `i` with `canvas`, already drawn, over the canvas's rect (a monitor). The
    /// first panel shown takes the keyboard.
    pub fn show(&mut self, i: usize, canvas: Bitmap) -> Result<(), Error> {
        let all = screens();
        let screen = screen_for(&all, canvas.rect)?;
        let w = self
            .windows
            .get_mut(i)
            .ok_or_else(|| Error::new("missing overlay panel"))?;
        let layer = w
            .panel
            .contentView()
            .and_then(|view| view.layer())
            .ok_or_else(|| Error::new("an overlay panel has no layer"))?;
        w.panel.setFrame_display(screen.frame, false);
        canvas.unlock();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setContentsScale(f64::from(screen.monitor.scale));
        let surface: &AnyObject = canvas.surface();
        unsafe { layer.setContents(Some(surface)) };
        CATransaction::commit();
        w.panel.orderFrontRegardless();
        if !w.panel.isVisible() {
            w.panel.orderOut(None);
            unsafe { layer.setContents(None) };
            return Err(Error::new("the overlay panel did not open"));
        }
        let first = !waiting();
        if first {
            w.panel.makeKeyWindow();
            WAITING.set(Some(Tracking {
                screens: all,
                pressed: Cell::new(None),
            }));
            if !self.cursor_hidden {
                self.cursor_hidden = CGDisplayHideCursor(0) == CGError::Success;
            }
        }
        CATransaction::flush();
        w.canvas = Some(canvas);
        Ok(())
    }

    /// The canvas of panel `i` while it is shown, to draw changes into before [`Self::present`].
    pub fn canvas(&mut self, i: usize) -> Option<&mut Bitmap> {
        let canvas = self.windows.get_mut(i)?.canvas.as_mut()?;
        canvas.lock().ok()?;
        Some(canvas)
    }

    /// Puts what was drawn into panel `i`'s canvas on screen; `_rect` is where, which the
    /// compositor finds out by itself.
    pub fn present(&self, i: usize, _rect: Rect) {
        let Some(w) = self.windows.get(i) else { return };
        let Some(canvas) = &w.canvas else { return };
        canvas.unlock();
        if let Some(view) = w.panel.contentView()
            && let Some(layer) = view.layer()
        {
            contents_changed(&layer, canvas);
        }
        CATransaction::flush();
    }

    /// Hides every panel, frees the canvases and shows the cursor again.
    pub fn hide(&mut self) {
        WAITING.set(None);
        if std::mem::take(&mut self.cursor_hidden) {
            let _ = CGDisplayShowCursor(0);
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for w in &mut self.windows {
            if w.canvas.is_some() {
                w.panel.orderOut(None);
                if let Some(view) = w.panel.contentView()
                    && let Some(layer) = view.layer()
                {
                    unsafe { layer.setContents(None) };
                }
            }
        }
        CATransaction::commit();
        CATransaction::flush();
        for w in &mut self.windows {
            w.canvas = None;
        }
    }
}

/// A change before the first panel is shown cannot send Cancel yet. Reject it
/// synchronously instead of starting a session with no way to receive input.
fn screen_for(all: &[Screen], rect: Rect) -> Result<Screen, Error> {
    all.iter()
        .find(|s| s.monitor.rect == rect)
        .copied()
        .ok_or_else(|| Error::new("display layout changed after capture"))
}

/// A hidden overlay panel.
fn create(mtm: MainThreadMarker) -> Retained<Panel> {
    let rect = NSRect::new(NSPoint::ZERO, NSSize::new(100.0, 100.0));
    let panel: Retained<Panel> = unsafe {
        msg_send![
            Panel::alloc(mtm),
            initWithContentRect: rect,
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(NSScreenSaverWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel.setHidesOnDeactivate(false);
    panel.setBecomesKeyOnlyIfNeeded(false);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
    panel.setOpaque(true);
    panel.setHasShadow(false);
    panel.setBackgroundColor(Some(&NSColor::blackColor()));
    panel.setAcceptsMouseMovedEvents(true);
    if let Some(view) = panel.contentView() {
        view.setWantsLayer(true);
        // Moves arrive while another app is active, too.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
    }
    panel
}

/// Tells the compositor the canvas changed in place. `setContentsChanged` is what WebKit and
/// Chromium call for that, though no header declares it; without it the contents are set anew.
pub(crate) fn contents_changed(layer: &objc2_quartz_core::CALayer, canvas: &Bitmap) {
    if layer.respondsToSelector(sel!(setContentsChanged)) {
        let _: () = unsafe { msg_send![layer, setContentsChanged] };
    } else {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        unsafe { layer.setContents(None) };
        let surface: &AnyObject = canvas.surface();
        unsafe { layer.setContents(Some(surface)) };
        CATransaction::commit();
    }
}

/// Turns mouse and key events to the overlay panels into overlay events, in physical pixels of
/// the virtual desktop.
pub(crate) fn intercept(event: &NSEvent) -> Intercepted {
    WAITING.with_borrow(|tracking| {
        let Some(tracking) = tracking else {
            return Intercepted::Pass;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return Intercepted::Pass;
        };
        let Some(window) = event.window(mtm) else {
            return Intercepted::Pass;
        };
        if !window.isKindOfClass(Panel::class()) {
            return Intercepted::Pass;
        }
        let e = match event.r#type() {
            kind @ (NSEventType::MouseMoved
            | NSEventType::LeftMouseDragged
            | NSEventType::LeftMouseDown
            | NSEventType::LeftMouseUp) => {
                tracking.mouse(kind, window.convertPointToScreen(event.locationInWindow()))
            }
            NSEventType::RightMouseDown => Event::Cancel,
            NSEventType::KeyDown => match event.keyCode() {
                KEY_ESCAPE => Event::Cancel,
                key @ (KEY_SPACE | KEY_M)
                    if !event.isARepeat()
                        && !event.modifierFlags().intersects(
                            NSEventModifierFlags::Command
                                | NSEventModifierFlags::Control
                                | NSEventModifierFlags::Option
                                | NSEventModifierFlags::Shift,
                        ) =>
                {
                    if key == KEY_SPACE {
                        Event::Space
                    } else {
                        Event::ToggleMagnifier
                    }
                }
                _ => return Intercepted::Swallow,
            },
            NSEventType::KeyUp
            | NSEventType::FlagsChanged
            | NSEventType::RightMouseUp
            | NSEventType::RightMouseDragged
            | NSEventType::OtherMouseDown
            | NSEventType::OtherMouseUp
            | NSEventType::OtherMouseDragged
            | NSEventType::ScrollWheel => return Intercepted::Swallow,
            _ => return Intercepted::Pass,
        };
        Intercepted::Event(pump::Event::Overlay(e))
    })
}

/// Waits until macOS reports every shown window of Shot visible, at most 300 ms; for `SHOT_PERF`
/// timings. Only the window server's own events are handled meanwhile.
pub fn wait_for_compose() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    CATransaction::flush();
    let app = NSApplication::sharedApplication(mtm);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
    // The menu-bar icon may be off screen for good, pushed there by a menu-bar manager, and the
    // overlay covers the cards.
    let covered = waiting();
    let visible = || {
        app.windows().iter().all(|w| {
            !w.isVisible()
                || w.level() == NSStatusWindowLevel
                || (covered && w.level() < NSScreenSaverWindowLevel)
                || w.occlusionState().contains(NSWindowOcclusionState::Visible)
        })
    };
    while !visible() && std::time::Instant::now() < deadline {
        let until = NSDate::dateWithTimeIntervalSinceNow(0.001);
        let event = unsafe {
            app.nextEventMatchingMask_untilDate_inMode_dequeue(
                objc2_app_kit::NSEventMask::AppKitDefined
                    | objc2_app_kit::NSEventMask::SystemDefined,
                Some(&until),
                NSDefaultRunLoopMode,
                true,
            )
        };
        if let Some(event) = event {
            app.sendEvent(&event);
        }
    }
}

/// Lets Shot hide the cursor while another app is active, which is the case under the overlay.
/// The switch is the window server's own (`SetsCursorInBackground`), not in any header: looked up
/// at run time, and without it the cursor stays visible.
fn allow_hiding_the_cursor() {
    type DefaultConnection = unsafe extern "C" fn() -> i32;
    type SetProperty = unsafe extern "C" fn(i32, i32, *const c_void, *const c_void) -> i32;
    unsafe {
        let default = libc::dlsym(libc::RTLD_DEFAULT, c"_CGSDefaultConnection".as_ptr());
        let set = libc::dlsym(libc::RTLD_DEFAULT, c"CGSSetConnectionProperty".as_ptr());
        if default.is_null() || set.is_null() {
            return;
        }
        let default: DefaultConnection = std::mem::transmute(default);
        let set: SetProperty = std::mem::transmute(set);
        let connection = default();
        let key: *const c_void =
            (ns_string!("SetsCursorInBackground") as *const objc2_foundation::NSString).cast();
        let yes = objc2_foundation::NSNumber::new_bool(true);
        let value: *const c_void = (&*yes as *const objc2_foundation::NSNumber).cast();
        set(connection, connection, key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_edges_and_mixed_scale_drag_use_the_correct_pixels() {
        let make = |x: f64, y: f64, scale: f32, display: u32| {
            let rect = Rect::new(
                (x * 2.) as i32,
                (-y * 2.) as i32,
                (400. * scale) as i32,
                (300. * scale) as i32,
            );
            Screen {
                monitor: super::super::Monitor {
                    id: display.into(),
                    rect,
                    work: rect,
                    scale,
                    primary: display == 1,
                },
                frame: NSRect::new(NSPoint::new(x, y), NSSize::new(400., 300.)),
                display,
            }
        };
        let tracking = Tracking {
            screens: vec![
                make(0., 0., 2., 1),
                make(400., 0., 1., 2),
                make(0., -300., 1., 3),
            ],
            pressed: Cell::new(None),
        };
        let mouse = |kind, x, y| tracking.mouse(kind, NSPoint::new(x, y));
        assert_eq!(
            mouse(NSEventType::MouseMoved, 400., 100.),
            Event::Move(Point::new(800, 200))
        );
        assert_eq!(
            mouse(NSEventType::MouseMoved, 320., 0.),
            Event::Move(Point::new(320, 600))
        );
        assert_eq!(
            mouse(NSEventType::LeftMouseDown, 350., 100.),
            Event::Press(Point::new(700, 400))
        );
        for (kind, released) in [
            (NSEventType::LeftMouseDragged, false),
            (NSEventType::LeftMouseUp, true),
        ] {
            assert_eq!(
                mouse(kind, 420., 100.),
                Event::ProjectedDrag {
                    cursor: Point::new(820, 200),
                    endpoint: Point::new(840, 400),
                    released,
                }
            );
        }
        assert_eq!(
            mouse(NSEventType::MouseMoved, 420., 100.),
            Event::Move(Point::new(820, 200))
        );
    }

    #[test]
    fn no_overlay_without_the_captured_screen() {
        let rect = Rect::new(0, 0, 1440, 900);
        let screen = Screen {
            monitor: super::super::Monitor {
                id: 1,
                rect,
                work: rect,
                scale: 1.0,
                primary: true,
            },
            frame: NSRect::ZERO,
            display: 1,
        };
        assert!(screen_for(&[], rect).is_err());
        assert!(screen_for(&[screen], rect.offset(300, 0)).is_err());
        assert_eq!(screen_for(&[screen], rect).unwrap().display, 1);
    }
}
