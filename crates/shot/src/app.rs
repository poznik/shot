//! The app, the same on Windows and macOS: the hotkey or the tray icon freezes every monitor under
//! the overlay; the chosen window, area or monitors go to the clipboard and to PNG files written
//! in the background, as `settings.toml` says, and a preview card shows in the corner. A click on
//! the card opens the capture in the editor. Each OS has its own event loop (`win_main`,
//! `mac_main`) that calls in here.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use shot_core::geom::{Point, Rect};
use shot_core::hotkey::{Hotkey, Os};
use shot_core::image::{BgrxView, Compression, Decoded, encode_png};
use shot_core::naming::{LocalTime, save_captures};
use shot_core::overlay::{self, Event, Outcome, Overlay, Selection};
use shot_core::settings::{HINT_CAPTURES, Settings, ThemeChoice};
use shot_core::tray::{self, CaptureMode, Command};
use shot_core::ui::settings::{Request, Values};
use shot_platform::sys::{
    self, Bitmap, Clipboard, FolderWatch, InstanceLock, OverlayWindows, Tray,
};

use crate::config::Config;
use crate::editor::{self, EditorUi, Source};
use crate::folder_pick::FolderPick;
use crate::job::Job;
use crate::log::log;
use crate::preview::{Previews, Thumbnail};
use crate::regions::{self, Comparison, Plan, Region, Regions};
use crate::settings_ui::{PermissionUi, SettingsUi, WelcomeUi};

pub const HOTKEY_CAPTURE: i32 = 1;
pub(crate) const MAX_LAST_PNG: usize = 8 * 1024 * 1024;
#[cfg(windows)]
pub const OS: Os = Os::Windows;
#[cfg(target_os = "macos")]
pub const OS: Os = Os::MacOs;
/// The density of a monitor at scale 1, which PNG files are tagged with times the monitor's scale.
#[cfg(windows)]
pub const BASE_DPI: f32 = 96.0;
#[cfg(target_os = "macos")]
pub const BASE_DPI: f32 = 72.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Quit {
    Waiting(Instant),
    Warned,
}

fn wait_for_saves(since: Option<Quit>, now: Instant) -> Option<Quit> {
    match since {
        None => Some(Quit::Waiting(now)),
        Some(Quit::Waiting(t)) if now.duration_since(t) >= Duration::from_secs(30) => {
            Some(Quit::Warned)
        }
        Some(Quit::Waiting(_)) => since,
        Some(Quit::Warned) => None,
    }
}

struct Recognized {
    image: Decoded,
    text: Result<String, sys::RecognitionError>,
}

/// Only "Recall" requests carry a key. Forget must drop their queued sources and
/// receivers, including results already sent by a worker. Explicit preview clicks
/// and windows already open are independent of this short-lived history.
#[derive(Default)]
struct OpenRequests {
    opening: Vec<(editor::Opening, Option<u64>)>,
    waiting: VecDeque<(Source, Instant, Option<u64>)>,
}

impl OpenRequests {
    fn recall(&mut self, key: u64, source: Source, now: Instant) {
        if !self.opening.iter().any(|(_, k)| *k == Some(key))
            && !self.waiting.iter().any(|(_, _, k)| *k == Some(key))
        {
            self.waiting.push_back((source, now, Some(key)));
        }
    }

    fn forget(&mut self) {
        self.waiting.retain(|(_, _, k)| k.is_none());
        self.opening.retain(|(_, k)| k.is_none());
    }
}

pub struct App {
    regions: Regions,
    recognizing: Option<Job<Recognized>>,
    recognition_windows: Vec<sys::FormRef>,
    /// Shared with the editors.
    clipboard: Rc<Clipboard>,
    pub windows: OverlayWindows,
    pub tray: Tray,
    pub previews: Previews,
    /// Editor windows that may be open.
    editors: Vec<EditorUi>,
    requests: OpenRequests,
    settings_requested: bool,
    settings: Settings,
    config: Config,
    last_capture: Option<Instant>,
    quit_requested: Option<Quit>,
    /// `Pictures/Shot`, used when the settings name no folder.
    default_dir: PathBuf,
    /// The registered hotkey; `None` when the OS refused it, or while the settings window records
    /// a new one.
    hotkey: Option<Hotkey>,
    settings_ui: Option<SettingsUi>,
    welcome: Option<WelcomeUi>,
    /// The Screen Recording window of macOS.
    permission_ui: Option<PermissionUi>,
    /// Shot may capture the screen: always on Windows, with the Screen Recording permission on
    /// macOS. Checked at start, when Shot becomes active and when a capture fails.
    permission: bool,
    folder_pick: Option<FolderPick>,
    /// `SHOT_PERF` is set: wait for the compositor after showing the overlay, to log when it is
    /// on screen.
    perf: bool,
    /// Held while Shot runs: a second launch finds it and wakes this one instead.
    _instance: InstanceLock,
}

