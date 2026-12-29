//! Minimal log: one line per event, to a file next to the settings and to stderr in debug builds.
//! Release builds have no console, so the file is where timings are read from.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

const MAX_BYTES: u64 = 1024 * 1024;
static FILE: Mutex<Option<(File, u64)>> = Mutex::new(None);

/// Opens (appends to) the log file. Without it, lines still go to stderr.
pub fn init(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .ok();
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = file.and_then(|mut file| {
        let size = file.seek(SeekFrom::End(0)).ok()?;
        Some((file, size))
    });
}

pub fn line(text: &str) {
    if cfg!(debug_assertions) {
        eprintln!("{text}");
    }
    if let Some((file, used)) = FILE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let bytes = text.len() as u64 + 1;
        if *used + bytes > MAX_BYTES {
            if file.set_len(0).is_err() || file.rewind().is_err() {
                return;
            }
            *used = 0;
        }
        if writeln!(file, "{text}").is_ok() {
            *used += bytes;
        }
    }
}

macro_rules! log {
    ($($arg:tt)*) => { $crate::log::line(&format!($($arg)*)) };
}
pub(crate) use log;
