//! The first-run welcome (`docs/design/settings.md`, "Welcome"): where Shot lives, its hotkey and
//! keys, and whether it starts with the system.

use tiny_skia::Pixmap;

use super::form::{Act, Form, Keyed, Kind, Slot};
use super::widgets::{self, Caps};
use super::{Input, Key};
use crate::draw;
use crate::geom::Rect;
use crate::hotkey::{Hotkey, Os};
use crate::image::BgrxMut;
use crate::settings::Destination;
use crate::text;
use crate::theme::{
    Palette, RADIUS_MD, RADIUS_XS, TYPE_BODY, TYPE_BODY_STRONG, TYPE_HEADLINE, TYPE_LABEL, scaled,
    stroke,
};

const WIDTH: f32 = 480.0;
const PAD: f32 = 24.0;
const ICON: f32 = 64.0;
const HEADER_GAP: f32 = 16.0;
const AFTER_TITLE: f32 = 4.0;
const AFTER_TEXT: f32 = 16.0;
const HOTKEY_GAP: f32 = 12.0;
const AFTER_HOTKEY: f32 = 12.0;
const EXAMPLE_PAD: f32 = 12.0;
const EXAMPLE_ICON: f32 = 64.0;
const EXAMPLE_GAP: f32 = 12.0;
const AFTER_EXAMPLE: f32 = 8.0;
const ROW_H: f32 = 24.0;
/// The rows' left column.
const ROW_LEFT: f32 = 112.0;
const AFTER_ROWS: f32 = 12.0;
const AFTER_DIVIDER: f32 = 12.0;
const BEFORE_BUTTONS: f32 = 16.0;

const TITLE: &str = "Shot работает в фоне";
/// A no-break space keeps `^.` with its word.
const TEXT_WINDOWS: &str =
    "Значок Shot — в трее у часов. Если его не видно, он под стрелкой\u{a0}^.";
const TEXT_MACOS: &str = "Значок Shot — в меню-баре справа.";
const HOTKEY: &str = "Снять экран";
const MENU: &str = "Сочетание недоступно. Выберите «Снять» в меню Shot.";
const GESTURE: &str = "Выделите область и отпустите кнопку мыши";
const PNG_FOLDER: &str = "Папка PNG";
const NO_FILE: &str = "Только в буфере обмена, без файла";
const AUTOSTART: &str = "Запускать Shot при входе в систему";
const SETTINGS: &str = "Настройки…";
const DONE: &str = "Готово";

/// The rows: a word or a key cap on the left, what it does on the right.
const ROWS: [(Left, &str); 3] = [
    (Left::Word("Клик"), "окно под курсором"),
    (Left::Cap("Space"), "весь экран"),
    (Left::Cap("Esc"), "отмена"),
];