impl App {
    /// Opens the log, reads the settings and sets up the windows. `None` when another Shot is
    /// running or Shot cannot run here (logged). The watch reports changes to `settings.toml`.
    pub fn start() -> Option<(Self, Option<FolderWatch>)> {
        let instance = sys::claim_instance()?;
        let _ = thread::Builder::new()
            .name("shot-cleanup".into())
            .spawn(editor::clean_exports);
        if let Some(dir) = sys::log_dir() {
            crate::log::init(&dir.join("shot.log"));
        }
        let default_dir = sys::pictures_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Shot");
        let settings_path = sys::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("settings.toml");
        // Subscribe first so an edit during startup cannot slip between
        // reading settings.toml and entering the event loop.
        let watch = settings_path
            .parent()
            .and_then(|dir| FolderWatch::new(dir).ok());
        let (config, settings) = Config::start(settings_path);

        let clipboard = Clipboard::new().map_err(|e| log!("clipboard: {e}")).ok()?;
        let rects: Vec<Rect> = sys::monitors().iter().map(|m| m.rect).collect();
        let windows = OverlayWindows::new(&rects)
            .map_err(|e| log!("overlay windows: {e}"))
            .ok()?;
        let tray = Tray::new("Shot", false)
            .map_err(|e| log!("tray: {e}"))
            .ok()?;
        // A capture of all monitors shows a card per monitor.
        let clipboard = Rc::new(clipboard);
        let previews = Previews::new(
            dark(settings.theme),
            sys::monitors().len(),
            clipboard.clone(),
        )
        .map_err(|e| log!("preview windows: {e}"))
        .ok()?;
        let mut app = App {
            clipboard,
            windows,
            tray,
            previews,
            editors: Vec::new(),
            requests: OpenRequests::default(),
            settings_requested: false,
            regions: Regions::default(),
            recognizing: None,
            recognition_windows: Vec::new(),
            settings,
            config,
            last_capture: None,
            quit_requested: None,
            default_dir,
            hotkey: None,
            settings_ui: None,
            welcome: None,
            permission_ui: None,
            permission: sys::screen_permission(),
            folder_pick: None,
            perf: std::env::var_os("SHOT_PERF").is_some(),
            _instance: instance,
        };
        app.apply_theme();
        app.register_hotkey();
        log!(
            "ready in {:.1} ms, version {}",
            ms(sys::since_process_start()),
            env!("CARGO_PKG_VERSION")
        );
        if app.config.issue.is_some() {
            app.notice(if app.config.text_unavailable() {
                "Проверьте settings.toml. Только буфер"
            } else {
                "Не удалось записать настройки"
            });
        }
        // On macOS without the permission its window comes first, and the welcome after it.
        if !app.permission {
            log!("no Screen Recording permission");
            app.open_permission();
        } else if !app.settings.welcomed {
            app.open_welcome();
        }
        Some((app, watch))
    }
}

impl App {
    fn out_dir(&self) -> PathBuf {
        self.settings
            .folder
            .clone()
            .unwrap_or_else(|| self.default_dir.clone())
    }

    /// Registers the hotkey from the settings, unless it is the one already registered, and shows
    /// in the tray whether it works.
    fn register_hotkey(&mut self) {
        let wanted = self.settings.hotkey;
        if self.hotkey != Some(wanted) {
            if self.hotkey.take().is_some() {
                sys::unregister_hotkey(HOTKEY_CAPTURE);
            }
            match sys::register_hotkey(HOTKEY_CAPTURE, &wanted) {
                Ok(()) => {
                    self.hotkey = Some(wanted);
                    log!("hotkey: {}", wanted.display(OS));
                }
                Err(e) => log!("{} is taken by another program: {e}", wanted.display(OS)),
            }
        }
        let state = self.tray_state(false);
        self.tray.set(&tray::tooltip(&state, OS), state.alert());
    }

    /// What the tray shows. Reading `autostart` costs a registry read: only the menu needs it.
    fn tray_state(&self, autostart: bool) -> tray::State {
        tray::State {
            hotkey: self.settings.hotkey,
            hotkey_works: self.hotkey.is_some(),
            permission: self.permission,
            autostart: autostart && sys::autostart(),
            repeat: self.regions.last.is_some(),
            before: self.regions.before.is_some(),
            comparing: self.regions.processing.is_some(),
            recognizing: self.recognizing.is_some(),
            has_last: self.previews.has_last(),
            remember: self.previews.remember(),
        }
    }

    fn apply_theme(&mut self) {
        sys::set_menu_theme(match self.settings.theme {
            ThemeChoice::System => None,
            ThemeChoice::Light => Some(false),
            ThemeChoice::Dark => Some(true),
        });
        let dark = dark(self.settings.theme);
        self.previews.set_dark(dark);
        let follow_system = self.settings.theme == ThemeChoice::System;
        self.editors.retain(EditorUi::is_open);
        for editor in &self.editors {
            editor.window().set_theme(dark, follow_system);
        }
        let forms = [
            self.settings_ui.as_ref().map(SettingsUi::window),
            self.welcome.as_ref().map(WelcomeUi::window),
            self.permission_ui.as_ref().map(PermissionUi::window),
        ];
        for form in forms
            .into_iter()
            .flatten()
            .chain(self.recognition_windows.iter().copied())
        {
            form.set_theme(dark, follow_system);
        }
    }

    pub fn refresh_theme(&mut self) {
        if self.settings.theme == ThemeChoice::System {
            self.previews.set_dark(dark(self.settings.theme));
        }
    }

    fn notice(&mut self, message: &'static str) {
        self.message(message, false);
    }

    fn message(&mut self, message: &'static str, temporary: bool) {
        let (x, y) = sys::cursor_pos();
        if let Some(m) = sys::monitors()
            .iter()
            .min_by_key(|m| m.rect.distance_sq(Point::new(x, y)))
        {
            if temporary {
                self.previews
                    .inform(m.work, m.scale, self.settings.preview_side, message);
            } else {
                self.previews
                    .notice(m.work, m.scale, self.settings.preview_side, message);
            }
        }
    }

    fn present(&mut self, prepared: editor::Prepared) -> bool {
        let context = editor::Context {
            clipboard: self.clipboard.clone(),
            out_dir: self.out_dir(),
            destination: self.settings.destination,
            dark: dark(self.settings.theme),
            follow_system: self.settings.theme == ThemeChoice::System,
            notifier: self.previews.notifier(),
            remember: self.previews.remember(),
        };
        if let Some(editor) = editor::open(prepared, context) {
            self.editors.push(editor);
            true
        } else {
            false
        }
    }

    fn edit_first(&mut self, image: Decoded, time: LocalTime, clicked: Instant) -> bool {
        let opened = self.present(editor::unsaved(image, time, clicked));
        if !opened {
            self.notice("Не удалось открыть снимок");
        }
        opened
    }

    fn recognize(&mut self, image: Decoded) {
        let wake = self.previews.notifier();
        match Job::start(
            "shot-ocr",
            move || {
                let text = sys::recognize(regions::view(&image));
                Ok(Recognized { image, text })
            },
            move || wake.notify(),
        ) {
            Ok(job) => self.recognizing = Some(job),
            Err(_) => self.notice("Не удалось запустить распознавание"),
        }
    }

