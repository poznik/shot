<p align="center"><img src="media/banner.png" alt="Shot: a fast screenshot tool for Windows and macOS"></p>

<p align="center"><a href="README.md">Русский</a> · <b>English</b></p>

Shot captures a window, an area or the entire screen on Windows and macOS. Press
**Ctrl+Shift+2** on Windows or **⇧⌘2** on Mac, drag to select an area and paste it into a chat.
Click the preview to add annotations. Shot runs locally, with no account or telemetry.
The interface is in Russian.

**Download Shot 2.4.1** · [Windows x64](https://github.com/poznik/shot/releases/download/v2.4.1/Shot-2.4.1-windows-x64-setup.exe) · [macOS for Apple silicon and Intel](https://github.com/poznik/shot/releases/download/v2.4.1/Shot-2.4.1-macos.dmg) · [Install and update](#install)

https://github.com/user-attachments/assets/39601a47-2756-40da-a265-687b62e4b51f

<p align="center"><sub>A 23-second film about Shot. Turn the sound on.</sub></p>

## New in 2.4.1

On Windows, Shot now picks up changes to `settings.toml` even when your text editor
replaces the file and creates a backup. For example, a new hotkey takes effect
after a single save, without restarting Shot.

### Features introduced in 2.4

| Task | How to do it |
|---|---|
| Hide personal details before copying | Choose **Сначала правки…** (Edit first) in the Shot menu before capture. Use `H` to cover details and `C` to crop |
| Add a caption | Press `T` in the editor and click the shot. Pick a size, color, outline and shadow |
| Show what changed | Capture Before and After to see both images side by side. Use **Повторить область** (Repeat area) to capture the same rectangle again |
| Copy text from the screen | Choose **Распознать текст…** (Recognize text), select an area, review the result and copy it |
| Keep a reference in view | Hover over a ready preview and click **Закрепить** (Pin). You can reopen the last result from the Shot menu |

[2.4.1 release notes](https://github.com/poznik/shot/releases/tag/v2.4.1) · [Menu commands](#shot-menu-commands) · [Editor shortcuts](#regular-editor)

## Install

| System | File |
|---|---|
| Windows 10 22H2 or Windows 11, x64 | [Shot-2.4.1-windows-x64-setup.exe](https://github.com/poznik/shot/releases/download/v2.4.1/Shot-2.4.1-windows-x64-setup.exe) |
| macOS 14 or later, Apple silicon and Intel | [Shot-2.4.1-macos.dmg](https://github.com/poznik/shot/releases/download/v2.4.1/Shot-2.4.1-macos.dmg) |

[SHA256SUMS.txt](https://github.com/poznik/shot/releases/download/v2.4.1/SHA256SUMS.txt)
lists the checksums for both downloads. The Windows installer is unsigned.
The Mac app uses Shot’s own self-signed certificate without an Apple Developer ID.
Your system may show a warning the first time you open it.

### Windows

1. Run the installer. It installs Shot in `%LOCALAPPDATA%\Programs\Shot` without
   administrator rights and adds a Start menu shortcut.
2. If SmartScreen shows a warning, check the source. If you trust the download,
   choose **More info** and **Run anyway**.
3. Launch Shot from the installer or the Start menu. Look for its icon in the notification area.

### macOS

1. Open the DMG, drag **Shot** to **Applications** and launch it from there.
2. If macOS cannot verify the app, dismiss the warning. For a trusted download, go to
   **System Settings → Privacy & Security** and click **Open Anyway** next to Shot.
3. Grant Shot **Screen Recording** permission. The button in Shot takes you to the
   relevant settings page. Restart Shot if prompted. Its icon appears in the menu bar.

### Updating

Save any shots and edits you want to keep, resolve errors on preview cards and wait for
pending saves to finish. Quitting discards unconfirmed shots, the Before frame and other session data.

- **Windows.** Choose **Выход** (Exit) from the Shot tray menu and run the new installer.
- **macOS.** Choose **Завершить Shot** (Quit Shot) in the menu bar. Replace Shot in
  Applications with the copy from the DMG and launch it from Applications.

Your settings are preserved during the update.

## Use

![Shot: drag an area, then mark it up in the editor](media/demo.gif)

Press **Ctrl+Shift+2** on Windows or **⇧⌘2** on macOS. The screen freezes and dims; the window
under the pointer lights up, and the size of the area follows the pointer.

![The overlay: an area dragged over a frozen desktop, its size next to the pointer](media/overlay.png)

| Do | To |
|---|---|
| Click a highlighted window | Capture the window |
| Drag | Capture an area |
| `Space` | File output saves each display separately. Clipboard output copies the display under the pointer |
| `M` | Toggle the magnifier for the current capture. The center square marks the exact pixel |
| `Esc` or right click | Cancel |

At first launch, Shot shows how to select an area and where the result will go. When you
capture multiple displays with `Space`, each card shows the display number in the batch
and the image dimensions in pixels.

By default, the shot goes to the clipboard and to `Pictures/Shot` as `Shot 2026-10-22 17-03-15.png`, and a
preview appears in a bottom corner for a few seconds. Pointing at it keeps it on screen.
Click to open the editor or drag the card to a folder or chat. If you release the mouse
before the file is ready, drag again.

**If a save or copy fails**, Shot shows the error even with previews disabled. When a file
or an in-memory copy is available, you can retry the failed action from the card.
The retry buttons remain available when you open the editor and apply to the original
capture. Use the editor to save your changes.
**Другая папка** lets you pick a different folder just for this shot. If the file could
not be saved, save the shot before dismissing the card or quitting Shot.

![The preview card in the corner of the screen](media/preview.png)

### Shot menu commands

Right-click the Shot tray icon in Windows or click the menu bar icon on macOS.
The regular hotkey still uses your configured destinations immediately. On macOS
use `Cmd` in place of `Ctrl`.

**Сначала правки… (Edit first).** Choose this **before capture** when the screen contains
personal information. The selection opens directly in the editor. Until you confirm,
Shot holds the original in memory, creates no file or preview and leaves the clipboard alone.

1. Drag **Скрыть** (`H`) over the information to cover it with a solid block.
   Press `C` and drag around what you want to keep to crop. `Ctrl+Z` undoes either edit.
2. Check the result at 100% (`Ctrl+1`). The block replaces the covered pixels in the final
   image. With a regular capture, a copy may already be on the clipboard or on disk.
3. `Ctrl+C` copies just the result, `Ctrl+S` writes it to a new PNG and `Enter` uses the
   destination shown at the bottom. Dragging transfers the result as a temporary file.
   Finish typing a caption before copying.
4. Close the window or press `Esc` to discard the shot. During text entry or a gesture,
   the first press cancels that operation.

**Повторить область (Repeat area)** captures the same rectangle on the same display.
Shot remembers the last rectangle you dragged in regular capture or Edit first until
you quit. Window clicks, `Space`, comparison and text recognition leave it unchanged.
Repeating an Edit first selection opens
Edit first again. After a display, resolution or scale change, click inside the outline
to confirm or drag to select again.

**Снять «До» для сравнения… (Capture before).** Select an area and wait for confirmation.
Within five minutes, change the contents on screen and choose **Снять «После» и сравнить**
(Capture after and compare). The two images open side by side at native resolution in
Edit first. The first frame uses up to 8 MiB of memory as a PNG. If the screen layout
changes, select a new Before frame.

**Распознать текст… (Recognize text).** Select an area and check the recognized text against
the original. Press and hold on a scaled-down image to inspect details. Use the arrow
keys or `Page Up` and `Page Down` to change pages. `Ctrl+C` copies
all pages and `Esc` closes the window without copying. The review shows codes such as
`[U+200B]` for invisible characters and glyphs missing from the font. Copy preserves
the original characters. Recognition runs on the device using Windows OCR or Apple
Vision. Results depend on available Russian and English models. Double-check digits
and similar letters in addresses and commands.

In Edit first, Before and text recognition, `Space` selects the single display under the cursor.

### Returning to a shot

- **Вернуть последний снимок (Reopen last shot)** opens the result in the regular editor.
  Shot remembers the file path and checks that the file is unchanged. For a multi-display
  capture it uses the screen that had the cursor.
- **Помнить снимок без файла 5 минут (Remember a shot without a file for five minutes)**
  is opt-in for the current session. Shot keeps one of its own results in memory up to
  8 MiB. It does not read other apps’ clipboard contents for recall. Only confirmed
  results are available from Edit first.
- **Забыть снимок и область (Forget shot and area)** clears recall, the rectangle and the
  pending Before frame. It cancels pending reopen requests from the menu.
  Files, the system clipboard, open windows and visible cards stay in place.
- Hover over a ready preview to choose **Закрепить (Pin)**. One card stays at the top
  corner until closed or unpinned and is excluded from subsequent Shot captures. Click it
  to open the editor. Pinning another card restarts the previous card’s timer.

### Regular editor

![The editor with a caption, an arrow, a rectangle and two numbered steps](media/editor.png)

`Ctrl` is `Cmd` on macOS.

**Text.** Press `T` and click the shot. Use the same tool on a caption to edit it again.
`Enter` finishes typing, `Shift+Enter` starts a new line and `Esc` cancels this edit.
`Ctrl+V` pastes text, `Ctrl+A` selects all and `Ctrl+C` copies selected text.
With no selection `Ctrl+C` works as in the table below.

Pick a color and use **−** and **+** to set the size from 8 to 256. Click the number
to reset it to 24. The two **A** buttons toggle a contrasting outline and soft shadow
independently. Use `V` to move text or resize it by the corner. Captions allow up to
4096 characters. The embedded font supports Cyrillic and Latin. Export flattens the
caption into the PNG.

![Text with outlines and shadows on light and dark backgrounds](media/captions.png)

| Key | Action |
|---|---|
| `A` `L` `R` `O` `N` | Arrow, line, rectangle, ellipse, counter; `N` again switches 1, 2, 3 and A, B, C |
| `H` and `C` | Redact with an opaque block and crop. Regular capture may already have saved the original |
| `V` | Select: move, resize with the handles, `Del` to delete |
| `Ctrl+Z`, `Ctrl+Shift+Z` | Undo, redo (also `Ctrl+Y` on Windows) |
| `Ctrl+C` | Copy the result and close. If the shot has a file, save the edits there |
| `Ctrl+S` | Save to the current file or create one if needed. Copy the result and close |
| `Ctrl+Shift+S` | Save a copy as a new PNG and close. The original and clipboard stay unchanged |
| `Enter` | Outside text entry, use the destination shown at the bottom and close |
| `Esc` | Cancel typing or the current gesture. Otherwise close and save any edits as with `Ctrl+S` |
| `Ctrl` + wheel, `Ctrl+0`, `Ctrl+1` | Zoom, fit, 100% |

Drag the **Перетащить** button in the lower left corner to export a file.
A successful drop closes the editor. With edits, a drop, closing the window and pressing
`Esc` outside text entry work like `Ctrl+S`. Shot saves a PNG and updates the clipboard
even in clipboard-only or file-only mode. If an external change is detected, Shot writes
a separate file next to the original.

Shot saves a copy next to the original. For a shot held in memory it uses the folder
from Settings. The editor stays open until the write completes. If it fails, you can
continue editing and try again.

When a drag needs a temporary PNG, it may remain even after cancellation. At startup and
when preparing another temporary export, Shot checks its own marked copies and removes
those older than 24 hours.

### Settings

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="media/settings-dark.png">
  <img src="media/settings-light.png" width="560" alt="The settings window">
</picture>

Open **Настройки…** (Settings) from the tray or menu bar icon to change the hotkey, where shots go
(clipboard, file or both), the folder, the preview and its corner (bottom left or bottom right),
start at login and the theme. Starting Shot again while it runs opens the same window. The
settings file is `%APPDATA%\Shot\settings.toml` on Windows,
`~/Library/Application Support/Shot/settings.toml` on macOS.

If a settings edit is invalid, Shot keeps the last valid settings. While the file is invalid,
changes apply only to the current session and Shot leaves the file untouched. When started with
an unreadable or damaged file, Shot displays a warning and temporarily uses only the
clipboard. On first launch with no settings file, Shot creates the usual defaults.

## Speed and memory

These historical measurements predate text annotations and the change to Windows
clipboard handling. The test machine used a Ryzen 7 7800X3D, Windows 11 and two
monitors, 2560×1440 at 100% and a portrait 1440×2560 at 125%. The table shows
medians or ranges across runs.

| Step | Shot | Budget |
|---|---:|---:|
| Launch → hotkey works | 42–49 ms | 100 ms |
| Hotkey → frozen screen on the monitor under the pointer | 35 ms | 50 ms |
| Mouse released → shot in the clipboard | 12–13 ms | 30 ms |
| Mouse released → preview on screen | 15–19 ms | 50 ms |
| Click on the preview → editor on screen | 23–43 ms | 100 ms |
| One frame while dragging an area on a 4K monitor | 0.1–0.2 ms | 8 ms |
| One frame while drawing in the editor, 4K | 0.3–1 ms | 8 ms |
| Memory at rest (Task Manager's *Memory* column) | 2 MB | 10 MB |
| Memory 5 s after the editor closes | +0.4 MB | +5 MB |
| Program size | under 2 MB | 5 MB |

In earlier tests on a MacBook Air M3, Shot started in 70 ms, used 9 MB at rest (Activity Monitor’s
*Memory*), copied the full Retina screen in 15–19 ms and opened the editor in
40–60 ms. The first launch after an install is slower, once, while macOS checks the app.

While the overlay is open, Shot holds a frozen frame and a canvas for each monitor: about 60 MB
for the two monitors above. Frames are released as processing finishes.

### Where the speed comes from

- **The capture comes before the interface.** The hotkey grabs the monitor under the pointer
  first and shows its overlay at once; the other monitors follow.
- **Everything is ready before the hotkey.** The overlay and preview windows are made at start
  and kept hidden. The hotkey only shows them.
- **Only what changes is redrawn.** Dragging an area on a 4K monitor redraws the strips around
  the frame, 0.07 of 8.3 megapixels a step. The screen is dimmed on the fly with SIMD as it is
  copied, so there is no third screen-sized buffer.
- **The clipboard first, the disk in the background.** The PNG is written on another thread
  after the shot is already in the clipboard.
- **Memory.** The canvas is released when the overlay closes. A save can keep the frame
  until its PNG is ready. Windows may account for another 14 MiB at 1440p or 32 MiB at 4K
  until the clipboard changes. The folder picker runs in a separate process.
- **Asleep at rest.** No timers and no polling: one thread waits on a single system call for the
  hotkey, a click on the tray icon or a change to the settings file.
- **A small stack.** Rust, Win32 and AppKit called directly, and
  [tiny-skia](https://github.com/linebender/tiny-skia) for every pixel Shot draws. No web view,
  no GPU context, no runtime, no network code.

## Uninstall

- **Windows.** Choose **Выход** in the tray, then **Settings → Apps → Shot → Uninstall**.
  Your settings and screenshots stay. Start at login is removed for the installed copy.
- **Windows, the single file of 1.0:** turn off **Автозапуск** (start at login) in the tray menu,
  quit Shot and delete the file. Its settings are in `%APPDATA%\Shot`.
- **macOS:** turn off **Автозапуск** in the menu bar menu, quit Shot and move it to the Trash. Its
  settings are in `~/Library/Application Support/Shot`.

## Build from source

Shot is written in Rust (stable, edition 2024) and draws its own interface with
[tiny-skia](https://github.com/linebender/tiny-skia); it uses no web view and no GPU context.

```sh
cargo build --release
```

That gives `target/release/shot.exe` on Windows and `target/release/shot` on macOS. The Windows
installer comes from `python tools/installer-win.py`, which needs Python 3.11+ and
[Inno Setup 6](https://jrsoftware.org/isinfo.php). To make `Shot.app` and its disk image on a
Mac, run `tools/bundle-mac.sh --universal` with both Apple silicon and Intel Rust targets.
The default signature is ad hoc. Use one certificate across builds so macOS can recognize
the app for Screen Recording permission. After importing your own certificate from
`tools/mac-sign-cert.sh` into Keychain, add `--sign 'Shot self-signed'` to the build command.

The pictures in this README are drawn by Shot's own code on a made-up desktop:
`cargo run -p shot-core --release --example demo` writes frames to `target/demo`.
Run `cargo run -p shot-core --release --example editor_text` for the caption sample. The forms and
behavior of every window, and the design tokens the code draws with, are in
[docs/design](docs/design).

## License

[MIT](LICENSE)
