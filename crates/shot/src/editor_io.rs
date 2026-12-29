//! The UI owns each operation's receiver and never waits on the worker.
//! Disk access, including metadata checks, belongs entirely to these jobs.

use crate::job::Job;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use shot_core::draw::{Pixmap, thumbnail};
use shot_core::editor::{Editor, Snapshot};
use shot_core::image::{Compression, encode_png};
use shot_core::naming::{LocalTime, capture_file_name};

use super::{DRAG_IMAGE, SavedFile, Source, save, valid_export, view_of, write_bytes_for_drag};
use crate::app::{MAX_LAST_PNG, keep_last};

// Keep progress possible on another volume when a write stalls. An export
// cannot take a save slot, even after its editor has been closed.
static SAVES: Slots = Slots::new();
static REMEMBER: Slots = Slots::new();
static EXPORTS: Slots = Slots::new();

struct Slots(Mutex<Vec<Option<PathBuf>>>);
struct Slot {
    slots: &'static Slots,
    path: Option<PathBuf>,
}

impl Slots {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// Two editors may target the same original. Serialize these writes to
    /// avoid both passing the stamp check just before either replaces it.
    /// The lock covers only this list, never the work or any disk access.
    fn acquire(&'static self, original: Option<&Path>) -> Option<Slot> {
        let mut busy = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if busy.len() >= 2 || original.is_some_and(|p| busy.iter().flatten().any(|b| b == p)) {
            return None;
        }
        let path = original.map(Path::to_owned);
        busy.push(path.clone());
        Some(Slot { slots: self, path })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut busy = self.slots.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = busy.iter().position(|p| *p == self.path) {
            busy.swap_remove(i);
        }
    }
}

#[derive(Clone)]
pub(super) struct Output {
    pub file: Option<SavedFile>,
    pub dir: PathBuf,
    pub time: LocalTime,
    pub dpi: f32,
}

impl Output {
    fn write(self, image: OutputImage, mode: WriteMode) -> io::Result<Option<Source>> {
        if mode == WriteMode::Ensure && self.file.as_ref().is_some_and(SavedFile::current) {
            return Ok(self.file.map(Source::File));
        }
        let image = match image {
            OutputImage::Rendered(image) => image,
            OutputImage::Snapshot(snapshot) => snapshot.render(),
        };
        if mode == WriteMode::Remember {
            Ok(keep_last(view_of(&image), self.dpi, self.time))
        } else if mode == WriteMode::Copy {
            let folder = self
                .file
                .as_ref()
                .and_then(|file| file.path.parent())
                .unwrap_or(&self.dir);
            save(&image, None, folder, self.time, self.dpi)
        } else {
            save(&image, self.file.as_ref(), &self.dir, self.time, self.dpi)
        }
    }

    fn export(self, snapshot: Snapshot, original: bool, scale: f32) -> io::Result<PreparedDrag> {
        let image = snapshot.render();
        let view = view_of(&image);
        let k = (DRAG_IMAGE * scale / view.width.max(view.height) as f32).min(1.0);
        let size = |side: u32| ((side as f32 * k).round() as u32).max(1);
        let thumbnail = thumbnail(&view, size(view.width), size(view.height));
        let target = if original
            && let Some(file) = &self.file
            && file.current()
        {
            DragTarget::Original(file.clone())
        } else {
            let name = self
                .file
                .as_ref()
                .and_then(|f| f.path.file_name()?.to_str())
                .filter(|n| valid_export(n))
                .map(str::to_owned)
                .unwrap_or_else(|| capture_file_name(self.time, None));
            let mut png = Vec::new();
            encode_png(view, &mut png, Compression::Fast, Some(self.dpi))?;
            DragTarget::Encoded {
                name,
                png: png.into(),
                time: self.time,
            }
        };
        Ok(PreparedDrag { thumbnail, target })
    }
}

enum OutputImage {
    Rendered(Arc<Pixmap>),
    Snapshot(Snapshot),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WriteMode {
    Save,
    Ensure,
    Copy,
    Remember,
}

/// One pending write per editor. While queued, the existing editor owns the
/// pixels and is read-only. Only a worker with a slot can retain a flattened frame.
#[derive(Default)]
pub(super) enum Saving {
    #[default]
    Idle,
    Queued {
        mode: WriteMode,
    },
    Running(WriteMode, Job<Option<Source>>),
}

impl Saving {
    pub fn remembering(&self) -> bool {
        matches!(
            self,
            Self::Queued {
                mode: WriteMode::Remember
            } | Self::Running(WriteMode::Remember, _)
        )
    }