    fn poll_captures(&mut self) {
        self.recognition_windows.retain(sys::FormRef::is_open);
        if let Some(result) = self.recognizing.as_ref().and_then(Job::poll) {
            self.recognizing = None;
            use sys::RecognitionError::*;
            match result {
                Ok(Recognized {
                    text: Ok(text),
                    image,
                }) if !text.trim().is_empty() => {
                    match crate::recognition::open(
                        image,
                        text,
                        self.clipboard.clone(),
                        dark(self.settings.theme),
                        self.settings.theme == ThemeChoice::System,
                    ) {
                        Ok(window) => self.recognition_windows.push(window),
                        Err(reason) => self.notice(reason),
                    }
                }
                Ok(Recognized { text: Ok(_), .. }) => {
                    self.notice("Текст не найден. Выделите точнее")
                }
                Ok(Recognized {
                    text: Err(NoLanguage),
                    ..
                }) => self.notice("Нет языков для распознавания"),
                Ok(Recognized {
                    text: Err(InvalidImage),
                    ..
                }) => self.notice("Выберите область поменьше"),
                _ => self.notice("Не удалось распознать текст"),
            }
        }
        let now = Instant::now();
        if let Some(result) = self.regions.poll() {
            match result {
                Ok(Comparison::Before(before)) if before.expires > now => {
                    self.regions.before = Some(before);
                    self.message("Снимите «После» в течение 5 минут", true);
                }
                Ok(Comparison::Before(_)) => self.notice("Время сравнения истекло"),
                Ok(Comparison::Pair(pair, time, clicked)) => {
                    if self.edit_first(pair, time, clicked) {
                        self.regions.before = None;
                    }
                }
                Err(_) => self.notice("Для сравнения выделите меньше"),
            }
        }
        self.expire_comparison(now);
    }

    fn expire_comparison(&mut self, now: Instant) {
        self.regions.expire(now);
        self.previews.wake_at(self.regions.deadline());
    }

    // Disk access and decoding stay on workers. Construct native windows only on this thread.
    fn open_editors(&mut self) -> bool {
        let mut failed = false;
        self.requests.waiting.extend(
            self.previews
                .take_open()
                .into_iter()
                .map(|(source, at)| (source, at, None)),
        );
        for index in (0..self.requests.opening.len()).rev() {
            let Some(result) = self.requests.opening[index].0.poll() else {
                continue;
            };
            let (_, recalled) = self.requests.opening.swap_remove(index);
            if result.is_err()
                && let Some(key) = recalled
            {
                self.previews.invalidate(key);
            }
            failed |= !result.is_ok_and(|prepared| self.present(prepared));
        }
        while self.requests.opening.len() < 3
            && let Some((source, clicked, recalled)) = self.requests.waiting.pop_front()
        {
            match editor::prepare(source, clicked, self.previews.notifier()) {
                Ok(task) => self.requests.opening.push((task, recalled)),
                Err(_) => failed = true,
            }
        }
        if failed {
            self.notice("Не удалось открыть снимок");
        }
        failed
    }

    fn poll_work(&mut self) -> bool {
        self.previews.poll();
        self.poll_captures();
        let mut failed = self.open_editors();
        failed |= self.previews.take_failure();
        for editor in &self.editors {
            editor.poll();
            if let Some(source) = editor.take_output() {
                self.previews.editor_output(source);
            }
            failed |= editor.take_failure();
        }
        self.editors.retain(EditorUi::is_open);
        if failed {
            self.quit_requested = None;
        }
        failed
    }

    fn busy(&self) -> bool {
        self.previews.busy()
            || !self.requests.opening.is_empty()
            || !self.requests.waiting.is_empty()
            || self.editors.iter().any(EditorUi::saving)
    }

    fn preview(
        &mut self,
        image: &BgrxView,
        corner: Corner,
        saved: bool,
        monitor: Option<usize>,
    ) -> u64 {
        let timeout = self
            .settings
            .preview
            .then(|| Duration::from_secs(self.settings.preview_seconds as u64));
        self.previews.add(
            Thumbnail {
                scale: corner.scale,
                monitor,
            },
            image,
            (corner.work, self.settings.preview_side),
            timeout,
            saved.then(|| self.out_dir()),
        )
    }

    /// Shows the tray menu and runs the chosen command.
    pub fn menu(&mut self, at: Point) {
        self.previews.refresh_displays();
        let items = tray::menu(&self.tray_state(true), OS);
        match self.tray.menu(&items, at) {
            Some(Command::FixHotkey | Command::Settings) => self.open_settings(),
            Some(Command::FixPermission) => self.open_permission(),
            Some(Command::OpenFolder) => {
                let dir = self.out_dir();
                let opened = std::fs::create_dir_all(&dir)
                    .map_err(|e| e.to_string())
                    .and_then(|()| sys::open_path(&dir).map_err(|e| e.to_string()));
                if opened.is_err() {
                    log!("cannot open folder");
                    self.notice("Не удалось открыть папку");
                }
            }
            Some(Command::Autostart) => {
                set_autostart(!sys::autostart());
                self.show_values();
            }
            Some(Command::Recall) => {
                let now = Instant::now();
                match self.previews.recall(now) {
                    Some((key, source)) => self.requests.recall(key, source, now),
                    None => self.notice("Снимок больше недоступен"),
                }
            }
            Some(Command::Remember) => {
                self.previews.toggle_remember();
                for editor in &self.editors {
                    editor.set_remember(self.previews.remember());
                }
                if self.previews.remember() {
                    self.message("До 8 МиБ на 5 минут в этом сеансе", true);
                }
            }
            Some(Command::Forget) => {
                self.requests.forget();
                self.previews.forget();
                self.regions = Regions::default();
                self.previews.wake_at(None);
            }
            Some(Command::Quit) => self.quit(),
            // `Снять` arrives as `TrayEvent::Capture` once the menu is gone.
            Some(Command::Capture(_)) | None => {}
        }
    }

