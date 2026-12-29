# Editor

Forms and behavior of the editor window. Colors, type and radii are tokens from
[tokens.md](tokens.md).

Sizes are logical px at 100% scale, scaled as in [overlay-preview.md](overlay-preview.md):
lengths `round(len × s)`, strokes `max(1, round(w × s))`. Annotation sizes are image pixels; see
[tokens.md](tokens.md#annotations).

## Window

- An ordinary OS window with the system frame and title bar. The title is the file name. With
  unsaved edits: a `*` before the name on Windows, `setDocumentEdited` on macOS.
- Opens on the monitor that had the cursor, centered in its work area.
- Initial content size is the image at fit scale plus the margins below, at most 90% of the
  work area when possible, at least 960 × 600 where space permits. The user can resize to 580 × 360.
- Background `bg.canvas`.

### «Сначала правки»

The private editor opens on the captured pixels with «Скрыть» selected. The title and
the Enter hint identify the mode. No preview, clipboard write or file appears on entry.
The original stays in memory for undo. Every output uses the current crop and annotations.
On macOS use `Cmd` for `Ctrl`.

| Action | Private session |
|---|---|
| `Ctrl+C` or copy button | Copy the finished image to the clipboard and close |
| `Ctrl+S` or save button | Write the finished image to a new file and close |
| `Ctrl+Shift+S` or «Сохранить копию» | Save a separate PNG and close |
| `Enter` | Send the result to the configured destination and close |
| Successful file drag | Close after the drop without another write or copy |
| Close button, window close, app exit or idle `Esc` | Discard the capture and edits |

During text entry, `Enter` accepts the caption and `Ctrl+C` asks the user to finish
typing first, even with selected text. `Esc` during a gesture or text entry cancels
that operation and keeps the editor open. The ordinary editor's autosave rules below
apply only to captures opened outside «Сначала правки».

## Image

- Image area: 24 from the left, right and bottom content edges, 68 from the top (12 + toolbar
  44 + 12). A two-row toolbar adds 38 above the image.
- Fit: the largest scale that fits the image area, never above 100%. The image is centered in
  the image area.
- 100% means one image pixel per physical screen pixel.
- Edge: 1 px `border.default` outside the image, plus `shadow.sm`.
- Sampling: a smoothing filter below 100%; nearest neighbour at 100% and above, so pixels stay
  sharp.
- Zoom: `Ctrl` + wheel (`Cmd` on macOS) and trackpad pinch, around the cursor, through the steps
  10, 25, 33, 50, 67, 100, 150, 200, 300, 400, 800%. `Ctrl+0`: fit. `Ctrl+1`: 100%.
- When the image is larger than the image area: the wheel scrolls vertically, `Shift` + wheel
  horizontally, `Space` + drag pans with a hand cursor. The image scrolls under the toolbar.

### Crop

Choose «Обрезать» (`C`) and drag the area to keep. The excluded area dims while the
frame and pixel dimensions track the pointer. Both endpoint pixels are included.
Release applies the crop, fits the result, adds its dimensions to the window title and
returns to selection. A single-pixel click or the entire current image leaves it unchanged.

The crop is a rectangle in original image coordinates. Selection, zoom, redaction and
new annotations use the same coordinates. Objects crossing the edge are clipped.
The view and export use only the retained rectangle. A second crop can narrow it.
Each crop occupies one undo step. Undo restores the previous bounds and any objects
that were outside them.

### Zoom label

Bottom-right, 12 from the content's right and bottom edges. Height 24, padding 8 horizontal,
`radius.sm`, `surface.base`, 1 px `border.default` inside, `shadow.sm`. Text: the zoom in whole
percent, `type.label`, `text.secondary`, tabular digits. Hover adds `fill.hover`. Click switches
between fit and 100%.

### Enter hint

A non-interactive label between the drag-out button and the zoom label explains what Enter
will do in this editor. It uses the zoom label's height, padding and type. If the gap is too
narrow, it sits one row above the controls. Moving the pointer over the hint reveals the
image underneath. Notices temporarily replace the hint.

| State | Hint |
|---|---|
| Clipboard | Enter — в буфер и закрыть |
| File | Enter — в файл и закрыть |
| Both | Enter — в файл и буфер, затем закрыть |
| Editing text | Enter — принять текст |

### Drag-out button

Bottom-left, across from the zoom label: 12 from the content's left and bottom edges, the label's
height 24, `radius.sm`, `surface.base`, 1 px `border.default` inside, `shadow.sm`. Padding 6 left,
8 right; the `image` icon at 16 in `icon.primary`, 6 gap, «Перетащить» in `type.label`,
`text.primary`. Hover adds `fill.hover`, a press `fill.pressed`.

Dragging it is dragging a file out of Explorer / Finder: the drag starts once the pointer moves
3 px from the press and shows a thumbnail of the result, at most 192 on its longer side, above
the cursor. A drop on a folder or the desktop copies the file there; a drop on a chat sends it.
The drag uses the capture's file while it is current and has every edit. Otherwise each drag
gets a separate `<temp>/Shot/drag-v1-<id>/<name>.png`. At startup and before a temporary
export, Shot checks its own marked copies for removal after 24 hours. A canceled drag
releases its temporary copy. A drop copies the file and closes the editor. In a regular
session it also saves unsaved edits. A
drag dropped off nowhere leaves it open. A click without a drag shows its notice.

File preparation and thumbnail rendering run in the background. The title shows
«Подготовка файла…» while the export is pending. The OS drag starts only if the original
press is still held. Only motion while pressed can request an export. An early release
during encoding leaves the prepared PNG in memory for a retry with unchanged content.
Writing a temporary file requires a live gesture. A previously checked original must be
checked again or replaced by a private copy for that gesture. «Сначала правки» always
uses the rendered result.

## Toolbar

Floating, centered horizontally, 12 below the content top. 1156 × 44, `surface.base`, `radius.md`,
1 px `border.default` inside, `shadow.md`, padding 6. Text controls replace the width controls
in place. The other controls stay put when switching tools. The toolbar scales down to fit
the window. Below 900 logical px it wraps after the colors and measures 633 × 82 before scaling.

Groups run left to right, separated by a 1 × 20 `border.default` divider with 6 on each side.

| Group | Content | Size |
|---|---|---|
| Tools | `select` V, `arrow` A, `line` L, `rectangle` R, `ellipse` O, `counter-number` N, `counter-letter` N, `text` T, `redact` H, `crop` C | 10 × 32, gap 4 |
| Colors | The 8 annotation colors | 8 cells 28 × 32, gap 4 |
| Width | S, M, L | 3 × 52, gap 4, padding 6 |
| Text instead of width | Smaller, size, larger, outline, shadow | 5 × 32, gap 4 |
| History | `undo`, `redo` | 2 × 32, gap 4 |
| Output | `copy`, `save`, «Сохранить копию», `close` | 32, 32, 132, 32, gap 4 |

- `N` picks the counter; pressed again, it switches between 1, 2, 3 and A, B, C.
- «Скрыть» replaces widths with an opaque fill label. «Обрезать» replaces both
  colors and widths with instructions.
- Color cell: a 20 circle with a 1 px `border.strong` outline inside its edge.
- Width button: a 16-long bar, 2 / 4 / 8 high, round ends, `icon.primary`.
- «Сохранить копию» uses `type.label` and an inset `border.default` outline. Its border
  separates it from the adjacent save icon, which can overwrite the original.
- Color and width apply to the next object of the current tool and to the selected object.
  While an object is selected, the toolbar shows its color and width or text style.

### Button states

| State | Tool and action buttons | Color cell | Width button |
|---|---|---|---|
| Default | Transparent, `icon.primary` | Outline only | Transparent |
| Hover | `fill.hover` | 2 gap + 2 ring `border.strong` | `fill.hover` |
| Pressed | `fill.pressed` | — | `fill.pressed` |
| Active / selected | `accent.solid`, icon `text.on-accent` | 2 gap + 2 ring `accent.solid` (28 outer) | `fill.pressed` |
| Active + hover | `accent.hover` | — | — |
| Active + pressed | `accent.pressed` | — | — |
| Disabled | Icon `text.disabled` | — | — |
| Keyboard focus | 2 px `focus.ring`, offset 2 | Same | Same |

The gap around a selected or hovered color cell is `surface.base`. Undo and redo are disabled
when there is nothing to undo or redo.

### Tooltip

Shown after 500 ms of hover, 8 below the toolbar's bottom edge, centered on the button; hidden on
press or when the cursor leaves. Height 24, padding 8 horizontal, `radius.sm`, `surface.raised`,
1 px `border.default` inside, `shadow.sm`. The name in `type.caption` `text.primary`, then 8, then
the shortcut in `text.secondary`: `Стрелка  A`, `Отменить  Ctrl+Z`. On macOS the shortcut is
written with the modifier signs in the system's order, as macOS menus and the hotkey caps
write it: `Отменить  ⌘Z`, `Повторить  ⇧⌘Z`.

Names: Выделение, Стрелка, Линия, Прямоугольник, Эллипс, Счётчик 1, 2, 3, Счётчик A, B, C, Текст,
Скрыть, Обрезать, Уменьшить текст, Сбросить размер, Увеличить текст, Обводка, Тень,
Отменить, Повторить, Копировать, Сохранить, Сохранить копию и закрыть, Закрыть.

## Objects

| | S | M | L |
|---|---|---|---|
| Stroke `w` | 2 | 4 | 8 |
| Arrowhead length `L` | 16 | 22 | 34 |
| Counter diameter `d` | 22 | 28 | 36 |
| Counter glyph, Inter Semi Bold | 12 | 15 | 19 |
| Halo, each side | 1 | 1 | 1 |

- **Line**: from press to release, round caps.
- **Arrow**: one filled shape, a polygon grown by `w/4`: round at its convex corners, sharp at
  the two concave ones. The polygon runs from the tail (a point) to the neck, `0.68 L` back from
  the tip, where it is `w` wide, so the painted shaft widens from `w/2` at the tail to `1.5w`. At
  the neck the head's back edges sweep out and back to the barbs, `L = 3w + 10` back from the tip
  and `L/2` from the axis; from the barbs its sides run to the tip at the end point. A head longer
  than the arrow shrinks to it.
- **Rectangle**: the drag rect, stroke centered on its edge, round joins, no fill.
- **Ellipse**: inscribed in the drag rect, stroke centered on its edge, no fill.
- **Counter**: centered on the click. A filled circle of diameter `d` in the annotation color,
  the glyph in the counter-glyph color from tokens.md, centered, tabular digits. One or two
  characters sit in the circle; three or more make a capsule of height `d` and width
  `text width + d/2`.
- **Numbering**: the next counter is the largest of its kind on the image plus one; digits and
  letters count separately. Deleting does not renumber. After Z comes AA.
- **Shift** while drawing: lines and arrows snap to 15° steps, a rectangle becomes a square, an
  ellipse a circle.
- **Halo**: every object's halo is the same geometry stroked 2 px wider (filled parts stay
  filled). Draw all halo parts of one object opaque into a separate layer, then blend that layer
  at the halo alpha, so overlapping parts do not get darker. The arrow's halo is its polygon
  grown by `w/4 + 1`.

