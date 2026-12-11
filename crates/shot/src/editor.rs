//! The editor: `shot-core` edits and draws it, `shot-platform` gives it a window; this
//! ties both to the clipboard and to files.

use std::fs::File;
use std::io::{self, BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use shot_core::draw::{IntSize, Pixmap, thumbnail};
use shot_core::editor::{EDGE, Editor, Input, NO_CLIPBOARD, Open, Request, view};
use shot_core::geom::{Point, Rect};
use shot_core::image::{BgrxView, Decoded, decode_png};
use shot_core::naming::{LocalTime, capture_file_name, replace_bytes, replace_png, save_captures};
use shot_core::preview::failure_reason;
use shot_core::settings::Destination;
use shot_platform::sys::{self, Clipboard, EditorHandler, EditorRef, EditorWindow, WindowEvent};

use crate::app::{BASE_DPI, OS, ms};
use crate::log::log;

/// The longest side of what a drag out of the window shows, logical px.
pub(crate) const DRAG_IMAGE: f32 = 192.0;
/// How long a copy written for a drag is kept: the app it was dropped into may read it late.
const DRAG_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// A capture to open.
pub enum Source {
    /// Saved in a file, which saving overwrites.
    File(PathBuf),
    /// Only on the clipboard: kept as PNG while its card is up. Saving makes a new file.
    Memory { png: Vec<u8>, time: LocalTime },
}

/// What the editor needs from the app.
pub struct Context {
    pub clipboard: Rc<Clipboard>,
    /// Where a capture without a file is saved.
    pub out_dir: PathBuf,
    pub destination: Destination,
    pub dark: bool,
    /// The theme follows the system's.
    pub follow_system: bool,
}

/// An open editor, for the app.
pub struct EditorUi {
    window: EditorRef,
}

impl EditorUi {
    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }

    pub fn window(&self) -> EditorRef {
        self.window
    }
}

/// Opens `source` in a new editor window on the monitor under the cursor. `clicked`: when the
/// user asked for it, for the log.
pub fn open(source: Source, context: Context, clicked: Instant) -> Option<EditorUi> {
    let (decoded, name, file, time) = match source {
        Source::File(path) => {
            let decoded = File::open(&path).and_then(|f| decode_png(BufReader::new(f)));
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (decoded, name, Some(path), sys::local_time())
        }
        Source::Memory { png, time } => (
            decode_png(Cursor::new(png)),
            capture_file_name(time, None),
            None,
            time,
        ),
    };
    let decoded = match decoded {
        Ok(d) => d,
        Err(e) => {
            log!("editor: cannot read {name}: {e}");
            return None;
        }
    };
    let t_decoded = clicked.elapsed();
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
    let image_scale = dpi.map_or(scale, |d| d / BASE_DPI);
    let now = Instant::now();
    let editor = Editor::new(
        Open {
            image,
            image_scale,
            name,
            has_file: file.is_some(),
            window: (w, h),
            scale,
            dark: context.dark,
            destination: context.destination,
            os: OS,
        },
        now,
    );
    let title = editor.title();
    let session = Session {
        editor,
        clipboard: context.clipboard,
        file,
        out_dir: context.out_dir,
        time,
        dpi: image_scale * BASE_DPI,
        scratch: Vec::new(),
        title: title.clone(),
        opened: Some((clicked, t_decoded)),
    };
    match EditorWindow::open(
        &title,
        client,
        scale,
        context.dark,
        context.follow_system,
        Box::new(session),
    ) {
        Ok(window) => Some(EditorUi { window }),
        Err(e) => {
            log!("editor window: {e}");
            None
        }
    }
}

/// One editor window's state.
struct Session {
    editor: Editor,
    clipboard: Rc<Clipboard>,
    /// The file saving overwrites; `None` for a capture that was only copied.
    file: Option<PathBuf>,
    out_dir: PathBuf,
    /// When the capture was taken: names its file when it gets one.
    time: LocalTime,
    /// The density the result is saved with.
    dpi: f32,
    /// Canvas memory kept between frames: fresh memory costs its zeroing on every frame.
    scratch: Vec<u8>,
    title: String,
    /// For the log of the first frame: when the editor was asked for, and how long reading the
    /// image took.
    opened: Option<(Instant, std::time::Duration)>,
}