    /// Closes the editors, which save their edits, and quits. An editor whose save failed stays
    /// open with its edits, and so does Shot.
    fn quit(&mut self) {
        if self.poll_work() {
            return;
        }
        if self.editors.iter().any(EditorUi::saving) || !self.requests.opening.is_empty() {
            self.quit_requested
                .get_or_insert_with(|| Quit::Waiting(Instant::now()));
            return self.notice("Выход после обработки снимков");
        }
        if self.previews.busy() {
            self.quit_requested = wait_for_saves(self.quit_requested, Instant::now());
            match self.quit_requested {
                Some(Quit::Waiting(_)) => {
                    return self.notice("Идёт запись. Выход после завершения");
                }
                Some(Quit::Warned) => return self.notice("Повторный выход прервёт запись"),
                None => {}
            }
        }
        self.quit_requested = None;
        self.editors.retain(EditorUi::is_open);
        for editor in &self.editors {
            editor.window().ask_close();
        }
        self.editors.retain(EditorUi::is_open);
        if self.editors.is_empty() {
            return sys::quit();
        }
        // A failed close leaves at least one editable window. Never queue another
        // close for that window just because another editor completed its save.
        if self.editors.iter().all(EditorUi::saving) {
            self.quit_requested = Some(Quit::Waiting(Instant::now()));
        } else {
            log!("quit: cancelled, editor still open");
        }
    }

    /// A second launch requests settings once the current selection ends.
    pub fn request_settings(&mut self) {
        self.settings_requested = true;
    }

    fn open_settings(&mut self) {
        if let Some(ui) = &self.settings_ui
            && !ui.is_done()
        {
            return ui.window().show();
        }
        self.settings_ui = SettingsUi::open(
            self.values(),
            dark(self.settings.theme),
            self.settings.theme == ThemeChoice::System,
        );
        self.show_values();
    }

    fn open_welcome(&mut self) {
        self.welcome = WelcomeUi::open(
            self.values(),
            dark(self.settings.theme),
            self.settings.theme == ThemeChoice::System,
        );
    }

    /// Opens the Screen Recording window, or brings it to the front.
    pub fn open_permission(&mut self) {
        if let Some(ui) = &self.permission_ui
            && !ui.is_done()
        {
            return ui.window().show();
        }
        self.permission_ui = PermissionUi::open(
            self.permission,
            dark(self.settings.theme),
            self.settings.theme == ThemeChoice::System,
        );
    }

    /// Checks the Screen Recording permission again: after Shot became active, the user may have
    /// changed it in the system settings.
    #[cfg(target_os = "macos")]
    pub fn check_permission(&mut self) {
        // With the permission there and its window closed, nothing waits for a change.
        if self.permission && self.permission_ui.is_none() {
            return;
        }
        self.set_permission(sys::screen_permission());
    }

    /// Shows in the menu bar and the Screen Recording window whether Shot has the permission.
    fn set_permission(&mut self, now: bool) {
        if now != self.permission {
            self.permission = now;
            log!(
                "Screen Recording permission: {}",
                if now { "given" } else { "gone" }
            );
            let state = self.tray_state(false);
            self.tray.set(&tray::tooltip(&state, OS), state.alert());
        }
        if let Some(ui) = &self.permission_ui {
            ui.set_granted(now);
        }
    }

    /// What the settings window shows.
    fn values(&self) -> Values {
        Values {
            hotkey: self.settings.hotkey,
            hotkey_works: self.hotkey == Some(self.settings.hotkey),
            destination: self.settings.destination,
            folder: self.out_dir().display().to_string(),
            preview: self.settings.preview,
            preview_seconds: self.settings.preview_seconds,
            preview_side: self.settings.preview_side,
            autostart: sys::autostart(),
            theme: self.settings.theme,
        }
    }

    /// Has the settings window show the settings as they are now.
    fn show_values(&self) {
        if let Some(ui) = &self.welcome {
            ui.update(self.values());
        }
        if let Some(ui) = &self.settings_ui {
            ui.update(self.values(), self.config.issue);
        }
    }

    /// Carries out what the settings window, the welcome and the Screen Recording window asked for,
    /// and lets go of closed ones.
    pub fn serve_windows(&mut self, selecting: bool) {
        // The overlay owns input until finish(), including on non-activating
        // Windows panels. A late OCR, comparison, editor or second launch must
        // not steal focus or receive the key intended for the selection.
        if selecting {
            self.expire_comparison(Instant::now());
            return;
        }
        self.poll_work();
        if std::mem::take(&mut self.settings_requested) {
            self.open_settings();
        }
        if self.quit_requested.is_some() && !self.busy() {
            self.quit();
            return;
        }
        if let Some(ui) = &self.permission_ui {
            if ui.take_open_settings() {
                sys::ask_screen_permission();
            }
            if ui.is_done() {
                self.permission_ui = None;
                if !self.settings.welcomed && self.welcome.is_none() {
                    self.open_welcome();
                }
            }
        }
        if let Some(welcome) = &self.welcome
            && let Some(finish) = welcome.finished()
        {
            self.welcome = None;
            self.settings.welcomed = true;
            self.save_settings();
            if let Some(finish) = finish {
                if finish.autostart != sys::autostart() {
                    set_autostart(finish.autostart);
                }
                if finish.settings {
                    self.open_settings();
                }
            }
        }
        if let Some(pick) = &self.folder_pick
            && let Some(chosen) = pick.done()
        {
            self.folder_pick = None;
            if let Some(dir) = chosen {
                log!("capture folder changed");
                self.settings.folder = (dir != self.default_dir).then_some(dir);
                self.save_settings();
                self.show_values();
            }
        }
        let Some(ui) = &self.settings_ui else {
            return;
        };
        let requests = ui.take_requests();
        let done = ui.is_done();
        if requests.is_empty() && !done {
            return;
        }
        for request in requests {
            self.apply(request);
        }
        if done {
            self.settings_ui = None;
        } else {
            self.show_values();
        }
    }

    fn apply(&mut self, request: Request) {
        match request {
            Request::PauseHotkey => {
                if self.hotkey.take().is_some() {
                    sys::unregister_hotkey(HOTKEY_CAPTURE);
                }
                return;
            }
            Request::ResumeHotkey => return self.register_hotkey(),
            Request::SetHotkey(wanted) => return self.set_hotkey(wanted),
            Request::Destination(d) => self.settings.destination = d,
            Request::PickFolder => {
                if self.folder_pick.is_none()
                    && let Some(ui) = &self.settings_ui
                {
                    let notifier = self.previews.notifier();
                    self.folder_pick = FolderPick::start(ui.window(), &self.out_dir(), notifier);
                }
                return;
            }
            Request::Preview(on) => self.settings.preview = on,
            Request::PreviewSeconds(n) => self.settings.preview_seconds = n,
            Request::PreviewSide(side) => self.settings.preview_side = side,
            Request::Autostart(on) => return set_autostart(on),
            Request::Theme(theme) => {
                self.settings.theme = theme;
                self.apply_theme();
            }
        }
        self.save_settings();
    }

