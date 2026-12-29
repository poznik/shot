//! Overlay windows (SPEC §3.1, §5.4): one borderless topmost popup per monitor, created hidden at
//! start and shown at the hotkey over the frozen frame — showing a ready window is the fast path
//! (WIN-001). Each shows a canvas `shot-core` draws; the app reads the mouse and the keys from
//! their messages with [`OverlayWindows::event`].
//!
//! The overlay does not take the focus: the window the user works in keeps it, menus included,
//! and `Esc`, `Space` and `M` are hotkeys while the overlay is up. Taking the focus with
//! `SetForegroundWindow` cost 6–8 ms on the hotkey path (WIN-003).

use std::cell::Cell;

use shot_core::geom::{Point, Rect};
use shot_core::overlay::Event;
use windows::Win32::Foundation::{
    E_FAIL, E_INVALIDARG, ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT, SetLastError, TRUE,
    WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_TRANSITIONS_FORCEDISABLED, DwmFlush, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, GdiFlush, GetDC, HDC, PAINTSTRUCT, ReleaseDC, SRCCOPY,
    ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, MOD_NOREPEAT, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LWIN, VK_M, VK_MENU, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetForegroundWindow,
    GetWindowLongPtrW, HWND_TOPMOST, MA_NOACTIVATE, MSG, RegisterClassW, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, WM_ACTIVATEAPP, WM_APP,
    WM_CAPTURECHANGED, WM_CLOSE, WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN,
    WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Error, w};

use super::Bitmap;

const CLASS: windows::core::PCWSTR = w!("ShotOverlay");

/// Deferred to the main loop when the overlay has to close without a capture: the displays
/// changed, or, when it had to take the focus, the focus went elsewhere or Alt+F4 was pressed.
const WM_OVERLAY_CANCEL: u32 = WM_APP + 1;

/// Temporary hotkey ids while the overlay is up. The app's own are below.
const HOTKEY_ESC: i32 = 0xB001;
const HOTKEY_SPACE: i32 = 0xB002;
const HOTKEY_M: i32 = 0xB003;

thread_local! {
    /// The first visible panel receives cancellations even if a hidden spare
    /// hears about a display change first. Hide clears this before giving focus back.
    static WAITING: Cell<Option<HWND>> = const { Cell::new(None) };
    // A synchronous window message can invalidate the display or the drag
    // while PeekMessage is already returning an input, ahead of the deferred wake.
    static CANCELLING: Cell<bool> = const { Cell::new(false) };
    /// Set only for a press accepted by the main loop. Clear before our own
    /// ReleaseCapture, which synchronously sends WM_CAPTURECHANGED too.
    static DRAG: Cell<Option<HWND>> = const { Cell::new(None) };
}

pub struct OverlayWindows {
    windows: Vec<Window>,
    /// The window receiving temporary hotkeys while the overlay is up.
    keys: Option<HWND>,
    magnifier_key: bool,
    /// The focused window before the overlay, when the overlay had to take the focus because
    /// another program holds `Esc` or `Space` as a hotkey. It gets the focus back.
    previous: Option<HWND>,
}

struct Window {
    hwnd: HWND,
    /// What the window shows, placed at its monitor. `Some` exactly while the window is shown.
    canvas: Option<Bitmap>,
}

impl Drop for OverlayWindows {
    fn drop(&mut self) {
        if self.keys.is_some() {
            self.hide();
        }
        // Also releases already-created popups if a later monitor failed during startup.
        for w in &self.windows {
            let _ = unsafe { DestroyWindow(w.hwnd) };
        }
    }
}

