//! Recovery of a capture whose original destinations only partly succeeded.
//! The thumbnail and pending result stay keyed to the capture, including while
//! a native folder dialog is open or the card has been pushed off the screen.

use std::io::{self, Cursor};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use shot_core::image::{BgrxView, Decoded, decode_png};
use shot_core::naming::save_captures;
use shot_core::preview::{Recovery, Status, failure_reason};
use shot_platform::sys::Clipboard;

use super::{Completion, Job, Pending, Previews, SavedFile, Source};
use crate::app::BASE_DPI;
use crate::folder_pick::FolderPick;
use crate::log::log;

impl Pending {
    pub(super) fn recovery(&self, result: &Completion) -> Option<Recovery> {
        let source = result.source.as_ref()?;
        let file = self.folder.is_some()
            && result.error.is_some()
            && matches!(source, Source::Memory { .. });
        match (file, self.copied == Some(false)) {
            (true, true) => Some(Recovery::Both),
            (true, false) => Some(Recovery::Save),
            (false, true) => Some(Recovery::Copy),
            _ => None,
        }
    }
}

pub(super) struct Retry {
    pub pending: Pending,
    pub error: Option<&'static str>,
}

pub(super) struct Attempt {
    source: Source,
    error: Option<&'static str>,
    stage: Stage,
}

enum Stage {
    Choosing(FolderPick),
    Working(Job<Recovered>),
}

struct Recovered<C = WorkerCopy> {
    saved: Option<io::Result<SavedFile>>,
    copy: Option<C>,
}

struct CopyRequest {
    image: Decoded,
    revision: u64,
}

impl CopyRequest {
    fn publish(self, clipboard: &Clipboard) -> bool {
        let dpi = self.image.dpi.unwrap_or(BASE_DPI);
        if let Err(e) = clipboard.set_if_current(view(&self.image), dpi, self.revision) {
            log!("clipboard retry failed: {e}");
            return false;
        }
        true
    }
}

// Windows may wait for a helper process. Its owner window must be created,
// used and destroyed on the worker thread. AppKit publishes on the main thread.
#[cfg(windows)]
type WorkerCopy = bool;
#[cfg(target_os = "macos")]
type WorkerCopy = CopyRequest;

fn worker_copy(request: CopyRequest) -> WorkerCopy {
    #[cfg(windows)]
    {
        Clipboard::new().is_ok_and(|clipboard| request.publish(&clipboard))
    }
    #[cfg(target_os = "macos")]
    {
        request
    }
}

enum Finished {
    Folder(Option<PathBuf>),
    Work(io::Result<Recovered>),
}

impl Stage {
    fn poll(&self) -> Option<Finished> {
        match self {
            Self::Choosing(dialog) => dialog.done().map(Finished::Folder),
            Self::Working(job) => job.poll().map(Finished::Work),
        }
    }
}

fn view(image: &Decoded) -> BgrxView<'_> {
    BgrxView {
        width: image.width,
        height: image.height,
        stride: image.width as usize * 4,
        data: &image.data,
    }
}

fn start_recovery<C: Send + 'static>(
    source: Source,
    dir: Option<PathBuf>,
    revision: Option<u64>,
    copy: impl FnOnce(CopyRequest) -> C + Send + 'static,
    wake: impl FnOnce() + Send + 'static,
) -> io::Result<Job<Recovered<C>>> {
    Job::start(
        "shot-retry",
        move || recover(source, dir, revision, copy),
        wake,
    )
}

fn recover<C>(
    source: Source,
    dir: Option<PathBuf>,
    revision: Option<u64>,
    copy: impl FnOnce(CopyRequest) -> C,
) -> io::Result<Recovered<C>> {
    let (image, saved) = match source {
        Source::File(file) => (file.decode()?, None),
        Source::Memory { png, time } => {
            let image = decode_png(Cursor::new(png))?;
            let saved = dir.map(|dir| {
                let frame = (view(&image), image.dpi.unwrap_or(BASE_DPI));
                save_captures(&dir, time, &[frame])
                    .pop()
                    .expect("one image")
                    .and_then(SavedFile::read)
            });
            (image, saved)
        }
    };
    Ok(Recovered {
        saved,
        copy: revision.map(|revision| copy(CopyRequest { image, revision })),
    })
}