### Redaction

Choose «Скрыть» (`H`) and drag over the sensitive pixels, including both endpoints.
The result is a solid rectangle with an independent color, initially the dark swatch.
Its eight handles and selection outline appear only in the editor. Select with `V` to
move, resize, recolor or delete it. Mask edges and movement snap to source pixels.
Each edit supports undo and redo. Rendering overwrites all four channels, including
alpha 255, across every covered row. There is no edge blending, border or shadow.
The flattened image contains no hidden layer.

### Text

- Choose `T` and click the image to start a caption. Click existing text with `T` to edit
  it. The caret is placed at the nearest character boundary. Drag the pointer or use
  `Shift` with the arrows to select a range. `Ctrl+A` selects the whole caption, `Ctrl+C`
  with selected text copies just that range and keeps the editor open. `Ctrl+V` pastes
  plain text, normalizing line endings. The caption holds up to 4096 characters.
- `Enter` accepts the current text. `Shift+Enter` adds a line. `Esc` cancels this edit.
  Changing tools, clicking elsewhere or exporting accepts the edit. A blank new caption
  is discarded. Clearing an existing caption deletes it when the edit is accepted.
- The default is Inter Semi Bold at 24, line height 1.25 em. The embedded font supports
  Cyrillic and Latin. The size buttons change it by 2 from 8 to 256, and clicking the
  number restores 24. A selected caption has a lower-right resize handle and a thin
  outline in the selection color. Use `V` to move it like any other object.
