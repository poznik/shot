//! The editor window (SPEC §3.3, `docs/design/editor.md`, "Window"): an ordinary top-level window
//! showing what `shot-core` draws. It keeps a back buffer the size of its client area: the
//! handler draws the changed parts into it and puts them on screen, and `WM_PAINT` copies from it,
//! also while the window is being moved or sized.
//!
//! The window procedure turns messages into [`WindowEvent`]s for the [`EditorHandler`] that owns
//! the editor. An event that arrives while the handler runs — a message sent by a call it made —
//! waits until it returns. The handler is dropped with the window.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::ptr::{addr_of, addr_of_mut};
use std::rc::{Rc, Weak};
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use shot_core::editor::objects::Axis;
use shot_core::editor::{Cursor, Input, Key};
use shot_core::geom::Rect;
use shot_core::image::{BgrxMut, BgrxView};
use windows::Win32::Foundation::{
    ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SetLastError, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, GetDC, GetMonitorInfoW, HMONITOR, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect,
    MonitorFromWindow, PAINTSTRUCT, PtInRect, ReleaseDC, SRCCOPY, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_MENU, VK_NUMPAD0, VK_NUMPAD9, VK_RBUTTON, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
    GWLP_USERDATA, GetClientRect, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, HCURSOR,
    HICON, HTCLIENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IsIconic, KillTimer, LR_DEFAULTCOLOR,
    LoadCursorW, MINMAXINFO, MSG, PostMessageW, RegisterClassW, SIZE_MINIMIZED, SM_SWAPBUTTON,
    SW_RESTORE, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, UNICODE_NOCHAR, WDA_EXCLUDEFROMCAPTURE,
    WINDOW_EX_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETICON,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WM_UNICHAR, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::Bitmap;
use super::drag::{self, DragImage};
use super::system::apps_use_dark_theme;

const CLASS: PCWSTR = w!("ShotEditor");
/// Posted by [`EditorRef::set_theme`]: `wParam` bit 0 is dark, bit 1 follows the system.
const WM_EDITOR_THEME: u32 = WM_APP + 0x41;
/// Posted to look at the system theme again after a settings change arrived mid-event.
const WM_EDITOR_SYSTEM_THEME: u32 = WM_APP + 0x42;
/// windows-rs keeps it under `UI::Controls`, a feature Shot does not need otherwise.
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_ID: usize = 1;
/// Room for the two-row toolbar, logical px. A smaller work area wins at high DPI.
const MIN_SIZE: (f32, f32) = (580.0, 360.0);
/// How far a notch of the wheel scrolls, logical px.
const WHEEL_SCROLL: f32 = 48.0;
const WHEEL_DELTA: i32 = 120;

/// The flat app icon at the sizes a title bar uses.
const SMALL_ICONS: [(i32, &[u8]); 6] = [
    (
        16,
        include_bytes!("../../../../assets/app/windows/app-flat-16.png"),
    ),
    (
        20,
        include_bytes!("../../../../assets/app/windows/app-flat-20.png"),
    ),
    (
        24,
        include_bytes!("../../../../assets/app/windows/app-flat-24.png"),
    ),
    (
        32,
        include_bytes!("../../../../assets/app/windows/app-flat-32.png"),
    ),
    (
        40,
        include_bytes!("../../../../assets/app/windows/app-flat-40.png"),
    ),
    (
        48,
        include_bytes!("../../../../assets/app/windows/app-flat-48.png"),
    ),
];

/// The volumetric app icon at the sizes the taskbar and Alt+Tab use.
const BIG_ICONS: [(i32, &[u8]); 4] = [
    (
        32,
        include_bytes!("../../../../assets/app/windows/app-32.png"),
    ),
    (
        40,
        include_bytes!("../../../../assets/app/windows/app-40.png"),
    ),
    (
        48,
        include_bytes!("../../../../assets/app/windows/app-48.png"),
    ),
    (
        64,
        include_bytes!("../../../../assets/app/windows/app-64.png"),
    ),
];

pub enum WindowEvent {
    Input(Input),
    /// An explicit paste while typing. The editor lays it out and redraws only once.
    Paste(String),
    /// The time set with [`EditorWindow::set_timer`] has come.
    Timer,
    /// The drag of [`EditorWindow::drag_file`] is over, or did not start: tell the editor
    /// [`Input::DragEnded`]; true when a target took the file, and what told so.
    DragEnded(windows::core::Result<(bool, String)>),
}

/// Owns the editor; gets every event of its window. After [`Input::Resize`] — also the first
/// event — the back buffer is new and has to be drawn whole.
pub trait EditorHandler {
    fn event(&mut self, window: &mut EditorWindow, event: WindowEvent);
}

/// What the window procedure changes, also while the handler holds the window.
struct Flags {
    busy: Cell<bool>,
    pending: RefCell<VecDeque<WindowEvent>>,
    /// A paint or a resize came while the handler ran.
    repaint: Cell<bool>,
    resize: Cell<bool>,
    scale: Cell<f32>,
    /// The client size and scale the handler was last told of.
    told: Cell<(i32, i32, f32)>,
    cursor: Cell<Cursor>,
    tracking: Cell<bool>,
    captured: Cell<bool>,
    press: Cell<u64>,
    /// Wheel movement toward the next zoom step.
    zoom_wheel: Cell<i32>,
    dark: Cell<bool>,
    follow_system: Cell<bool>,
    closing: Cell<bool>,
    destroyed: Cell<bool>,
    typing: Cell<bool>,
    high_surrogate: Cell<Option<u16>>,
    /// The file to drag once the handler returns, and what the drag shows.
    drag: RefCell<Option<(u64, PathBuf, Option<DragImage>)>>,
}

/// The window as its handler sees it.
pub struct EditorWindow {
    hwnd: HWND,
    back: Option<Bitmap>,
    flags: Rc<Flags>,
    icons: Vec<HICON>,
}

struct Host {
    window: EditorWindow,
    handler: Box<dyn EditorHandler>,
    flags: Rc<Flags>,
}

/// An open editor window, for the app.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EditorRef {
    hwnd: HWND,
    serial: u64,
}

