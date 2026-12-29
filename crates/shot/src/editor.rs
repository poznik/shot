//! The editor: `shot-core` edits and draws it, `shot-platform` gives it a window; this
//! ties both to the clipboard and to files.

#[path = "editor_io.rs"]
mod editor_io;

use std::cell::Cell;
use std::fs::File;
use std::io::{self, BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use shot_core::draw::{IntSize, Pixmap};
use shot_core::editor::{EDGE, Editor, Input, Key, NO_CLIPBOARD, Open, Request, view};
use shot_core::geom::{Point, Rect};
use shot_core::image::{BgrxView, Decoded, decode_png};
use shot_core::naming::{
    FileStamp, LocalTime, capture_file_name, replace_bytes, replace_capture, save_captures,
};
use shot_core::preview::failure_reason;
use shot_core::settings::Destination;
use shot_platform::sys::{self, Clipboard, EditorHandler, EditorRef, EditorWindow, WindowEvent};

use crate::app::{BASE_DPI, OS, ms};
use crate::job::Job;
use crate::log::log;
use editor_io::{DragFile, Export, ExportStep, Output, Saving, WriteMode};

/// The longest side of what a drag out of the window shows, logical px.
pub(crate) const DRAG_IMAGE: f32 = 192.0;
/// How long a copy written for a drag is kept: the app it was dropped into may read it late.
const DRAG_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// A capture to open.
#[derive(Clone)]
pub enum Source {
    /// Saved in a file, which saving overwrites.
    File(SavedFile),
    /// Only on the clipboard: kept as PNG while its card is up. Saving makes a new file.
    Memory { png: Arc<[u8]>, time: LocalTime },
}

#[derive(Clone)]
pub struct SavedFile {
    pub path: PathBuf,
    stamp: FileStamp,
}

impl SavedFile {
    pub fn read(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            stamp: FileStamp::read(&path)?,
            path,
        })
    }

    pub fn current(&self) -> bool {
        self.stamp.matches(&self.path)
    }

    pub(crate) fn decode(&self) -> io::Result<Decoded> {
        let f = File::open(&self.path)?;
        if FileStamp::from_file(&f)? != self.stamp {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let decoded = decode_png(BufReader::new(f))?;
        if !self.current() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(decoded)
    }
}

/// What the editor needs from the app.
pub struct Context {
    pub clipboard: Rc<Clipboard>,
    pub notifier: sys::Notifier,
    /// Where a capture without a file is saved.
    pub out_dir: PathBuf,
    pub destination: Destination,
    pub dark: bool,
    /// The theme follows the system's.
    pub follow_system: bool,
    /// Only confirmed pixels may be remembered, and only while this is enabled.
    pub remember: bool,
}

/// An open editor, for the app.
pub struct EditorUi {
    window: EditorRef,
    status: Rc<Status>,
}

#[derive(Default)]
struct Status {
    saving: Cell<bool>,
    failed: Cell<bool>,
    ready: Arc<AtomicBool>,
    remember: Cell<bool>,
    started: Cell<Option<Instant>>,
    output: Cell<Option<Option<Source>>>,
}

impl Status {
    fn confirm(&self, source: Option<Source>) {
        self.output.set(Some(
            source.filter(|s| matches!(s, Source::File(_)) || self.remember.get()),
        ));
    }

    fn set_remember(&self, enabled: bool) {
        if self.remember.replace(enabled)
            && !enabled
            && let Some(output) = self.output.take()
        {
            self.confirm(output);
        }
    }
}

impl EditorUi {
    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }

    pub fn window(&self) -> EditorRef {
        self.window
    }

    pub fn saving(&self) -> bool {
        self.status.saving.get()
    }

    pub fn take_failure(&self) -> bool {
        self.status.failed.take()
    }

    pub fn set_remember(&self, enabled: bool) {
        self.status.set_remember(enabled);
    }

    /// Order by the user's action, even if a save completed after a later
    /// capture. A confirmed output without a source also invalidates recall.
    pub fn take_output(&self) -> Option<(Instant, Option<Source>)> {
        let output = self.status.output.take()?;
        Some((self.status.started.get()?, output))
    }

    /// Only the UI thread addresses a window. A late worker wakes the app,
    /// never a possibly recycled window number.
    pub fn poll(&self) {
        if self.status.ready.swap(false, Ordering::AcqRel) {
            self.window.poll();
        }
    }
}