- Two independent switches control the contrasting outline (on by default) and the
  blurred black shadow (off by default). The outline uses the color of the counter glyph
  on the same swatch. All sizes scale with the capture density and the editor zoom.
  The caret, selection and handles stay out of the exported pixels.
- Each typing session is one undo step. The history stores up to 512 inverse edits and
  shares unchanged caption strings. No editable data is stored in the PNG.

## Hover and selection

Colors are the theme-independent `selection` and `selection.handle-fill` from
[tokens.md](tokens.md#selection).

- **Hover** (select tool): the object's halo is replaced by a 1 px `selection` outline (the same
  halo geometry, opaque).
- **Selected line or arrow**: the outline plus two handles at the end points.
- **Selected rectangle or ellipse**: the halo stays, plus 8 handles at the drag rect's corners
  and edge midpoints. No box: on a rectangle it would run inside the stroke.
- **Selected counter**: the outline only; its size comes from the width.
- **Handle**: a circle of diameter 10, `selection.handle-fill` with a 2 px `selection` ring
  inside its edge. Hit area 20 × 20. Handles keep their size at any zoom.
- A drawing tool always draws; the new object is selected at once. The selected object's handles
  work under any tool. To select another object, use the select tool.
- Cursors: crosshair while drawing; move over an object with the select tool; a resize cursor in
  the handle's direction over a handle; hand while panning. Over the drag-out button, an open hand;
  a closed one while it is pressed or dragged.

