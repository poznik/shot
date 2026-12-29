//! The editor's chrome (`docs/design/editor.md`, "Toolbar", "Tooltip", "Zoom label", "Drag-out
//! button", "Notice"): where each piece lies in the window, and each piece drawn
//! with its shadow into a sprite of its own, which the editor composes over the image.

use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

use super::objects::{Counting, SWATCHES, Width};
use super::{TextStyle, Tool};
use crate::canvas::skia_color;
use crate::draw::{self, Area};
use crate::geom::{Point, Rect};
use crate::hotkey::Os;
use crate::icons::{self, Icon};
use crate::text;
use crate::theme::{
    Color, Palette, RADIUS_MD, RADIUS_SM, SHADOW_MD, SHADOW_SM, Shadow, TYPE_BODY, TYPE_CAPTION,
    TYPE_LABEL, scaled, stroke,
};

const TOOLBAR_W: f32 = 1156.0;
const TOOLBAR_H: f32 = 44.0;
const WRAPPED_W: f32 = 633.0;
const SECOND_ROW: f32 = 38.0;
const SECOND_ROW_OFFSET: f32 = 578.0;
const TOOLBAR_TOP: f32 = 12.0;
const BUTTON: f32 = 32.0;
const COPY_BUTTON: f32 = 132.0;
const COPY_LABEL: &str = "Сохранить копию";
const CELL: f32 = 28.0;
const PAD: f32 = 6.0;
const ICON: f32 = 20.0;
const DIVIDER_H: f32 = 20.0;
/// Where each divider stands, logical px from the toolbar's left edge.
const DIVIDERS: [f32; 4] = [368.0, 633.0, 822.0, 903.0];
const SWATCH_R: f32 = 10.0;
const RING_GAP: f32 = 2.0;
const RING: f32 = 2.0;
const WIDTH_BAR: f32 = 16.0;

const TIP_GAP: f32 = 8.0;
const TIP_H: f32 = 24.0;
const TIP_PAD: f32 = 8.0;
const LABEL_INSET: f32 = 12.0;
const LABEL_H: f32 = 24.0;
const LABEL_PAD: f32 = 8.0;
const NOTICE_BOTTOM: f32 = 16.0;
const NOTICE_H: f32 = 32.0;
const NOTICE_PAD: f32 = 12.0;
const NOTICE_ICON: f32 = 16.0;
const NOTICE_GAP: f32 = 8.0;

/// A control of the toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Tool(Tool),
    Color(usize),
    Width(Width),
    Smaller,
    Size,
    Larger,
    Outline,
    Shadow,
    Undo,
    Redo,
    Copy,
    Save,
    SaveCopy,
    Close,
}

/// Every control and its left edge, logical px from the toolbar's left edge.
const BUTTONS: [(Button, f32); 32] = [
    (Button::Tool(Tool::Select), 6.0),
    (Button::Tool(Tool::Arrow), 42.0),
    (Button::Tool(Tool::Line), 78.0),
    (Button::Tool(Tool::Rect), 114.0),
    (Button::Tool(Tool::Ellipse), 150.0),
    (Button::Tool(Tool::Counter(Counting::Numbers)), 186.0),
    (Button::Tool(Tool::Counter(Counting::Letters)), 222.0),
    (Button::Tool(Tool::Text), 258.0),
    (Button::Tool(Tool::Redact), 294.0),
    (Button::Tool(Tool::Crop), 330.0),
    (Button::Color(0), 375.0),
    (Button::Color(1), 407.0),
    (Button::Color(2), 439.0),
    (Button::Color(3), 471.0),
    (Button::Color(4), 503.0),
    (Button::Color(5), 535.0),
    (Button::Color(6), 567.0),
    (Button::Color(7), 599.0),
    (Button::Width(Width::S), 646.0),
    (Button::Width(Width::M), 702.0),
    (Button::Width(Width::L), 758.0),
    (Button::Smaller, 640.0),
    (Button::Size, 676.0),
    (Button::Larger, 712.0),
    (Button::Outline, 748.0),
    (Button::Shadow, 784.0),
    (Button::Undo, 829.0),
    (Button::Redo, 865.0),
    (Button::Copy, 910.0),
    (Button::Save, 946.0),
    (Button::SaveCopy, 982.0),
    (Button::Close, 1118.0),
];

