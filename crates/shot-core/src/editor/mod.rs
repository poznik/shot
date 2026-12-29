//! The editor (`docs/design/editor.md`, SPEC §3.3): annotations over a capture, drawn here and
//! shown by the platform in an ordinary window. The platform passes in input, the clock and the
//! window's size; it gets back the parts of the window to redraw, the cursor, and what to do:
//! copy, save, drag the result out as a file, close.

mod backdrop;
mod caption;
pub mod chrome;
mod crop;
pub mod history;
pub mod objects;
pub mod render;
pub mod view;

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::mem::{discriminant, take};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use self::backdrop::Backdrop;
use self::caption::Writing;
pub use self::caption::{Caption, TextStyle};
use self::chrome::{Button, Sprite, Toolbar, ToolbarState};
use self::history::History;
use self::objects::{Axis, Counting, Handle, Object, Pt, Shape, Width, constrain, next_counter};
use self::view::View;
use crate::canvas;
use crate::geom::{Point, Rect};
use crate::hotkey::Os;
use crate::icons::Icon;
use crate::image::BgrxMut;
use crate::settings::Destination;
use crate::theme::{FADE_MS, Palette};

const TOOLTIP_DELAY: Duration = Duration::from_millis(500);
const NOTICE: Duration = Duration::from_secs(2);
const NOTICE_ERROR: Duration = Duration::from_secs(5);
const FADE: Duration = Duration::from_millis(FADE_MS);
/// How far from the edge of [`Editor::render`]'s canvas its antialiasing may be off: the platform
/// draws a part of the window with this margin around it, and shows the part only.
pub const EDGE: i32 = 2;
/// A frame of a fade.
const FRAME: Duration = Duration::from_millis(16);
/// How far from an object a click still hits it, logical px.
const HIT_SLACK: f32 = 4.0;
/// A drawing shorter than this, logical px, was a click: it is dropped.
const MIN_DRAG: f32 = 3.0;
const NUDGE: f32 = 1.0;
const NUDGE_SHIFT: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    Select,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Counter(Counting),
    Text,
    Redact,
    Crop,
}

/// What the editor opens with.
pub struct Open {
    /// Opaque BGRA, as `image::decode_png` reads it.
    pub image: Pixmap,
    /// The scale of the monitor the capture came from: annotation sizes are tokens times this.
    pub image_scale: f32,
    /// The window title: the file name.
    pub name: String,
    /// The capture is in a file that saving overwrites.
    pub has_file: bool,
    /// The content size in physical px, and the scale of its monitor.
    pub window: (u32, u32),
    pub scale: f32,
    pub dark: bool,
    /// Where `Enter` puts the result.
    pub destination: Destination,
    pub os: Os,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// A Unicode scalar from the active keyboard layout or a text paste, while typing.
    Text(char),
    Move {
        x: f32,
        y: f32,
        shift: bool,
    },
    Down {
        x: f32,
        y: f32,
        shift: bool,
    },
    Up {
        x: f32,
        y: f32,
        shift: bool,
    },
    /// The cursor left the window.
    Leave,
    /// The wheel or the trackpad moves the content by (`dx`, `dy`) window px.
    Scroll {
        dx: f32,
        dy: f32,
    },
    /// `Ctrl` + wheel or a pinch: `steps` zoom steps in (positive) or out around (`x`, `y`).
    Zoom {
        x: f32,
        y: f32,
        steps: i32,
    },
    /// `ctrl` is `Cmd` on macOS.
    Key {
        key: Key,
        ctrl: bool,
        shift: bool,
    },
    KeyUp {
        key: Key,
        shift: bool,
    },
    Resize {
        width: u32,
        height: u32,
        scale: f32,
    },
    Theme {
        dark: bool,
    },
    /// The window's close button.
    Close,
    /// The window lost the keyboard focus or the mouse capture.
    Blur,
    /// The drag that [`Request::DragFile`] started is over; `dropped` when a target took the file.
    DragEnded {
        dropped: bool,
    },
}

/// Keys by their place on a US keyboard, whatever the layout: letters lowercase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Delete,
    Backspace,
    Left,
    Right,
    Up,
    Down,
    Enter,
    Escape,
    Space,
    Shift,
}

/// Why copying failed, for [`Editor::failed`].
pub const NO_CLIPBOARD: &str = "буфер обмена недоступен";

/// What the platform has to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Binding Ctrl+C while selecting a substring. Keep the editor open.
    CopyText(String),
    /// The image has not changed but the user explicitly requested a file.
    /// Verify the original still exists and matches before closing.
    EnsureFileAndClose { copy: bool },
    /// Put [`Editor::result`] on the clipboard if `copy`, write it over the file (into a new one
    /// when there is none) if `file`, and close the window; call [`Editor::failed`] instead of
    /// closing when either fails.
    SaveAndClose { file: bool, copy: bool },
    /// Write a new PNG without changing the original or the clipboard.
    SaveCopyAndClose,
    /// Close without writing. In a private session this discards unconfirmed edits.
    Close,
    /// Drag the result out of the window as a file, as from a file manager, while the mouse button
    /// is still down; send [`Input::DragEnded`] when the drag is over. A drag that does not start
    /// ends with the button's release, as any press.
    DragFile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Arrow,
    Crosshair,
    Move,
    Resize(Axis),
    Grab,
    Grabbing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Notice {
    /// Not copied or not saved, and why: `нет доступа к папке`.
    Failed(&'static str),
    /// The drag-out button was clicked, not dragged.
    DragHint,
    /// The button was released before the file for the drag was ready.
    DragReady,
    TextLimit,
    FinishText,
}

/// All editor commands affect at most one object. Keep only the inverse
/// operation and the previous selection, including an object's exact z-order.
#[derive(Debug)]
enum Edit {
    Insert(Object),
    Remove,
    Replace(Object),
    Crop(Rect),
}

#[derive(Debug)]
struct Change {
    index: usize,
    edit: Edit,
    selected: Option<usize>,
}

impl Change {
    fn apply(
        self,
        objects: &mut Vec<Object>,
        selected: &mut Option<usize>,
        view: &mut View,
    ) -> Self {
        let index = self.index;
        let edit = match self.edit {
            Edit::Crop(rect) => {
                let previous = view.crop();
                view.set_crop(rect);
                Edit::Crop(previous)
            }
            Edit::Insert(o) => {
                objects.insert(index, o);
                Edit::Remove
            }
            Edit::Remove => Edit::Insert(objects.remove(index)),
            Edit::Replace(o) => Edit::Replace(std::mem::replace(&mut objects[index], o)),
        };
        Self {
            index,
            edit,
            selected: std::mem::replace(selected, self.selected),
        }
    }
}

/// What a press started.
#[derive(Debug)]
enum Drag {
    None,
    /// Extend the selection inside the caption under edit.
    Text,
    /// Only a preview until button-up. The view and history still describe the old crop.
    Crop {
        start: Pt,
        first: Rect,
        rect: Rect,
    },
    /// Drawing object `index` from `start`.
    Draw {
        index: usize,
        start: Pt,
        /// Preserve all source pixels touched at press time, even across a zoom or resize.
        first: Option<Rect>,
        before: Change,
    },
    /// Moving object `index`, grabbed at image point `grab`. `created`: a counter just placed.
    Move {
        index: usize,
        grab: Pt,
        original: Object,
        before: Change,
        created: bool,
    },
    Handle {
        index: usize,
        handle: Handle,
        grab: Pt,
        point: Pt,
        original: Object,
        before: Change,
    },
    Pan {
        last: (f32, f32),
    },
    Button(Button),
    ZoomLabel,
    /// The drag-out button, pressed at `from`; `started` once it asked for the file's drag.
    Out {
        from: (f32, f32),
        started: bool,
    },
}

/// What lies under the cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    /// The toolbar: a control or its background.
    Toolbar(Option<Button>),
    ZoomLabel,
    DragOut,
    Handle(Handle, Pt),
    Object(usize),
    Canvas,
}

