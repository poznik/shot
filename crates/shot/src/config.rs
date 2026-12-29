//! Keep the last accepted settings until an external edit is complete and valid.
use std::io;
use std::path::PathBuf;

use shot_core::settings::{Destination, Settings};

use crate::app::OS;
use crate::log::log;

const INVALID: &str = "Проверьте settings.toml. Изменения действуют до выхода";
const UNSAVED: &str = "Ошибка записи. Проверьте доступ к settings.toml";

pub struct Config {
    path: PathBuf,
    text: Option<String>,
    pub issue: Option<&'static str>,
}

impl Config {
    pub fn start(path: PathBuf) -> (Self, Settings) {
        let mut file = Self {
            path,
            text: None,
            issue: None,
        };
        let mut settings = Settings::defaults(OS);
        match std::fs::read_to_string(&file.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => file.save(&settings),
            other => {
                if let Some(valid) = file.accept(other) {
                    settings = valid;
                } else {
                    // There is no trustworthy folder or destination on the first read.
                    settings.destination = Destination::Clipboard;
                    settings.welcomed = true;
                }
            }
        }
        (file, settings)
    }

    pub fn text_unavailable(&self) -> bool {
        self.issue == Some(INVALID)
    }

    /// A writer may have renamed or truncated the file without releasing it
    /// yet. Keep the last accepted state while the event loop can retry.
    pub fn reload(&mut self, retry: impl FnOnce() -> bool) -> Option<Settings> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
            // A writer may allow readers to see a valid TOML prefix. Wait
            // for it to close instead of applying defaults for missing keys.
            options.share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0);
        }
        let read = options.open(&self.path).and_then(io::read_to_string);
        if read.as_ref().map_or(true, |s| s.trim().is_empty()) && retry() {
            return None;
        }
        self.accept(read)
    }

    fn accept(&mut self, read: io::Result<String>) -> Option<Settings> {
        let Ok(text) = read else {
            self.issue = Some(INVALID);
            return None;
        };
        if self.text.as_ref() == Some(&text) && self.issue != Some(INVALID) {
            return None;
        }
        let (settings, problems) = Settings::parse(&text, OS);
        if text.trim().is_empty() || !problems.is_empty() {
            for p in problems {
                log!("settings: {p}");
            }
            self.issue = Some(INVALID);
            return None;
        }
        self.issue = None;
        self.text = Some(text);
        Some(settings)
    }

    pub fn save(&mut self, settings: &Settings) {
        // A watch event can be queued behind a capture. Never overwrite an unseen edit.
        let current = std::fs::read_to_string(&self.path);
        let same = match (&self.text, current) {
            (None, Err(e)) => e.kind() == io::ErrorKind::NotFound,
            (Some(last), Ok(text)) => *last == text,
            _ => false,
        };
        if !same || self.issue == Some(INVALID) {
            self.issue = Some(INVALID);
            return;
        }
        match settings.save(&self.path, OS) {
            Ok(()) => {
                self.text = Some(settings.to_toml(OS));
                self.issue = None;
            }
            Err(e) => {
                log!("settings: not saved: {:?}", e.kind());
                self.issue = Some(UNSAVED);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn external_edits_survive_automatic_saves() {
        let path = std::env::temp_dir().join(format!(
            "shot-settings-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let (mut file, settings) = Config::start(path.clone());
        let original = fs::read_to_string(&path).unwrap();
        for bad in ["", "broken [", "preview = 12", "hotkey = 'A'"] {
            fs::write(&path, bad).unwrap();
            file.save(&settings);
            assert!(file.issue.is_some());
            assert!(file.reload(|| false).is_none());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
            let (mut cold, fallback) = Config::start(path.clone());
            assert_eq!(fallback.destination, Destination::Clipboard);
            cold.save(&fallback);
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
            fs::write(&path, &original).unwrap();
            assert_eq!(file.reload(|| false), Some(settings.clone()));
            assert!(file.issue.is_none());
        }
        fs::remove_file(&path).unwrap();
    }
}