    pub fn begin(&mut self, mode: WriteMode) -> bool {
        if !matches!(self, Self::Idle) {
            return false;
        }
        *self = Self::Queued { mode };
        true
    }

    pub fn poll(
        &mut self,
        output: &Output,
        editor: &Editor,
        rendered: Option<Arc<Pixmap>>,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<io::Result<Option<Source>>> {
        let original = output.file.as_ref().map(|f| f.path.as_path());
        let slots = if self.remembering() {
            &REMEMBER
        } else {
            &SAVES
        };
        self.advance(slots, original, |slot, mode| {
            let output = output.clone();
            let image = match rendered {
                Some(image) => OutputImage::Rendered(image),
                None => OutputImage::Snapshot(editor.snapshot()),
            };
            Job::start(
                "shot-editor-save",
                move || {
                    let _slot = slot;
                    output.write(image, mode)
                },
                wake,
            )
        })
    }

    fn advance(
        &mut self,
        slots: &'static Slots,
        original: Option<&Path>,
        start: impl FnOnce(Slot, WriteMode) -> io::Result<Job<Option<Source>>>,
    ) -> Option<io::Result<Option<Source>>> {
        let remembering = self.remembering();
        let result = match self {
            Self::Idle => return None,
            Self::Queued { mode } => {
                let Some(slot) = slots.acquire(original) else {
                    if remembering {
                        *self = Self::Idle;
                        return Some(Ok(None));
                    }
                    return None;
                };
                match start(slot, *mode) {
                    Ok(job) => {
                        *self = Self::Running(*mode, job);
                        return None;
                    }
                    Err(e) => Err(e),
                }
            }
            Self::Running(_, job) => job.poll()?,
        };
        *self = Self::Idle;
        // The clipboard already has its copy. Optional retention must never
        // make the user repeat a successful write.
        Some(if remembering {
            Ok(result.unwrap_or(None))
        } else {
            result
        })
    }
}

/// An explicit drag first prepares the flattened pixels in memory. Do not
/// create a file until the UI has rechecked both the gesture and the edits.
enum DragTarget {
    Original(SavedFile),
    Encoded {
        name: String,
        png: Arc<[u8]>,
        time: LocalTime,
    },
}

struct PreparedDrag {
    target: DragTarget,
    thumbnail: Option<Pixmap>,
}

/// A temporary file stays for late readers only after a successful drop.
/// Otherwise discard it even if the worker finished after the editor closed.
struct Temporary(Option<SavedFile>);

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            // The UI can drop a ready job. Leave all filesystem access to a
            // worker. The normal marked-export sweep is the fallback on error.
            let _ = std::thread::Builder::new()
                .name("shot-discard-drag".into())
                .spawn(move || super::discard_drag(file));
        }
    }
}

pub(super) struct DragFile {
    pub path: PathBuf,
    pub thumbnail: Option<Pixmap>,
    output: Option<Source>,
    temporary: Option<Temporary>,
}

impl DragFile {
    pub fn finish(mut self, dropped: bool) -> Option<Source> {
        if !dropped {
            return None;
        }
        if let Some(temp) = self.temporary.as_mut() {
            temp.0 = None;
        }
        self.output
    }
}

enum Stage {
    Preparing(Job<PreparedDrag>),
    Ready(PreparedDrag, Instant),
}

struct Writing {
    job: Job<Temporary>,
    // Dropping this token cancels work before the file is opened.
    _active: Arc<()>,
}