/// A sprite of chrome where it is in the window, and the state it shows.
struct Placed {
    key: u64,
    sprite: Sprite,
    /// The piece's top-left corner in window px.
    at: Point,
}

impl Placed {
    fn rect(&self) -> Rect {
        self.sprite.rect_at(self.at)
    }
}

/// Rebuilds the sprite in `slot` when `key` changed; `None` removes it.
fn keep(
    slot: &mut Option<Placed>,
    key: Option<u64>,
    build: impl FnOnce() -> Option<(Sprite, Point)>,
) {
    match key {
        None => *slot = None,
        Some(k) if slot.as_ref().is_some_and(|p| p.key == k) => {}
        Some(k) => *slot = build().map(|(sprite, at)| Placed { key: k, sprite, at }),
    }
}

fn hash(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

fn hash_object(o: &Object, h: &mut impl Hasher) {
    discriminant(&o.shape).hash(h);
    let points = match o.shape {
        Shape::Line { a, b }
        | Shape::Arrow { a, b }
        | Shape::Rect { a, b }
        | Shape::Redact { a, b }
        | Shape::Ellipse { a, b } => [a, b],
        Shape::Counter { at, counting, n } => {
            (counting, n).hash(h);
            [at, at]
        }
        Shape::Text(ref caption) => {
            (&caption.text, caption.style).hash(h);
            [caption.at, caption.at]
        }
    };
    for p in points {
        (p.x.to_bits(), p.y.to_bits()).hash(h);
    }
    (o.color, o.width).hash(h);
}

struct NoticeState {
    notice: Notice,
    since: Instant,
    until: Instant,
}

/// A part of the window and what it shows: when either changes, the part is redrawn.
#[derive(Clone, Copy, PartialEq)]
struct Visual {
    id: u32,
    rect: Rect,
    key: u64,
}

/// Immutable input for one output operation. A worker can flatten the annotations
/// without holding the editor or copying the base image on the window thread.
#[derive(Clone)]
pub struct Snapshot {
    image: Arc<Pixmap>,
    objects: Arc<[Object]>,
    k: f32,
    crop: Rect,
}

impl Snapshot {
    pub fn render(&self) -> Arc<Pixmap> {
        if self.objects.is_empty() && self.crop == crop::full(&self.image) {
            self.image.clone()
        } else {
            Arc::new(render::flatten_crop(
                &self.image,
                &self.objects,
                self.k,
                self.crop,
            ))
        }
    }

    /// A delayed export remains valid across view changes, but never edits.
    pub fn matches(&self, editor: &Editor) -> bool {
        Arc::ptr_eq(&self.image, &editor.image)
            && self.crop == editor.view.crop()
            && self.objects.as_ref() == editor.objects
    }
}

pub struct Editor {
    image: Arc<Pixmap>,
    k: f32,
    name: String,
    has_file: bool,
    private: bool,
    destination: Destination,
    os: Os,
    palette: &'static Palette,
    view: View,
    toolbar: Toolbar,

    objects: Vec<Object>,
    selected: Option<usize>,
    hovered: Option<usize>,
    tool: Tool,
    /// What `N` picks.
    counting: Counting,
    color: usize,
    redact_color: usize,
    width: Width,
    history: History<Change>,
    writing: Option<Writing>,
    text_style: TextStyle,

    drag: Drag,
    pointer: Option<(f32, f32)>,
    /// The view in which the current gesture last received a physical pointer
    /// position. Re-centering or zooming alone must not change its source pixels.
    pointer_view: View,
    shift: bool,
    space: bool,
    hover_button: Option<Button>,
    zoom_hover: bool,
    drag_hover: bool,
    /// The control under the cursor, since when, and whether a press hid its tooltip.
    tip: Option<(Button, Instant, bool)>,
    notice: Option<NoticeState>,
    requests: Vec<Request>,

    now: Instant,
    backdrop: Option<(u64, Backdrop)>,
    toolbar_base: Option<(u64, Sprite)>,
    toolbar_sprite: Option<Placed>,
    tooltip_sprite: Option<Placed>,
    zoom_sprite: Option<Placed>,
    drag_sprite: Option<Placed>,
    enter_sprite: Option<Placed>,
    notice_sprite: Option<Placed>,
    notice_alpha: u8,
    visuals: Vec<Visual>,
    damage: Vec<Rect>,
}

impl Editor {
    pub fn new(open: Open, now: Instant) -> Self {
        Self::open(open, now, false)
    }

    /// A capture awaiting explicit output. Closing discards it even if it has edits.
    pub fn new_private(open: Open, now: Instant) -> Self {
        Self::open(open, now, true)
    }

    pub fn is_private(&self) -> bool {
        self.private
    }

    fn open(open: Open, now: Instant, private: bool) -> Self {
        let size = (open.image.width(), open.image.height());
        let view = View::new(size, open.window, open.scale);
        let mut editor = Self {
            image: Arc::new(open.image),
            k: open.image_scale,
            name: open.name,
            has_file: open.has_file && !private,
            private,
            destination: open.destination,
            os: open.os,
            palette: Palette::of(open.dark),
            toolbar: Toolbar::at(open.window, open.scale),
            view,
            objects: Vec::new(),
            selected: None,
            hovered: None,
            tool: if private { Tool::Redact } else { Tool::Arrow },
            counting: Counting::Numbers,
            color: 0,
            redact_color: 6,
            width: Width::M,
            history: History::default(),
            writing: None,
            text_style: TextStyle::default(),
            drag: Drag::None,
            pointer: None,
            pointer_view: view,
            shift: false,
            space: false,
            hover_button: None,
            zoom_hover: false,
            drag_hover: false,
            tip: None,
            notice: None,
            requests: Vec::new(),
            now,
            backdrop: None,
            toolbar_base: None,
            toolbar_sprite: None,
            tooltip_sprite: None,
            zoom_sprite: None,
            drag_sprite: None,
            enter_sprite: None,
            notice_sprite: None,
            notice_alpha: 0,
            visuals: Vec::new(),
            damage: Vec::new(),
        };
        editor.refresh(now);
        editor
    }

    pub fn window(&self) -> (u32, u32) {
        self.view.window()
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Bounds of a currently visible toolbar control, in window pixels.
    pub fn button_rect(&self, button: Button) -> Rect {
        self.toolbar.button_rect(button)
    }

    /// While true, send printable input, including spaces, as [`Input::Text`].
    pub fn typing(&self) -> bool {
        self.writing.is_some()
    }

    fn enter_hint(&self) -> &'static str {
        if self.private {
            if self.typing() {
                return "Сначала правки · Enter — принять текст";
            }
            return match self.destination {
                Destination::Clipboard => "Сначала правки · Enter — в буфер · Esc — отмена",
                Destination::File => "Сначала правки · Enter — в файл · Esc — отмена",
                Destination::Both => "Сначала правки · Enter — в файл и буфер · Esc — отмена",
            };
        }
        if self.typing() {
            return "Enter — принять текст";
        }
        match self.destination {
            Destination::Clipboard => "Enter — в буфер и закрыть",
            Destination::File => "Enter — в файл и закрыть",
            Destination::Both => "Enter — в файл и буфер, затем закрыть",
        }
    }

    /// Reveal the image when the pointer reaches the hint.
    fn visible_hint(&self) -> Option<&Placed> {
        self.enter_sprite.as_ref().filter(|hint| {
            self.notice.is_none()
                && self
                    .pointer
                    .is_none_or(|(x, y)| !hint.rect().contains(x as i32, y as i32))
        })
    }

    pub fn objects(&self) -> &[Object] {
        &self.objects
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn zoom(&self) -> f32 {
        self.view.zoom()
    }

    /// There are edits: copying or saving them closes the window, so the file never has any.
    pub fn dirty(&self) -> bool {
        if self.view.crop() != crop::full(&self.image) {
            return true;
        }
        if self.objects.len() == 1 && self.typing() {
            return self
                .selected_caption()
                .is_some_and(|c| !c.text.trim().is_empty());
        }
        !self.objects.is_empty()
    }

    /// The window title: the file name, with `*` before it on Windows while there are unsaved
    /// edits (macOS shows them with `setDocumentEdited`).
    pub fn title(&self) -> String {
        let title = if self.private {
            format!("Сначала правки — {}", self.name)
        } else if self.os == Os::Windows && self.dirty() {
            format!("* {}", self.name)
        } else {
            self.name.clone()
        };
        let r = self.view.crop();
        if r != crop::full(&self.image) {
            format!("{title} — {} × {}", r.width, r.height)
        } else {
            title
        }
    }

    /// The image with the annotations drawn into it: what is copied and saved.
    pub fn result(&self) -> Pixmap {
        render::flatten_crop(&self.image, &self.objects, self.k, self.view.crop())
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            image: self.image.clone(),
            objects: self.objects.as_slice().into(),
            k: self.k,
            crop: self.view.crop(),
        }
    }

    pub fn drag_ready(&mut self, now: Instant) {
        self.show(Notice::DragReady, now);
    }

    pub fn take_requests(&mut self) -> Vec<Request> {
        take(&mut self.requests)
    }

    /// The parts of the window to redraw since the last call: inside the window, apart.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        let (w, h) = self.window();
        let whole = Rect::new(0, 0, w as i32, h as i32);
        merge(take(&mut self.damage))
            .into_iter()
            .filter_map(|r| r.intersect(&whole))
            .collect()
    }

    /// [`Request::SaveAndClose`] or [`Request::DragFile`] failed: the window stays open.
    pub fn failed(&mut self, reason: &'static str, now: Instant) {
        self.show(Notice::Failed(reason), now);
    }

    fn show(&mut self, notice: Notice, now: Instant) {
        let shown = if matches!(notice, Notice::Failed(_)) {
            NOTICE_ERROR
        } else {
            NOTICE
        };
        self.notice = Some(NoticeState {
            notice,
            since: now,
            until: now + shown,
        });
        self.refresh(now);
    }

    /// When [`Editor::tick`] has to run next: a tooltip to show, a notice to fade.
    pub fn next_deadline(&self) -> Option<Instant> {
        let tip = self
            .tip
            .filter(|&(b, since, hidden)| {
                !hidden && self.now < since + TOOLTIP_DELAY && b.tooltip(self.os).is_some()
            })
            .map(|(_, since, _)| since + TOOLTIP_DELAY);
        let notice = self.notice.as_ref().map(|n| {
            let fading = self.now < n.since + FADE || self.now >= n.until - FADE;
            if fading {
                (self.now + FRAME).min(n.until)
            } else {
                n.until - FADE
            }
        });
        [tip, notice].into_iter().flatten().min()
    }

    pub fn tick(&mut self, now: Instant) {
        self.refresh(now);
    }

    pub fn handle(&mut self, input: Input, now: Instant) {
        let previous_crop = self.crop_preview();
        match input {
            Input::Text(c) => {
                if self.typing() {
                    self.insert_text(c.encode_utf8(&mut [0; 4]), now);
                }
                return;
            }
            Input::Move { x, y, shift } => {
                self.update_pointer(x, y, shift);
                self.on_move(x, y, now);
                // Only a physical move while the button is down can confirm a file drag.
                // A zoom, resize, key or release may also call on_move.
                if let Drag::Out {
                    from,
                    started: false,
                } = self.drag
                    && (x - from.0).abs().max((y - from.1).abs()) >= MIN_DRAG * self.scale()
                {
                    self.drag = Drag::Out {
                        from,
                        started: true,
                    };
                    self.requests.push(Request::DragFile);
                }
            }
            Input::Down { x, y, shift } => {
                self.update_pointer(x, y, shift);
                self.on_down(x, y, now);
            }
            Input::Up { x, y, shift } => {
                self.update_pointer(x, y, shift);
                self.on_up(x, y, now);
            }
            Input::Leave => {
                if matches!(self.drag, Drag::None) {
                    self.pointer = None;
                    self.hover_button = None;
                    self.zoom_hover = false;
                    self.drag_hover = false;
                    self.hovered = None;
                    self.tip = None;
                }
            }
            Input::Scroll { dx, dy } => {
                if self.view.scrolls() {
                    self.view.scroll(dx, dy);
                    self.follow_pointer(now);
                }
            }
            Input::Zoom { x, y, steps } => {
                self.view.zoom_steps(steps, x, y);
                self.follow_pointer(now);
            }
            Input::Key { key, ctrl, shift } => {
                self.shift = shift;
                self.on_key(key, ctrl, shift, now);
            }
            Input::KeyUp { key, shift } => {
                self.shift = shift;
                if key == Key::Space {
                    self.space = false;
                }
                if key == Key::Shift {
                    self.follow_pointer(now);
                }
            }
            Input::Resize {
                width,
                height,
                scale,
            } => {
                self.view.resize((width, height), scale);
                self.toolbar = Toolbar::at((width, height), scale);
                self.follow_pointer(now);
            }
            Input::Theme { dark } => self.palette = Palette::of(dark),
            Input::Close => self.close(),
            Input::Blur => {
                self.space = false;
                if matches!(self.drag, Drag::Out { started: true, .. }) {
                    // A file drag in progress ends with DragEnded: a drop on the desktop takes
                    // the focus before the drag reports it.
                } else if matches!(
                    self.drag,
                    Drag::Out { .. } | Drag::Button(_) | Drag::ZoomLabel
                ) {
                    // Losing capture is neither a click nor a release.
                    self.drag = Drag::None;
                } else if let Some((x, y)) = self.pointer
                    && !matches!(self.drag, Drag::None)
                {
                    self.on_up(x, y, now);
                }
            }
            Input::DragEnded { dropped } => {
                if matches!(self.drag, Drag::Out { .. }) {
                    self.drag = Drag::None;
                    self.follow_pointer(now);
                }
                // The file went where it was meant to: the window's work is done.
                if dropped {
                    self.close();
                }
            }
        }
        self.damage_crop(previous_crop);
        self.refresh(now);
    }

    fn update_pointer(&mut self, x: f32, y: f32, shift: bool) {
        if self.pointer != Some((x, y)) || matches!(self.drag, Drag::None) {
            if self.pointer_view != self.view
                && let Some((px, py)) = self.pointer
                && let Drag::Move { grab, .. } | Drag::Handle { grab, .. } = &mut self.drag
            {
                // A move or resize is relative to the grabbed point. Preserve
                // the accumulated displacement and apply only the new motion
                // in the new view, even when it arrives with button-up.
                let delta = self.pointer_view.to_image(px, py) - *grab;
                *grab = self.view.to_image(px, py) - delta;
            }
            self.pointer_view = self.view;
        }
        self.pointer = Some((x, y));
        self.shift = shift;
    }

    /// Hover follows the current view. An active gesture uses the last pointer sample.
    fn follow_pointer(&mut self, now: Instant) {
        if let Some((x, y)) = self.pointer {
            self.on_move(x, y, now);
        }
    }

    fn before_edit(&self, index: usize) -> Change {
        Change {
            index,
            edit: Edit::Replace(self.objects[index].clone()),
            selected: self.selected,
        }
    }

    fn before_insert(&self) -> Change {
        Change {
            index: self.objects.len(),
            edit: Edit::Remove,
            selected: self.selected,
        }
    }

    fn restore(&mut self, change: Change) {
        change.apply(&mut self.objects, &mut self.selected, &mut self.view);
        self.hovered = None;
    }

    fn scale(&self) -> f32 {
        self.view.scale()
    }

    fn clamp_to_image(&self, p: Pt) -> Pt {
        let r = self.view.crop();
        Pt::new(
            p.x.clamp(r.x as f32, r.right() as f32),
            p.y.clamp(r.y as f32, r.bottom() as f32),
        )
    }

    fn zoom_percent(&self) -> u32 {
        (self.view.zoom() * 100.0).round() as u32
    }

    fn target(&self, x: f32, y: f32) -> Target {
        let (xi, yi) = (x.floor() as i32, y.floor() as i32);
        if let Some(hit) = self.toolbar.hit(xi, yi) {
            return Target::Toolbar(hit);
        }
        let s = self.scale();
        if chrome::zoom_label_rect(self.window(), s, self.zoom_percent()).contains(xi, yi) {
            return Target::ZoomLabel;
        }
        if chrome::drag_out_rect(self.window(), s).contains(xi, yi) {
            return Target::DragOut;
        }
        if let Some(i) = self.selected
            && !self.typing()
        {
            let reach = render::handle_reach(s);
            let nearest = self.objects[i]
                .handles_at(self.k)
                .into_iter()
                .filter(|&(_, p)| self.clamp_to_image(p) == p)
                .map(|(h, p)| {
                    let (hx, hy) = self.view.to_window(p);
                    (h, p, (hx - x).abs().max((hy - y).abs()))
                })
                .filter(|&(_, _, d)| d <= reach)
                .min_by(|a, b| a.2.total_cmp(&b.2));
            if let Some((h, p, _)) = nearest {
                return Target::Handle(h, p);
            }
        }
        if matches!(self.tool, Tool::Select | Tool::Text) && self.view.shown().contains(xi, yi) {
            let p = self.view.to_image(x, y);
            let slack = HIT_SLACK * s * self.view.image_per_window();
            if let Some(i) = (0..self.objects.len()).rev().find(|&i| {
                (self.tool == Tool::Select || matches!(self.objects[i].shape, Shape::Text(_)))
                    && self.objects[i].hit(p, self.k, slack)
            }) {
                return Target::Object(i);
            }
            // Inside a rectangle or an ellipse: what lies in it is hit first, by the pass above,
            // and of nested shapes the smallest wins.
            if self.tool == Tool::Select
                && let Some((i, _)) = (0..self.objects.len())
                    .rev()
                    .filter_map(|i| Some((i, self.objects[i].encloses(p)?)))
                    .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                return Target::Object(i);
            }
        }
        Target::Canvas
    }

    fn on_move(&mut self, x: f32, y: f32, now: Instant) {
        let target = self.target(x, y);
        self.hover_button = match target {
            Target::Toolbar(b) => b,
            _ => None,
        };
        self.zoom_hover = target == Target::ZoomLabel;
        self.drag_hover = target == Target::DragOut;
        self.tip = match (self.tip, self.hover_button) {
            (Some(tip), Some(b)) if tip.0 == b => Some(tip),
            (_, Some(b)) => Some((b, now, !matches!(self.drag, Drag::None))),
            (_, None) => None,
        };
        self.hovered = match (&self.drag, target) {
            (Drag::Move { index, .. }, _) => Some(*index),
            (Drag::None, Target::Object(i)) => Some(i),
            _ => None,
        };

        let view = self.pointer_view;
        match &self.drag {
            Drag::Text => self.extend_text_selection(view.to_image(x, y)),
            Drag::Crop { start, first, .. } => {
                let (x, y) = if self.shift {
                    view.to_window(constrain(false, *start, view.to_image(x, y)))
                } else {
                    (x, y)
                };
                self.drag = Drag::Crop {
                    start: *start,
                    first: *first,
                    rect: first.union(&crop::footprint(&view, x, y)),
                };
            }
            Drag::Pan { last } => {
                self.view.scroll(x - last.0, y - last.1);
                self.drag = Drag::Pan { last: (x, y) };
            }
            Drag::Draw {
                index,
                start,
                first,
                ..
            } => {
                let start = *start;
                let mut p = self.clamp_to_image(view.to_image(x, y));
                let o = &mut self.objects[*index];
                let line = matches!(o.shape, Shape::Line { .. } | Shape::Arrow { .. });
                if self.shift {
                    p = constrain(line, start, p);
                }
                let (a, b) = (start, p);
                o.shape = match o.shape {
                    Shape::Redact { .. } if let Some(first) = first => {
                        let (x, y) = if self.shift {
                            view.to_window(b)
                        } else {
                            (x, y)
                        };
                        let (a, b) = crop::corners(first.union(&crop::footprint(&view, x, y)));
                        Shape::Redact { a, b }
                    }
                    Shape::Line { .. } => Shape::Line { a, b },
                    Shape::Arrow { .. } => Shape::Arrow { a, b },
                    Shape::Rect { .. } => Shape::Rect { a, b },
                    Shape::Ellipse { .. } => Shape::Ellipse { a, b },
                    _ => return,
                };
            }
            Drag::Move {
                index,
                grab,
                original,
                ..
            } => {
                let mut d = view.to_image(x, y) - *grab;
                // The object's middle stays on the image, so it cannot be lost off its edge.
                let c = original.bounds(self.k).center();
                d = self.move_delta(original, c, d);
                let mut o = original.clone();
                o.translate(d);
                self.objects[*index] = o;
            }
            Drag::Handle {
                index,
                handle,
                grab,
                point,
                original,
                ..
            } => {
                let delta = view.to_image(x, y) - *grab;
                if delta == Pt::default() {
                    self.objects[*index] = original.clone();
                    return;
                }
                let mut to = self.clamp_to_image(*point + delta);
                if self.shift
                    && let Shape::Line { a, b } | Shape::Arrow { a, b } = original.shape
                {
                    let fixed = if handle.0 == 0 { b } else { a };
                    to = constrain(true, fixed, to);
                }
                self.objects[*index].drag_handle_at(original, *handle, to, self.k);
            }
            Drag::None | Drag::Button(_) | Drag::ZoomLabel | Drag::Out { .. } => {}
        }
    }

    fn on_down(&mut self, x: f32, y: f32, now: Instant) {
        if let Some(tip) = &mut self.tip {
            tip.2 = true;
        }
        if !matches!(self.drag, Drag::None) {
            return;
        }
        let target = self.target(x, y);
        if matches!(target, Target::Canvas | Target::Object(_))
            && self.tool == Tool::Text
            && !self.space
        {
            self.begin_text(x, y, target);
            if self.typing() {
                self.drag = Drag::Text;
            }
            self.on_move(x, y, now);
            return;
        }
        if !matches!(target, Target::Toolbar(_) | Target::ZoomLabel) {
            self.finish_text();
        }
        self.drag = match target {
            Target::Toolbar(None) => Drag::None,
            Target::Toolbar(Some(b)) if self.enabled(b) => Drag::Button(b),
            Target::Toolbar(Some(_)) => Drag::None,
            Target::ZoomLabel => Drag::ZoomLabel,
            Target::DragOut => Drag::Out {
                from: (x, y),
                started: false,
            },
            _ if self.space => Drag::Pan { last: (x, y) },
            Target::Handle(handle, point) => match self.selected {
                Some(index) => Drag::Handle {
                    index,
                    handle,
                    // The marker's hit area is wider than its center. Move the handle by
                    // the cursor delta, not to the location where the user grabbed it.
                    grab: self.view.to_image(x, y),
                    point,
                    original: self.objects[index].clone(),
                    before: self.before_edit(index),
                },
                None => Drag::None,
            },
            Target::Object(index) => {
                self.selected = Some(index);
                Drag::Move {
                    index,
                    grab: self.view.to_image(x, y),
                    original: self.objects[index].clone(),
                    before: self.before_edit(index),
                    created: false,
                }
            }
            Target::Canvas => self.start_drawing(x, y),
        };
        self.on_move(x, y, now);
    }

    fn start_drawing(&mut self, x: f32, y: f32) -> Drag {
        let p = self.clamp_to_image(self.view.to_image(x, y));
        let before = self.before_insert();
        let shape = match self.tool {
            Tool::Crop => {
                let first = crop::footprint(&self.view, x, y);
                return Drag::Crop {
                    start: p,
                    first,
                    rect: first,
                };
            }
            Tool::Redact => Shape::Redact { a: p, b: p },
            Tool::Select | Tool::Text => {
                self.selected = None;
                return Drag::None;
            }
            Tool::Arrow => Shape::Arrow { a: p, b: p },
            Tool::Line => Shape::Line { a: p, b: p },
            Tool::Rect => Shape::Rect { a: p, b: p },
            Tool::Ellipse => Shape::Ellipse { a: p, b: p },
            Tool::Counter(counting) => Shape::Counter {
                at: p,
                counting,
                n: next_counter(&self.objects, counting),
            },
        };
        let object = Object {
            shape,
            color: self.current_color(),
            width: self.width,
        };
        let counter = matches!(object.shape, Shape::Counter { .. });
        self.objects.push(object);
        let index = self.objects.len() - 1;
        self.selected = Some(index);
        if counter {
            // Placed at once; dragging moves it.
            Drag::Move {
                index,
                grab: p,
                original: self.objects[index].clone(),
                before,
                created: true,
            }
        } else {
            Drag::Draw {
                index,
                start: p,
                first: (self.tool == Tool::Redact).then(|| crop::footprint(&self.view, x, y)),
                before,
            }
        }
    }

    fn on_up(&mut self, x: f32, y: f32, now: Instant) {
        // The last motion can be coalesced with the release. Never initiate an
        // outgoing file drag here: it requires the button still to be down.
        if self.editing() || matches!(self.drag, Drag::Pan { .. } | Drag::Text) {
            self.on_move(x, y, now);
        }
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        let target = self.target(x, y);
        match drag {
            Drag::Crop { first, rect, .. } => {
                if first != rect {
                    self.finish_crop(rect);
                }
            }
            Drag::Draw { index, before, .. } => {
                let min =
                    MIN_DRAG * self.pointer_view.scale() * self.pointer_view.image_per_window();
                if self.objects[index].is_degenerate(min) {
                    // A click: nothing drawn, and the selection is let go.
                    self.objects.remove(index);
                    self.selected = None;
                } else {
                    self.history.record(before, None);
                }
            }
            Drag::Move {
                index,
                original,
                before,
                created,
                ..
            } => {
                if created || self.objects[index] != original {
                    self.history.record(before, None);
                }
            }
            Drag::Handle {
                index,
                original,
                before,
                ..
            } => {
                if self.objects[index] != original {
                    self.history.record(before, None);
                }
            }
            Drag::Button(b) => {
                if target == Target::Toolbar(Some(b)) {
                    self.press(b);
                }
            }
            Drag::ZoomLabel => {
                if target == Target::ZoomLabel {
                    if (self.view.zoom() - 1.0).abs() < 1e-3 {
                        self.view.fit();
                    } else {
                        self.view.actual_size();
                    }
                }
            }
            Drag::Out { started: false, .. } => {
                if target == Target::DragOut {
                    self.show(Notice::DragHint, now);
                }
            }
            Drag::Out { started: true, .. } | Drag::Pan { .. } | Drag::Text | Drag::None => {}
        }
        self.on_move(x, y, now);
    }

    fn enabled(&self, b: Button) -> bool {
        match b {
            Button::Undo => self.history.can_undo() || self.text_changed(),
            Button::Redo => self.history.can_redo() && !self.text_changed(),
            _ => true,
        }
    }

    fn press(&mut self, b: Button) {
        match b {
            Button::Tool(t) => self.set_tool(t),
            Button::Color(c) => self.set_color(c),
            Button::Width(w) => self.set_width(w),
            Button::Smaller | Button::Size | Button::Larger | Button::Outline | Button::Shadow => {
                self.text_property(b)
            }
            Button::Undo => self.undo(),
            Button::Redo => self.redo(),
            Button::Copy => self.copy_and_close(),
            Button::Save => self.save_and_close(),
            Button::SaveCopy => self.save_copy_and_close(),
            Button::Close => self.close(),
        }
    }

    fn set_tool(&mut self, tool: Tool) {
        self.finish_text();
        if matches!(tool, Tool::Crop | Tool::Redact)
            || (tool != Tool::Select && self.redacting())
            || (tool != Tool::Select && (tool == Tool::Text) != self.selected_caption().is_some())
        {
            self.selected = None;
        }
        self.tool = tool;
        if let Tool::Counter(c) = tool {
            self.counting = c;
        }
    }

    /// Changes the selected object, as one step of history.
    fn edit_selected(&mut self, change: impl FnOnce(&mut Object)) {
        let Some(i) = self.selected else { return };
        if self.typing() {
            change(&mut self.objects[i]);
            return;
        }
        let before = self.before_edit(i);
        change(&mut self.objects[i]);
        if matches!(&before.edit, Edit::Replace(o) if *o != self.objects[i]) {
            self.history.record(before, None);
        }
    }

    fn set_color(&mut self, color: usize) {
        if self.redacting() {
            self.redact_color = color;
        } else {
            self.color = color;
        }
        self.edit_selected(|o| o.color = color);
    }

    fn redacting(&self) -> bool {
        self.selected.map_or(self.tool == Tool::Redact, |i| {
            matches!(self.objects[i].shape, Shape::Redact { .. })
        })
    }

    fn current_color(&self) -> usize {
        if self.tool == Tool::Redact {
            self.redact_color
        } else {
            self.color
        }
    }

    fn move_delta(&self, object: &Object, center: Pt, delta: Pt) -> Pt {
        // A partly cropped shape can have its center outside the visible frame.
        // Grabbing it without moving must not pull the rest into the image.
        let bounds = self.view.crop();
        let (a, b) = crop::corners(bounds);
        if matches!(object.shape, Shape::Redact { .. }) {
            // Odd-sized masks have a half-pixel center. Clamp the displacement
            // itself so all four edges stay on the pixel grid, even at the edge.
            let axis = |d: f32, c: f32, lo: f32, hi: f32| {
                d.round()
                    .clamp((lo - c).ceil().min(0.), (hi - c).floor().max(0.))
            };
            return Pt::new(
                axis(delta.x, center.x, a.x, b.x),
                axis(delta.y, center.y, a.y, b.y),
            );
        }
        let p = center + delta;
        Pt::new(
            p.x.clamp(a.x.min(center.x), b.x.max(center.x)),
            p.y.clamp(a.y.min(center.y), b.y.max(center.y)),
        ) - center
    }

    fn set_width(&mut self, width: Width) {
        self.width = width;
        self.edit_selected(|o| o.width = width);
    }

    fn editing(&self) -> bool {
        matches!(
            self.drag,
            Drag::Draw { .. } | Drag::Move { .. } | Drag::Handle { .. } | Drag::Crop { .. }
        )
    }

    fn undo(&mut self) {
        self.step_history(false);
    }

    fn redo(&mut self) {
        self.step_history(true);
    }

    fn step_history(&mut self, redo: bool) {
        if !self.editing() {
            self.finish_text();
            self.history.step(redo, |change| {
                change.apply(&mut self.objects, &mut self.selected, &mut self.view)
            });
            if self.tool == Tool::Crop
                || (self.tool == Tool::Redact && !self.redacting())
                || (self.tool == Tool::Text && self.selected_caption().is_none())
            {
                self.selected = None;
            }
            self.hovered = None;
        }
    }

    /// Copies the result and closes; the edits go into the file too, when there is one.
    fn copy_and_close(&mut self) {
        self.finish_text();
        self.requests.push(Request::SaveAndClose {
            file: self.has_file && self.dirty(),
            copy: true,
        });
    }

    /// Save, also copying the result in a regular editing session.
    fn save_and_close(&mut self) {
        self.finish_text();
        self.finish_output(true, !self.private);
    }

    fn save_copy_and_close(&mut self) {
        self.finish_text();
        self.requests.push(Request::SaveCopyAndClose);
    }

    fn finish_output(&mut self, file: bool, copy: bool) {
        let request = if file && self.has_file && !self.dirty() {
            Request::EnsureFileAndClose { copy }
        } else {
            Request::SaveAndClose { file, copy }
        };
        self.requests.push(request);
    }

    /// Closing a private session always discards it. A regular session saves edits.
    fn close(&mut self) {
        if self.private {
            self.requests.clear();
            self.requests.push(Request::Close);
            return;
        }
        self.finish_text();
        if self.dirty() {
            self.save_and_close();
        } else {
            self.requests.push(Request::Close);
        }
    }

    fn on_key(&mut self, key: Key, ctrl: bool, shift: bool, now: Instant) {
        if key == Key::Escape
            && matches!(
                self.drag,
                Drag::Out { .. } | Drag::Button(_) | Drag::Pan { .. } | Drag::ZoomLabel
            )
        {
            self.drag = Drag::None;
            self.requests.retain(|r| *r != Request::DragFile);
            return;
        }
        if self.private && self.typing() && ctrl && key == Key::Char('c') {
            self.show(Notice::FinishText, now);
            return;
        }
        // A keyboard shortcut while a button is held must not publish the image
        // or switch tools underneath an in-progress gesture.
        if self.private && !matches!(self.drag, Drag::None | Drag::Text) && !self.editing() {
            return;
        }
        if self.typing() && self.text_key(key, ctrl, shift, now) {
            return;
        }
        if self.private
            && ((key == Key::Enter && (ctrl || shift)) || (key == Key::Char('c') && ctrl && shift))
        {
            return;
        }
        match key {
            Key::Shift => return self.follow_pointer(now),
            Key::Space => {
                self.space = true;
                return;
            }
            Key::Escape if self.editing() => {
                // Drops the drag in progress.
                if let Drag::Draw { before, .. }
                | Drag::Move { before, .. }
                | Drag::Handle { before, .. } = std::mem::replace(&mut self.drag, Drag::None)
                {
                    self.restore(before);
                }
                return;
            }
            _ if self.editing() => return,
            _ => {}
        }
        match (key, ctrl) {
            (Key::Escape, _) => self.close(),
            (Key::Enter, _) => {
                self.finish_output(self.destination.file(), self.destination.clipboard());
            }
            (Key::Delete | Key::Backspace, false) => {
                if let Some(i) = self.selected {
                    let before = Change {
                        index: i,
                        edit: Edit::Insert(self.objects.remove(i)),
                        selected: self.selected,
                    };
                    self.selected = None;
                    self.hovered = None;
                    self.history.record(before, None);
                }
            }
            (Key::Left | Key::Right | Key::Up | Key::Down, false) => {
                let step = if shift { NUDGE_SHIFT } else { NUDGE };
                let d = match key {
                    Key::Left => Pt::new(-step, 0.0),
                    Key::Right => Pt::new(step, 0.0),
                    Key::Up => Pt::new(0.0, -step),
                    _ => Pt::new(0.0, step),
                };
                if let Some(i) = self.selected {
                    let before = self.before_edit(i);
                    let c = self.objects[i].bounds(self.k).center();
                    let d = self.move_delta(&self.objects[i], c, d);
                    if d == Pt::default() {
                        return;
                    }
                    self.objects[i].translate(d);
                    // A run of nudges of one object is one step.
                    self.history.record(before, Some(i as u64));
                }
            }
            (Key::Char(c), true) => match c {
                'z' if shift => self.redo(),
                'z' => self.undo(),
                'y' if self.os == Os::Windows => self.redo(),
                'c' => self.copy_and_close(),
                's' if shift => self.save_copy_and_close(),
                's' => self.save_and_close(),
                '0' => self.view.fit(),
                '1' => self.view.actual_size(),
                _ => {}
            },
            (Key::Char(c), false) => match c {
                'v' => self.set_tool(Tool::Select),
                'a' => self.set_tool(Tool::Arrow),
                'l' => self.set_tool(Tool::Line),
                'r' => self.set_tool(Tool::Rect),
                'o' => self.set_tool(Tool::Ellipse),
                't' => self.set_tool(Tool::Text),
                'h' => self.set_tool(Tool::Redact),
                'c' => self.set_tool(Tool::Crop),
                'n' => {
                    let counting = match self.tool {
                        Tool::Counter(Counting::Numbers) => Counting::Letters,
                        Tool::Counter(Counting::Letters) => Counting::Numbers,
                        _ => self.counting,
                    };
                    self.set_tool(Tool::Counter(counting));
                }
                _ => {}
            },
            _ => {}
        }
        self.follow_pointer(now);
    }

    /// The cursor for where the mouse is and what it is doing.
    pub fn cursor(&self) -> Cursor {
        match &self.drag {
            Drag::Text => return Cursor::Crosshair,
            Drag::Pan { .. } => return Cursor::Grabbing,
            Drag::Draw { .. } | Drag::Crop { .. } => return Cursor::Crosshair,
            Drag::Move { created: true, .. } => return Cursor::Crosshair,
            Drag::Move { .. } => return Cursor::Move,
            Drag::Handle { index, handle, .. } => {
                return Cursor::Resize(self.objects[*index].handle_axis(*handle));
            }
            Drag::Button(_) | Drag::ZoomLabel => return Cursor::Arrow,
            Drag::Out { .. } => return Cursor::Grabbing,
            Drag::None => {}
        }
        let Some((x, y)) = self.pointer else {
            return Cursor::Arrow;
        };
        match self.target(x, y) {
            Target::Toolbar(_) | Target::ZoomLabel => Cursor::Arrow,
            Target::DragOut => Cursor::Grab,
            _ if self.space => Cursor::Grab,
            Target::Handle(h, _) => match self.selected {
                Some(i) => Cursor::Resize(self.objects[i].handle_axis(h)),
                None => Cursor::Arrow,
            },
            Target::Object(_) if self.tool == Tool::Text => Cursor::Crosshair,
            Target::Object(_) => Cursor::Move,
            Target::Canvas if self.tool == Tool::Select => Cursor::Arrow,
            Target::Canvas => Cursor::Crosshair,
        }
    }

    /// The object shows the `selection` outline in place of its halo.
    fn outlined(&self, i: usize) -> bool {
        let boxed = matches!(
            self.objects[i].shape,
            Shape::Rect { .. } | Shape::Ellipse { .. }
        );
        self.hovered == Some(i) || (self.selected == Some(i) && !boxed)
    }

    /// The selected object's handles, window px.
    fn decorations(&self) -> Option<Vec<(f32, f32)>> {
        if self.typing() {
            return None;
        }
        let o = &self.objects[self.selected?];
        Some(
            o.handles_at(self.k)
                .into_iter()
                .filter(|&(_, p)| self.clamp_to_image(p) == p)
                .map(|(_, p)| self.view.to_window(p))
                .collect(),
        )
    }

    fn decorations_visual(&self) -> Option<Visual> {
        let handles = self.decorations()?;
        let reach = render::handle_reach(self.scale()) / 2.0 + 2.0;
        let mut h = DefaultHasher::new();
        let mut bounds: Option<Rect> = None;
        let mut add = |l: f32, t: f32, r: f32, b: f32| {
            let rect = Rect::new(
                l.floor() as i32,
                t.floor() as i32,
                (r.ceil() - l.floor()) as i32 + 1,
                (b.ceil() - t.floor()) as i32 + 1,
            );
            bounds = Some(bounds.map_or(rect, |u| u.union(&rect)));
        };
        for &(x, y) in &handles {
            (x.to_bits(), y.to_bits()).hash(&mut h);
            add(x - reach, y - reach, x + reach, y + reach);
        }
        Some(Visual {
            id: 1,
            rect: bounds?,
            key: h.finish(),
        })
    }

    /// Brings the caches up to the state, and adds what changed on screen to the damage.
    fn refresh(&mut self, now: Instant) {
        self.now = now;
        if self.notice.as_ref().is_some_and(|n| now >= n.until) {
            self.notice = None;
        }
        let palette = self.palette;
        let s = self.scale();
        let window = self.window();
        let shown = self.view.shown();

        let size = (shown.width, shown.height);
        let prepared = hash((size, self.view.crop(), s.to_bits(), palette.dark));
        if self.backdrop.as_ref().is_none_or(|(k, _)| *k != prepared) {
            let backdrop = Backdrop::cropped(&self.image, self.view.crop(), size, s, palette.dark);
            self.backdrop = Some((prepared, backdrop));
        }

        self.toolbar.private = self.private;
        self.toolbar.action = if self.tool == Tool::Crop {
            Some(Tool::Crop)
        } else if self.redacting() {
            Some(Tool::Redact)
        } else {
            None
        };
        self.toolbar.text = self
            .selected_caption()
            .map(|c| c.style)
            .or_else(|| (self.tool == Tool::Text).then_some(self.text_style));
        let state = ToolbarState {
            tool: self.tool,
            color: self
                .selected
                .map_or_else(|| self.current_color(), |i| self.objects[i].color),
            width: self.selected.map_or(self.width, |i| self.objects[i].width),
            can_undo: self.enabled(Button::Undo),
            can_redo: self.enabled(Button::Redo),
            hover: self.hover_button,
            pressed: match self.drag {
                Drag::Button(b) => Some(b),
                _ => None,
            },
        };
        let common = hash((window, s.to_bits(), palette.dark));
        let toolbar = self.toolbar;
        if self.toolbar_base.as_ref().is_none_or(|(k, _)| *k != common) {
            self.toolbar_base = chrome::toolbar_base(&toolbar, palette).map(|b| (common, b));
        }
        let base = self.toolbar_base.as_ref().map(|(_, b)| b);
        keep(
            &mut self.toolbar_sprite,
            Some(hash((common, state, toolbar.text, toolbar.action))),
            || {
                let sprite = chrome::toolbar(&toolbar, base?, &state, palette);
                Some((sprite, Point::new(toolbar.rect.x, toolbar.rect.y)))
            },
        );

        let tip = self
            .tip
            .filter(|&(_, since, hidden)| !hidden && now >= since + TOOLTIP_DELAY)
            .map(|(b, ..)| b)
            .filter(|b| b.tooltip(self.os).is_some());
        let os = self.os;
        keep(
            &mut self.tooltip_sprite,
            tip.map(|b| hash((common, b))),
            || chrome::tooltip(&toolbar, tip?, os, window, palette),
        );

        let percent = self.zoom_percent();
        let zoom_hover = self.zoom_hover;
        keep(
            &mut self.zoom_sprite,
            Some(hash((common, percent, zoom_hover))),
            || {
                let r = chrome::zoom_label_rect(window, s, percent);
                chrome::zoom_label(r, s, percent, zoom_hover, palette)
                    .map(|sprite| (sprite, Point::new(r.x, r.y)))
            },
        );

        let drag_hover = self.drag_hover;
        let drag_pressed = matches!(self.drag, Drag::Out { .. });
        keep(
            &mut self.drag_sprite,
            Some(hash((common, drag_hover, drag_pressed))),
            || {
                let r = chrome::drag_out_rect(window, s);
                chrome::drag_out(r, s, drag_hover, drag_pressed, palette)
                    .map(|sprite| (sprite, Point::new(r.x, r.y)))
            },
        );

        let crop_hint = match self.drag {
            Drag::Crop { rect, .. } => Some(format!(
                "Обрезать · {} × {} пикс. · Esc — отмена",
                rect.width, rect.height
            )),
            _ => None,
        };
        let enter = crop_hint.as_deref().unwrap_or_else(|| self.enter_hint());
        keep(&mut self.enter_sprite, Some(hash((common, enter))), || {
            chrome::enter_hint(window, s, enter, palette)
        });

        let notice = self.notice.as_ref().map(|n| n.notice);
        keep(
            &mut self.notice_sprite,
            notice.map(|n| hash((common, n))),
            || {
                let (icon, icon_color, text, color) = match notice? {
                    Notice::Failed(reason) => (
                        Icon::Alert,
                        palette.danger,
                        format!("Не сохранено: {reason}"),
                        palette.danger,
                    ),
                    Notice::TextLimit => (
                        Icon::Alert,
                        palette.warning,
                        "В надписи помещается до 4096 символов".to_string(),
                        palette.text_primary,
                    ),
                    Notice::FinishText => (
                        Icon::Alert,
                        palette.warning,
                        "Сначала завершите ввод клавишей Enter".to_string(),
                        palette.text_primary,
                    ),
                    Notice::DragHint => (
                        Icon::Image,
                        palette.icon_secondary,
                        "Перетащите в папку или чат".to_string(),
                        palette.text_primary,
                    ),
                    Notice::DragReady => (
                        Icon::Image,
                        palette.icon_secondary,
                        "Файл готов. Перетащите ещё раз".to_string(),
                        palette.text_primary,
                    ),
                };
                chrome::notice(icon, icon_color, &text, color, window, s, palette)
            },
        );
        self.notice_alpha = self.notice.as_ref().map_or(0, |n| {
            let fade = FADE.as_secs_f32();
            let t_in = now.saturating_duration_since(n.since).as_secs_f32() / fade;
            let t_out = n.until.saturating_duration_since(now).as_secs_f32() / fade;
            // Sixteen levels: a fade is a few frames, and a still notice is no frame at all.
            let level = (t_in.min(t_out).min(1.0) * 16.0).round();
            (level * 255.0 / 16.0) as u8
        });

        let visuals = self.visuals();
        self.damage.extend(diff(&self.visuals, &visuals));
        self.visuals = visuals;
    }

    fn visuals(&self) -> Vec<Visual> {
        let (w, h) = self.window();
        let whole = Rect::new(0, 0, w as i32, h as i32);
        let mut v = vec![Visual {
            id: 0,
            rect: whole,
            key: hash((
                self.view.shown(),
                self.window(),
                self.backdrop.as_ref().map(|(k, _)| *k),
            )),
        }];
        let t = self.view.transform((0, 0));
        for (i, o) in self.objects.iter().enumerate() {
            if let Some(r) = render::object_rect(o, self.k, t) {
                let mut h = DefaultHasher::new();
                hash_object(o, &mut h);
                self.outlined(i).hash(&mut h);
                if self.selected == Some(i)
                    && let Some(w) = &self.writing
                {
                    (w.caret, w.selection()).hash(&mut h);
                }
                v.push(Visual {
                    id: 100 + i as u32,
                    rect: Rect::new(r.x(), r.y(), r.width() as i32, r.height() as i32),
                    key: h.finish(),
                });
            }
        }
        v.extend(self.decorations_visual());
        for (id, slot) in [
            (2, self.toolbar_sprite.as_ref()),
            (3, self.zoom_sprite.as_ref()),
            (7, self.drag_sprite.as_ref()),
            (6, self.visible_hint()),
            (4, self.tooltip_sprite.as_ref()),
        ] {
            if let Some(p) = slot {
                v.push(Visual {
                    id,
                    rect: p.rect(),
                    key: p.key,
                });
            }
        }
        if let Some(p) = &self.notice_sprite {
            v.push(Visual {
                id: 5,
                rect: p.rect(),
                key: p.key ^ self.notice_alpha as u64,
            });
        }
        v
    }

    /// Draws `region` of the window into `out`, which is the region's size: what lies there is
    /// overwritten, so `out` needs no clearing. Shapes crossing the edge of `out` may be off by
    /// a shade within [`EDGE`] px of it.
    pub fn render(&self, out: &mut Pixmap, region: Rect) {
        debug_assert_eq!(
            (out.width() as i32, out.height() as i32),
            (region.width, region.height)
        );
        let Some((_, backdrop)) = &self.backdrop else {
            return;
        };
        let shown = self.view.shown();
        let local = Rect::new(0, 0, region.width, region.height);
        let at = |p: Point| Point::new(p.x - region.x, p.y - region.y);

        backdrop.draw_image(&mut canvas_of(out), region, &self.image, shown);
        let t = self.view.transform((region.x, region.y));
        let t0 = self.view.transform((0, 0));
        for (i, o) in self.objects.iter().enumerate() {
            let visible = render::object_rect(o, self.k, t0).is_some_and(|r| {
                Rect::new(r.x(), r.y(), r.width() as i32, r.height() as i32)
                    .intersect(&region)
                    .is_some()
            });
            if visible {
                render::draw_object(out, o, self.k, t, self.outlined(i));
            }
        }
        if let (Some(w), Some(caption)) = (&self.writing, self.selected_caption()) {
            render::draw_caret(out, caption, w, self.k, t);
        }
        {
            let mut dst = canvas_of(out);
            for piece in region.subtract(&shown) {
                backdrop.draw_surround(&mut dst, region, piece, shown, self.palette);
            }
        }
        if let Some(handles) = self.decorations() {
            let s = self.scale();
            let (dx, dy) = (region.x as f32, region.y as f32);
            let points: Vec<(f32, f32)> = handles.iter().map(|&(x, y)| (x - dx, y - dy)).collect();
            render::draw_handles(out, &points, s);
        }
        let mut dst = canvas_of(out);
        self.draw_crop(&mut dst, region);
        for p in [
            self.toolbar_sprite.as_ref(),
            self.zoom_sprite.as_ref(),
            self.drag_sprite.as_ref(),
            self.visible_hint(),
            self.tooltip_sprite.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let r = p.rect();
            canvas::draw_sprite(&mut dst, &p.sprite.pixmap, at(Point::new(r.x, r.y)), local);
        }
        if let Some(p) = &self.notice_sprite {
            let r = p.rect();
            canvas::draw_sprite_faded(
                &mut dst,
                &p.sprite.pixmap,
                at(Point::new(r.x, r.y)),
                local,
                self.notice_alpha,
            );
        }
    }
}