pub type Opening = Job<Prepared>;

pub struct Prepared {
    decoded: Decoded,
    name: String,
    file: Option<SavedFile>,
    time: LocalTime,
    clicked: Instant,
    read: Duration,
    private: bool,
}

/// Open the raw capture directly. No original file or recoverable PNG exists.
pub fn unsaved(decoded: Decoded, time: LocalTime, clicked: Instant) -> Prepared {
    Prepared {
        decoded,
        name: capture_file_name(time, None),
        file: None,
        time,
        clicked,
        read: clicked.elapsed(),
        private: true,
    }
}

pub fn prepare(source: Source, clicked: Instant, notifier: sys::Notifier) -> io::Result<Opening> {
    Job::start(
        "shot-open",
        move || decode(source, clicked),
        move || notifier.notify(),
    )
}

// PNG density metadata describes the source screen. Extremely large or
// near-zero values would overflow annotation widths or make tools invisible.
fn image_density(dpi: Option<f32>, fallback: f32) -> f32 {
    dpi.map(|d| d / BASE_DPI)
        .filter(|s| (0.5..=8.).contains(s))
        .unwrap_or(fallback)
}

fn decode(source: Source, clicked: Instant) -> io::Result<Prepared> {
    let (decoded, name, file, time) = match source {
        Source::File(file) => {
            let decoded = file.decode();
            let name = file
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (decoded, name, Some(file), sys::local_time())
        }
        Source::Memory { png, time } => (
            decode_png(Cursor::new(png)),
            capture_file_name(time, None),
            None,
            time,
        ),
    };
    let decoded = decoded.inspect_err(|e| log!("editor: cannot read image: {:?}", e.kind()))?;
    Ok(Prepared {
        decoded,
        name,
        file,
        time,
        clicked,
        read: clicked.elapsed(),
        private: false,
    })
}

/// Opens a decoded image in a new editor window on the monitor under the cursor.
pub fn open(prepared: Prepared, context: Context) -> Option<EditorUi> {
    let Prepared {
        decoded,
        name,
        file,
        time,
        clicked,
        read,
        private,
    } = prepared;
    let Decoded {
        width,
        height,
        data,
        dpi,
    } = decoded;
    let image = Pixmap::from_vec(data, IntSize::from_wh(width, height)?)?;

    let monitors = sys::monitors();
    let (x, y) = sys::cursor_pos();
    let cursor = Point::new(x, y);
    let monitor = monitors.iter().min_by_key(|m| m.rect.distance_sq(cursor))?;
    let scale = monitor.scale;
    let work = monitor.work;
    let (w, h) = view::content_size(
        (width, height),
        (work.width as u32, work.height as u32),
        scale,
    );
    let client = Rect::new(
        work.x + (work.width - w as i32) / 2,
        work.y + (work.height - h as i32) / 2,
        w as i32,
        h as i32,
    );
    let image_scale = image_density(dpi, scale);
    let now = Instant::now();
    let open = Open {
        image,
        image_scale,
        name,
        has_file: file.is_some(),
        window: (w, h),
        scale,
        dark: context.dark,
        destination: context.destination,
        os: OS,
    };
    let editor = if private {
        Editor::new_private(open, now)
    } else {
        Editor::new(open, now)
    };
    let title = editor.title();
    let status = Rc::new(Status::default());
    status.set_remember(context.remember);
    let session = Session {
        editor,
        clipboard: context.clipboard,
        notifier: context.notifier,
        status: status.clone(),
        dragged: None,
        saving: Saving::default(),
        export: None,
        closing: false,
        output: Output {
            file,
            dir: context.out_dir,
            time,
            dpi: image_scale * BASE_DPI,
        },
        scratch: Vec::new(),
        title: title.clone(),
        opened: Some((clicked, read)),
    };
    match EditorWindow::open(
        &title,
        client,
        scale,
        context.dark,
        context.follow_system,
        private,
        Box::new(session),
    ) {
        Ok(window) => Some(EditorUi { window, status }),
        Err(e) => {
            log!("editor window (private={private}): {e}");
            None
        }
    }
}