impl Previews {
    pub(super) fn retry(&mut self, key: u64, choose: bool) {
        if self.exports.contains_key(&key) || self.attempt.is_some() || self.full() {
            if let Some(s) = self
                .shown
                .iter_mut()
                .find(|s| s.key == key && s.retry.is_some())
            {
                s.card.status = Status::Warning("Идёт запись. Повторите позже");
                s.stale = true;
            }
            return;
        }
        let Some(s) = self.shown.iter_mut().find(|s| s.key == key) else {
            return;
        };
        let Some(source) = s.source.clone() else {
            return;
        };
        let Some(Retry { mut pending, error }) = s.retry.take() else {
            return;
        };
        pending.clicked = None;
        pending.retry_drag = false;
        s.card.set_recovery(None);
        s.card.status = Status::Pending(if choose {
            "Выберите папку…"
        } else {
            "Повторяем…"
        });
        s.shadow = None;
        s.stale = true;
        self.stack
            .resize(s.id, s.card.geometry.height, Instant::now(), None);
        self.pending.insert(key, pending);
        if choose {
            let pick = self.pending[&key]
                .folder
                .as_deref()
                .and_then(|dir| FolderPick::for_capture(dir, self.windows.notifier()));
            if let Some(dialog) = pick {
                self.attempt = Some((
                    key,
                    Attempt {
                        source,
                        error,
                        stage: Stage::Choosing(dialog),
                    },
                ));
            } else {
                self.restore(key, source, error);
            }
        } else {
            self.begin_retry(key, source, error, false);
        }
    }

    fn begin_retry(
        &mut self,
        key: u64,
        source: Source,
        error: Option<&'static str>,
        file_only: bool,
    ) {
        let p = &self.pending[&key];
        let folder = p.folder.clone().filter(|_| error.is_some());
        let revision = (!file_only && p.copied == Some(false)).then(|| self.clipboard.revision());
        let wake = self.windows.notifier();
        match start_recovery(source.clone(), folder, revision, worker_copy, move || {
            wake.notify()
        }) {
            Ok(job) => {
                self.attempt = Some((
                    key,
                    Attempt {
                        source,
                        error,
                        stage: Stage::Working(job),
                    },
                ));
            }
            Err(_) => self.restore(key, source, error),
        }
    }

    fn restore(&mut self, key: u64, source: Source, error: Option<&'static str>) {
        self.apply_result(
            key,
            Completion {
                source: Some(source),
                error,
            },
        );
    }