impl Button {
    fn width(self) -> f32 {
        match self {
            Button::Color(_) => CELL,
            Button::Width(_) => 52.0,
            Button::SaveCopy => COPY_BUTTON,
            _ => BUTTON,
        }
    }

    fn icon(self) -> Option<Icon> {
        Some(match self {
            Button::Tool(Tool::Select) => Icon::Select,
            Button::Tool(Tool::Arrow) => Icon::Arrow,
            Button::Tool(Tool::Line) => Icon::Line,
            Button::Tool(Tool::Rect) => Icon::Rectangle,
            Button::Tool(Tool::Ellipse) => Icon::Ellipse,
            Button::Tool(Tool::Counter(Counting::Numbers)) => Icon::CounterNumber,
            Button::Tool(Tool::Counter(Counting::Letters)) => Icon::CounterLetter,
            Button::Undo => Icon::Undo,
            Button::Redo => Icon::Redo,
            Button::Copy => Icon::Copy,
            Button::Save => Icon::Save,
            Button::Close => Icon::Close,
            _ => return None,
        })
    }

    /// The tooltip: the name and the shortcut. Colors and widths have none.
    pub fn tooltip(self, os: Os) -> Option<(&'static str, &'static str)> {
        let mac = os == Os::MacOs;
        Some(match self {
            Button::Tool(Tool::Select) => ("Выделение", "V"),
            Button::Tool(Tool::Arrow) => ("Стрелка", "A"),
            Button::Tool(Tool::Line) => ("Линия", "L"),
            Button::Tool(Tool::Rect) => ("Прямоугольник", "R"),
            Button::Tool(Tool::Ellipse) => ("Эллипс", "O"),
            Button::Tool(Tool::Counter(Counting::Numbers)) => ("Счётчик 1, 2, 3", "N"),
            Button::Tool(Tool::Counter(Counting::Letters)) => ("Счётчик A, B, C", "N"),
            Button::Tool(Tool::Text) => ("Текст", "T"),
            Button::Tool(Tool::Redact) => ("Скрыть", "H"),
            Button::Tool(Tool::Crop) => ("Обрезать", "C"),
            Button::Smaller => ("Уменьшить текст", ""),
            Button::Size => ("Сбросить размер", "24"),
            Button::Larger => ("Увеличить текст", ""),
            Button::Outline => ("Обводка", ""),
            Button::Shadow => ("Тень", ""),
            // macOS writes shortcuts with the modifier signs in its own order, as its menus do.
            Button::Undo => ("Отменить", if mac { "\u{2318}Z" } else { "Ctrl+Z" }),
            Button::Redo => (
                "Повторить",
                if mac {
                    "\u{21E7}\u{2318}Z"
                } else {
                    "Ctrl+Shift+Z"
                },
            ),
            Button::Copy => ("Копировать", if mac { "\u{2318}C" } else { "Ctrl+C" }),
            Button::Save => ("Сохранить", if mac { "\u{2318}S" } else { "Ctrl+S" }),
            Button::SaveCopy => (
                "Сохранить копию и закрыть",
                if mac { "⇧⌘S" } else { "Ctrl+Shift+S" },
            ),
            Button::Close => ("Закрыть", "Esc"),
            Button::Color(_) | Button::Width(_) => return None,
        })
    }
}

/// A piece of chrome drawn with its shadow, and where the piece's own top-left corner lies in it.
pub struct Sprite {
    pub pixmap: Pixmap,
    pub inner: Point,
}

impl Sprite {
    /// The sprite's place in the window when the piece's top-left corner is at `at`.
    pub fn rect_at(&self, at: Point) -> Rect {
        Rect::new(
            at.x - self.inner.x,
            at.y - self.inner.y,
            self.pixmap.width() as i32,
            self.pixmap.height() as i32,
        )
    }
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(skia_color(color));
    paint.anti_alias = true;
    paint
}

/// A `w` × `h` rounded panel filled with `fill`, a 1 px border inside its edge, and its shadow.
fn panel(
    w: i32,
    h: i32,
    radius: f32,
    shadow: Shadow,
    fill: Color,
    palette: &Palette,
    s: f32,
) -> Option<Sprite> {
    let radius = radius * s;
    let (mut pixmap, x, y) = draw::shadow(w as f32, h as f32, radius, shadow, palette.dark, s)?;
    let a = Area::new(x as f32, y as f32, w as f32, h as f32);
    draw::fill_round_rect(&mut pixmap, a, radius, fill);
    draw::border_inside(
        &mut pixmap,
        a,
        radius,
        stroke(1.0, s) as f32,
        palette.border_default,
    );
    Some(Sprite {
        pixmap,
        inner: Point::new(x, y),
    })
}