    /// Swaps the hotkey for `wanted`; if the OS refuses it, takes the old one back.
    fn set_hotkey(&mut self, wanted: Hotkey) {
        if self.hotkey.take().is_some() {
            sys::unregister_hotkey(HOTKEY_CAPTURE);
        }
        let old = self.settings.hotkey;
        self.settings.hotkey = wanted;
        self.register_hotkey();
        if self.hotkey.is_some() {
            self.save_settings();
            if let Some(ui) = &self.settings_ui {
                ui.hotkey_taken(wanted);
            }
        } else {
            self.settings.hotkey = old;
            self.register_hotkey();
            if let Some(ui) = &self.settings_ui {
                ui.hotkey_refused(wanted, self.hotkey.is_some());
            }
        }
    }

    /// Reads `settings.toml` after it changed on disk, and applies it.
    pub fn reload_settings(&mut self, retry: impl FnOnce() -> bool) {
        let issue = self.config.issue;
        let Some(settings) = self.config.reload(retry) else {
            if self.config.issue != issue {
                self.show_values();
            }
            return;
        };
        log!("settings: reloaded");
        self.settings = settings;
        self.apply_theme();
        // While the settings window records a hotkey, the old one stays let go.
        if !self.settings_ui.as_ref().is_some_and(SettingsUi::recording) {
            self.register_hotkey();
        }
        self.show_values();
    }

    fn save_settings(&mut self) {
        let old = self.config.issue;
        self.config.save(&self.settings);
        if self.config.issue != old {
            self.show_values();
            if self.config.issue.is_some() && self.settings_ui.is_none() {
                self.notice("Не удалось записать настройки");
            }
        }
    }
}

/// One capture: from the hotkey until the choice.
pub struct Session {
    mode: CaptureMode,
    screens: Vec<sys::Monitor>,
    direct: bool,
    overlay: Overlay,
    /// The frozen frame of each monitor, in the overlay's monitor order.
    frames: Vec<Option<Bitmap>>,
    time: LocalTime,
    /// Where the preview goes.
    corner: Corner,
}

/// The work area of the monitor where the cursor was at the hotkey, and its scale.
#[derive(Clone, Copy)]
struct Corner {
    work: Rect,
    scale: f32,
}

impl Session {
    /// Freezes the monitor under the cursor and shows its overlay first, then the others
    /// (SPEC §5.4).
    pub fn start(app: &mut App, queued_ms: u32) -> Option<Self> {
        Self::start_mode(app, queued_ms, CaptureMode::Quick)
    }

    pub fn start_mode(app: &mut App, queued_ms: u32, mode: CaptureMode) -> Option<Self> {
        if !app.permission {
            // The hotkey leads to the permission instead.
            app.open_permission();
            return None;
        }
        if app.previews.recovery_full() {
            app.notice("Сначала разберите снимки с ошибками");
            return None;
        }
        if app.quit_requested.is_some() || app.previews.full() {
            app.notice("Идёт запись. Повторите снимок позже");
            return None;
        }
        let t0 = Instant::now();
        let idle = app
            .last_capture
            .replace(t0)
            .map(|t| t0.duration_since(t).as_secs());
        let time = sys::local_time();
        let monitors = sys::monitors();
        app.previews.relocate_cards(&monitors);
        app.regions.expire(t0);
        if (matches!(mode, CaptureMode::Before | CaptureMode::After)
            && app.regions.processing.is_some())
            || (mode == CaptureMode::Text && app.recognizing.is_some())
        {
            app.notice("Обработка ещё не закончена");
            return None;
        }
        let plan = app.regions.plan(mode, &monitors);
        let (mode, direct, guide) = match plan {
            Plan::Stop => {
                app.notice("Выберите область заново");
                return None;
            }
            Plan::Direct(mode, target) => (mode, Some(target), None),
            Plan::Choose(mode) => (mode, None, None),
            Plan::Reselect(mode, guide) => (mode, None, guide),
        };
        let reselect = matches!(plan, Plan::Reselect(..));
        let (cx, cy) = sys::cursor_pos();
        let cursor = Point::new(cx, cy);
        // The rule `Selection` uses: the monitor under the cursor, else the nearest.
        let first = match direct {
            Some(target) => target.monitor,
            None => (0..monitors.len()).min_by_key(|&i| monitors[i].rect.distance_sq(cursor))?,
        };
        let frame = match sys::capture_rects(&[monitors[first].rect], false) {
            Ok(mut frames) => match frames.pop() {
                Some(frame) => frame,
                None => return Self::abort(app),
            },
            Err(e) => {
                log!("capture failed: {e}");
                // The permission may have been taken away while Shot ran.
                if !sys::screen_permission() {
                    app.set_permission(false);
                    app.open_permission();
                    return None;
                }
                return Self::abort(app);
            }
        };
        let t_capture = t0.elapsed();

        let window_rects = if direct.is_some() || reselect {
            guide.into_iter().collect()
        } else {
            sys::window_rects()
        };
        let window_count = window_rects.len();
        let selection = Selection::new(
            monitors
                .iter()
                .map(|m| overlay::Monitor {
                    rect: m.rect,
                    work: m.work,
                    scale: m.scale,
                })
                .collect(),
            window_rects,
            sys::drag_threshold(),
            cursor,
        );
        let t_list = t0.elapsed();
        let rects: Vec<Rect> = monitors.iter().map(|m| m.rect).collect();
        if direct.is_none()
            && let Err(e) = app.windows.ensure(&rects)
        {
            log!("overlay windows: {e}");
            return Self::abort(app);
        }
        let mut session = Session {
            mode,
            screens: monitors.clone(),
            direct: direct.is_some(),
            overlay: if reselect {
                Overlay::reselect(selection, guide, mode)
            } else {
                Overlay::for_capture(selection, app.settings.show_key_hint(), mode)
            },
            frames: monitors.iter().map(|_| None).collect(),
            time,
            corner: Corner {
                work: monitors[first].work,
                scale: monitors[first].scale,
            },
        };
        if let Some(target) = direct {
            // A display may disappear between enumeration and the returned frame.
            if frame.rect() != monitors[first].rect
                || !Region::new(target, &monitors, false).matches(&sys::monitors())
            {
                app.notice("Экраны изменились. Повторите выбор");
                return None;
            }
            session.frames[first] = Some(frame);
            session.finish(app, Outcome::Capture(target));
            return None;
        }
        if let Err(e) = session.show(&mut app.windows, first, frame) {
            log!("overlay canvas: {e}");
            return Self::abort(app);
        }
        let t_shown = t0.elapsed();
        let on_screen = app.perf.then(|| {
            sys::wait_for_compose();
            format!(", on screen {:.1} ms", ms(t0.elapsed()))
        });

        for i in (0..monitors.len()).filter(|&i| i != first) {
            let shown = match sys::capture_rects(&[monitors[i].rect], false) {
                Ok(mut frames) => match frames.pop() {
                    Some(frame) => session.show(&mut app.windows, i, frame),
                    None => return Self::abort(app),
                },
                Err(e) => Err(e),
            };
            if let Err(e) = shown {
                log!("overlay on monitor {i}: {e}");
                return Self::abort(app);
            }
        }
        log!(
            "overlay: queued ~{queued_ms} ms, capture {:.1} ms, window list {:.2} ms ({window_count}), \
             shown {:.1} ms{}; all {} monitors {:.1} ms; since last start {idle:?} s",
            ms(t_capture),
            ms(t_list - t_capture),
            ms(t_shown),
            on_screen.unwrap_or_default(),
            monitors.len(),
            ms(t0.elapsed()),
        );
        // Start the Windows writer only after the overlay is visible. No image
        // or clipboard access is requested until the user finishes selecting.
        #[cfg(windows)]
        if mode == CaptureMode::Quick && app.settings.destination.clipboard() {
            app.clipboard.prepare_image();
        }
        Some(session)
    }