thread_local! {
    // Windows recycles HWNDs. Only a live registration on this UI thread is an editor of ours.
    static EDITORS: RefCell<Vec<(EditorRef, Weak<Flags>)>> = const { RefCell::new(Vec::new()) };
}

/// Translate the active keyboard layout only in text mode. The normal tool shortcuts still
/// follow physical key positions, and Ctrl shortcuts must not leave a stray WM_CHAR in the queue.
pub fn translate_editor_key(msg: &MSG) {
    if msg.message != WM_KEYDOWN || command_down() {
        return;
    }
    let typing = EDITORS.with_borrow(|editors| {
        editors.iter().any(|(id, flags)| {
            id.hwnd == msg.hwnd && flags.upgrade().is_some_and(|f| f.typing.get())
        })
    });
    if typing {
        let _ = unsafe { TranslateMessage(msg) };
    }
}

fn command_down() -> bool {
    // Windows represents AltGr as Ctrl+Alt. It may produce printable characters.
    pressed(VK_CONTROL) && !pressed(VK_MENU)
}

impl EditorRef {
    pub fn is_open(&self) -> bool {
        EDITORS.with_borrow(|editors| editors.iter().any(|(id, _)| id == self))
    }

    /// `follow_system`: the window follows the system theme from now on; `dark` is it now.
    pub fn set_theme(&self, dark: bool, follow_system: bool) {
        let wp = dark as usize | (follow_system as usize) << 1;
        if self.is_open() {
            let _ =
                unsafe { PostMessageW(Some(self.hwnd), WM_EDITOR_THEME, WPARAM(wp), LPARAM(0)) };
        }
    }

    /// Process completed editor I/O on the UI thread, just like a timer firing.
    pub fn poll(&self) {
        if self.is_open() {
            // SAFETY: the editor is registered on this thread, with this serial.
            unsafe { dispatch(self.hwnd, WindowEvent::Timer) };
        }
    }