## Keys

`Ctrl` is `Cmd` on macOS.

| Input | Action |
|---|---|
| `V` `A` `L` `R` `O` `N` `T` `H` `C` | Tools outside text entry. `N` again switches the counter mode |
| `Del`, `Backspace` | Delete the selected object |
| Arrow keys | Move the selected object by 1 px; with `Shift`, by 10 |
| `Ctrl+Z` | Undo |
| `Ctrl+Shift+Z`, and `Ctrl+Y` on Windows | Redo |
| `Ctrl+C` | Copy the result and close; the edits go into the capture's file, if it has one |
| `Ctrl+S` | Save over the same file (a capture without one gets a new file), copy and close |
| `Ctrl+Shift+S` | Save a separate PNG and close. Leave the clipboard and original file unchanged |
| `Enter` | Save per the destination setting and close |
| `Esc` | Close; unsaved edits are saved first, as by `Ctrl+S` |
| `Ctrl+0`, `Ctrl+1` | Fit, 100% |

## Notice

One notice at a time; a new one replaces the old. Bottom center, 16 above the content's bottom
edge. Height 32, padding 12 horizontal, `radius.md`, `surface.raised`, 1 px `border.default`
inside, `shadow.md`. A 16 icon, 8 gap, text in `type.body`. Shown for 2 s (an error for 5 s), with
the 120 ms fade.

| After | Icon | Text | Text color |
|---|---|---|---|
| Save failed | `alert`, `danger` | Не сохранено: нет доступа к папке | `danger` |
| Copy failed | `alert`, `danger` | Не сохранено: буфер обмена недоступен | `danger` |
| A click on the drag-out button | `image`, `icon.secondary` | Перетащите в папку или чат | `text.primary` |
| The mouse was released before the file was ready | `image`, `icon.secondary` | Файл готов. Перетащите ещё раз | `text.primary` |

## Unsaved edits in a regular session

No dialog: edits are never dropped. Every way of closing the window with unsaved edits — `Esc`,
the toolbar's close button, the window's own close button, `Выход` in the tray menu — does what
`Ctrl+S` does: save over the file (a capture without one gets a new file), copy, close. When the
save or the copy fails, the window stays open with the edits and shows the failure notice; `Выход`
then leaves Shot running.

«Сохранить копию» creates a new file beside the original, or in the configured captures
folder for a clipboard-only capture. A name collision advances to the next available number,
even when the image has no edits. The shortcut is `Ctrl+Shift+S` on Windows and `⇧⌘S` on macOS.

While a save is queued or running, the window title shows «Сохранение…». The document stays
read-only and the window can still resize and repaint. The window closes only after the
worker confirms success. On failure it returns to editing with the document and undo history
intact, and the same command can be tried again.