#[derive(Clone, Copy)]
enum Left {
    Word(&'static str),
    Cap(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ctl {
    Autostart,
    Settings,
    Done,
}

/// How the welcome ended: `Готово`, `Esc` or the close button, or `Настройки…`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finish {
    pub autostart: bool,
    /// Open the settings window next.
    pub settings: bool,
}

pub struct Welcome {
    os: Os,
    hotkey: Hotkey,
    hotkey_works: bool,
    destination: Destination,
    folder: String,
    screen_scale: f32,
    available: (u32, u32),
    scale: f32,
    dark: bool,
    form: Form<Ctl>,
    autostart: bool,
    finished: Option<Finish>,
    layout: Layout,
    icon: Option<Pixmap>,
    pixmap: Option<Pixmap>,
}

/// Where things lie, physical px.
#[derive(Clone, Debug, Default)]
struct Layout {
    header_x: i32,
    title: i32,
    text: Vec<String>,
    text_top: i32,
    hotkey: i32,
    example: Rect,
    example_x: i32,
    result: &'static str,
    folder_x: i32,
    folder: String,
    rows: i32,
    divider: i32,
    autostart: i32,
    height: i32,
}

impl Welcome {
    pub fn new(hotkey: Hotkey, os: Os, scale: f32, dark: bool) -> Self {
        let mut w = Self {
            os,
            hotkey,
            hotkey_works: true,
            destination: Destination::Both,
            folder: match os {
                Os::Windows => r"Pictures\Shot",
                Os::MacOs => "~/Pictures/Shot",
            }
            .into(),
            screen_scale: scale,
            available: (u32::MAX, u32::MAX),
            scale,
            dark,
            form: Form::new(),
            autostart: true,
            finished: None,
            layout: Layout::default(),
            icon: None,
            pixmap: None,
        };
        w.lay_out();
        w
    }

    /// Keep a pending autostart choice when the capture settings change elsewhere.
    pub fn set_capture(
        &mut self,
        hotkey: Hotkey,
        works: bool,
        destination: Destination,
        folder: &str,
    ) -> bool {
        let folder = if destination.file() { folder } else { "" };
        if self.hotkey == hotkey
            && self.hotkey_works == works
            && self.destination == destination
            && self.folder == folder
        {
            return false;
        }
        self.hotkey = hotkey;
        self.hotkey_works = works;
        self.destination = destination;
        self.folder = folder.to_owned();
        self.lay_out();
        true
    }

    /// The client area the content needs, physical px.
    pub fn content_size(&self) -> (u32, u32) {
        (scaled(WIDTH, self.scale) as u32, self.layout.height as u32)
    }

    /// Fit this form in the monitor's available client area, excluding native borders.
    /// Always start from the screen scale so moving back to a larger display restores it.
    pub fn fit_to(&mut self, screen_scale: f32, available: (u32, u32)) {
        if (self.screen_scale, self.available) == (screen_scale, available) {
            return;
        }
        self.screen_scale = screen_scale;
        self.available = available;
        self.scale = screen_scale;
        self.lay_out();
        // The text and gaps round separately. Recheck the real layout after reducing it.
        // Keep body text at least 12 physical pixels even on a very small screen.
        let min_scale = (12.0 / TYPE_BODY.size).min(screen_scale);
        for _ in 0..3 {
            let (w, h) = self.content_size();
            if w <= available.0 && h <= available.1 || self.scale <= min_scale {
                break;
            }
            let k = (available.0 as f32 / w as f32).min(available.1 as f32 / h as f32);
            self.scale = (self.scale * k - 0.01).max(min_scale);
            self.lay_out();
        }
    }

    /// The welcome is over: the app applies the choice, records it and closes the window.
    pub fn finished(&self) -> Option<Finish> {
        self.finished
    }

    /// Returns whether the window looks different now: the pointer moving over nothing changes
    /// nothing.
    pub fn event(&mut self, input: Input) -> bool {
        if self.finished.is_some() {
            return false;
        }
        if let Input::Move { .. } | Input::Leave = input {
            let before = (self.form.hover, self.form.pressed);
            self.form.pointer(input);
            return (self.form.hover, self.form.pressed) != before;
        }
        match input {
            Input::Resize { scale, .. } => {
                self.fit_to(scale, self.available);
            }
            Input::Theme { dark } => self.dark = dark,
            Input::Close => self.finish(false),
            Input::Key { key, mods } => match self.form.key(key, mods) {
                Keyed::Used(Some(act)) => self.act(act),
                Keyed::Used(None) => {}
                Keyed::Unused => {
                    if matches!(key, Key::Escape | Key::Hot(crate::hotkey::Key::Enter)) {
                        self.finish(false);
                    }
                }
            },
            Input::KeyUp { .. } => {}
            Input::Move { .. }
            | Input::Down { .. }
            | Input::Up { .. }
            | Input::Leave
            | Input::Blur => {
                if let Some(act) = self.form.pointer(input) {
                    self.act(act);
                }
            }
        }
        true
    }

    fn act(&mut self, act: Act<Ctl>) {
        match act {
            Act::Press(Ctl::Autostart) => {
                self.autostart = !self.autostart;
                self.lay_out();
            }
            Act::Press(Ctl::Settings) => self.finish(true),
            Act::Press(Ctl::Done) => self.finish(false),
            Act::Select(..) => {}
        }
    }

    fn finish(&mut self, settings: bool) {
        self.finished = Some(Finish {
            autostart: self.autostart,
            settings,
        });
    }

    fn lay_out(&mut self) {
        let s = self.scale;
        let pad = scaled(PAD, s);
        let width = scaled(WIDTH, s);
        let right = width - pad;
        let text = match self.os {
            Os::Windows => TEXT_WINDOWS,
            Os::MacOs => TEXT_MACOS,
        };
        let l = &mut self.layout;
        l.header_x = pad + scaled(ICON, s) + scaled(HEADER_GAP, s);
        l.text = widgets::wrap(TYPE_BODY, s, text, (right - l.header_x) as f32);
        let title = scaled(TYPE_HEADLINE.line_height, s) + scaled(AFTER_TITLE, s);
        let body = scaled(TYPE_BODY.line_height, s);
        let text_h = title + l.text.len() as i32 * body;
        let header_h = text_h.max(scaled(ICON, s));
        l.title = pad + (header_h - text_h) / 2;
        l.text_top = l.title + title;
        let mut y = pad + header_h + scaled(AFTER_TEXT, s);
        l.hotkey = y;
        y += Caps::Large.height(s) + scaled(AFTER_HOTKEY, s);
        let inset = scaled(EXAMPLE_PAD, s);
        l.example = Rect::new(pad, y, right - pad, 2 * inset + 3 * body);
        l.example_x = pad + inset + scaled(EXAMPLE_ICON + EXAMPLE_GAP, s);
        l.result = match (self.destination.clipboard(), self.os) {
            (true, Os::Windows) => "Вставьте снимок в чат через Ctrl+V",
            (true, Os::MacOs) => "Вставьте снимок в чат через ⌘V",
            (false, _) => "Shot сохранит снимок как файл PNG",
        };
        l.folder_x =
            l.example_x + text::width(TYPE_LABEL, s, PNG_FOLDER).ceil() as i32 + scaled(8.0, s);
        l.folder = if self.destination.file() {
            let room = (right - inset - l.folder_x) as f32;
            folder_label(&self.folder, s, room)
        } else {
            String::new()
        };
        y = l.example.bottom() + scaled(AFTER_EXAMPLE, s);
        l.rows = y;
        y += ROWS.len() as i32 * scaled(ROW_H, s) + scaled(AFTER_ROWS, s);
        l.divider = y;
        y += stroke(1.0, s) + scaled(AFTER_DIVIDER, s);
        l.autostart = y;
        let toggle_h = scaled(widgets::TOGGLE_H, s);
        let toggle_w = scaled(widgets::TOGGLE_W, s);
        let mut flip = Slot::new(
            Ctl::Autostart,
            Kind::Toggle { on: self.autostart },
            Rect::new(right - toggle_w, y, toggle_w, toggle_h),
        );
        flip.label = Some(Rect::new(pad, y, right - toggle_w - pad, toggle_h));
        y += toggle_h + scaled(BEFORE_BUTTONS, s);
        let button_h = scaled(widgets::BUTTON_H, s);
        let settings = Slot::new(
            Ctl::Settings,
            Kind::Button { primary: false },
            Rect::new(pad, y, widgets::button_width(SETTINGS, s), button_h),
        );
        let done_w = widgets::button_width(DONE, s);
        let done = Slot::new(
            Ctl::Done,
            Kind::Button { primary: true },
            Rect::new(right - done_w, y, done_w, button_h),
        );
        l.height = y + button_h + pad;
        self.form.slots = vec![flip, settings, done];
    }

    /// Draws the window into `dst`, its client area.
    pub fn draw(&mut self, dst: &mut BgrxMut) {
        let (w, h) = self.content_size();
        let palette = Palette::of(self.dark);
        let Some(mut pixmap) = widgets::canvas(&mut self.pixmap, w, h, palette) else {
            return;
        };
        self.render(&mut pixmap, palette);
        widgets::present(dst, &pixmap, palette);
        self.pixmap = Some(pixmap);
    }

    fn render(&mut self, pixmap: &mut Pixmap, palette: &Palette) {
        let s = self.scale;
        let pad = scaled(PAD, s);
        let width = scaled(WIDTH, s);
        let l = &self.layout;

        let icon_px = scaled(ICON, s) as u32;
        if self.icon.as_ref().map(Pixmap::width) != Some(icon_px) {
            self.icon = widgets::app_icon(icon_px);
        }
        if let Some(icon) = &self.icon {
            widgets::sprite(pixmap, icon, pad, pad);
        }
        widgets::label(
            pixmap,
            TYPE_HEADLINE,
            s,
            TITLE,
            l.header_x,
            l.title,
            palette.text_primary,
        );
        let body_h = scaled(TYPE_BODY.line_height, s);
        for (i, line) in l.text.iter().enumerate() {
            let top = l.text_top + i as i32 * body_h;
            widgets::label(
                pixmap,
                TYPE_BODY,
                s,
                line,
                l.header_x,
                top,
                palette.text_secondary,
            );
        }

        // Show only a shortcut the OS actually registered.
        let caps_h = Caps::Large.height(s);
        let strong_h = scaled(TYPE_BODY_STRONG.line_height, s);
        let top = l.hotkey + (caps_h - strong_h) / 2;
        widgets::label(
            pixmap,
            TYPE_BODY_STRONG,
            s,
            if self.hotkey_works { HOTKEY } else { MENU },
            pad,
            top,
            palette.text_primary,
        );
        if self.hotkey_works {
            let x = pad
                + text::width(TYPE_BODY_STRONG, s, HOTKEY).ceil() as i32
                + scaled(HOTKEY_GAP, s);
            widgets::key_caps(
                pixmap,
                x,
                l.hotkey + caps_h / 2,
                &self.hotkey.caps(self.os),
                Caps::Large,
                palette,
                s,
            );
        }
        draw::fill_round_rect(
            pixmap,
            widgets::area(l.example),
            RADIUS_MD * s,
            palette.surface_sunken,
        );
        let inset = scaled(EXAMPLE_PAD, s);
        draw_selection(
            pixmap,
            pad + inset,
            l.example.y + l.example.height / 2,
            palette,
            s,
        );
        let y = l.example.y + inset;
        widgets::label(
            pixmap,
            TYPE_BODY_STRONG,
            s,
            GESTURE,
            l.example_x,
            y,
            palette.text_primary,
        );
        widgets::label(
            pixmap,
            TYPE_BODY,
            s,
            l.result,
            l.example_x,
            y + body_h,
            palette.text_secondary,
        );
        let bottom = y + 2 * body_h;
        if self.destination.file() {
            widgets::label(
                pixmap,
                TYPE_LABEL,
                s,
                PNG_FOLDER,
                l.example_x,
                bottom + (body_h - scaled(TYPE_LABEL.line_height, s)) / 2,
                palette.text_secondary,
            );
            widgets::label(
                pixmap,
                TYPE_BODY,
                s,
                &l.folder,
                l.folder_x,
                bottom,
                palette.text_primary,
            );
        } else {
            widgets::label(
                pixmap,
                TYPE_BODY,
                s,
                NO_FILE,
                l.example_x,
                bottom,
                palette.text_secondary,
            );
        }

        let row_h = scaled(ROW_H, s);
        let text_dy = (row_h - body_h) / 2;
        for (i, &(left, what)) in ROWS.iter().enumerate() {
            let top = l.rows + i as i32 * row_h;
            match left {
                Left::Word(word) => {
                    let dy = (row_h - strong_h) / 2;
                    widgets::label(
                        pixmap,
                        TYPE_BODY_STRONG,
                        s,
                        word,
                        pad,
                        top + dy,
                        palette.text_primary,
                    );
                }
                Left::Cap(cap) => {
                    let caps = [cap.to_string()];
                    widgets::key_caps(pixmap, pad, top + row_h / 2, &caps, Caps::Small, palette, s);
                }
            }
            let x = pad + scaled(ROW_LEFT, s);
            widgets::label(
                pixmap,
                TYPE_BODY,
                s,
                what,
                x,
                top + text_dy,
                palette.text_secondary,
            );
        }

        widgets::divider(pixmap, pad, l.divider, width - 2 * pad, palette, s);
        let toggle_h = scaled(widgets::TOGGLE_H, s);
        let top = l.autostart + (toggle_h - body_h) / 2;
        widgets::label(
            pixmap,
            TYPE_BODY,
            s,
            AUTOSTART,
            pad,
            top,
            palette.text_primary,
        );

        for slot in &self.form.slots {
            let look = self.form.look(slot.id);
            match (slot.id, slot.kind) {
                (_, Kind::Toggle { on }) => {
                    widgets::toggle(pixmap, slot.rect, on, look, palette, s)
                }
                (id, Kind::Button { primary }) => {
                    let text = if id == Ctl::Done { DONE } else { SETTINGS };
                    widgets::button(pixmap, slot.rect, text, primary, look, palette, s);
                }
                _ => {}
            }
        }
    }
}

/// Keep both ends of a long path visible. Bound the text sent to the font measurer even
/// for a very long configured path, and never split a UTF-8 character.
fn folder_label(folder: &str, s: f32, room: f32) -> String {
    let shortened;
    let path = if folder.chars().take(129).count() > 128 {
        let head: String = folder.chars().take(64).collect();
        let tail = folder.char_indices().rev().nth(63).unwrap().0;
        shortened = format!("{head}…{}", &folder[tail..]);
        &shortened
    } else {
        folder
    };
    // Inter's missing glyph is blank. Keep unknown characters visible so a path like
    // C:\Shot\截图 cannot look as though it ends at the parent directory.
    let visible = path.replace(|c| !text::supports(TYPE_BODY.weight, c), "?");
    widgets::elide_middle(TYPE_BODY, s, &visible, room)
}

/// A miniature mock window and a drag ending at the crosshair. No desktop content is used.
fn draw_selection(pixmap: &mut Pixmap, left: i32, cy: i32, palette: &Palette, s: f32) {
    let r = |x: f32, y: f32, w: f32, h: f32| {
        Rect::new(
            left + scaled(x, s),
            cy + scaled(y - 24.0, s),
            scaled(w, s),
            scaled(h, s),
        )
    };
    let window = widgets::area(r(0.0, 0.0, EXAMPLE_ICON, 48.0));
    draw::fill_round_rect(pixmap, window, RADIUS_XS * s, palette.surface_base);
    draw::border_inside(
        pixmap,
        window,
        RADIUS_XS * s,
        stroke(1.0, s) as f32,
        palette.border_strong,
    );
    for x in [5.0, 10.0, 15.0] {
        draw::fill_round_rect(
            pixmap,
            widgets::area(r(x, 4.0, 3.0, 3.0)),
            1.5 * s,
            palette.icon_secondary,
        );
    }
    widgets::divider(
        pixmap,
        left,
        cy - scaled(14.0, s),
        scaled(EXAMPLE_ICON, s),
        palette,
        s,
    );
    for (y, len) in [(20.0, 31.0), (25.0, 24.0), (30.0, 28.0)] {
        widgets::fill(pixmap, r(15.0, y, len, 2.0), palette.border_strong);
    }
    let crop = widgets::area(r(9.0, 15.0, 43.0, 23.0));
    draw::fill_round_rect(pixmap, crop, 0.0, palette.accent_subtle);
    draw::border_inside(
        pixmap,
        crop,
        0.0,
        stroke(1.5, s) as f32,
        palette.accent_solid,
    );
    for mark in [
        r(7.0, 13.0, 5.0, 5.0),
        r(51.0, 32.0, 2.0, 12.0),
        r(46.0, 37.0, 12.0, 2.0),
    ] {
        widgets::fill(pixmap, mark, palette.accent_solid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey;
    use crate::ui::Mods;

    fn welcome(os: Os, scale: f32) -> Welcome {
        Welcome::new(Hotkey::default_for(os), os, scale, false)
    }

    fn click(w: &mut Welcome, id: Ctl) {
        let r = w.form.slot(id).unwrap().rect;
        let (x, y) = ((r.x + r.width / 2) as f32, (r.y + r.height / 2) as f32);
        w.event(Input::Down { x, y });
        w.event(Input::Up { x, y });
    }

    #[test]
    fn buttons_close_the_content() {
        let w = welcome(Os::Windows, 1.0);
        let done = w.form.slot(Ctl::Done).unwrap().rect;
        let settings = w.form.slot(Ctl::Settings).unwrap().rect;
        assert_eq!(done.right(), 456);
        assert_eq!(settings.x, 24);
        assert_eq!(done.y, settings.y);
        assert_eq!(w.content_size(), (480, (done.bottom() + 24) as u32));
        assert!(w.layout.text.len() >= 2, "the Windows text wraps");
        assert_eq!(welcome(Os::MacOs, 1.0).layout.text.len(), 1);
    }

    #[test]
    fn example_uses_the_current_route_without_resetting_autostart() {
        let mut w = welcome(Os::Windows, 1.0);
        let hotkey = Hotkey::parse("Ctrl+Alt+9").unwrap();
        let folder = r"D:\Общие проекты\Снимки";
        click(&mut w, Ctl::Autostart);
        let size = w.content_size();
        assert!(w.set_capture(hotkey, true, Destination::File, folder));
        assert_eq!(w.hotkey, hotkey);
        assert_eq!(w.layout.folder, folder);
        assert!(!w.layout.result.contains("Ctrl+V"));
        assert!(w.set_capture(hotkey, true, Destination::Both, folder));
        assert_eq!(w.layout.folder, folder);
        assert!(w.layout.result.contains("Ctrl+V"));
        assert!(!w.set_capture(hotkey, true, Destination::Both, folder));
        assert!(w.set_capture(hotkey, false, Destination::Clipboard, folder));
        assert!(!w.hotkey_works);
        assert!(w.layout.folder.is_empty() && w.folder.is_empty());
        assert!(w.layout.result.contains("Ctrl+V"));
        assert_eq!(w.content_size(), size);
        click(&mut w, Ctl::Settings);
        assert_eq!(
            w.finished(),
            Some(Finish {
                settings: true,
                autostart: false
            })
        );
    }

    #[test]
    fn missing_path_glyphs_are_visible_and_do_not_change_the_configured_path() {
        let mut w = welcome(Os::Windows, 1.0);
        let path = "C:\\Shot\\截图📷";
        assert!(text::outline(TYPE_BODY.weight, TYPE_BODY.size, "?", 0.0, 0.0).is_some());
        assert!(w.set_capture(w.hotkey, true, Destination::Both, path));
        assert_eq!(w.folder, path);
        assert_eq!(w.layout.folder, "C:\\Shot\\???");
        let path = format!("D:\\{}\\Снимки📷", "Документы\\".repeat(500));
        assert!(w.set_capture(w.hotkey, true, Destination::File, &path));
        assert!(w.layout.folder.contains('…'));
        assert!(w.layout.folder.ends_with("Снимки?"));
    }

    #[test]
    fn welcome_fits_the_client_area_and_restores_scale_without_losing_choices() {
        for os in [Os::Windows, Os::MacOs] {
            let mut w = welcome(os, 2.0);
            let natural = w.content_size();
            let key = Hotkey::parse("Ctrl+Alt+9").unwrap();
            click(&mut w, Ctl::Autostart);
            w.set_capture(key, false, Destination::Clipboard, "");
            // 1280 × 624 work area at 200%, with room for native borders and title.
            for (scale, limits) in [
                (2.0, (1248, 536)),
                (1.25, (760, 500)),
                (1.5, (610, 415)),
                (2.0, (1248, 536)),
            ] {
                w.fit_to(scale, limits);
                let (width, height) = w.content_size();
                w.event(Input::Resize {
                    width,
                    height,
                    scale,
                });
                assert_eq!((width, height), w.content_size());
                assert!(width <= limits.0 && height <= limits.1);
                assert!(TYPE_BODY.size * w.scale >= 12.0);
                for ctl in [Ctl::Autostart, Ctl::Settings, Ctl::Done] {
                    let r = w.form.slot(ctl).unwrap().rect;
                    assert!(
                        r.x >= 0
                            && r.y >= 0
                            && r.right() <= width as i32
                            && r.bottom() <= height as i32
                    );
                }
                assert_eq!(w.hotkey, key);
                assert!(!w.hotkey_works && !w.autostart && w.folder.is_empty());
            }
            w.set_capture(key, true, Destination::Both, "D:\\Снимки");
            assert!(w.hotkey_works && w.layout.folder.ends_with("Снимки"));
            assert!(w.content_size().1 <= 536);
            w.fit_to(2.0, (1920, 960));
            assert_eq!(w.content_size(), natural);
            assert!(!w.autostart);
            w.fit_to(2.0, (1248, 536));
            click(&mut w, Ctl::Settings);
            assert_eq!(
                w.finished(),
                Some(Finish {
                    autostart: false,
                    settings: true
                })
            );
        }
    }

    #[test]
    fn path_and_example_fit_at_fractional_and_high_dpi() {
        let path = format!("/Users/Work/{}Снимки", "Документы/".repeat(300));
        let mut w = welcome(Os::MacOs, 1.0);
        w.set_capture(w.hotkey, true, Destination::Both, &path);
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            w.event(Input::Resize {
                width: 1,
                height: 1,
                scale,
            });
            let l = &w.layout;
            assert!(l.folder.starts_with("/Users"));
            assert!(l.folder.contains('…'));
            assert!(l.folder.ends_with("Снимки"));
            assert!(l.result.contains("⌘V"));
            for (x, style, text) in [
                (l.example_x, TYPE_BODY_STRONG, GESTURE),
                (l.example_x, TYPE_BODY, l.result),
                (l.example_x, TYPE_BODY, NO_FILE),
                (l.folder_x, TYPE_BODY, l.folder.as_str()),
            ] {
                let right = l.example.right() - scaled(EXAMPLE_PAD, scale);
                assert!(
                    x + text::width(style, scale, text).ceil() as i32 <= right,
                    "{text}"
                );
            }
            assert!(l.example.bottom() <= l.rows);
            assert!(l.height <= scaled(430.0, scale));
        }
    }

    #[test]
    fn done_keeps_autostart_on() {
        let mut w = welcome(Os::Windows, 1.0);
        assert_eq!(w.finished(), None);
        click(&mut w, Ctl::Done);
        assert_eq!(
            w.finished(),
            Some(Finish {
                autostart: true,
                settings: false
            })
        );
    }

    #[test]
    fn the_label_flips_autostart_and_settings_opens_the_settings() {
        let mut w = welcome(Os::Windows, 1.0);
        let label = w.form.slot(Ctl::Autostart).unwrap().label.unwrap();
        let (x, y) = ((label.x + 10) as f32, (label.y + 5) as f32);
        w.event(Input::Down { x, y });
        w.event(Input::Up { x, y });
        click(&mut w, Ctl::Settings);
        assert_eq!(
            w.finished(),
            Some(Finish {
                autostart: false,
                settings: true
            })
        );
    }

    #[test]
    fn enter_and_escape_finish_like_done() {
        for key in [Key::Escape, Key::Hot(hotkey::Key::Enter)] {
            let mut w = welcome(Os::MacOs, 2.0);
            w.event(Input::Key {
                key,
                mods: Mods::default(),
            });
            assert_eq!(w.finished().map(|f| f.settings), Some(false));
        }
        let mut w = welcome(Os::Windows, 1.0);
        w.event(Input::Close);
        assert!(w.finished().is_some());
    }

    #[test]
    fn draws_at_any_scale_and_theme() {
        for (scale, dark) in [(1.0, false), (1.5, true), (2.0, false)] {
            let mut w = Welcome::new(Hotkey::default_for(Os::Windows), Os::Windows, scale, dark);
            let (cw, ch) = w.content_size();
            // A client area larger than the content gets the background around it.
            let (dw, dh) = (cw + 8, ch + 8);
            let mut data = vec![0u8; dw as usize * dh as usize * 4];
            let mut dst = BgrxMut {
                width: dw,
                height: dh,
                stride: dw as usize * 4,
                data: &mut data,
            };
            w.draw(&mut dst);
            let bg = Palette::of(dark).surface_base;
            let last = data.len() - 4;
            assert_eq!(&data[last..last + 3], &[bg.b, bg.g, bg.r]);
        }
    }
}