    /// Requests the same close as the title bar. The editor stays open during a save.
    pub fn ask_close(&self) {
        if !self.is_open() {
            return;
        }
        unsafe {
            SendMessageW(self.hwnd, WM_CLOSE, None, None);
            if self.is_open() {
                if IsIconic(self.hwnd).as_bool() {
                    let _ = ShowWindow(self.hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }
}

impl EditorWindow {
    /// Opens a window whose client area is `client` (physical px of the virtual screen, on a
    /// monitor at `scale`), and hands it to `handler`, which draws it before it is shown.
    pub fn open(
        title: &str,
        client: Rect,
        scale: f32,
        dark: bool,
        follow_system: bool,
        private: bool,
        handler: Box<dyn EditorHandler>,
    ) -> windows::core::Result<EditorRef> {
        let id = Self::create(title, client, scale, dark, follow_system, handler)?;
        // The handler may already have requested a close on the initial resize.
        if id.is_open() {
            // Do not display unconfirmed pixels even for a single frame when
            // the compositor cannot exclude the editor from subsequent captures.
            if private
                && let Err(e) = unsafe { SetWindowDisplayAffinity(id.hwnd, WDA_EXCLUDEFROMCAPTURE) }
            {
                let _ = unsafe { DestroyWindow(id.hwnd) };
                return Err(e);
            }
            let _ = unsafe { ShowWindow(id.hwnd, SW_SHOWNORMAL) };
            if id.is_open() {
                let _ = unsafe { SetForegroundWindow(id.hwnd) };
            }
        }
        Ok(id)
    }

    /// Create and initialize the native host without activating or showing it.
    fn create(
        title: &str,
        client: Rect,
        scale: f32,
        dark: bool,
        follow_system: bool,
        handler: Box<dyn EditorHandler>,
    ) -> windows::core::Result<EditorRef> {
        static REGISTER: Once = Once::new();
        let instance = unsafe { GetModuleHandleW(None)? };
        REGISTER.call_once(|| unsafe {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: CLASS,
                ..Default::default()
            });
        });
        let dpi = (scale * 96.0).round() as u32;
        let mut r = RECT {
            left: client.x,
            top: client.y,
            right: client.right(),
            bottom: client.bottom(),
        };
        unsafe {
            AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi)?;
        }
        let r = fit_on_monitor(r);
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                &HSTRING::from(title),
                WS_OVERLAPPEDWINDOW,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                None,
                None,
                Some(instance.into()),
                None,
            )?
        };
        set_dark_frame(hwnd, dark);
        let flags = Rc::new(Flags {
            busy: Cell::new(false),
            pending: RefCell::new(VecDeque::new()),
            repaint: Cell::new(false),
            resize: Cell::new(false),
            scale: Cell::new(unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0),
            told: Cell::new((0, 0, 0.0)),
            cursor: Cell::new(Cursor::Arrow),
            tracking: Cell::new(false),
            captured: Cell::new(false),
            press: Cell::new(0),
            zoom_wheel: Cell::new(0),
            dark: Cell::new(dark),
            follow_system: Cell::new(follow_system),
            closing: Cell::new(false),
            destroyed: Cell::new(false),
            typing: Cell::new(false),
            high_surrogate: Cell::new(None),
            drag: RefCell::new(None),
        });
        let mut window = EditorWindow {
            hwnd,
            back: None,
            flags: flags.clone(),
            icons: Vec::new(),
        };
        window.set_icons();
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = EditorRef {
            hwnd,
            serial: NEXT.fetch_add(1, Ordering::Relaxed),
        };
        let weak = Rc::downgrade(&flags);
        let host = Box::into_raw(Box::new(Host {
            window,
            handler,
            flags,
        }));
        unsafe {
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongPtrW(hwnd, GWLP_USERDATA, host as isize) == 0
                && let Err(e) = GetLastError().ok()
            {
                drop(Box::from_raw(host));
                let _ = DestroyWindow(hwnd);
                return Err(e);
            }
            EDITORS.with_borrow_mut(|editors| editors.push((id, weak)));
            resized(hwnd);
        }
        Ok(id)
    }

    /// The client area's size in physical px.
    pub fn size(&self) -> (u32, u32) {
        let (w, h, _) = self.flags.told.get();
        (w as u32, h as u32)
    }

    pub fn scale(&self) -> f32 {
        self.flags.scale.get()
    }

    /// The back buffer, the client area's size: draw into it, then [`Self::present`].
    pub fn canvas(&mut self) -> Option<BgrxMut<'_>> {
        self.back.as_mut().map(Bitmap::view_mut)
    }

    /// Puts `rect` of the back buffer on screen.
    pub fn present(&self, rect: Rect) {
        if let Some(back) = &self.back {
            unsafe { blit(self.hwnd, back, rect) };
        }
    }

    pub fn set_title(&self, title: &str) {
        let _ = unsafe { SetWindowTextW(self.hwnd, &HSTRING::from(title)) };
    }

    pub fn set_typing(&self, typing: bool) {
        if self.flags.typing.replace(typing) != typing {
            self.flags.high_surrogate.set(None);
        }
    }

    pub fn set_cursor(&self, cursor: Cursor) {
        if self.flags.cursor.replace(cursor) != cursor && self.flags.tracking.get() {
            unsafe { SetCursor(Some(load_cursor(cursor))) };
        }
    }

    /// Sends [`WindowEvent::Timer`] after `after`; `None` cancels it.
    pub fn set_timer(&self, after: Option<Duration>) {
        unsafe {
            match after {
                Some(d) => {
                    let ms = d.as_millis().clamp(1, u32::MAX as u128) as u32;
                    SetTimer(Some(self.hwnd), TIMER_ID, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID);
                }
            }
        }
    }

    /// Closes the window once the handler returns; the handler is dropped with it.
    pub fn close(&self) {
        self.flags.closing.set(true);
    }

    /// The exact press still held in this editor. An asynchronous export must not
    /// start a drag on a later press, nor when WM_LBUTTONUP is still in the queue.
    pub fn drag_gesture(&self) -> Option<u64> {
        if !self.flags.captured.get() || unsafe { GetCapture() } != self.hwnd {
            return None;
        }
        let button = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        (unsafe { GetAsyncKeyState(button.0 as i32) } < 0).then(|| self.flags.press.get())
    }

    /// Drags the file at `path` out of the window once the handler returns, as Explorer does,
    /// with `image` under the cursor; ask while the left button is down. The handler gets
    /// [`WindowEvent::DragEnded`] when the drag is over; meanwhile its other events come as usual.
    pub fn drag_file(&self, path: &Path, image: Option<BgrxView>) {
        *self.flags.drag.borrow_mut() = Some((
            self.flags.press.get(),
            path.to_path_buf(),
            image.map(DragImage::new),
        ));
    }

    fn set_icons(&mut self) {
        self.icons = set_icons(self.hwnd, self.flags.scale.get());
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        for icon in self.icons.drain(..) {
            let _ = unsafe { DestroyIcon(icon) };
        }
    }
}