    pub(super) fn poll_retry(&mut self) -> bool {
        let Some((_, attempt)) = self.attempt.as_ref() else {
            return false;
        };
        let Some(result) = attempt.stage.poll() else {
            return false;
        };
        let (
            key,
            Attempt {
                mut source,
                mut error,
                ..
            },
        ) = self.attempt.take().expect("pending attempt");
        match result {
            Finished::Folder(Some(dir)) => {
                self.pending.get_mut(&key).expect("pending capture").folder = Some(dir);
                if let Some(s) = self.shown.iter_mut().find(|s| s.key == key) {
                    s.card.status = Status::Pending("Сохранение…");
                    s.stale = true;
                }
                self.begin_retry(key, source, error, true);
            }
            Finished::Folder(None) => self.restore(key, source, error),
            Finished::Work(output) => {
                if let Ok(recovered) = output {
                    if let Some(saved) = recovered.saved {
                        match saved {
                            Ok(file) => {
                                source = Source::File(file);
                                error = None;
                            }
                            Err(e) => error = Some(failure_reason(&e)),
                        }
                    }
                    if let Some(ok) = recovered.copy {
                        #[cfg(target_os = "macos")]
                        let ok = ok.publish(&self.clipboard);
                        self.pending.get_mut(&key).expect("pending capture").copied = Some(ok);
                    }
                } else if matches!(source, Source::File(_)) {
                    // A missing or externally changed original must never replace the clipboard.
                    if let Some(p) = self.pending.get_mut(&key) {
                        p.folder = None;
                    }
                    self.apply_result(
                        key,
                        Completion {
                            source: None,
                            error: Some("файл изменён"),
                        },
                    );
                    if let Some(s) = self.shown.iter_mut().find(|s| s.key == key) {
                        s.card.status = Status::Warning("Файл изменён или удалён");
                        s.stale = true;
                    }
                    return true;
                }
                self.restore(key, source, error);
                if let Some(s) = self
                    .shown
                    .iter()
                    .find(|s| s.key == key && !s.card.status.stays())
                {
                    self.stack.resize(
                        s.id,
                        s.card.geometry.height,
                        Instant::now(),
                        Some(Duration::from_secs(3)),
                    );
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shot_core::image::{Compression, encode_png};
    use shot_core::naming::{LocalTime, capture_file_name};
    use std::sync::mpsc;

    fn memory(data: &[u8; 8], time: LocalTime) -> Source {
        let image = BgrxView {
            data,
            width: 2,
            height: 1,
            stride: 8,
        };
        let mut png = Vec::new();
        encode_png(image, &mut png, Compression::Fast, Some(144.0)).unwrap();
        Source::Memory {
            png: png.into(),
            time,
        }
    }

    #[test]
    fn delayed_retry_does_not_block_poll_and_uses_the_revision_from_the_click() {
        let timeout = Duration::from_secs(5);
        for current in [7, 8] {
            let (started, ready) = mpsc::channel();
            let (resume, gate) = mpsc::channel();
            let (wake, done) = mpsc::channel();
            let job = start_recovery(
                memory(&[1; 8], shot_platform::sys::local_time()),
                None,
                Some(7),
                move |request| {
                    started.send(()).unwrap();
                    let revision = gate.recv_timeout(timeout).unwrap();
                    request.revision == revision
                },
                move || wake.send(()).unwrap(),
            )
            .unwrap();
            ready.recv_timeout(timeout).unwrap();
            assert!(job.poll().is_none());
            assert!(done.try_recv().is_err());
            resume.send(current).unwrap();
            done.recv_timeout(timeout).unwrap();
            let result = job.poll().unwrap().unwrap();
            assert_eq!(result.copy, Some(current == 7));
            assert!(result.saved.is_none());
        }
    }

    #[test]
    fn failed_and_repeated_saves_preserve_the_capture_and_do_not_overwrite_files() {
        let dir = std::env::temp_dir().join(format!(
            "shot-retry-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let data = [1, 2, 3, 255, 40, 50, 60, 255];
        let time = shot_platform::sys::local_time();
        let source = memory(&data, time);
        let original = dir.join(capture_file_name(time, None));
        std::fs::write(&original, b"existing").unwrap();
        let capture = |request: CopyRequest| request.image;
        let failed = recover(source.clone(), Some(original.clone()), Some(1), capture).unwrap();
        assert!(failed.saved.unwrap().is_err());
        assert_eq!(&failed.copy.unwrap().data[..3], &data[..3]);

        // Choosing another folder retries just that destination.
        let file_only = recover(source.clone(), Some(original.clone()), None, |_| {
            panic!("unexpected clipboard write");
        })
        .unwrap();
        assert!(file_only.saved.unwrap().is_err());
        assert!(file_only.copy.is_none());

        // A failed copy after a successful save must leave only the copy to retry.
        let saved = recover(source, Some(dir.clone()), Some(1), |r| r.revision == 2).unwrap();
        assert_eq!(saved.copy, Some(false));
        let file = saved.saved.unwrap().unwrap();
        assert_ne!(file.path, original);
        let copied = recover(Source::File(file.clone()), None, Some(2), capture).unwrap();
        assert!(copied.saved.is_none());
        let image = copied.copy.unwrap();
        assert!((image.dpi.unwrap() - 144.0).abs() < 0.02);
        assert_eq!(&image.data[4..7], &data[4..7]);
        assert_eq!(std::fs::read(&original).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);

        std::fs::write(&file.path, b"outside Shot").unwrap();
        assert!(recover(Source::File(file.clone()), None, Some(3), capture).is_err());
        std::fs::remove_file(file.path).unwrap();
        std::fs::remove_file(original).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