    fn abort(app: &mut App) -> Option<Self> {
        #[cfg(windows)]
        app.clipboard.discard_prepared();
        app.windows.hide();
        app.notice("Не удалось снять все экраны");
        None
    }

    /// Draws the whole overlay of monitor `i` over its frozen `frame` and shows it.
    fn show(
        &mut self,
        windows: &mut OverlayWindows,
        i: usize,
        frame: Bitmap,
    ) -> Result<(), sys::Error> {
        let mut canvas = Bitmap::new(frame.rect())?;
        let all = Rect::new(0, 0, frame.rect().width, frame.rect().height);
        self.overlay
            .render(i, &frame.view(), &mut canvas.view_mut(), all);
        windows.show(i, canvas)?;
        self.frames[i] = Some(frame);
        Ok(())
    }

    /// Applies one input and redraws what it changed. Returns the choice once it is made.
    pub fn handle(&mut self, windows: &mut OverlayWindows, event: Event) -> Option<Outcome> {
        let update = self.overlay.handle(event);
        if update.outcome.is_some() {
            return update.outcome;
        }
        for d in &update.damage {
            if let Some(frame) = &self.frames[d.monitor]
                && let Some(canvas) = windows.canvas(d.monitor)
            {
                self.overlay
                    .render(d.monitor, &frame.view(), &mut canvas.view_mut(), d.rect);
                windows.present(d.monitor, d.rect);
            }
        }
        None
    }