/// One editor window's state.
struct Session {
    editor: Editor,
    clipboard: Rc<Clipboard>,
    notifier: sys::Notifier,
    status: Rc<Status>,
    /// Only confirmed by the OS when DragEnded reports a successful drop.
    dragged: Option<DragFile>,
    output: Output,
    saving: Saving,
    export: Option<Export>,
    closing: bool,
    /// Canvas memory kept between frames: fresh memory costs its zeroing on every frame.
    scratch: Vec<u8>,
    title: String,
    /// For the log of the first frame: when the editor was asked for, and how long reading the
    /// image took.
    opened: Option<(Instant, std::time::Duration)>,
}

impl EditorHandler for Session {
    fn event(&mut self, window: &mut EditorWindow, event: WindowEvent) {
        if self.closing {
            return;
        }
        let now = Instant::now();
        let mut whole = false;
        match event {
            // While the output is being committed, the document is read-only.
            // Still repaint/reflow the window and service the worker's completion.
            _ if self.status.saving.get()
                && !matches!(
                    event,
                    WindowEvent::Input(Input::Resize { .. } | Input::Theme { .. })
                        | WindowEvent::Timer
                ) => {}
            WindowEvent::Input(input) => {
                whole = matches!(input, Input::Resize { .. });
                if matches!(
                    input,
                    Input::Key {
                        key: Key::Escape,
                        ..
                    }
                ) {
                    self.export = None;
                }
                if matches!(input, Input::Blur | Input::Down { .. } | Input::Up { .. })
                    && let Some(export) = &mut self.export
                {
                    export.release();
                    if matches!(input, Input::Blur) {
                        self.editor.handle(Input::DragEnded { dropped: false }, now);
                    }
                }
                if matches!(input, Input::Close) {
                    // Finish any ongoing drawing gesture so a failed save can be undone.
                    self.editor.handle(Input::Blur, now);
                }
                self.editor.handle(input, now);
            }
            WindowEvent::Paste(text) => self.editor.insert_text(&text, now),
            WindowEvent::Timer => self.editor.tick(now),
            WindowEvent::DragEnded(result) => {
                let dropped = match result {
                    Ok((dropped, how)) => {
                        let what = if dropped { "dropped" } else { "dropped off" };
                        log!("editor: drag {what} ({how})");
                        dropped
                    }
                    Err(e) => {
                        log!("editor: drag failed: {e}");
                        false
                    }
                };
                if let Some(file) = self.dragged.take() {
                    let output = file.finish(dropped);
                    if dropped {
                        self.status.confirm(output);
                    }
                }
                self.editor.handle(Input::DragEnded { dropped }, now);
            }
        }
        let mut rendered = None;
        for request in self.editor.take_requests() {
            if self.closing || self.status.saving.get() {
                break;
            }
            match request {
                Request::CopyText(text) => {
                    if self.clipboard.set_text(&text).is_err() {
                        self.editor.failed(NO_CLIPBOARD, Instant::now());
                    }
                }
                Request::EnsureFileAndClose { copy } => {
                    rendered = self.finish(window, Some(WriteMode::Ensure), copy);
                }
                Request::SaveAndClose { file, copy } => {
                    rendered = self.finish(window, file.then_some(WriteMode::Save), copy);
                }
                Request::SaveCopyAndClose => {
                    rendered = self.finish(window, Some(WriteMode::Copy), false);
                }
                Request::Close => self.close(window),
                Request::DragFile => {
                    let gesture = window.drag_gesture();
                    if gesture.is_none() {
                        self.editor.handle(Input::DragEnded { dropped: false }, now);
                    }
                    self.start_export(window, gesture);
                }
            }
        }
        self.progress(window, rendered);
        if self.closing {
            return;
        }
        window.set_typing(self.editor.typing() && !self.status.saving.get());
        #[cfg(target_os = "macos")]
        window.set_edited(self.editor.dirty());
        self.draw(window, whole);
        let saving = self.status.saving.get();
        let exporting = self.export.as_ref().is_some_and(Export::preparing);
        let title = if self.saving.remembering() {
            format!("Подготовка снимка… — {}", self.editor.title())
        } else if saving {
            format!("Сохранение… — {}", self.editor.title())
        } else if exporting {
            format!("Подготовка файла… — {}", self.editor.title())
        } else {
            self.editor.title()
        };
        if title != self.title {
            window.set_title(&title);
            self.title = title;
        }
        window.set_cursor(if saving {
            shot_core::editor::Cursor::Arrow
        } else {
            self.editor.cursor()
        });
        // The notifier normally wakes us immediately. Retry only while there
        // is work, including a save waiting for a slot or a missed wakeup.
        let retry = match self.saving {
            Saving::Queued { .. } => Some(Duration::from_millis(50)),
            _ if saving || exporting => Some(Duration::from_millis(250)),
            _ => None,
        };
        let redraw = self
            .editor
            .next_deadline()
            .map(|t| t.saturating_duration_since(Instant::now()));
        let expire = self.export.as_ref().and_then(Export::expires_in);
        window.set_timer(redraw.into_iter().chain(retry).chain(expire).min());
        if let Some((clicked, decoded)) = self.opened.take() {
            let (w, h) = window.size();
            log!(
                "editor: {w}x{h}, image read {:.1} ms, first frame {:.1} ms",
                ms(decoded),
                ms(clicked.elapsed())
            );
        }
    }
}