impl Writing {
    fn start(
        name: String,
        png: Arc<[u8]>,
        wake: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let slot = EXPORTS.acquire(None).ok_or(io::ErrorKind::WouldBlock)?;
        let active = Arc::new(());
        let token = Arc::downgrade(&active);
        let job = Job::start(
            "shot-write-drag",
            move || {
                let _slot = slot;
                if token.strong_count() == 0 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let path = write_bytes_for_drag(&png, &name)?;
                let file = SavedFile::read(path)?;
                if token.strong_count() == 0 {
                    super::discard_drag(file);
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(Temporary(Some(file)))
            },
            wake,
        )?;
        Ok(Self {
            job,
            _active: active,
        })
    }
}

const RETRY_FOR: Duration = Duration::from_secs(60);

pub(super) struct Export {
    snapshot: Snapshot,
    gesture: Option<u64>,
    pub started: Instant,
    stage: Stage,
    writing: Option<Writing>,
    notified: bool,
}

pub(super) enum ExportStep {
    Pending,
    Obsolete,
    Start(DragFile),
    MakeCopy,
    Retry,
    Failed(io::Error),
}

impl Export {
    pub fn start(
        editor: &Editor,
        output: Output,
        gesture: Option<u64>,
        scale: f32,
        wake: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let slot = EXPORTS.acquire(None).ok_or(io::ErrorKind::WouldBlock)?;
        let snapshot = editor.snapshot();
        let work = snapshot.clone();
        let original = gesture.is_some() && !editor.is_private() && !editor.dirty();
        let started = Instant::now();
        let job = Job::start(
            "shot-editor-drag",
            move || {
                let _slot = slot;
                output.export(work, original, scale)
            },
            wake,
        )?;
        Ok(Self {
            snapshot,
            gesture,
            started,
            stage: Stage::Preparing(job),
            writing: None,
            notified: false,
        })
    }

    pub fn preparing(&self) -> bool {
        matches!(self.stage, Stage::Preparing(_)) || self.writing.is_some()
    }

    pub fn expires_in(&self) -> Option<Duration> {
        match self.stage {
            Stage::Ready(_, at) if self.gesture.is_none() => {
                Some(RETRY_FOR.saturating_sub(at.elapsed()))
            }
            _ => None,
        }
    }

    fn matches(&self, editor: &Editor) -> bool {
        self.snapshot.matches(editor)
    }

    pub fn retry(&mut self, editor: &Editor, gesture: Option<u64>) -> bool {
        if !self.matches(editor) || self.expires_in() == Some(Duration::ZERO) {
            return false;
        }
        if self.gesture != gesture {
            self.writing = None;
        }
        self.gesture = gesture;
        self.notified = false;
        true
    }

    fn held(&self, gesture: Option<u64>) -> bool {
        self.gesture.is_some() && self.gesture == gesture
    }

    pub fn active(&self) -> bool {
        self.gesture.is_some()
    }

    pub fn release(&mut self) {
        self.writing = None;
        self.gesture = None;
    }

