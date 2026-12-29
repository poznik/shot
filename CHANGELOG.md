# Changelog

## 2.4.1

[Windows x64 · EXE](https://github.com/poznik/shot/releases/download/v2.4.1/Shot-2.4.1-windows-x64-setup.exe) · [macOS · Apple silicon + Intel · DMG](https://github.com/poznik/shot/releases/download/v2.4.1/Shot-2.4.1-macos.dmg) · [SHA-256](https://github.com/poznik/shot/releases/download/v2.4.1/SHA256SUMS.txt)

### Что исправили

**Windows 10 и 11.** Если редактор заменял `settings.toml` с созданием резервной копии, Shot иногда пропускал изменения. Теперь достаточно сохранить файл один раз. Shot дожидается окончания записи и применяет настройки без перезапуска. Если в файле ошибка, прежняя горячая клавиша продолжает работать.

**Обновление с 2.4.0.** Сохраните нужные снимки и правки, затем завершите Shot через меню значка. На Windows запустите установщик поверх текущей версии. На Mac замените Shot в «Программах» приложением из DMG. Снова откройте Shot. Переносить настройки вручную не нужно. [Инструкция по установке](https://github.com/poznik/shot/blob/v2.4.1/README.md#установка)

### What’s fixed

**Windows 10 and 11.** Shot sometimes missed changes when an editor replaced `settings.toml` and created a backup. Now you only need to save once. Shot waits for the write to finish and applies the changes without a restart. If the file contains an error, your previous hotkey keeps working.

**Updating from 2.4.0.** Save any shots and edits you want to keep, then quit Shot from its menu. On Windows, run the installer over your existing version. On Mac, replace Shot in Applications with the app from the DMG. Reopen Shot. Your settings carry over automatically. [Installation guide](https://github.com/poznik/shot/blob/v2.4.1/README.en.md#install)

## 2.4.0

[Windows x64 · EXE](https://github.com/poznik/shot/releases/download/v2.4.0/Shot-2.4.0-windows-x64-setup.exe) · [macOS · Apple silicon + Intel · DMG](https://github.com/poznik/shot/releases/download/v2.4.0/Shot-2.4.0-macos.dmg) · [SHA-256](https://github.com/poznik/shot/releases/download/v2.4.0/SHA256SUMS.txt)

### Что нового

- **Надписи на снимке.** Нажмите `T` и щёлкните по снимку. Текст можно менять, двигать и растягивать за угол. Обводка и тень включаются независимо.
- **Сначала правки.** Выберите этот режим в меню Shot **до съёмки**. Закройте данные сплошной плашкой (`H`) или обрежьте снимок (`C`). Оригинал остаётся в памяти, пока вы решаете, что отправить. Обычная горячая клавиша по-прежнему сразу использует выбранные назначения.
- **Повтор и сравнение.** Снимите ту же область ещё раз или выберите «Снять „До“ для сравнения…». В течение пяти минут снимите «После», чтобы открыть оба кадра рядом.
- **Распознавание текста.** Проверьте результат рядом с оригиналом и скопируйте все страницы одной командой. Shot использует Windows OCR или Apple Vision на устройстве.
- **Превью и сохранение.** Закрепите снимок поверх окон, верните последний результат из меню или повторите неудавшуюся запись с карточки. `M` включает лупу при выделении. `Ctrl+Shift+S` на Windows и `⇧⌘S` на Mac сохраняют отдельный PNG.

Ускорили обработку длинных надписей и сравнение снимков. Исправили ошибки на границах мониторов с разным масштабом и при записи PNG. Если исходный файл изменился в другой программе, Shot сохраняет правки отдельно.

**Обновление.** Сохраните нужные правки и завершите Shot через меню значка. На Windows запустите установщик, на Mac замените Shot в «Программах». [Инструкция по установке](https://github.com/poznik/shot/blob/v2.4.0/README.md#установка)

### What's new

- **Editable captions.** Press `T` and click the shot. Edit, move or resize text and toggle the outline and shadow independently.
- **Edit first.** Choose **Сначала правки…** from the Shot menu **before capture**. Cover sensitive details with an opaque block (`H`) or crop the image (`C`). The original stays in memory. The regular hotkey still sends the capture to your configured destinations immediately.
- **Repeat and compare.** Capture the same area again or take a Before shot and an After shot within five minutes to open them side by side.
- **On-device text recognition.** Review the result alongside the image and copy all pages in one step. Shot uses Windows OCR or Apple Vision.
- **Preview and saving.** Pin a reference, reopen the last result or retry a failed save from the preview. Press `M` for the magnifier during selection. Use `Ctrl+Shift+S` on Windows or `⇧⌘S` on Mac to save a separate PNG.

Long captions and image comparisons are faster. This release fixes selection across displays with different scale factors and improves PNG saving. If another app changes the original file, Shot saves your edits separately.

**Updating.** Save any edits you want to keep and quit Shot from its menu. Run the installer on Windows or replace Shot in Applications on Mac. [Installation guide](https://github.com/poznik/shot/blob/v2.4.0/README.en.md#install)

## 2.3.0

- Preview: drag a capture straight out of the preview card into a folder, onto the desktop or
  into a chat — the file is copied there and the card closes without opening the editor.
- Windows: fixed a crash after dragging a capture out of the editor.

## 2.2.0

- Editor: every action closes the window once it is done: copy, save, close, and a drag of the
  file into a folder, onto the desktop or into a chat. If copying or saving fails, the window stays
  open with the edits and says why.
- Editor: closing never asks about unsaved edits any more. `Esc`, the close buttons and Quit in
  the tray save them as `Ctrl+S` does.
- macOS: the editor tooltips write shortcuts with the ⌘ ⇧ signs.

## 2.1.1

- macOS: the editor window shows its toolbar, the Drag button and the zoom; in 2.1.0 it showed
  only the shot.

## 2.1.0

- Windows installer: `Shot-2.1.0-windows-x64-setup.exe` installs Shot for the current user with
  no administrator rights, adds it to the Start menu and to Settings → Apps, and updates the 1.0
  single file in `%LOCALAPPDATA%\Programs\Shot` in place, start at login included. Settings →
  Apps uninstalls it.
- macOS comes as a disk image, `Shot-2.1.0-macos.dmg`: drag Shot onto Applications.
- The preview can show in the bottom-left or the bottom-right corner (Settings → Угол превью).
- Editor: the arrow is one tapered shape with a notched head.
- Editor: the select tool picks up a rectangle or an ellipse by its inside, not only by its
  outline; a selected one shows its handles without an extra box.
- A new app and tray icon.

## 1.0.0

The first release, for Windows 10 22H2 and 11 (x64) and macOS 14 and later (Apple silicon and
Intel).

- Capture: `Ctrl+Shift+2` on Windows, `⇧⌘2` on macOS, freezes every monitor at once. Pick a
  window, drag an area, or press `Space` for the whole screen.
- The shot goes to the clipboard, to a PNG in `Pictures/Shot`, or both, and shows a preview in
  the corner.
- Editor: arrow, line, rectangle, ellipse and numbered or lettered counters; every mark stays
  movable and editable, with undo and redo.
- Settings window: hotkey recording, destination, folder, preview, start at login, light or dark
  theme.
- Runs in the tray or the menu bar; no network access.