impl Session {
    fn wake(&self) -> impl FnOnce() + Send + 'static + use<> {
        let ready = self.status.ready.clone();
        let notifier = self.notifier.clone();
        move || {
            ready.store(true, Ordering::Release);
            notifier.notify();
        }
    }

    fn close(&mut self, window: &EditorWindow) {
        self.closing = true;
        self.export = None;
        window.close();
    }

    fn failed(&mut self, reason: &'static str) {
        self.status.failed.set(true);
        self.editor.failed(reason, Instant::now());
    }

    fn finish(
        &mut self,
        window: &EditorWindow,
        mode: Option<WriteMode>,
        copy: bool,
    ) -> Option<Arc<Pixmap>> {
        if self.export.take().is_some() {
            self.editor
                .handle(Input::DragEnded { dropped: false }, Instant::now());
        }
        self.status.started.set(Some(Instant::now()));
        // Clipboard ownership is a UI operation. Do it now, in user request
        // order: a slow volume must never cause us to overwrite a later copy.
        let rendered = copy.then(|| self.editor.snapshot().render());
        if let Some(image) = &rendered
            && !self.copy(image)
        {
            self.failed(NO_CLIPBOARD);
            return None;
        }
        let mode = match mode {
            Some(mode) => mode,
            None if copy && !self.editor.dirty() && self.output.file.is_some() => {
                self.status
                    .confirm(self.output.file.clone().map(Source::File));
                self.close(window);
                return None;
            }
            None if copy && self.status.remember.get() => WriteMode::Remember,
            None => {
                if copy {
                    self.status.confirm(None);
                }
                self.close(window);
                return None;
            }
        };
        if self.saving.begin(mode) {
            self.status.saving.set(true);
        }
        rendered
    }

    fn progress(&mut self, window: &EditorWindow, rendered: Option<Arc<Pixmap>>) {
        if self.closing {
            return;
        }
        if self.status.saving.get() {
            let wake = self.wake();
            if let Some(result) = self.saving.poll(&self.output, &self.editor, rendered, wake) {
                self.status.saving.set(false);
                match result {
                    Ok(output) => {
                        self.status.confirm(output);
                        self.close(window);
                    }
                    Err(e) => {
                        log!("editor: not saved: {:?}", e.kind());
                        self.failed(failure_reason(&e));
                    }
                }
                // A fallback timer can run inside AppKit's wait. Give the app
                // a turn to finish or cancel a pending quit even in that case.
                self.notifier.notify();
            }
        } else if let Some(mut export) = self.export.take() {
            let active = export.active();
            let gesture = if active { window.drag_gesture() } else { None };
            let started = export.started;
            match export.poll(
                &self.editor,
                gesture,
                self.status.remember.get(),
                self.wake(),
            ) {
                ExportStep::Pending => self.export = Some(export),
                ExportStep::Obsolete => self.cancel_drag(active),
                ExportStep::Failed(e) => self.export_failed(e, active),
                ExportStep::Start(file) => {
                    window.drag_file(&file.path, file.thumbnail.as_ref().map(view_of));
                    self.dragged = Some(file);
                    log!("editor: drag ready in {:.1} ms", ms(started.elapsed()));
                }
                ExportStep::MakeCopy => {
                    self.cancel_drag(active);
                    self.start_export(window, None);
                }
                ExportStep::Retry => {
                    self.cancel_drag(active);
                    self.export = Some(export);
                    self.editor.drag_ready(Instant::now());
                }
            }
        }
    }

    fn start_export(&mut self, window: &EditorWindow, gesture: Option<u64>) {
        if gesture.is_some() {
            self.status.started.set(Some(Instant::now()));
        }
        if let Some(export) = &mut self.export
            && export.retry(&self.editor, gesture)
        {
            return;
        }
        self.export = None;
        match Export::start(
            &self.editor,
            self.output.clone(),
            gesture,
            window.scale(),
            self.wake(),
        ) {
            Ok(export) => self.export = Some(export),
            Err(e) => self.export_failed(e, gesture.is_some()),
        }
    }

    fn cancel_drag(&mut self, active: bool) {
        if active {
            self.editor
                .handle(Input::DragEnded { dropped: false }, Instant::now());
        }
    }

    fn export_failed(&mut self, e: io::Error, active: bool) {
        log!("editor: export failed: {:?}", e.kind());
        self.cancel_drag(active);
        let reason = if e.kind() == io::ErrorKind::WouldBlock {
            "дождитесь подготовки других файлов"
        } else {
            failure_reason(&e)
        };
        self.editor.failed(reason, Instant::now());
    }

    /// Puts `image` on the clipboard; false when that failed.
    fn copy(&self, image: &Pixmap) -> bool {
        match self.clipboard.set_image(view_of(image), self.output.dpi) {
            Ok(()) => true,
            Err(e) => {
                log!("editor: clipboard failed: {e}");
                false
            }
        }
    }

    /// Draws the window's changed parts, or all of it, into the window's back buffer and shows
    /// them.
    fn draw(&mut self, window: &mut EditorWindow, whole: bool) {
        let (w, h) = window.size();
        let all = Rect::new(0, 0, w as i32, h as i32);
        let damage = self.editor.take_damage();
        let damage = if whole { vec![all] } else { damage };
        for r in damage {
            let Some(r) = r.intersect(&all) else {
                continue;
            };
            // The editor draws a margin of `EDGE` around the part, which is not shown: shapes
            // that cross the part's edge come out the same as in a whole frame.
            let area = r.inflate(EDGE);
            let mut data = std::mem::take(&mut self.scratch);
            data.resize(area.area() as usize * 4, 0);
            let Some(mut canvas) = IntSize::from_wh(area.width as u32, area.height as u32)
                .and_then(|size| Pixmap::from_vec(data, size))
            else {
                continue;
            };
            self.editor.render(&mut canvas, area);
            if let Some(back) = window.canvas() {
                let row = area.width as usize * 4;
                let src = canvas.data();
                for y in 0..r.height as usize {
                    let from = (y + EDGE as usize) * row + EDGE as usize * 4;
                    let to = (r.y as usize + y) * back.stride + r.x as usize * 4;
                    let len = r.width as usize * 4;
                    // The editor leaves the X byte as it comes, mostly 0. macOS shows the
                    // buffer as BGRA, where that is alpha: everything but the image would be
                    // see-through. Windows ignores the byte.
                    let dst = back.data[to..to + len].as_chunks_mut::<4>().0;
                    for (d, s) in dst.iter_mut().zip(src[from..from + len].as_chunks::<4>().0) {
                        *d = [s[0], s[1], s[2], 255];
                    }
                }
            }
            self.scratch = canvas.take();
            window.present(r);
        }
    }
}