/// Gives `hwnd` the app icon for its title bar and the taskbar; the window destroys them.
pub(super) fn set_icons(hwnd: HWND, scale: f32) -> Vec<HICON> {
    let mut icons = Vec::new();
    for (kind, size, set) in [
        (ICON_SMALL, 16.0, &SMALL_ICONS[..]),
        (ICON_BIG, 32.0, &BIG_ICONS[..]),
    ] {
        let px = (size * scale).round() as i32;
        let &(px, png) = set
            .iter()
            .find(|(s, _)| *s >= px)
            .unwrap_or(&set[set.len() - 1]);
        if let Ok(icon) =
            unsafe { CreateIconFromResourceEx(png, true, 0x0003_0000, px, px, LR_DEFAULTCOLOR) }
        {
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
            icons.push(icon);
        }
    }
    icons
}

pub(super) fn set_dark_frame(hwnd: HWND, dark: bool) {
    let value = windows::core::BOOL::from(dark);
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const _ as _,
            size_of_val(&value) as u32,
        )
    };
}

fn load_cursor(cursor: Cursor) -> HCURSOR {
    let id = match cursor {
        Cursor::Arrow => IDC_ARROW,
        Cursor::Crosshair => IDC_CROSS,
        Cursor::Move | Cursor::Grabbing => IDC_SIZEALL,
        Cursor::Grab => IDC_HAND,
        Cursor::Resize(Axis::Vertical) => IDC_SIZENS,
        Cursor::Resize(Axis::Horizontal) => IDC_SIZEWE,
        Cursor::Resize(Axis::Falling) => IDC_SIZENWSE,
        Cursor::Resize(Axis::Rising) => IDC_SIZENESW,
    };
    unsafe { LoadCursorW(None, id) }.unwrap_or_default()
}

pub(super) unsafe fn blit(hwnd: HWND, back: &Bitmap, r: Rect) {
    unsafe {
        let dc = GetDC(Some(hwnd));
        let _ = BitBlt(
            dc,
            r.x,
            r.y,
            r.width,
            r.height,
            Some(back.dc()),
            r.x,
            r.y,
            SRCCOPY,
        );
        ReleaseDC(Some(hwnd), dc);
    }
}