    pub fn poll(
        &mut self,
        editor: &Editor,
        gesture: Option<u64>,
        remember: bool,
        wake: impl FnOnce() + Send + 'static,
    ) -> ExportStep {
        if !self.matches(editor) || self.expires_in() == Some(Duration::ZERO) {
            return ExportStep::Obsolete;
        }
        match &self.stage {
            Stage::Ready(_, _) if self.notified => return ExportStep::Pending,
            Stage::Preparing(job) => match job.poll() {
                None => return ExportStep::Pending,
                Some(Ok(file)) => self.stage = Stage::Ready(file, Instant::now()),
                Some(Err(e)) => return ExportStep::Failed(e),
            },
            Stage::Ready(_, _) => {}
        }
        let held = self.held(gesture);
        let Stage::Ready(prepared, _) = &mut self.stage else {
            unreachable!()
        };
        if !held {
            // The original could change before a second press. Cache only
            // encoded pixels, never a successful metadata check.
            if matches!(prepared.target, DragTarget::Original(_)) {
                return ExportStep::MakeCopy;
            }
            self.release();
            self.notified = true;
            return ExportStep::Retry;
        }
        let (path, output, temporary) = match &prepared.target {
            DragTarget::Original(file) => {
                (file.path.clone(), Some(Source::File(file.clone())), None)
            }
            DragTarget::Encoded { name, png, time } => {
                let Some(write) = &self.writing else {
                    return match Writing::start(name.clone(), png.clone(), wake) {
                        Ok(write) => {
                            self.writing = Some(write);
                            ExportStep::Pending
                        }
                        Err(e) => ExportStep::Failed(e),
                    };
                };
                let temp = match write.job.poll() {
                    None => return ExportStep::Pending,
                    Some(Err(e)) => return ExportStep::Failed(e),
                    Some(Ok(temp)) => temp,
                };
                let path = temp.0.as_ref().expect("unpublished drag").path.clone();
                let output = (remember && png.len() <= MAX_LAST_PNG).then(|| Source::Memory {
                    png: png.clone(),
                    time: *time,
                });
                (path, output, Some(temp))
            }
        };
        ExportStep::Start(DragFile {
            path,
            thumbnail: prepared.thumbnail.take(),
            output,
            temporary,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::thread;

    use shot_core::editor::{Input, Key, Open};
    use shot_core::naming::{replace_bytes, replace_png};
    use shot_core::settings::Destination;
    use shot_platform::sys;

    use super::*;
    use crate::app::OS;
    use crate::editor::{Source, decode, reserve, tests::scratch};

    fn editor(w: u32, h: u32) -> Editor {
        Editor::new(open(w, h), Instant::now())
    }

    fn open(w: u32, h: u32) -> Open {
        let mut image = Pixmap::new(w, h).unwrap();
        for (i, p) in image
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let (x, y) = (i % w as usize, i / w as usize);
            p.copy_from_slice(&[x as u8, y as u8, ((x + y) / 2) as u8, 255]);
        }
        Open {
            image,
            image_scale: 1.0,
            name: "test".into(),
            has_file: false,
            window: (960, 600),
            scale: 1.0,
            dark: false,
            destination: Destination::File,
            os: OS,
        }
    }

    fn annotate(editor: &mut Editor) {
        let now = Instant::now();
        editor.handle(
            Input::Down {
                x: 310.0,
                y: 210.0,
                shift: false,
            },
            now,
        );
        editor.handle(
            Input::Up {
                x: 510.0,
                y: 310.0,
                shift: false,
            },
            now,
        );
        assert!(editor.dirty());
    }

    fn undo(editor: &mut Editor) {
        editor.handle(
            Input::Key {
                key: Key::Char('z'),
                ctrl: true,
                shift: false,
            },
            Instant::now(),
        );
        assert!(!editor.dirty());
    }

    fn output(dir: PathBuf) -> Output {
        Output {
            dir,
            file: None,
            time: sys::local_time(),
            dpi: 96.0,
        }
    }

    #[test]
    fn a_stalled_save_accepts_no_duplicate_and_queues_other_windows_without_blocking() {
        static SLOTS: Slots = Slots::new();
        let path = Some(Path::new("one.png"));
        let mut saving = Saving::Idle;
        assert!(saving.begin(WriteMode::Save));
        let (release, stalled) = mpsc::channel();
        let (wake, ready) = mpsc::channel();
        let start = |slot: Slot, mode: WriteMode| {
            assert_eq!(mode, WriteMode::Save);
            Job::start(
                "test-delay",
                move || {
                    stalled.recv_timeout(Duration::from_secs(10)).unwrap();
                    drop(slot);
                    Ok(None)
                },
                move || wake.send(()).unwrap(),
            )
        };
        assert!(saving.advance(&SLOTS, path, start).is_none());
        assert!(!saving.begin(WriteMode::Copy));
        assert!(SLOTS.acquire(path).is_none());
        let other = SLOTS.acquire(None).unwrap();
        let mut next = Saving::Idle;
        assert!(next.begin(WriteMode::Ensure));
        for _ in 0..10 {
            assert!(next.advance(&SLOTS, None, |_, _| unreachable!()).is_none());
            assert!(
                saving
                    .advance(&SLOTS, path, |_, _| unreachable!())
                    .is_none()
            );
        }
        release.send(()).unwrap();
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        saving
            .advance(&SLOTS, path, |_, _| unreachable!())
            .unwrap()
            .unwrap();
        assert!(matches!(saving, Saving::Idle));
        assert!(SLOTS.acquire(path).is_some());
        let result = next.advance(&SLOTS, None, |_, mode| {
            assert_eq!(mode, WriteMode::Ensure);
            Err(io::Error::other("cannot spawn"))
        });
        assert!(result.unwrap().is_err());
        assert!(next.begin(WriteMode::Save));
        drop(other);
    }

    #[test]
    fn failed_write_preserves_edits_and_retry_writes_only_once() {
        let dir = scratch();
        let mut editor = editor(400, 300);
        annotate(&mut editor);
        let unusable = dir.join("not-a-directory");
        fs::write(&unusable, b"sentinel").unwrap();
        let mut saving = Saving::Idle;
        let expected = editor.result();
        for (dest, success) in [(unusable.clone(), false), (dir.clone(), true)] {
            let out = output(dest);
            let (wake, ready) = mpsc::channel();
            assert!(saving.begin(WriteMode::Save));
            assert!(
                saving
                    .poll(&out, &editor, None, move || wake.send(()).unwrap())
                    .is_none()
            );
            assert!(!saving.begin(WriteMode::Save));
            ready.recv_timeout(Duration::from_secs(10)).unwrap();
            let result = saving.poll(&out, &editor, None, || unreachable!()).unwrap();
            assert_eq!(result.is_ok(), success);
            assert!(matches!(saving, Saving::Idle));
            if let Err(e) = result {
                editor.failed(super::super::failure_reason(&e), Instant::now());
                assert!(editor.dirty());
                assert_eq!(editor.result().data(), expected.data());
                undo(&mut editor);
                annotate(&mut editor);
            } else {
                let path = dir.join(capture_file_name(out.time, None));
                let saved = SavedFile::read(path).unwrap().decode().unwrap();
                assert!(
                    saved
                        .data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(expected.data().as_chunks::<4>().0)
                        .all(|(a, b)| a[..3] == b[..3])
                );
            }
        }
        assert_eq!(fs::read(unusable).unwrap(), b"sentinel");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_copy_never_replaces_the_original_and_uses_its_parent_folder() {
        let dir = scratch();
        let configured = dir.join("configured");
        let mut out = output(configured.clone());
        let mut editor = editor(400, 300);
        let file = dir.join(capture_file_name(out.time, None));
        replace_png(&file, view_of(&editor.result()), out.dpi).unwrap();
        let original = fs::read(&file).unwrap();
        out.file = Some(SavedFile::read(file.clone()).unwrap());

        annotate(&mut editor);
        let copy = |o: &Output| {
            o.clone()
                .write(OutputImage::Snapshot(editor.snapshot()), WriteMode::Copy)
        };
        let Some(Source::File(record)) = copy(&out).unwrap() else {
            panic!("the newly saved copy must be reopenable")
        };
        let sibling = dir.join(capture_file_name(out.time, Some(2)));
        assert_eq!(record.path, sibling);
        assert!(record.current());
        assert!(sibling.is_file() && !configured.exists());
        assert_ne!(fs::read(&sibling).unwrap(), original);
        assert_eq!(fs::read(&file).unwrap(), original);
        assert!(out.file.as_ref().unwrap().current());
        // A memory-only capture uses the configured folder. A failed
        // attempt there must not mutate the target for a later retry.
        out.file = None;
        fs::write(&configured, b"sentinel").unwrap();
        assert!(copy(&out).is_err());
        assert!(editor.dirty());
        fs::remove_file(&configured).unwrap();
        copy(&out).unwrap();
        let other = configured.join(capture_file_name(out.time, None));
        assert_eq!(fs::read(other).unwrap(), fs::read(sibling).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    fn pending(editor: &Editor, out: &Output) -> Export {
        let job = Job::completed(out.clone().export(
            editor.snapshot(),
            !editor.is_private() && !editor.dirty(),
            1.0,
        ));
        Export {
            snapshot: editor.snapshot(),
            gesture: Some(7),
            started: Instant::now(),
            stage: Stage::Preparing(job),
            writing: None,
            notified: false,
        }
    }

    // Install a completed write to a test-owned folder instead of touching
    // the real export directory or any running Shot session's files.
    fn written(export: &mut Export, dir: &Path) {
        let Stage::Ready(
            PreparedDrag {
                target: DragTarget::Encoded { name, png, .. },
                ..
            },
            _,
        ) = &export.stage
        else {
            panic!("no prepared PNG")
        };
        let path = reserve(dir, name).unwrap();
        replace_bytes(&path, png).unwrap();
        let file = SavedFile::read(path).unwrap();
        export.writing = Some(Writing {
            job: Job::completed(Ok(Temporary(Some(file)))),
            _active: Arc::new(()),
        });
    }

    #[test]
    fn late_export_requires_an_explicit_new_drag_and_current_pixels() {
        let dir = scratch();
        let mut editor = editor(400, 300);
        let mut out = output(dir.clone());
        let file = dir.join("original.png");
        replace_png(&file, view_of(&editor.result()), out.dpi).unwrap();
        out.file = Some(SavedFile::read(file).unwrap());
        let mut original = pending(&editor, &out);
        original.release();
        assert!(matches!(
            original.poll(&editor, None, false, || {}),
            ExportStep::MakeCopy
        ));
        annotate(&mut editor);
        let mut export = pending(&editor, &out);
        assert!(matches!(
            export.poll(&editor, Some(8), false, || {}),
            ExportStep::Retry
        ));
        assert!(matches!(
            export.poll(&editor, Some(8), false, || {}),
            ExportStep::Pending
        ));
        assert!(export.retry(&editor, Some(9)));
        written(&mut export, &dir);
        let ExportStep::Start(file) = export.poll(&editor, Some(9), false, || {}) else {
            panic!("same gesture and pixels")
        };
        assert!(file.finish(true).is_none());
        let mut stale = pending(&editor, &out);
        let pixels = stale.snapshot.render();
        undo(&mut editor);
        assert!(!stale.retry(&editor, Some(10)));
        assert!(matches!(
            stale.poll(&editor, Some(7), false, || {}),
            ExportStep::Obsolete
        ));
        assert_eq!(stale.snapshot.render().data(), pixels.data());
        assert!(editor.result().data() != pixels.data());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_outputs_use_only_current_cropped_and_redacted_pixels() {
        let dir = scratch();
        let out = output(dir.clone());
        let now = Instant::now();
        let mut editor = Editor::new_private(open(400, 300), now);
        assert!(editor.is_private());
        let mut before = pending(&editor, &out);
        before.release();
        assert!(matches!(
            before.poll(&editor, None, true, || {}),
            ExportStep::Retry
        ));
        assert!(before.writing.is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        annotate(&mut editor);
        assert!(!before.retry(&editor, Some(8)));
        let mut uncut = pending(&editor, &out);
        for input in [
            Input::Key {
                key: Key::Char('c'),
                ctrl: false,
                shift: false,
            },
            Input::Down {
                x: 340.0,
                y: 225.0,
                shift: false,
            },
            Input::Up {
                x: 540.0,
                y: 335.0,
                shift: false,
            },
        ] {
            editor.handle(input, now);
        }
        assert!(matches!(
            uncut.poll(&editor, Some(7), true, || {}),
            ExportStep::Obsolete
        ));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // The clipboard gets the same flattened snapshot as the worker.
        let pixels = editor.snapshot().render();
        assert_eq!((pixels.width(), pixels.height()), (201, 111));
        let row = view_of(&pixels).row(20);
        assert!(
            row[..160 * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[3] == 255 && p == &row[..4])
        );
        assert_ne!(&row[..4], &row[190 * 4..191 * 4]);
        let verify = |source| {
            let decoded = decode(source, now).unwrap().decoded;
            assert_eq!(decoded.width, pixels.width());
            assert_eq!(decoded.height, pixels.height());
            assert_eq!(decoded.data, pixels.data());
        };
        let kept = out
            .clone()
            .write(OutputImage::Rendered(pixels.clone()), WriteMode::Remember)
            .unwrap()
            .unwrap();
        assert!(matches!(kept, Source::Memory { .. }));
        verify(kept);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        for mode in [WriteMode::Save, WriteMode::Copy] {
            let saved = out
                .clone()
                .write(OutputImage::Snapshot(editor.snapshot()), mode)
                .unwrap()
                .unwrap();
            assert!(matches!(saved, Source::File(_)));
            verify(saved);
        }

        let mut export = pending(&editor, &out);
        export.release();
        assert!(matches!(
            export.poll(&editor, None, true, || {}),
            ExportStep::Retry
        ));
        assert!(export.retry(&editor, Some(9)));
        written(&mut export, &dir);
        let ExportStep::Start(file) = export.poll(&editor, Some(9), true, || {}) else {
            panic!("expected an explicit drag")
        };
        verify(Source::File(SavedFile::read(file.path.clone()).unwrap()));
        let retained = file.finish(true).unwrap();
        assert!(matches!(retained, Source::Memory { .. }));
        verify(retained);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replacement_returns_a_fresh_stamp_and_stale_editor_cannot_overwrite_it() {
        let dir = scratch();
        let mut out = output(dir.clone());
        let mut editor = editor(400, 300);
        let path = dir.join(capture_file_name(out.time, None));
        replace_png(&path, view_of(&editor.result()), out.dpi).unwrap();
        let first = SavedFile::read(path.clone()).unwrap();
        out.file = Some(first.clone());
        annotate(&mut editor);
        let save = || {
            out.clone()
                .write(OutputImage::Snapshot(editor.snapshot()), WriteMode::Save)
                .unwrap()
                .unwrap()
        };
        let Source::File(fresh) = save() else {
            unreachable!()
        };
        assert_eq!(fresh.path, path);
        assert!(fresh.current() && !first.current());
        let Source::File(other) = save() else {
            unreachable!()
        };
        assert_ne!(other.path, path);
        assert!(other.current() && fresh.current());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn optional_retention_neither_waits_in_the_save_queue_nor_retries_a_copy() {
        static SLOTS: Slots = Slots::new();
        let _one = SLOTS.acquire(None).unwrap();
        let two = SLOTS.acquire(None).unwrap();
        let mut saving = Saving::Idle;
        assert!(saving.begin(WriteMode::Remember));
        assert!(matches!(
            saving.advance(&SLOTS, None, |_, _| unreachable!()),
            Some(Ok(None))
        ));
        drop(two);
        assert!(saving.begin(WriteMode::Remember));
        let result = saving.advance(&SLOTS, None, |_, _| Err(io::Error::other("no thread")));
        assert!(matches!(result, Some(Ok(None))));
        assert!(matches!(saving, Saving::Idle));
    }

    #[test]
    fn invalid_memory_png_wakes_the_app_with_an_error() {
        let (wake, ready) = mpsc::channel();
        let source = Source::Memory {
            png: b"bad png".to_vec().into(),
            time: sys::local_time(),
        };
        let opening = Job::start(
            "test-open",
            move || decode(source, Instant::now()),
            move || wake.send(()).unwrap(),
        )
        .unwrap();
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(opening.poll().unwrap().is_err());
    }

    // Controlled I/O latency, not a physical disk benchmark. Use only a
    // synthetic image and our own temp directory, even for drag export.
    #[test]
    #[ignore = "manual timing, ~15 seconds"]
    fn measure_delayed_editor_io() {
        const SAMPLES: usize = 20;
        let dir = scratch();
        let mut editor = editor(1920, 1080);
        annotate(&mut editor);
        let out = output(dir.clone());
        out.clone()
            .write(OutputImage::Snapshot(editor.snapshot()), WriteMode::Save)
            .unwrap();
        let source = SavedFile::read(dir.join(capture_file_name(out.time, None))).unwrap();
        for name in ["open", "save", "export"] {
            let mut sync = Vec::new();
            let mut submit = Vec::new();
            let mut total = Vec::new();
            let work = || {
                let snapshot = editor.snapshot();
                let output = out.clone();
                let source = source.clone();
                move || -> io::Result<()> {
                    thread::sleep(Duration::from_millis(100));
                    match name {
                        "open" => {
                            decode(Source::File(source), Instant::now())?;
                        }
                        "save" => {
                            output.write(OutputImage::Snapshot(snapshot), WriteMode::Save)?;
                        }
                        "export" => {
                            let folder = output.dir.clone();
                            if let DragTarget::Encoded { name, png, .. } =
                                output.export(snapshot, false, 1.0)?.target
                            {
                                let path = reserve(&folder, &name)?;
                                replace_bytes(&path, &png)?;
                            }
                        }
                        _ => unreachable!(),
                    }
                    Ok(())
                }
            };
            for _ in 0..SAMPLES {
                let start = Instant::now();
                work()().unwrap();
                sync.push(start.elapsed());
                let start = Instant::now();
                let (wake, ready) = mpsc::channel();
                let job =
                    Job::start("test-delayed", work(), move || wake.send(()).unwrap()).unwrap();
                submit.push(start.elapsed());
                ready.recv_timeout(Duration::from_secs(10)).unwrap();
                job.poll().unwrap().unwrap();
                total.push(start.elapsed());
            }
            for (stage, times) in [
                ("sync", &mut sync),
                ("submit", &mut submit),
                ("total", &mut total),
            ] {
                times.sort_unstable();
                println!(
                    "{name} {stage} median {:?} p95 {:?}",
                    (times[9] + times[10]) / 2,
                    times[18]
                );
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