/// Writes `image` over `file`, or into a new file in `dir` when there is none.
fn save(
    image: &Pixmap,
    file: Option<&SavedFile>,
    dir: &Path,
    time: LocalTime,
    dpi: f32,
) -> io::Result<Option<Source>> {
    let t0 = Instant::now();
    let view = view_of(image);
    let write_new = |folder: &Path| {
        save_captures(folder, time, &[(view, dpi)])
            .pop()
            .unwrap_or_else(|| Err(io::Error::other("nothing saved")))
    };
    let path = if let Some(file) = file {
        match replace_capture(&file.path, view, dpi, file.stamp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && !file.current() => {
                log!("editor: original changed, saving a separate copy");
                write_new(file.path.parent().unwrap_or(dir))?
            }
            other => {
                other?;
                file.path.clone()
            }
        }
    } else {
        write_new(dir)?
    };
    log!(
        "editor: saved ({}x{}) in {:.1} ms",
        image.width(),
        image.height(),
        ms(t0.elapsed())
    );
    // The write has committed. If the file vanished before we could stamp
    // it, do not report a failed write or silently retry under another name.
    Ok(SavedFile::read(path).ok().map(Source::File))
}

// Only prune exports we marked, never old loose files or arbitrary directory contents.
const MARKER: &str = ".shot-export-v1";