/// Answers `WM_PAINT` from the back buffer.
pub(super) unsafe fn paint(hwnd: HWND, back: Option<&Bitmap>) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        if let Some(back) = back {
            let r = ps.rcPaint;
            let _ = BitBlt(
                dc,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                Some(back.dc()),
                r.left,
                r.top,
                SRCCOPY,
            );
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

/// Keys by their place on a US keyboard: letters and digits by scan code, so `Ctrl+Z` is the same
/// key in every layout.
fn key_of(wp: WPARAM, lp: LPARAM) -> Option<Key> {
    let vk = VIRTUAL_KEY(wp.0 as u16);
    Some(match vk {
        VK_DELETE => Key::Delete,
        VK_BACK => Key::Backspace,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_SPACE => Key::Space,
        VK_SHIFT => Key::Shift,
        _ if (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&vk.0) => {
            Key::Char((b'0' + (vk.0 - VK_NUMPAD0.0) as u8) as char)
        }
        _ => {
            let extended = (lp.0 >> 24) & 1 != 0;
            if extended {
                return None;
            }
            let scan = ((lp.0 >> 16) & 0xFF) as u8;
            const ROWS: [(u8, &[u8]); 4] = [
                (0x02, b"1234567890"),
                (0x10, b"qwertyuiop"),
                (0x1E, b"asdfghjkl"),
                (0x2C, b"zxcvbnm"),
            ];
            let c = ROWS
                .iter()
                .find_map(|&(first, keys)| keys.get(scan.checked_sub(first)? as usize).copied())?;
            Key::Char(c as char)
        }
    })
}

pub(super) fn pressed(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

/// WM_CHAR carries UTF-16 units, including a separate message for each half of a pair.
fn text_char(pending: &Cell<Option<u16>>, unit: u16) -> Option<char> {
    let high = pending.take();
    let ch = match unit {
        0xd800..=0xdbff => {
            pending.set(Some(unit));
            return None;
        }
        0xdc00..=0xdfff => char::decode_utf16([high?, unit]).next()?.ok()?,
        _ => char::from_u32(u32::from(unit))?,
    };
    (!ch.is_control()).then_some(ch)
}

fn dispatch_key(key: Key, typing: bool, ctrl: bool) -> bool {
    // The corresponding WM_CHAR inserts the actual character, including a space.
    !typing || ctrl || !matches!(key, Key::Char(_) | Key::Space)
}

fn one_shot_action(key: Option<Key>, ctrl: bool) -> bool {
    matches!(key, Some(Key::Enter | Key::Escape))
        || ctrl && matches!(key, Some(Key::Char('c' | 's')))
}

/// The mouse position in a mouse message, client px.
pub(super) fn at(lp: LPARAM) -> (f32, f32) {
    (lp.0 as i16 as f32, (lp.0 >> 16) as i16 as f32)
}

unsafe fn host_of(hwnd: HWND) -> Option<*mut Host> {
    let host = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Host;
    (!host.is_null()).then_some(host)
}

/// Runs the handler for `event`, and for what arrived meanwhile; then closes the window if the
/// handler asked to.
unsafe fn dispatch(hwnd: HWND, event: WindowEvent) {
    unsafe {
        let Some(host) = host_of(hwnd) else {
            return;
        };
        let flags = (*addr_of!((*host).flags)).clone();
        if flags.busy.get() {
            flags.pending.borrow_mut().push_back(event);
            return;
        }
        flags.busy.set(true);
        let mut next = Some(event);
        while let Some(event) = next {
            let window = &mut *addr_of_mut!((*host).window);
            let handler = &mut *addr_of_mut!((*host).handler);
            handler.event(window, event);
            next = flags.pending.borrow_mut().pop_front();
        }
        flags.busy.set(false);
        if flags.closing.get() {
            // Frees `host` in `WM_NCDESTROY`.
            let _ = DestroyWindow(hwnd);
            return;
        }
        if flags.resize.take() {
            resized(hwnd);
            if flags.destroyed.get() {
                return;
            }
        }
        if flags.repaint.take() {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        let drag = flags.drag.borrow_mut().take();
        if let Some((press, path, image)) = drag {
            // Recheck after any messages delivered inside the handler.
            if (*addr_of!((*host).window)).drag_gesture() == Some(press) {
                drag_file(hwnd, &flags, &path, image.as_ref());
            } else {
                dispatch(
                    hwnd,
                    WindowEvent::DragEnded(Ok((false, "released before the drag".into()))),
                );
            }
        }
    }
}

/// Runs the drag the handler asked for, then tells it where the pointer is now.
unsafe fn drag_file(hwnd: HWND, flags: &Flags, path: &Path, image: Option<&DragImage>) {
    unsafe {
        // The drag takes the mouse from here: that is not a lost press.
        flags.captured.set(false);
        let _ = ReleaseCapture();
        let result = drag::drag_file(hwnd, path, image);
        if flags.destroyed.get() {
            return;
        }
        dispatch(hwnd, WindowEvent::DragEnded(result));
        if flags.destroyed.get() {
            return;
        }
        // The drag loop ate the mouse's messages, and with them the hover's tracking.
        flags.tracking.set(false);
        let mut p = POINT::default();
        let mut r = RECT::default();
        let inside = GetCursorPos(&mut p).is_ok()
            && ScreenToClient(hwnd, &mut p).as_bool()
            && GetClientRect(hwnd, &mut r).is_ok()
            && PtInRect(&r, p).as_bool();
        if inside {
            let lp = (p.x as u16 as isize) | ((p.y as u16 as isize) << 16);
            let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), LPARAM(lp));
        } else {
            dispatch(hwnd, WindowEvent::Input(Input::Leave));
        }
    }
}

/// The client area may have a new size or scale: a new back buffer, and the handler is told.
unsafe fn resized(hwnd: HWND) {
    unsafe {
        let Some(host) = host_of(hwnd) else {
            return;
        };
        let flags = (*addr_of!((*host).flags)).clone();
        if flags.busy.get() {
            flags.resize.set(true);
            return;
        }
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r).is_err() {
            return;
        }
        let (w, h, scale) = (r.right, r.bottom, flags.scale.get());
        if w <= 0 || h <= 0 || flags.told.get() == (w, h, scale) {
            return;
        }
        flags.told.set((w, h, scale));
        let window = &mut *addr_of_mut!((*host).window);
        window.back = None;
        window.back = Bitmap::new(Rect::new(0, 0, w, h)).ok();
        dispatch(
            hwnd,
            WindowEvent::Input(Input::Resize {
                width: w as u32,
                height: h as u32,
                scale,
            }),
        );
    }
}

fn work_area(monitor: HMONITOR) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if monitor.is_invalid() || !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let r = info.rcWork;
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Include the frame and title bar in the work-area limit. Preserve explicitly offscreen windows.
fn fit_on_monitor(r: RECT) -> RECT {
    let monitor = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) };
    work_area(monitor).map_or(r, |area| fit_to_work_area(r, area))
}