    /// Closes the overlay; the choice goes to the clipboard and, in the background, to files, and
    /// its card to the corner.
    pub fn finish(self, app: &mut App, outcome: Outcome) {
        let t0 = Instant::now();
        let cursor_monitor = self.overlay.selection().cursor_monitor();
        let dpi: Vec<f32> = (self.overlay.selection().monitors().iter())
            .map(|m| m.scale * BASE_DPI)
            .collect();
        let destination = app.settings.destination;
        let (time, out_dir, corner) = (self.time, app.out_dir(), self.corner);
        let mut frames = self.frames;
        // A special capture has a separate dispatch before any ordinary destination,
        // preview thumbnail, file naming, clipboard writer or save worker.
        if let Outcome::Capture(target) = outcome {
            app.regions.selected(self.mode, target, &self.screens);
        }
        if self.mode != CaptureMode::Quick {
            if !self.direct {
                app.windows.hide();
            }
            let (monitor, rect) = match outcome {
                Outcome::Cancel => return,
                Outcome::Capture(target) => (target.monitor, target.rect),
                Outcome::AllMonitors => (
                    cursor_monitor,
                    self.overlay.selection().monitors()[cursor_monitor].rect,
                ),
            };
            let Some(frame) = frames[monitor].take() else {
                Self::abort(app);
                return;
            };
            let local = rect.offset(-frame.rect().x, -frame.rect().y);
            let image = opaque(frame.view().crop(local), dpi[monitor]);
            drop(frame);
            drop(frames);
            match self.mode {
                CaptureMode::Edit => {
                    app.edit_first(image, time, t0);
                }
                CaptureMode::Text => app.recognize(image),
                CaptureMode::Before => {
                    let target = overlay::Target {
                        monitor,
                        rect,
                        kind: overlay::TargetKind::Area,
                    };
                    let region = Region::new(target, &self.screens, true);
                    if app
                        .regions
                        .start(region, image, time, app.previews.notifier())
                        .is_err()
                    {
                        app.notice("Не удалось начать сравнение");
                    }
                }
                CaptureMode::After => {
                    if app
                        .regions
                        .finish(image, time, app.previews.notifier())
                        .is_err()
                    {
                        app.notice("Снимите «До» заново");
                    }
                }
                CaptureMode::Quick | CaptureMode::Repeat => unreachable!(),
            }
            return;
        }
        match outcome {
            Outcome::Cancel => {
                #[cfg(windows)]
                app.clipboard.discard_prepared();
                app.windows.hide();
                log!("overlay: cancelled");
                return;
            }
            Outcome::Capture(target) => {
                let Some(frame) = frames[target.monitor].take() else {
                    Self::abort(app);
                    return;
                };
                let local = target.rect.offset(-frame.rect().x, -frame.rect().y);
                let image = frame.view().crop(local);
                let hidden_first = if self.direct {
                    Some(Duration::ZERO)
                } else {
                    (!CARD_FIRST).then(|| hide(app, t0))
                };
                let mut key = (destination.file() || app.settings.preview)
                    .then(|| app.preview(&image, corner, destination.file(), None));
                let t_preview = t0.elapsed();
                let t_hidden = hidden_first.unwrap_or_else(|| hide(app, t0));
                if destination.clipboard() {
                    let ok = copy(&app.clipboard, image, dpi[target.monitor]);
                    if !ok && key.is_none() {
                        key = Some(app.preview(&image, corner, false, None));
                    }
                    if let Some(key) = key {
                        app.previews.copied(key, ok);
                    }
                }
                log!(
                    "{:?} {}x{}: preview {:.1} ms, hidden {:.1} ms, clipboard {:.1} ms{}",
                    target.kind,
                    local.width,
                    local.height,
                    ms(t_preview),
                    ms(t_hidden),
                    ms(t0.elapsed()),
                    on_screen(app, t0),
                );
                let cache_only = key.is_none() && app.previews.remember();
                if cache_only {
                    key = Some(app.previews.cache_only(
                        corner.work,
                        app.settings.preview_side,
                        corner.scale,
                    ));
                }
                app.previews.requested(key);
                let dpi = dpi[target.monitor];
                if let Some(key) = key {
                    let mut report = app.previews.reporter(vec![key]);
                    background(move || {
                        with_crop(frame, local, |view| {
                            if destination.file() {
                                if let Some(result) = save(&out_dir, time, &[(view, dpi)]).pop() {
                                    report.saved(key, result, &view, || keep(view, dpi, time));
                                }
                            } else {
                                report.kept(
                                    key,
                                    if cache_only {
                                        keep_last(view, dpi, time)
                                    } else {
                                        keep(view, dpi, time)
                                    },
                                );
                            }
                        });
                    });
                }
            }
            Outcome::AllMonitors => {
                if frames.iter().any(Option::is_none) {
                    Self::abort(app);
                    return;
                }
                let frames: Vec<(usize, Bitmap)> = frames
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, f)| Some((i, f?)))
                    .collect();
                let copied = |i: usize| destination.clipboard() && i == cursor_monitor;
                let hidden_first = (!CARD_FIRST).then(|| hide(app, t0));
                let show_preview = app.settings.preview;
                let label = |index: usize| (frames.len() > 1).then_some(index + 1);
                let mut keys: Vec<u64> = frames
                    .iter()
                    .filter(|(i, _)| destination.file() || copied(*i) && show_preview)
                    .map(|(i, frame)| {
                        app.preview(&frame.view(), corner, destination.file(), label(*i))
                    })
                    .collect();
                let t_preview = t0.elapsed();
                let t_hidden = hidden_first.unwrap_or_else(|| hide(app, t0));
                if let Some((i, frame)) = frames.iter().find(|(i, _)| copied(*i)) {
                    let ok = copy(&app.clipboard, frame.view(), dpi[*i]);
                    if !ok && keys.is_empty() {
                        keys.push(app.preview(&frame.view(), corner, false, label(*i)));
                    }
                    if let Some(&key) = keys.get(if destination.file() { *i } else { 0 }) {
                        app.previews.copied(key, ok);
                    }
                }
                log!(
                    "all {} monitors: preview {:.1} ms, hidden {:.1} ms, clipboard {:.1} ms{}",
                    frames.len(),
                    ms(t_preview),
                    ms(t_hidden),
                    ms(t0.elapsed()),
                    on_screen(app, t0),
                );
                let cache_only = keys.is_empty() && app.previews.remember();
                if cache_only {
                    keys.push(app.previews.cache_only(
                        corner.work,
                        app.settings.preview_side,
                        corner.scale,
                    ));
                }
                app.previews.requested(
                    keys.get(if destination.file() {
                        cursor_monitor
                    } else {
                        0
                    })
                    .copied(),
                );
                let mut report = app.previews.reporter(keys.clone());
                if destination.file() {
                    background(move || {
                        let views: Vec<(BgrxView, f32)> =
                            frames.iter().map(|(i, f)| (f.view(), dpi[*i])).collect();
                        let results = save(&out_dir, time, &views);
                        for ((key, result), (view, dpi)) in keys.into_iter().zip(results).zip(views)
                        {
                            report.saved(key, result, &view, || keep(view, dpi, time));
                        }
                    });
                } else if let Some(&key) = keys.first()
                    && let Some((i, frame)) = frames.into_iter().find(|(i, _)| copied(*i))
                {
                    let dpi = dpi[i];
                    background(move || {
                        report.kept(
                            key,
                            if cache_only {
                                keep_last(frame.view(), dpi, time)
                            } else {
                                keep(frame.view(), dpi, time)
                            },
                        )
                    });
                }
            }
        }
        #[cfg(windows)]
        app.clipboard.discard_prepared();
        if app.settings.captures < HINT_CAPTURES {
            app.settings.captures += 1;
            app.save_settings();
        }
    }
}

/// Whether the card goes up before the overlay comes down. On Windows it does: a layered window
/// shown while DWM recomposes the monitors the overlay left waits for it, 10–18 ms (WIN-004). On
/// macOS it does not: the overlay hidden after a card waits for the window server to take the
/// card, 11–18 ms, and hidden first it is gone in 3–6 ms (MAC-005).
const CARD_FIRST: bool = cfg!(windows);

/// Hides the overlay; returns when that was done, from `t0`.
fn hide(app: &mut App, t0: Instant) -> Duration {
    app.windows.hide();
    t0.elapsed()
}

/// With `SHOT_PERF`: waits for the compositor, to log when the card and the overlay's absence
/// are on screen.
fn on_screen(app: &App, t0: Instant) -> String {
    if !app.perf {
        return String::new();
    }
    sys::wait_for_compose();
    format!(", on screen {:.1} ms", ms(t0.elapsed()))
}

fn set_autostart(on: bool) {
    match sys::set_autostart(on) {
        Ok(()) => log!("autostart {}", if on { "on" } else { "off" }),
        Err(e) => log!("autostart: {e}"),
    }
}

/// The theme of the windows Shot draws.
fn dark(theme: ThemeChoice) -> bool {
    match theme {
        ThemeChoice::System => sys::apps_use_dark_theme(),
        ThemeChoice::Light => false,
        ThemeChoice::Dark => true,
    }
}