fn cleanup(dir: &Path, keep: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_prefix("drag-v1-")) else {
            continue;
        };
        if !id.split('-').all(|v| v.parse::<u128>().is_ok())
            || id.split('-').count() != 3
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let marker = entry.path().join(MARKER);
        let Ok(meta) = std::fs::symlink_metadata(&marker) else {
            continue;
        };
        if !meta.is_file()
            || meta.len() > 256
            || !meta
                .modified()
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age >= keep))
        {
            continue;
        }
        let Ok(name) = std::fs::read_to_string(&marker) else {
            continue;
        };
        if !valid_export(&name) {
            continue;
        }
        let path = entry.path().join(name);
        if let Ok(file) = std::fs::symlink_metadata(&path)
            && (!file.is_file() || std::fs::remove_file(path).is_err())
        {
            continue;
        }
        let _ = std::fs::remove_file(marker);
        let _ = std::fs::remove_dir(entry.path());
    }
}

fn valid_export(name: &str) -> bool {
    name.strip_prefix("Shot ")
        .and_then(|n| n.strip_suffix(".png"))
        .is_some_and(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || b" -()".contains(&b))
        })
}

pub fn clean_exports() {
    cleanup(&std::env::temp_dir().join("Shot"), DRAG_KEEP);
}

fn reserve(dir: &Path, name: &str) -> io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !valid_export(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let unique = dir.join(format!(
        "drag-v1-{stamp}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(dir)?;
    std::fs::create_dir(&unique)?;
    use std::io::Write;
    File::create_new(unique.join(MARKER))?.write_all(name.as_bytes())?;
    Ok(unique.join(name))
}

fn drag_temp_path(name: &str) -> io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("Shot");
    cleanup(&dir, DRAG_KEEP);
    reserve(&dir, name)
}

/// Abandoned drag. Never delete a replacement or a file without our matching marker.
fn discard_drag(file: SavedFile) {
    let Some(dir) = file.path.parent() else {
        return;
    };
    let marker = dir.join(MARKER);
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() <= 256)
        && let Ok(name) = std::fs::read_to_string(&marker)
        && valid_export(&name)
        && file.path == dir.join(name)
        && file.current()
        && std::fs::remove_file(&file.path).is_ok()
    {
        let _ = std::fs::remove_file(marker);
        let _ = std::fs::remove_dir(dir);
    }
}

/// Writes pre-encoded PNG `bytes` for a drag out of the window as `name` in the system's
/// temporary folder, dropping older temporary copies; returns the file.
pub(crate) fn write_bytes_for_drag(png: &[u8], name: &str) -> io::Result<PathBuf> {
    let path = drag_temp_path(name)?;
    replace_bytes(&path, png)?;
    Ok(path)
}