/// The band between circles of radius `outer` and `inner` around (`cx`, `cy`).
fn ring(pixmap: &mut Pixmap, cx: f32, cy: f32, outer: f32, inner: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, outer);
    pb.push_circle(cx, cy, inner);
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            &paint(color),
            FillRule::EvenOdd,
            Transform::identity(),
            None,
        );
    }
}

/// `text` with its line box centered vertically in a box of height `h` at `top`.
fn label(
    pixmap: &mut Pixmap,
    style: crate::text::TypeStyle,
    s: f32,
    text: &str,
    x: f32,
    (top, h): (f32, f32),
    color: Color,
) -> f32 {
    let line_top = top + ((h - style.line_height * s) / 2.0).round();
    text::draw(pixmap, style, s, text, x, line_top, &paint(color))
}

/// Where the toolbar and its controls lie in a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Toolbar {
    pub rect: Rect,
    scale: f32,
    wrapped: bool,
    pub(super) text: Option<TextStyle>,
    pub(super) action: Option<Tool>,
    pub(super) private: bool,
}

impl Toolbar {
    pub fn at(window: (u32, u32), scale: f32) -> Self {
        let wrapped = (window.0 as f32) < 900.0 * scale;
        let width = if wrapped { WRAPPED_W } else { TOOLBAR_W };
        let height = TOOLBAR_H + if wrapped { SECOND_ROW } else { 0.0 };
        // A small work area or mixed DPI may leave fewer than 960 logical px.
        // Scale the paint and the hit targets together, inside the client area.
        let s = scale.min(window.0.max(1) as f32 / (width + 12.0));
        let w = scaled(width, s);
        Self {
            rect: Rect::new(
                (window.0 as i32 - w) / 2,
                scaled(TOOLBAR_TOP, scale),
                w,
                scaled(height, s),
            ),
            scale: s,
            wrapped,
            text: None,
            action: None,
            private: false,
        }
    }

    fn controls(&self) -> impl Iterator<Item = (Button, f32)> {
        let text = self.text.is_some();
        BUTTONS.into_iter().filter(move |(b, _)| match b {
            Button::Width(_) => !text && self.action.is_none(),
            Button::Color(_) => self.action != Some(Tool::Crop),
            Button::Smaller | Button::Size | Button::Larger | Button::Outline | Button::Shadow => {
                text
            }
            _ => true,
        })
    }

    fn position(&self, x: f32) -> (f32, f32) {
        if self.wrapped && x > WRAPPED_W {
            (x - SECOND_ROW_OFFSET, SECOND_ROW)
        } else {
            (x, 0.0)
        }
    }

    /// A control's rect relative to the toolbar's top-left corner.
    fn local(&self, b: Button, x: f32) -> Rect {
        let s = self.scale;
        let (x, row) = self.position(x);
        Rect::new(
            scaled(x, s),
            scaled(PAD + row, s),
            scaled(b.width(), s),
            scaled(BUTTON, s),
        )
    }

    pub fn button_rect(&self, button: Button) -> Rect {
        self.controls()
            .find(|(b, _)| *b == button)
            .map(|(b, x)| self.local(b, x).offset(self.rect.x, self.rect.y))
            .unwrap_or_default()
    }

    /// The control under window px (`x`, `y`): `None` off the toolbar, `Some(None)` on its
    /// background.
    pub fn hit(&self, x: i32, y: i32) -> Option<Option<Button>> {
        if !self.rect.contains(x, y) {
            return None;
        }
        let (lx, ly) = (x - self.rect.x, y - self.rect.y);
        Some(
            self.controls()
                .find(|&(b, bx)| self.local(b, bx).contains(lx, ly))
                .map(|(b, _)| b),
        )
    }
}

/// What the toolbar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ToolbarState {
    pub tool: Tool,
    pub color: usize,
    pub width: Width,
    pub can_undo: bool,
    pub can_redo: bool,
    pub hover: Option<Button>,
    pub pressed: Option<Button>,
}