impl OverlayWindows {
    /// Creates a hidden window over each of `monitors`: about 15 ms each, kept off the hotkey path.
    pub fn new(monitors: &[Rect]) -> windows::core::Result<Self> {
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: GetModuleHandleW(None)?.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
        }
        let mut overlay = Self {
            windows: Vec::new(),
            keys: None,
            magnifier_key: false,
            previous: None,
        };
        for r in monitors {
            overlay.create(*r)?;
        }
        Ok(overlay)
    }

    /// Makes sure there is a window for each of `monitors`, after a monitor was plugged in.
    pub fn ensure(&mut self, monitors: &[Rect]) -> windows::core::Result<()> {
        for r in monitors.iter().skip(self.windows.len()) {
            self.create(*r)?;
        }
        Ok(())
    }

    fn create(&mut self, r: Rect) -> windows::core::Result<()> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                None,
                WS_POPUP,
                r.x,
                r.y,
                r.width,
                r.height,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?
        };
        unsafe {
            // No fade: the overlay has to be there at once.
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &TRUE as *const _ as _,
                size_of_val(&TRUE) as u32,
            );
        }
        self.windows.push(Window { hwnd, canvas: None });
        Ok(())
    }

    /// Shows window `i` with `canvas`, already drawn, over the canvas's rect (a monitor). The
    /// first window shown receives the temporary hotkeys.
    pub fn show(&mut self, i: usize, canvas: Bitmap) -> windows::core::Result<()> {
        let result = self.show_one(i, canvas);
        if result.is_err() {
            // A partial overlay must not leave the keyboard or another display captured.
            self.hide();
        }
        result
    }

    fn show_one(&mut self, i: usize, canvas: Bitmap) -> windows::core::Result<()> {
        let w = self
            .windows
            .get_mut(i)
            .ok_or_else(|| Error::from(E_INVALIDARG))?;
        let r = canvas.rect;
        let hwnd = w.hwnd;
        let canvas = w.canvas.insert(canvas);
        unsafe {
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongPtrW(hwnd, GWLP_USERDATA, canvas.dc().0 as isize) == 0 {
                GetLastError().ok()?;
            }
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.width,
                r.height,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            )?;
            blit(hwnd, canvas, Rect::new(0, 0, r.width, r.height))?;
            // Painted already: no WM_PAINT for the same pixels.
            let _ = ValidateRect(Some(hwnd), None);
        }
        if WAITING.get().is_none() {
            WAITING.set(Some(hwnd));
            self.take_keys(hwnd)?;
            // The crosshair is the cursor.
            unsafe { SetCursor(None) };
        }
        Ok(())
    }

    fn take_keys(&mut self, hwnd: HWND) -> windows::core::Result<()> {
        unsafe {
            let esc = RegisterHotKey(Some(hwnd), HOTKEY_ESC, MOD_NOREPEAT, VK_ESCAPE.0 as u32);
            let space = RegisterHotKey(Some(hwnd), HOTKEY_SPACE, MOD_NOREPEAT, VK_SPACE.0 as u32);
            // A conflict on the optional key alone must not steal focus or block a capture.
            self.magnifier_key =
                RegisterHotKey(Some(hwnd), HOTKEY_M, MOD_NOREPEAT, VK_M.0 as u32).is_ok();
            self.keys = Some(hwnd);
            if esc.is_err() || space.is_err() {
                // Then the keys can only arrive as key presses, to the focused window.
                let previous = GetForegroundWindow();
                if !SetForegroundWindow(hwnd).as_bool() {
                    return Err(Error::new(E_FAIL, "Overlay keyboard focus"));
                }
                self.previous = Some(previous);
            }
        }
        Ok(())
    }

    /// The canvas of window `i` while it is shown, to draw changes into before [`Self::present`].
    pub fn canvas(&mut self, i: usize) -> Option<&mut Bitmap> {
        self.windows.get_mut(i)?.canvas.as_mut()
    }

    /// Puts `rect` of window `i`'s canvas, in the monitor's own pixels, on screen.
    pub fn present(&self, i: usize, rect: Rect) {
        if let Some(w) = self.windows.get(i)
            && let Some(canvas) = &w.canvas
            && unsafe { blit(w.hwnd, canvas, rect) }.is_err()
        {
            cancel();
        }
    }

    /// Hides every window, frees the canvases and gives the focus back.
    pub fn hide(&mut self) {
        WAITING.set(None);
        CANCELLING.set(false);
        unsafe {
            if let Some(hwnd) = self.keys.take() {
                let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ESC);
                let _ = UnregisterHotKey(Some(hwnd), HOTKEY_SPACE);
                if std::mem::take(&mut self.magnifier_key) {
                    let _ = UnregisterHotKey(Some(hwnd), HOTKEY_M);
                }
            }
            release_drag();
            if let Some(previous) = self.previous.take() {
                let _ = SetForegroundWindow(previous);
            }
        }
        for w in &mut self.windows {
            if w.canvas.is_some() {
                unsafe {
                    SetWindowLongPtrW(w.hwnd, GWLP_USERDATA, 0);
                    let _ = SetWindowPos(
                        w.hwnd,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                    );
                }
                w.canvas = None;
            }
        }
    }

    /// The overlay input a message to one of these windows carries, in physical pixels of the
    /// virtual screen.
    pub fn event(&self, msg: &MSG) -> Option<Event> {
        let w = self.windows.iter().find(|w| w.hwnd == msg.hwnd)?;
        let origin = w.canvas.as_ref()?.rect;
        if CANCELLING.get() {
            return Some(Event::Cancel);
        }
        // Client coordinates, signed: under mouse capture the cursor may be left of or above the
        // window that holds the capture.
        let at = || {
            let (x, y) = (msg.lParam.0 as i16, (msg.lParam.0 >> 16) as i16);
            Point::new(origin.x + x as i32, origin.y + y as i32)
        };
        match msg.message {
            WM_MOUSEMOVE => Some(Event::Move(at())),
            WM_LBUTTONDOWN => {
                unsafe { SetCapture(w.hwnd) };
                DRAG.set(Some(w.hwnd));
                Some(Event::Press(at()))
            }
            WM_LBUTTONUP if release_drag() => Some(Event::Release(at())),
            WM_RBUTTONDOWN => Some(Event::Cancel),
            WM_HOTKEY => match msg.wParam.0 as i32 {
                HOTKEY_ESC => Some(Event::Cancel),
                HOTKEY_SPACE => Some(Event::Space),
                HOTKEY_M if self.magnifier_key => Some(Event::ToggleMagnifier),
                _ => None,
            },
            WM_KEYDOWN => fallback_key(
                VIRTUAL_KEY(msg.wParam.0 as u16),
                msg.lParam.0 & (1 << 30) != 0,
                [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                    .iter()
                    .any(|v| unsafe { GetKeyState(v.0 as i32) < 0 }),
                self.magnifier_key,
            ),
            _ => None,
        }
    }
}