/// A result of the editor as the clipboard and PNG take it: opaque BGRA rows.
pub(crate) fn view_of(image: &Pixmap) -> BgrxView<'_> {
    BgrxView {
        width: image.width(),
        height: image.height(),
        stride: image.width() as usize * 4,
        data: image.data(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    pub(super) fn scratch() -> PathBuf {
        use std::sync::atomic::AtomicU64;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "shot-drag-test-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn turning_off_retention_clears_pending_memory_but_still_reports_a_confirmed_output() {
        let status = Status::default();
        let memory = || Source::Memory {
            png: vec![1; 8].into(),
            time: sys::local_time(),
        };
        assert!(status.output.take().is_none());
        status.set_remember(true);
        status.confirm(Some(memory()));
        status.set_remember(false);
        assert!(matches!(status.output.take(), Some(None)));
        // A late worker result is subject to the same setting.
        status.confirm(Some(memory()));
        assert!(matches!(status.output.take(), Some(None)));
        status.set_remember(true);
        status.confirm(Some(memory()));
        assert!(matches!(
            status.output.take(),
            Some(Some(Source::Memory { .. }))
        ));
        assert!(status.output.take().is_none());
    }

    #[test]
    fn invalid_or_extreme_source_densities_use_the_display_scale() {
        for dpi in [
            None,
            Some(0.),
            Some(f32::NAN),
            Some(f32::INFINITY),
            Some(0.0254),
            Some(109_000_000.),
        ] {
            assert_eq!(image_density(dpi, 1.25), 1.25);
        }
        for scale in [0.5, 1., 1.25, 2., 4., 8.] {
            assert_eq!(image_density(Some(scale * BASE_DPI), 1.5), scale);
        }
    }

    #[test]
    fn private_open_keeps_the_raw_pixels_without_an_output_reference() {
        let data = vec![1, 2, 3, 255];
        let ptr = data.as_ptr();
        let decoded = Decoded {
            width: 1,
            height: 1,
            dpi: Some(144.0),
            data,
        };
        let prepared = unsaved(decoded, sys::local_time(), Instant::now());
        assert!(prepared.private && prepared.file.is_none());
        assert_eq!(prepared.decoded.data.as_ptr(), ptr);
    }

    #[test]
    fn cancelling_drag_discards_only_its_own_unchanged_temporary_file() {
        let dir = scratch();
        let name = "Shot 2026-10-22 17-03-15.png";
        for changed in [false, true] {
            let path = reserve(&dir, name).unwrap();
            fs::write(&path, b"shot").unwrap();
            let file = SavedFile::read(path.clone()).unwrap();
            if changed {
                fs::write(&path, b"different contents").unwrap();
            }
            discard_drag(file);
            assert_eq!(path.exists(), changed);
            assert_eq!(path.parent().unwrap().exists(), changed);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drag_paths_preserve_names_and_clean_only_marked_exports() {
        let dir = scratch();
        let name = "Shot 2026-10-22 17-03-15 (2).png";
        let a = reserve(&dir, name).unwrap();
        let b = reserve(&dir, name).unwrap();
        assert_ne!(a, b);
        assert!(reserve(&dir, "../escape.png").is_err());
        let other = a.with_file_name("other.png");
        for path in [&a, &b, &other, &dir.join(name)] {
            fs::write(path, b"x").unwrap();
        }
        cleanup(&dir, DRAG_KEEP);
        assert!(a.exists() && b.exists());
        cleanup(&dir, Duration::ZERO);
        assert!(!a.exists() && !b.exists());
        assert!(other.exists() && dir.join(name).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn external_change_saves_a_new_sibling() {
        let dir = scratch();
        let path = dir.join("original.png");
        fs::write(&path, b"old").unwrap();
        let file = SavedFile::read(path.clone()).unwrap();
        fs::write(&path, b"external edit").unwrap();
        assert!(file.decode().is_err());
        save(
            &Pixmap::new(2, 2).unwrap(),
            Some(&file),
            &dir,
            sys::local_time(),
            96.0,
        )
        .unwrap();
        assert_eq!(fs::read(path).unwrap(), b"external edit");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