fn fit_to_work_area(r: RECT, area: RECT) -> RECT {
    let w = (r.right - r.left).min(area.right - area.left);
    let h = (r.bottom - r.top).min(area.bottom - area.top);
    let left = r.left.clamp(area.left, area.right - w);
    let top = r.top.clamp(area.top, area.bottom - h);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_GETMINMAXINFO {
            // Before the host exists too: the window is created at least this large.
            let info = &mut *(lp.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd);
            let s = dpi as f32 / 96.0;
            let mut r = RECT {
                left: 0,
                top: 0,
                right: (MIN_SIZE.0 * s).round() as i32,
                bottom: (MIN_SIZE.1 * s).round() as i32,
            };
            if AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi)
                .is_ok()
            {
                if let Some(area) = work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) {
                    r = fit_to_work_area(r, area);
                }
                info.ptMinTrackSize = POINT {
                    x: r.right - r.left,
                    y: r.bottom - r.top,
                };
            }
            return LRESULT(0);
        }
        let Some(host) = host_of(hwnd) else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let flags = (*addr_of!((*host).flags)).clone();
        let send = |input: Input| dispatch(hwnd, WindowEvent::Input(input));
        let shift = || pressed(VK_SHIFT);
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                if flags.busy.get() {
                    flags.repaint.set(true);
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
                paint(hwnd, (*addr_of!((*host).window)).back.as_ref());
                LRESULT(0)
            }
            WM_SIZE => {
                if wp.0 as u32 != SIZE_MINIMIZED {
                    resized(hwnd);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                flags.scale.set((wp.0 & 0xFFFF) as f32 / 96.0);
                let r = fit_on_monitor(*(lp.0 as *const RECT));
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                // The same size at another scale sends no `WM_SIZE`.
                resized(hwnd);
                LRESULT(0)
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                SetCursor(Some(load_cursor(flags.cursor.get())));
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                if !flags.tracking.replace(true) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                }
                let (x, y) = at(lp);
                send(Input::Move {
                    x,
                    y,
                    shift: shift(),
                });
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                flags.tracking.set(false);
                send(Input::Leave);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                flags.press.set(flags.press.get().wrapping_add(1));
                flags.captured.set(true);
                let (x, y) = at(lp);
                send(Input::Down {
                    x,
                    y,
                    shift: shift(),
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                flags.captured.set(false);
                let _ = ReleaseCapture();
                let (x, y) = at(lp);
                send(Input::Up {
                    x,
                    y,
                    shift: shift(),
                });
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if flags.captured.replace(false) {
                    send(Input::Blur);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = (wp.0 >> 16) as u16 as i16 as i32;
                let mut p = POINT {
                    x: lp.0 as i16 as i32,
                    y: (lp.0 >> 16) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut p);
                if msg == WM_MOUSEWHEEL && pressed(VK_CONTROL) {
                    let total = flags.zoom_wheel.get() + delta;
                    let steps = total / WHEEL_DELTA;
                    flags.zoom_wheel.set(total - steps * WHEEL_DELTA);
                    if steps != 0 {
                        send(Input::Zoom {
                            x: p.x as f32,
                            y: p.y as f32,
                            steps,
                        });
                    }
                } else {
                    let px = delta as f32 / WHEEL_DELTA as f32 * WHEEL_SCROLL * flags.scale.get();
                    let (dx, dy) = if msg == WM_MOUSEHWHEEL {
                        (-px, 0.0)
                    } else if shift() {
                        (px, 0.0)
                    } else {
                        (0.0, px)
                    };
                    send(Input::Scroll { dx, dy });
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if flags.typing.get()
                    && let Some(ch) = text_char(&flags.high_surrogate, wp.0 as u16)
                {
                    send(Input::Text(ch));
                }
                LRESULT(0)
            }
            WM_UNICHAR => {
                if wp.0 == UNICODE_NOCHAR as usize {
                    return LRESULT(1);
                }
                if flags.typing.get()
                    && let Some(ch) = char::from_u32(wp.0 as u32)
                    && !ch.is_control()
                {
                    flags.high_surrogate.set(None);
                    send(Input::Text(ch));
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let typing = flags.typing.get();
                let ctrl = if typing {
                    command_down()
                } else {
                    pressed(VK_CONTROL)
                };
                let key = key_of(wp, lp);
                // Bit 30 means this key was already down. Holding Enter
                // after accepting text must not confirm the whole capture.
                if lp.0 & (1 << 30) != 0 && one_shot_action(key, ctrl) {
                    return LRESULT(0);
                }
                if typing && ctrl && key == Some(Key::Char('v')) {
                    if let Ok(text) = super::clipboard::read_text(hwnd)
                        && !text.is_empty()
                        && flags.typing.get()
                        && !flags.destroyed.get()
                    {
                        dispatch(hwnd, WindowEvent::Paste(text));
                    }
                } else if let Some(key) = key
                    && dispatch_key(key, typing, ctrl)
                {
                    send(Input::Key {
                        key,
                        ctrl,
                        shift: shift(),
                    });
                }
                LRESULT(0)
            }
            WM_KEYUP => {
                if let Some(key @ (Key::Space | Key::Shift)) = key_of(wp, lp)
                    && (!flags.typing.get() || key == Key::Shift)
                {
                    send(Input::KeyUp {
                        key,
                        shift: shift(),
                    });
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                flags.press.set(flags.press.get().wrapping_add(1));
                flags.high_surrogate.set(None);
                send(Input::Blur);
                LRESULT(0)
            }
            // The close button and Alt+F4: the editor decides.
            WM_CLOSE => {
                send(Input::Close);
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TIMER_ID => {
                let _ = KillTimer(Some(hwnd), TIMER_ID);
                dispatch(hwnd, WindowEvent::Timer);
                LRESULT(0)
            }
            WM_EDITOR_THEME => {
                flags.follow_system.set(wp.0 & 2 != 0);
                set_theme(hwnd, &flags, wp.0 & 1 != 0, send);
                LRESULT(0)
            }
            WM_SETTINGCHANGE | WM_EDITOR_SYSTEM_THEME => {
                let theme = msg == WM_EDITOR_SYSTEM_THEME
                    || (lp.0 != 0
                        && PCWSTR(lp.0 as *const u16)
                            .to_string()
                            .is_ok_and(|s| s == "ImmersiveColorSet"));
                if theme && flags.follow_system.get() {
                    if flags.busy.get() {
                        let _ =
                            PostMessageW(Some(hwnd), WM_EDITOR_SYSTEM_THEME, WPARAM(0), LPARAM(0));
                    } else {
                        set_theme(hwnd, &flags, apps_use_dark_theme(), send);
                    }
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_NCDESTROY => {
                flags.destroyed.set(true);
                EDITORS.with_borrow_mut(|editors| editors.retain(|(id, _)| id.hwnd != hwnd));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(host));
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn set_theme(hwnd: HWND, flags: &Flags, dark: bool, send: impl Fn(Input)) {
    if flags.dark.replace(dark) != dark {
        set_dark_frame(hwnd, dark);
        send(Input::Theme { dark });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_key_cannot_confirm_a_capture_after_finishing_text_or_a_gesture() {
        assert!(one_shot_action(Some(Key::Enter), false));
        assert!(one_shot_action(Some(Key::Escape), false));
        for key in [Key::Char('c'), Key::Char('s')] {
            assert!(one_shot_action(Some(key), true));
            assert!(!one_shot_action(Some(key), false));
        }
        assert!(!one_shot_action(Some(Key::Backspace), false));
        assert!(!one_shot_action(Some(Key::Left), false));
    }

    fn key(vk: VIRTUAL_KEY, scan: isize) -> Option<Key> {
        key_of(WPARAM(vk.0 as usize), LPARAM(scan << 16))
    }

    #[test]
    fn editor_frame_fits_small_high_dpi_work_area_on_a_left_monitor() {
        let area = RECT {
            left: -1024,
            top: 40,
            right: 0,
            bottom: 768,
        };
        let large = RECT {
            left: -1100,
            top: -10,
            right: 100,
            bottom: 810,
        };
        assert_eq!(fit_to_work_area(large, area), area);
        let small = RECT {
            left: -600,
            top: 0,
            right: 16,
            bottom: 400,
        };
        let fitted = fit_to_work_area(small, area);
        assert_eq!(
            fitted,
            RECT {
                left: -616,
                top: 40,
                right: 0,
                bottom: 440
            }
        );
        assert_eq!(fit_to_work_area(fitted, area), fitted);
    }

    #[test]
    fn letters_and_digits_go_by_their_place() {
        // `Z` on a US keyboard is `Я` in the Russian layout and `W` in the French one.
        assert_eq!(key(VIRTUAL_KEY(0x5A), 0x2C), Some(Key::Char('z')));
        assert_eq!(key(VIRTUAL_KEY(0x57), 0x2C), Some(Key::Char('z')));
        assert_eq!(key(VIRTUAL_KEY(0x41), 0x10), Some(Key::Char('q')));
        assert_eq!(key(VIRTUAL_KEY(0x30), 0x0B), Some(Key::Char('0')));
        assert_eq!(key(VK_NUMPAD0, 0x52), Some(Key::Char('0')));
        assert_eq!(key(VK_DELETE, 0x53 | 0x100), Some(Key::Delete));
        assert_eq!(key(VIRTUAL_KEY(0xBD), 0x0C), None);
    }

    #[test]
    fn caption_input_is_unicode_and_does_not_trigger_shortcuts() {
        let pending = Cell::new(None);
        let text: String = "Яa!? 42🚀\r\n\u{8}"
            .encode_utf16()
            .filter_map(|u| text_char(&pending, u))
            .collect();
        assert_eq!(text, "Яa!? 42🚀");
        assert_eq!(text_char(&pending, 0xd800), None);
        assert_eq!(text_char(&pending, b'x'.into()), Some('x'));
        assert_eq!(text_char(&pending, 0xdc00), None);
        for key in [Key::Char('t'), Key::Char('v'), Key::Space] {
            assert!(!dispatch_key(key, true, false));
            assert!(dispatch_key(key, false, false));
            assert!(dispatch_key(key, true, true));
        }
        for key in [
            Key::Left,
            Key::Right,
            Key::Escape,
            Key::Backspace,
            Key::Delete,
            Key::Enter,
        ] {
            assert!(dispatch_key(key, true, false));
        }
    }

    #[test]
    fn hidden_editor_routes_windows_characters_and_control_keys() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, IsWindowVisible, PM_REMOVE, PeekMessageW,
        };

        #[derive(Default)]
        struct Received {
            text: String,
            keys: Vec<Key>,
        }
        struct Handler(Rc<RefCell<Received>>);
        impl EditorHandler for Handler {
            fn event(&mut self, window: &mut EditorWindow, event: WindowEvent) {
                match event {
                    WindowEvent::Input(Input::Resize { .. }) => window.set_typing(true),
                    WindowEvent::Input(Input::Text(c)) => self.0.borrow_mut().text.push(c),
                    WindowEvent::Input(Input::Key { key, .. }) => {
                        self.0.borrow_mut().keys.push(key);
                        if key == Key::Escape {
                            window.set_typing(false);
                        }
                    }
                    WindowEvent::Input(Input::Close) => window.close(),
                    _ => {}
                }
            }
        }
        let received = Rc::new(RefCell::new(Received::default()));
        let editor = EditorWindow::create(
            "test",
            Rect::new(-32000, -32000, 640, 480),
            1.0,
            false,
            false,
            Box::new(Handler(received.clone())),
        )
        .unwrap();
        let hwnd = editor.hwnd;
        // Exercise the same paths as the message loop, confined to this hidden test HWND.
        unsafe {
            assert!(!IsWindowVisible(hwnd).as_bool());
            for unit in "Привет!?".encode_utf16() {
                SendMessageW(hwnd, WM_CHAR, Some(WPARAM(unit.into())), None);
            }
            if !command_down() {
                let space = MSG {
                    hwnd,
                    message: WM_KEYDOWN,
                    wParam: WPARAM(VK_SPACE.0.into()),
                    lParam: LPARAM((0x39 << 16) | 1),
                    ..Default::default()
                };
                translate_editor_key(&space);
                DispatchMessageW(&space);
                let mut msg = MSG::default();
                assert!(PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_REMOVE).as_bool());
                DispatchMessageW(&msg);
            } else {
                SendMessageW(hwnd, WM_CHAR, Some(WPARAM(32)), None);
            }
            for unit in "🚀\r".encode_utf16() {
                SendMessageW(hwnd, WM_CHAR, Some(WPARAM(unit.into())), None);
            }
            for vk in [VK_LEFT, VK_BACK, VK_RETURN, VK_ESCAPE] {
                SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(vk.0.into())), None);
            }
            SendMessageW(hwnd, WM_CHAR, Some(WPARAM(65)), None);
            SendMessageW(hwnd, WM_CLOSE, None, None);
        }
        assert!(!editor.is_open());
        assert_eq!(received.borrow().text, "Привет!? 🚀");
        assert_eq!(
            received.borrow().keys,
            [Key::Left, Key::Backspace, Key::Enter, Key::Escape]
        );
    }

    #[test]
    fn a_reused_handle_does_not_revive_an_editor() {
        let old = EditorRef {
            hwnd: HWND::default(),
            serial: 1,
        };
        let replacement = EditorRef { serial: 2, ..old };
        EDITORS.with_borrow_mut(|editors| editors.push((replacement, Weak::new())));
        assert!(!old.is_open());
        assert!(replacement.is_open());
        EDITORS.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn closing_on_drag_end_leaves_no_dangling_host() {
        struct CloseOnDrop;
        impl EditorHandler for CloseOnDrop {
            fn event(&mut self, window: &mut EditorWindow, event: WindowEvent) {
                if matches!(event, WindowEvent::DragEnded(Ok((true, _)))) {
                    window.close();
                }
            }
        }
        let editor = EditorWindow::create(
            "test",
            Rect::new(-32000, -32000, 960, 600),
            1.0,
            false,
            false,
            Box::new(CloseOnDrop),
        )
        .unwrap();
        let hwnd = editor.hwnd;
        let flags = unsafe { (*addr_of!((*host_of(hwnd).unwrap()).flags)).clone() };
        assert!(!flags.destroyed.get());
        unsafe {
            dispatch(hwnd, WindowEvent::DragEnded(Ok((true, "test".into()))));
        }
        assert!(!editor.is_open());
        assert!(flags.destroyed.get());
        // Must be a no-op rather than dereferencing freed `host` (regression for 0xc0000374).
        unsafe {
            dispatch(hwnd, WindowEvent::Input(Input::Leave));
        }
    }
}