// In the focus fallback, match the normal hotkeys' MOD_NOREPEAT and plain
// key behaviour. A shortcut or a held space must not export all displays.
fn fallback_key(
    key: VIRTUAL_KEY,
    repeat: bool,
    modified: bool,
    magnifier_key: bool,
) -> Option<Event> {
    match key {
        VK_ESCAPE => Some(Event::Cancel),
        VK_SPACE if !repeat && !modified => Some(Event::Space),
        VK_M if !repeat && !modified && !magnifier_key => Some(Event::ToggleMagnifier),
        _ => None,
    }
}

/// Waits until DWM has composed a frame: for measuring when the overlay is on screen.
pub fn wait_for_compose() {
    let _ = unsafe { DwmFlush() };
}

unsafe fn blit(hwnd: HWND, canvas: &Bitmap, r: Rect) -> windows::core::Result<()> {
    unsafe {
        let dc = GetDC(Some(hwnd));
        if dc.is_invalid() {
            return Err(Error::new(E_FAIL, "GetDC(overlay)"));
        }
        let result = BitBlt(
            dc,
            r.x,
            r.y,
            r.width,
            r.height,
            Some(canvas.dc()),
            r.x,
            r.y,
            SRCCOPY,
        );
        let flushed = GdiFlush().as_bool();
        ReleaseDC(Some(hwnd), dc);
        result?;
        if !flushed {
            return Err(Error::new(E_FAIL, "GdiFlush(overlay)"));
        }
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            // Never paint a background over the frozen frame.
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let canvas = HDC(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut _);
                if !canvas.is_invalid() {
                    let r = ps.rcPaint;
                    let _ = BitBlt(
                        dc,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        Some(canvas),
                        r.left,
                        r.top,
                        SRCCOPY,
                    );
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                SetCursor(None);
                LRESULT(1)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // A native modal loop can dispatch these without calling event().
            // Do not publish a selection whose release we missed.
            WM_LBUTTONUP if DRAG.get().is_some() => cancel(),
            WM_LBUTTONDOWN | WM_LBUTTONUP => LRESULT(0),
            WM_HOTKEY if wp.0 as i32 == HOTKEY_ESC => cancel(),
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => cancel(),
            WM_ACTIVATEAPP if wp.0 == 0 => cancel(),
            WM_CAPTURECHANGED if DRAG.get() == Some(hwnd) => {
                DRAG.set(None);
                cancel()
            }
            WM_CAPTURECHANGED => LRESULT(0),
            WM_RBUTTONDOWN | WM_DISPLAYCHANGE | WM_CLOSE => cancel(),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn release_drag() -> bool {
    if DRAG.take().is_none() {
        return false;
    }
    let _ = unsafe { ReleaseCapture() };
    true
}

fn cancel() -> LRESULT {
    if let Some(hwnd) = WAITING.get() {
        CANCELLING.set(true);
        super::wait::defer(hwnd, WM_OVERLAY_CANCEL);
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_fallback_does_not_capture_on_shortcuts_or_repeats() {
        for key in [VK_SPACE, VK_M] {
            assert_eq!(fallback_key(key, true, false, false), None);
            assert_eq!(fallback_key(key, false, true, false), None);
        }
        assert_eq!(
            fallback_key(VK_SPACE, false, false, false),
            Some(Event::Space)
        );
        assert_eq!(fallback_key(VK_M, false, false, true), None);
        assert_eq!(
            fallback_key(VK_M, false, false, false),
            Some(Event::ToggleMagnifier)
        );
        assert_eq!(
            fallback_key(VK_ESCAPE, true, true, false),
            Some(Event::Cancel)
        );
    }

    #[test]
    fn loss_of_capture_and_modal_escape_reach_the_main_loop_once() {
        // These paths only mutate thread-local state and enqueue a synthetic MSG.
        let panel = HWND(std::ptr::dangling_mut());
        WAITING.set(Some(panel));
        let mut msg = MSG::default();
        let send = |message, key| unsafe { wndproc(panel, message, WPARAM(key), LPARAM(0)) };
        send(WM_CAPTURECHANGED, 0); // voluntary release
        assert!(!CANCELLING.get());
        assert!(!super::super::wait::deferred(&mut msg));
        DRAG.set(Some(panel));
        send(WM_CAPTURECHANGED, 0); // no new owner, still an external loss
        assert!(CANCELLING.get());
        assert!(!release_drag());
        send(WM_HOTKEY, HOTKEY_ESC as usize);
        assert!(super::super::wait::deferred(&mut msg));
        assert_eq!((msg.hwnd, msg.message), (panel, WM_OVERLAY_CANCEL));
        assert!(!super::super::wait::deferred(&mut msg));
        send(WM_KEYDOWN, VK_ESCAPE.0 as usize);
        assert!(super::super::wait::deferred(&mut msg));
        WAITING.set(None);
        CANCELLING.set(false);
        send(WM_HOTKEY, HOTKEY_ESC as usize);
        assert!(!super::super::wait::deferred(&mut msg));
    }
}