/// The folder as the user knows it: `Pictures\Shot` (`Pictures/Shot`) for a folder in the user's
/// profile.
pub(crate) fn folder_label(dir: &Path) -> String {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .and_then(|home| dir.strip_prefix(home).ok().map(Path::to_path_buf))
        .filter(|rel| !rel.as_os_str().is_empty())
        .unwrap_or_else(|| dir.to_path_buf())
        .display()
        .to_string()
}

fn background(work: impl FnOnce() + Send + 'static) {
    if let Err(e) = thread::Builder::new().name("shot-save".into()).spawn(work) {
        log!("cannot start save: {:?}", e.kind());
    }
}

// Release the native full-screen allocation before a small crop waits on the filesystem.
fn with_crop(frame: Bitmap, area: Rect, work: impl FnOnce(BgrxView<'_>)) {
    let image = frame.view().crop(area);
    if area.area() > frame.rect().area() / 4 {
        return work(image);
    }
    let stride = image.width as usize * 4;
    let mut data = Vec::with_capacity(stride * image.height as usize);
    for y in 0..image.height {
        data.extend_from_slice(image.row(y));
    }
    drop(frame);
    work(BgrxView {
        width: area.width as u32,
        height: area.height as u32,
        stride,
        data: &data,
    });
}

fn copy(clipboard: &Clipboard, image: BgrxView, dpi: f32) -> bool {
    if let Err(e) = clipboard.set_image(image, dpi) {
        log!("clipboard failed: {e}");
        return false;
    }
    true
}

/// Copy exactly the selected rows. Native BGRX padding and pixels outside the crop
/// never become part of the editor document.
pub(crate) fn opaque(image: BgrxView<'_>, dpi: f32) -> Decoded {
    let mut data = Vec::with_capacity(image.width as usize * image.height as usize * 4);
    for y in 0..image.height {
        data.extend_from_slice(image.row(y));
    }
    for p in data.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    Decoded {
        width: image.width,
        height: image.height,
        data,
        dpi: Some(dpi),
    }
}

pub(crate) fn keep_last(image: BgrxView<'_>, dpi: f32, time: LocalTime) -> Option<Source> {
    #[derive(Default)]
    struct Bounded(Vec<u8>);
    impl io::Write for Bounded {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > MAX_LAST_PNG.saturating_sub(self.0.len()) {
                return Err(io::Error::other("capture exceeds the session cache limit"));
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut out = Bounded::default();
    encode_png(image, &mut out, Compression::Fast, Some(dpi)).ok()?;
    Some(Source::Memory {
        png: out.0.into(),
        time,
    })
}

/// A capture that went only to the clipboard, as PNG in memory: its card opens it in the editor.
/// A few MB at most, while the frame it comes from is 8–33 MB.
fn keep(image: BgrxView, dpi: f32, time: LocalTime) -> Option<Source> {
    let t0 = Instant::now();
    let mut png = Vec::new();
    match encode_png(image, &mut png, Compression::Fast, Some(dpi)) {
        Ok(()) => {
            log!(
                "kept {}x{} for the editor: {} KB in {:.1} ms",
                image.width,
                image.height,
                png.len() / 1024,
                ms(t0.elapsed())
            );
            Some(Source::Memory {
                png: png.into(),
                time,
            })
        }
        Err(e) => {
            log!("keeping the capture failed: {e}");
            None
        }
    }
}

/// Writes the images as PNG files and logs each one.
fn save(dir: &Path, time: LocalTime, images: &[(BgrxView, f32)]) -> Vec<io::Result<PathBuf>> {
    let t0 = Instant::now();
    let results = save_captures(dir, time, images);
    for (result, (image, _)) in results.iter().zip(images) {
        match result {
            Ok(path) => {
                let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                log!(
                    "saved ({}x{}, {} KB) at {:.1} ms",
                    image.width,
                    image.height,
                    size / 1024,
                    ms(t0.elapsed())
                );
            }
            Err(e) => log!("save failed: {:?}", e.kind()),
        }
    }
    results
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recall_coalesces_until_presented_and_forget_spares_preview_clicks() {
        let now = Instant::now();
        let source = Source::Memory {
            png: vec![1].into(),
            time: sys::local_time(),
        };
        let mut requests = OpenRequests::default();
        requests.recall(7, source.clone(), now);
        requests.recall(7, source.clone(), now);
        assert_eq!(requests.waiting.len(), 1);
        let (_, _, key) = requests.waiting.pop_front().unwrap();
        let completed = || Job::completed(Err(io::ErrorKind::NotFound.into()));
        requests.opening.push((completed(), key));
        requests.opening.push((completed(), None));
        requests.recall(7, source.clone(), now);
        assert!(requests.waiting.is_empty());
        requests.recall(8, source.clone(), now);
        requests.waiting.push_back((source.clone(), now, None));
        requests.forget();
        assert_eq!(requests.opening.len(), 1);
        assert!(requests.opening[0].1.is_none());
        assert_eq!(requests.waiting.len(), 1);
        assert!(requests.waiting[0].2.is_none());
        requests.recall(7, source, now);
        assert_eq!(requests.waiting.len(), 2);
    }

    #[test]
    fn a_slow_save_needs_a_warning_before_abandoning_it() {
        let now = Instant::now();
        let first = wait_for_saves(None, now);
        assert_eq!(first, Some(Quit::Waiting(now)));
        assert_eq!(wait_for_saves(first, now + Duration::from_secs(29)), first);
        let late = now + Duration::from_secs(600);
        let warning = wait_for_saves(first, late);
        assert_eq!(warning, Some(Quit::Warned));
        assert_eq!(wait_for_saves(warning, late), None);
    }
    #[test]
    fn a_small_crop_only_keeps_its_own_rows() {
        let mut frame = Bitmap::new(Rect::new(0, 0, 100, 100)).unwrap();
        frame.view_mut().data[404..412].fill(42);
        frame.view_mut().data[804..812].fill(43);
        with_crop(frame, Rect::new(1, 1, 2, 2), |view| {
            assert_eq!(view.data.len(), 16);
            assert_eq!(view.row(0), [42; 8]);
            assert_eq!(view.row(1), [43; 8]);
        });
    }
}