impl EditorHandler for Session {
    fn event(&mut self, window: &mut EditorWindow, event: WindowEvent) {
        let now = Instant::now();
        let mut whole = false;
        match event {
            WindowEvent::Input(input) => {
                whole = matches!(input, Input::Resize { .. });
                self.editor.handle(input, now);
            }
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
                self.editor.handle(Input::DragEnded { dropped }, now);
            }
        }
        for request in self.editor.take_requests() {
            self.run(window, request, now);
        }
        self.draw(window, whole);
        let title = self.editor.title();
        if title != self.title {
            window.set_title(&title);
            self.title = title;
        }
        window.set_cursor(self.editor.cursor());
        window.set_timer(
            self.editor
                .next_deadline()
                .map(|t| t.saturating_duration_since(Instant::now())),
        );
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
    fn run(&mut self, window: &EditorWindow, request: Request, now: Instant) {
        match request {
            Request::SaveAndClose { file, copy } => {
                let result = self.editor.result();
                // The window stays open with the edits when they went nowhere.
                if copy && !self.copy(&result) {
                    self.editor.failed(NO_CLIPBOARD, now);
                    return;
                }
                if file
                    && let Err(e) = save(
                        &result,
                        self.file.as_deref(),
                        &self.out_dir,
                        self.time,
                        self.dpi,
                    )
                {
                    log!("editor: not saved: {e}");
                    self.editor.failed(failure_reason(&e), now);
                    return;
                }
                window.close();
            }
            Request::Close => window.close(),
            Request::DragFile => self.drag(window, now),
        }
    }

    /// Drags the result out of the window as a file: the capture's own file when it has all the
    /// edits, or else a copy written for the drag. A drop closes the editor, which saves the edits.
    fn drag(&mut self, window: &EditorWindow, now: Instant) {
        let t0 = Instant::now();
        let result = self.editor.result();
        let path = match &self.file {
            Some(file) if !self.editor.dirty() && file.exists() => file.clone(),
            file => {
                let name = file
                    .as_ref()
                    .and_then(|f| f.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| capture_file_name(self.time, None));
                match write_for_drag(&result, &name, self.dpi) {
                    Ok(path) => path,
                    Err(e) => {
                        log!("editor: nothing to drag: {e}");
                        self.editor.handle(Input::DragEnded { dropped: false }, now);
                        self.editor.failed(failure_reason(&e), now);
                        return;
                    }
                }
            }
        };
        let view = view_of(&result);
        let k = (DRAG_IMAGE * window.scale() / view.width.max(view.height) as f32).min(1.0);
        let size = |side: u32| ((side as f32 * k).round() as u32).max(1);
        let image = thumbnail(&view, size(view.width), size(view.height));
        window.drag_file(&path, image.as_ref().map(view_of));
        log!(
            "editor: drag of {} ready in {:.1} ms",
            path.display(),
            ms(t0.elapsed())
        );
    }

    /// Puts `image` on the clipboard; false when that failed.
    fn copy(&self, image: &Pixmap) -> bool {
        match self.clipboard.set_image(view_of(image), self.dpi) {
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
    file: Option<&Path>,
    dir: &Path,
    time: LocalTime,
    dpi: f32,
) -> io::Result<()> {
    let t0 = Instant::now();
    let view = view_of(image);
    let path = match file {
        Some(path) => replace_png(path, view, dpi).map(|()| path.to_path_buf()),
        None => save_captures(dir, time, &[(view, dpi)])
            .pop()
            .unwrap_or_else(|| Err(io::Error::other("nothing saved"))),
    }?;
    log!(
        "editor: saved {} ({}x{}) in {:.1} ms",
        path.display(),
        image.width(),
        image.height(),
        ms(t0.elapsed())
    );
    Ok(())
}

/// Returns the temporary drag-out path for `name`, pruning older temporary drag files.
fn drag_temp_path(name: &str) -> io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("Shot");
    std::fs::create_dir_all(&dir)?;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let old = (entry.metadata().and_then(|m| m.modified()))
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > DRAG_KEEP));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(dir.join(name))
}

/// Writes `image` for a drag out of the window as `name` in the system's temporary folder,
/// dropping the copies of earlier drags that are past keeping; returns the file.
fn write_for_drag(image: &Pixmap, name: &str, dpi: f32) -> io::Result<PathBuf> {
    let path = drag_temp_path(name)?;
    replace_png(&path, view_of(image), dpi)?;
    Ok(path)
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