/// The toolbar without its controls: the panel, its shadow and the dividers. It changes with the
/// scale and the theme only, so the editor keeps it for [`toolbar`].
pub fn toolbar_base(t: &Toolbar, palette: &Palette) -> Option<Sprite> {
    let s = t.scale;
    let mut sprite = panel(
        t.rect.width,
        t.rect.height,
        RADIUS_MD,
        SHADOW_MD,
        palette.surface_base,
        palette,
        s,
    )?;
    let (ox, oy) = (sprite.inner.x, sprite.inner.y);
    let line = stroke(1.0, s);
    for x in DIVIDERS {
        if t.wrapped && x == WRAPPED_W {
            continue;
        }
        let (x, row) = t.position(x);
        let h = scaled(DIVIDER_H, s);
        let top = scaled(row + TOOLBAR_H / 2.0, s) - h / 2;
        draw::fill_round_rect(
            &mut sprite.pixmap,
            Area::new(
                (ox + scaled(x, s)) as f32,
                (oy + top) as f32,
                line as f32,
                h as f32,
            ),
            0.0,
            palette.border_default,
        );
    }
    Some(sprite)
}

/// The toolbar showing `state`, drawn over its `base`.
pub fn toolbar(t: &Toolbar, base: &Sprite, state: &ToolbarState, palette: &Palette) -> Sprite {
    let s = t.scale;
    let mut sprite = Sprite {
        pixmap: base.pixmap.clone(),
        inner: base.inner,
    };
    let (ox, oy) = (sprite.inner.x, sprite.inner.y);
    let pixmap = &mut sprite.pixmap;
    let line = stroke(1.0, s);
    for (b, x) in t.controls() {
        let r = t.local(b, x).offset(ox, oy);
        let a = Area::new(r.x as f32, r.y as f32, r.width as f32, r.height as f32);
        let hover = state.hover == Some(b);
        let pressed = state.pressed == Some(b) && hover;
        let (cx, cy) = (a.x + a.w / 2.0, a.y + a.h / 2.0);
        match b {
            Button::Color(i) => {
                let rs = SWATCH_R * s;
                let selected = state.color == i;
                if selected || hover {
                    let color = if selected {
                        palette.accent_solid
                    } else {
                        palette.border_strong
                    };
                    let inner = rs + RING_GAP * s;
                    ring(pixmap, cx, cy, inner + RING * s, inner, color);
                }
                draw::fill_circle(pixmap, cx, cy, rs, SWATCHES[i].color);
                ring(pixmap, cx, cy, rs, rs - line as f32, palette.border_strong);
            }
            Button::Width(w) => {
                let fill = if state.width == w || pressed {
                    Some(palette.fill_pressed)
                } else if hover {
                    Some(palette.fill_hover)
                } else {
                    None
                };
                if let Some(fill) = fill {
                    draw::fill_round_rect(pixmap, a, RADIUS_SM * s, fill);
                }
                let (len, h) = (WIDTH_BAR * s, (w.stroke() * s).round().max(1.0));
                let mut pb = PathBuilder::new();
                pb.move_to(cx - (len - h) / 2.0, cy);
                pb.line_to(cx + (len - h) / 2.0, cy);
                if let Some(path) = pb.finish() {
                    let stroke = Stroke {
                        width: h,
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &paint(palette.icon_primary),
                        &stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }
            _ => {
                let active = b == Button::Tool(state.tool)
                    || t.text.is_some_and(|style| {
                        (b == Button::Outline && style.outline)
                            || (b == Button::Shadow && style.shadow)
                    });
                let disabled = (b == Button::Undo && !state.can_undo)
                    || (b == Button::Redo && !state.can_redo);
                let fill = match (active, disabled) {
                    (_, true) => None,
                    (true, _) if pressed => Some(palette.accent_pressed),
                    (true, _) if hover => Some(palette.accent_hover),
                    (true, _) => Some(palette.accent_solid),
                    _ if pressed => Some(palette.fill_pressed),
                    _ if hover => Some(palette.fill_hover),
                    _ => None,
                };
                if let Some(fill) = fill {
                    draw::fill_round_rect(pixmap, a, RADIUS_SM * s, fill);
                }
                let color = if disabled {
                    palette.text_disabled
                } else if active {
                    palette.text_on_accent
                } else {
                    palette.icon_primary
                };
                if let Some(icon) = b.icon() {
                    let size = (ICON * s).round();
                    icons::draw(
                        pixmap,
                        icon,
                        (cx - size / 2.0).round(),
                        (cy - size / 2.0).round(),
                        size,
                        s,
                        color,
                    );
                } else if b == Button::Tool(Tool::Redact) {
                    for (dy, w, h) in [(-7., 16., 1.5), (-3., 20., 6.), (5.5, 16., 1.5)] {
                        draw::fill_round_rect(
                            pixmap,
                            Area::new(cx - w * s / 2., cy + dy * s, w * s, h * s),
                            s,
                            color,
                        );
                    }
                } else if b == Button::Tool(Tool::Crop) {
                    let mut pb = PathBuilder::new();
                    pb.move_to(cx - 5. * s, cy - 9. * s);
                    pb.line_to(cx - 5. * s, cy + 5. * s);
                    pb.line_to(cx + 9. * s, cy + 5. * s);
                    pb.move_to(cx - 9. * s, cy - 5. * s);
                    pb.line_to(cx + 5. * s, cy - 5. * s);
                    pb.line_to(cx + 5. * s, cy + 9. * s);
                    if let Some(path) = pb.finish() {
                        let stroke = Stroke {
                            width: 2. * s,
                            line_cap: LineCap::Round,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(
                            &path,
                            &paint(color),
                            &stroke,
                            Transform::identity(),
                            None,
                        );
                    }
                } else if b == Button::SaveCopy {
                    // This is a separate action. The adjacent download icon
                    // saves over the original, so keep its hit target distinct.
                    draw::border_inside(
                        pixmap,
                        a,
                        RADIUS_SM * s,
                        line as f32,
                        palette.border_default,
                    );
                    let left = cx - text::width(TYPE_LABEL, s, COPY_LABEL) / 2.0;
                    label(
                        pixmap,
                        TYPE_LABEL,
                        s,
                        COPY_LABEL,
                        left.round(),
                        (a.y, a.h),
                        palette.text_primary,
                    );
                } else {
                    let size = t.text.unwrap_or_default().size.to_string();
                    let (glyph, em) = match b {
                        Button::Tool(Tool::Text) => ("T", 20.0),
                        Button::Size => (size.as_str(), 13.0),
                        Button::Smaller => ("−", 20.0),
                        Button::Larger => ("+", 20.0),
                        _ => ("A", 18.0),
                    };
                    let weight = text::Weight::SemiBold;
                    let left = cx - text::advance(weight, em * s, glyph) / 2.0;
                    let baseline = cy + text::cap_height(weight, em * s) / 2.0;
                    if let Some(path) = text::outline(weight, em * s, glyph, left, baseline) {
                        if b == Button::Outline {
                            let stroke = Stroke {
                                width: s,
                                ..Stroke::default()
                            };
                            pixmap.stroke_path(
                                &path,
                                &paint(color),
                                &stroke,
                                Transform::identity(),
                                None,
                            );
                        } else {
                            if b == Button::Shadow {
                                let shadow = Color { a: 100, ..color };
                                pixmap.fill_path(
                                    &path,
                                    &paint(shadow),
                                    FillRule::Winding,
                                    Transform::from_translate(s * 2.0, s * 2.0),
                                    None,
                                );
                            }
                            pixmap.fill_path(
                                &path,
                                &paint(color),
                                FillRule::Winding,
                                Transform::identity(),
                                None,
                            );
                        }
                    }
                }
            }
        }
    }
    let action = match t.action {
        Some(Tool::Redact) => "Скрыть сплошным цветом",
        Some(Tool::Crop) => "Обрезать",
        _ => return sprite,
    };
    for (x, caption) in [(728., action), (500., "Выделите нужную область")] {
        if x == 500. && t.action != Some(Tool::Crop) {
            continue;
        }
        let (x, row) = t.position(x);
        let left = ox as f32 + x * s - text::width(TYPE_CAPTION, s, caption) / 2.;
        label(
            pixmap,
            TYPE_CAPTION,
            s,
            caption,
            left.round(),
            (oy as f32 + row * s, TOOLBAR_H * s),
            palette.text_primary,
        );
    }
    sprite
}

/// The tooltip of a toolbar control: its sprite and where its top-left corner goes, centered under
/// the control and kept inside the window.
pub fn tooltip(
    t: &Toolbar,
    button: Button,
    os: Os,
    window: (u32, u32),
    palette: &Palette,
) -> Option<(Sprite, Point)> {
    let (name, keys) = button.tooltip(os)?;
    let name = match (t.private, button) {
        (true, Button::Copy) => "Только в буфер и закрыть",
        (true, Button::Save) => "Только в файл и закрыть",
        (true, Button::Close) => "Закрыть без сохранения",
        _ => name,
    };
    let s = t.scale;
    let pad = scaled(TIP_PAD, s) as f32;
    let name_w = text::width(TYPE_CAPTION, s, name).ceil();
    let keys_w = text::width(TYPE_CAPTION, s, keys).ceil();
    let gap = if keys.is_empty() {
        0.0
    } else {
        scaled(TIP_GAP, s) as f32
    };
    let w = (2.0 * pad + name_w + gap + keys_w) as i32;
    let h = scaled(TIP_H, s);
    let mut sprite = panel(
        w,
        h,
        RADIUS_SM,
        SHADOW_SM,
        palette.surface_raised,
        palette,
        s,
    )?;
    let (ox, oy) = (sprite.inner.x as f32, sprite.inner.y as f32);
    let pen = label(
        &mut sprite.pixmap,
        TYPE_CAPTION,
        s,
        name,
        ox + pad,
        (oy, h as f32),
        palette.text_primary,
    );
    label(
        &mut sprite.pixmap,
        TYPE_CAPTION,
        s,
        keys,
        pen.ceil() + scaled(TIP_GAP, s) as f32,
        (oy, h as f32),
        palette.text_secondary,
    );
    let b = t.button_rect(button);
    let edge = scaled(4.0, s);
    let x = (b.x + b.width / 2 - w / 2).clamp(edge, (window.0 as i32 - w - edge).max(edge));
    let y = t.rect.bottom() + scaled(TIP_GAP, s);
    Some((sprite, Point::new(x, y)))
}

/// Where the zoom label lies for a zoom of `percent`.
pub fn zoom_label_rect(window: (u32, u32), s: f32, percent: u32) -> Rect {
    let w = (text::width(TYPE_LABEL, s, &format!("{percent}%")).ceil() as i32)
        + 2 * scaled(LABEL_PAD, s);
    let h = scaled(LABEL_H, s);
    let inset = scaled(LABEL_INSET, s);
    Rect::new(
        window.0 as i32 - inset - w,
        window.1 as i32 - inset - h,
        w,
        h,
    )
}

pub fn zoom_label(
    rect: Rect,
    s: f32,
    percent: u32,
    hover: bool,
    palette: &Palette,
) -> Option<Sprite> {
    let mut sprite = panel(
        rect.width,
        rect.height,
        RADIUS_SM,
        SHADOW_SM,
        palette.surface_base,
        palette,
        s,
    )?;
    let (ox, oy) = (sprite.inner.x as f32, sprite.inner.y as f32);
    if hover {
        let a = Area::new(ox, oy, rect.width as f32, rect.height as f32);
        draw::fill_round_rect(&mut sprite.pixmap, a, RADIUS_SM * s, palette.fill_hover);
    }
    label(
        &mut sprite.pixmap,
        TYPE_LABEL,
        s,
        &format!("{percent}%"),
        ox + scaled(LABEL_PAD, s) as f32,
        (oy, rect.height as f32),
        palette.text_secondary,
    );
    Some(sprite)
}

/// Keep the explanation between the two controls or on its own row if
/// the image area is too narrow. The hint never receives pointer input.
pub(super) fn enter_hint(
    window: (u32, u32),
    scale: f32,
    message: &str,
    palette: &Palette,
) -> Option<(Sprite, Point)> {
    let natural = text::width(TYPE_LABEL, 1.0, message) + 2.0 * (LABEL_PAD + LABEL_INSET);
    let s = scale.min(window.0 as f32 / natural);
    let pad = scaled(LABEL_PAD, s);
    let w = text::width(TYPE_LABEL, s, message).ceil() as i32 + 2 * pad;
    let h = scaled(LABEL_H, s);
    let drag = drag_out_rect(window, scale);
    let zoom = zoom_label_rect(window, scale, 800);
    let gap = scaled(8.0, scale);
    let left = drag.right() + gap;
    let right = zoom.x - gap - w;
    let x = (window.0 as i32 - w) / 2;
    let at = if left <= right {
        Point::new(x.clamp(left, right), drag.y)
    } else {
        Point::new(x, drag.y - gap - h)
    };
    let mut sprite = panel(w, h, RADIUS_SM, SHADOW_SM, palette.surface_base, palette, s)?;
    label(
        &mut sprite.pixmap,
        TYPE_LABEL,
        s,
        message,
        (sprite.inner.x + pad) as f32,
        (sprite.inner.y as f32, h as f32),
        palette.text_secondary,
    );
    Some((sprite, at))
}

const DRAG_TEXT: &str = "Перетащить";
const DRAG_PAD_LEFT: f32 = 6.0;
const DRAG_ICON: f32 = 16.0;
const DRAG_GAP: f32 = 6.0;

/// Where the drag-out button lies: bottom-left, across from the zoom label.
pub fn drag_out_rect(window: (u32, u32), s: f32) -> Rect {
    let w = scaled(DRAG_PAD_LEFT, s)
        + scaled(DRAG_ICON, s)
        + scaled(DRAG_GAP, s)
        + text::width(TYPE_LABEL, s, DRAG_TEXT).ceil() as i32
        + scaled(LABEL_PAD, s);
    let h = scaled(LABEL_H, s);
    let inset = scaled(LABEL_INSET, s);
    Rect::new(inset, window.1 as i32 - inset - h, w, h)
}

/// The drag-out button: the result as an object to drag where a file goes.
pub fn drag_out(
    rect: Rect,
    s: f32,
    hover: bool,
    pressed: bool,
    palette: &Palette,
) -> Option<Sprite> {
    let mut sprite = panel(
        rect.width,
        rect.height,
        RADIUS_SM,
        SHADOW_SM,
        palette.surface_base,
        palette,
        s,
    )?;
    let (ox, oy) = (sprite.inner.x, sprite.inner.y);
    let fill = if pressed {
        Some(palette.fill_pressed)
    } else if hover {
        Some(palette.fill_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        let a = Area::new(ox as f32, oy as f32, rect.width as f32, rect.height as f32);
        draw::fill_round_rect(&mut sprite.pixmap, a, RADIUS_SM * s, fill);
    }
    let icon = scaled(DRAG_ICON, s);
    let x = ox + scaled(DRAG_PAD_LEFT, s);
    icons::draw(
        &mut sprite.pixmap,
        Icon::Image,
        x as f32,
        (oy + (rect.height - icon) / 2) as f32,
        icon as f32,
        s,
        palette.icon_primary,
    );
    label(
        &mut sprite.pixmap,
        TYPE_LABEL,
        s,
        DRAG_TEXT,
        (x + icon + scaled(DRAG_GAP, s)) as f32,
        (oy as f32, rect.height as f32),
        palette.text_primary,
    );
    Some(sprite)
}

/// A notice: its sprite and where its top-left corner goes, centered above the bottom edge.
pub fn notice(
    icon: Icon,
    icon_color: Color,
    message: &str,
    color: Color,
    window: (u32, u32),
    s: f32,
    palette: &Palette,
) -> Option<(Sprite, Point)> {
    let pad = scaled(NOTICE_PAD, s);
    let icon_size = scaled(NOTICE_ICON, s);
    let gap = scaled(NOTICE_GAP, s);
    let text_w = text::width(TYPE_BODY, s, message).ceil() as i32;
    let w = 2 * pad + icon_size + gap + text_w;
    let h = scaled(NOTICE_H, s);
    let mut sprite = panel(
        w,
        h,
        RADIUS_MD,
        SHADOW_MD,
        palette.surface_raised,
        palette,
        s,
    )?;
    let (ox, oy) = (sprite.inner.x, sprite.inner.y);
    icons::draw(
        &mut sprite.pixmap,
        icon,
        (ox + pad) as f32,
        (oy + (h - icon_size) / 2) as f32,
        icon_size as f32,
        s,
        icon_color,
    );
    label(
        &mut sprite.pixmap,
        TYPE_BODY,
        s,
        message,
        (ox + pad + icon_size + gap) as f32,
        (oy as f32, h as f32),
        color,
    );
    let at = Point::new(
        (window.0 as i32 - w) / 2,
        window.1 as i32 - scaled(NOTICE_BOTTOM, s) - h,
    );
    Some((sprite, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::Hotkey;
    use crate::theme::{DARK, LIGHT};

    #[test]
    fn toolbar_layout_matches_the_design() {
        let t = Toolbar::at((1168, 600), 1.0);
        assert_eq!(t.rect, Rect::new(6, 12, 1156, 44));
        assert_eq!(
            t.button_rect(Button::Tool(Tool::Select)),
            Rect::new(12, 18, 32, 32)
        );
        assert_eq!(
            t.button_rect(Button::Color(7)),
            Rect::new(6 + 599, 18, 28, 32)
        );
        assert_eq!(t.button_rect(Button::Close).right(), 6 + 1150);
        assert_eq!(t.hit(6 + 982 + 5, 30), Some(Some(Button::SaveCopy)));
        assert_eq!(t.hit(6 + 1118 + 5, 30), Some(Some(Button::Close)));
        // Between buttons: the toolbar, no control.
        assert_eq!(t.hit(6 + 39, 30), Some(None));
        assert_eq!(t.hit(0, 30), None);
    }

    #[test]
    fn every_control_is_reachable_on_narrow_and_mixed_dpi_displays() {
        for width in [480, 580, 750, 960, 1024, 1280, 1920] {
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                for text in [None, Some(TextStyle::default())] {
                    let mut t = Toolbar::at((width, 720), scale);
                    t.text = text;
                    assert!(t.rect.x >= 0 && t.rect.right() <= width as i32);
                    let mut shown: Vec<Rect> = vec![];
                    for (b, _) in t.controls() {
                        let r = t.button_rect(b);
                        assert_eq!(t.rect.intersect(&r), Some(r), "{b:?}");
                        assert_eq!(t.hit(r.x + r.width / 2, r.y + r.height / 2), Some(Some(b)));
                        assert!(!shown.iter().any(|other| other.intersect(&r).is_some()));
                        shown.push(r);
                    }
                    assert_eq!(shown.len(), if text.is_some() { 29 } else { 27 });
                }
            }
        }
    }

    #[test]
    fn tooltips_write_shortcuts_as_the_os_does() {
        let keys = |os| {
            [Button::Undo, Button::Redo, Button::Copy, Button::Save]
                .map(|b| b.tooltip(os).unwrap().1)
        };
        assert_eq!(
            keys(Os::Windows),
            ["Ctrl+Z", "Ctrl+Shift+Z", "Ctrl+C", "Ctrl+S"]
        );
        assert_eq!(keys(Os::MacOs), ["⌘Z", "⇧⌘Z", "⌘C", "⌘S"]);
        assert_eq!(
            Button::SaveCopy.tooltip(Os::Windows).unwrap().1,
            "Ctrl+Shift+S"
        );
        assert_eq!(Button::SaveCopy.tooltip(Os::MacOs).unwrap().1, "⇧⌘S");
        // The same signs and order as the hotkey caps.
        let redo = Hotkey::parse("Cmd+Shift+Z").unwrap().display(Os::MacOs);
        assert_eq!(Button::Redo.tooltip(Os::MacOs).unwrap().1, redo);
    }

    #[test]
    fn renders_every_piece() {
        for (palette, s) in [(&LIGHT, 1.0), (&DARK, 1.5)] {
            let t = Toolbar::at((1440, 900), s);
            let state = ToolbarState {
                tool: Tool::Arrow,
                color: 0,
                width: Width::M,
                can_undo: true,
                can_redo: false,
                hover: Some(Button::Color(3)),
                pressed: None,
            };
            let base = toolbar_base(&t, palette).unwrap();
            let sprite = toolbar(&t, &base, &state, palette);
            assert!(sprite.pixmap.width() as i32 > t.rect.width);
            let (tip, at) = tooltip(&t, Button::Undo, Os::Windows, (1440, 900), palette).unwrap();
            assert!(at.y > t.rect.bottom());
            assert!(tip.pixmap.width() > 0);
            let (mac, _) = tooltip(&t, Button::Redo, Os::MacOs, (1440, 900), palette).unwrap();
            assert!(mac.pixmap.width() > 0);
            let r = zoom_label_rect((1440, 900), s, 100);
            assert!(zoom_label(r, s, 100, true, palette).is_some());
            let r = drag_out_rect((1440, 900), s);
            assert!(drag_out(r, s, true, false, palette).is_some());
            assert!(
                notice(
                    Icon::Check,
                    palette.success,
                    "Скопировано",
                    palette.text_primary,
                    (1440, 900),
                    s,
                    palette
                )
                .is_some()
            );
        }
    }

    #[test]
    fn drag_out_sits_across_from_the_zoom_label() {
        for s in [1.0, 1.25, 2.0] {
            let window = (1200, 800);
            let drag = drag_out_rect(window, s);
            let zoom = zoom_label_rect(window, s, 100);
            assert_eq!(drag.x, window.0 as i32 - zoom.right());
            assert_eq!((drag.y, drag.height), (zoom.y, zoom.height));
        }
    }
}