/// A sprite-sized canvas over `out`; its alpha bytes are left as they come.
fn canvas_of(out: &mut Pixmap) -> BgrxMut<'_> {
    BgrxMut {
        width: out.width(),
        height: out.height(),
        stride: out.width() as usize * 4,
        data: out.data_mut(),
    }
}

/// What to redraw between two lists of visuals: where any part appeared, went or changed.
fn diff(old: &[Visual], new: &[Visual]) -> Vec<Rect> {
    let mut before: HashMap<u32, &Visual> = old.iter().map(|v| (v.id, v)).collect();
    let mut out = Vec::new();
    for v in new {
        match before.remove(&v.id) {
            Some(o) if *o == *v => {}
            Some(o) => {
                out.push(o.rect);
                out.push(v.rect);
            }
            None => out.push(v.rect),
        }
    }
    out.extend(before.values().map(|o| o.rect));
    merge(out)
}

/// Overlapping rects joined, so no pixel is drawn twice.
fn merge(mut rects: Vec<Rect>) -> Vec<Rect> {
    rects.retain(|r| !r.is_empty());
    let mut out: Vec<Rect> = Vec::new();
    while let Some(mut r) = rects.pop() {
        let mut i = 0;
        while i < out.len() {
            if out[i].intersect(&r).is_some() {
                r = r.union(&out.swap_remove(i));
                i = 0;
            } else {
                i += 1;
            }
        }
        out.push(r);
    }
    out
}

#[cfg(test)]
mod tests;
