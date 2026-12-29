//! The Windows event loop: every message goes to the tray, the preview cards, the hotkey or the
//! overlay, whichever it belongs to, and then to its window.

use std::time::{Duration, Instant};

use shot_platform::sys::{self, TrayEvent, Wake};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, WM_HOTKEY};

use crate::app::{App, HOTKEY_CAPTURE, Session};

// ReplaceFile can signal the directory while still denying access to the
// replacement. Closing that handle need not signal it again.
#[derive(Default)]
struct Reload {
    deadline: Option<Instant>,
    retries: usize,
}

impl Reload {
    fn changed(&mut self, now: Instant) {
        // One read per burst. More notifications can bring a retry forward,
        // but never postpone a pending read indefinitely.
        let at = now + Duration::from_millis(35);
        self.deadline = Some(self.deadline.map_or(at, |end| end.min(at)));
        self.retries = 0;
    }

    fn retry(&mut self, now: Instant) -> bool {
        const DELAYS_MS: [u64; 4] = [50, 100, 200, 400];
        let Some(&delay) = DELAYS_MS.get(self.retries) else {
            return false;
        };
        self.deadline = Some(now + Duration::from_millis(delay));
        self.retries += 1;
        true
    }
}

pub fn run() {
    if let Some(code) = sys::Clipboard::run_helper() {
        std::process::exit(code);
    }
    let _ = sys::enable_per_monitor_dpi();
    let Some((mut app, watch)) = App::start() else {
        return;
    };
    let mut session: Option<Session> = None;
    let mut msg = MSG::default();
    let mut reload = Reload::default();
    loop {
        app.serve_windows(session.is_some());
        match sys::next_event(&mut msg, watch.as_ref(), reload.deadline) {
            Wake::Quit => break,
            Wake::Folder => {
                reload.changed(Instant::now());
                continue;
            }
            Wake::Deadline => {
                reload.deadline = None;
                app.reload_settings(|| reload.retry(Instant::now()));
                continue;
            }
            Wake::Message => {}
        }
        if let Some(event) = app.tray.event(&msg) {
            match event {
                TrayEvent::Capture(mode) if session.is_none() => {
                    session = Session::start_mode(&mut app, 0, mode)
                }
                TrayEvent::Menu(at) if session.is_none() => app.menu(at),
                TrayEvent::Wake => app.request_settings(),
                TrayEvent::Theme => {
                    app.refresh_theme();
                    app.previews.refresh_displays();
                }
                _ => {}
            }
            continue;
        }
        if app.previews.event(&msg) {
            continue;
        }
        if msg.message == WM_HOTKEY && msg.wParam.0 == HOTKEY_CAPTURE as usize {
            if session.is_none() {
                // `msg.time` and `GetTickCount` share a clock with ~16 ms resolution: a rough
                // measure of how long the hotkey waited in the queue.
                let queued_ms = unsafe { GetTickCount() }.wrapping_sub(msg.time);
                session = Session::start(&mut app, queued_ms);
            }
            continue;
        }
        if let Some(s) = session.as_mut()
            && let Some(event) = app.windows.event(&msg)
            && let Some(outcome) = s.handle(&mut app.windows, event)
            && let Some(s) = session.take()
        {
            s.finish(&mut app, outcome);
        }
        sys::translate_editor_key(&msg);
        unsafe { DispatchMessageW(&msg) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn notifications_coalesce_and_retries_stop() {
        let mut reload = Reload::default();
        assert!(reload.deadline.is_none());
        let start = Instant::now();
        reload.changed(start);
        let first = reload.deadline.unwrap();
        reload.changed(start + Duration::from_millis(10));
        assert_eq!(reload.deadline, Some(first));
        let mut now = first;
        for _ in 0..4 {
            reload.deadline = None;
            assert!(reload.retry(now));
            let next = reload.deadline.unwrap();
            assert!(next > now);
            now = next;
        }
        reload.deadline = None;
        assert!(!reload.retry(now));
        assert!(reload.deadline.is_none());
        reload.changed(now);
        let due = reload.deadline.take().unwrap();
        assert!(reload.retry(due));
    }

    #[test]
    fn locked_replacement_is_read_on_retry_without_another_notification() {
        let path = std::env::temp_dir().join(format!(
            "shot-reload-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let (mut config, mut settings) = Config::start(path.clone());
        settings.preview = !settings.preview;
        fs::write(&path, settings.to_toml(crate::app::OS)).unwrap();
        // A read-only exclusive handle produces no last-write notification
        // when closed. The only possible wake after this read is the deadline.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let mut reload = Reload::default();
        let now = Instant::now();
        assert!(config.reload(|| reload.retry(now)).is_none());
        assert!(!config.text_unavailable());
        let due = reload.deadline.take().unwrap();
        drop(lock);
        assert_eq!(config.reload(|| reload.retry(due)), Some(settings));
        assert!(config.reload(|| reload.retry(due)).is_none());
        assert!(reload.deadline.is_none());
        // Even when the writer shares read access, a syntactically valid
        // prefix is not the final document.
        use std::io::Write;
        let mut writer = fs::File::create(&path).unwrap();
        writer.write_all(b"welcomed = true\n").unwrap();
        assert!(config.reload(|| reload.retry(due)).is_none());
        assert!(!config.text_unavailable());
        writer.write_all(b"preview = false\n").unwrap();
        drop(writer);
        let saved = config.reload(|| false).unwrap();
        assert!(saved.welcomed && !saved.preview);
        fs::remove_file(path).unwrap();
    }
}
