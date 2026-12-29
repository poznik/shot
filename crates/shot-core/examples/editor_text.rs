//! Synthetic editor and export, without a desktop, a window or clipboard access.
//! cargo run -p shot-core --example editor_text -- target/editor-text

use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use shot_core::editor::chrome::Button;
use shot_core::editor::{Editor, Input, Key, Open, Tool};
use shot_core::geom::Rect;
use shot_core::hotkey::Os;
use shot_core::image::{BgrxView, Compression, encode_png};
use shot_core::settings::Destination;
use tiny_skia::Pixmap;

fn click(e: &mut Editor, x: f32, y: f32) {
    let now = Instant::now();
    e.handle(Input::Down { x, y, shift: false }, now);
    e.handle(Input::Up { x, y, shift: false }, now);
}

fn press(e: &mut Editor, b: Button) {
    let r = e.button_rect(b);
    assert!(!r.is_empty(), "{b:?} is visible");
    click(e, (r.x + r.width / 2) as f32, (r.y + r.height / 2) as f32);
}

fn save(image: &Pixmap, path: &Path, scale: f32) -> io::Result<()> {
    let mut png = Vec::new();
    encode_png(
        BgrxView {
            data: image.data(),
            width: image.width(),
            height: image.height(),
            stride: image.width() as usize * 4,
        },
        &mut png,
        Compression::Balanced,
        Some(96.0 * scale),
    )?;
    std::fs::write(path, png)
}

fn scene(dir: &Path, ratio: u32) -> io::Result<()> {
    let s = ratio as f32;
    let (width, height) = (820 * ratio, 400 * ratio);
    let mut image = Pixmap::new(width, height).unwrap();
    for row in image.data_mut().chunks_exact_mut(width as usize * 4) {
        let (left, right) = row.as_chunks_mut::<4>().0.split_at_mut(width as usize / 2);
        left.fill([250, 248, 247, 255]);
        right.fill([46, 37, 31, 255]);
    }
    let window = (1000 * ratio, 600 * ratio);
    let mut editor = Editor::new(
        Open {
            image,
            image_scale: s,
            name: "Текст.png".into(),
            has_file: false,
            window,
            scale: s,
            dark: ratio == 2,
            destination: Destination::Clipboard,
            os: Os::Windows,
        },
        Instant::now(),
    );
    press(&mut editor, Button::Tool(Tool::Text));
    for (x, ink) in [(140.0, 6), (550.0, 7)] {
        for (i, label) in [
            "Проверить сумму",
            "Цвет и обводка",
            "Только тень",
            "Шаг 4\nГотово!",
        ]
        .iter()
        .enumerate()
        {
            click(&mut editor, x * s, (190.0 + i as f32 * 80.0) * s);
            assert!(editor.typing());
            press(&mut editor, Button::Color(if i == 1 { 4 } else { ink }));
            // The previous style stays selected for the next caption.
            press(&mut editor, Button::Outline);
            if i == 0 && x > 500.0 || i == 2 {
                press(&mut editor, Button::Shadow);
            }
            if i == 0 {
                press(&mut editor, Button::Size);
                for _ in 0..4 {
                    press(&mut editor, Button::Larger);
                }
            } else {
                press(&mut editor, Button::Size);
            }
            editor.insert_text(label, Instant::now());
            editor.handle(
                Input::Key {
                    key: Key::Enter,
                    ctrl: false,
                    shift: false,
                },
                Instant::now(),
            );
        }
    }
    editor.handle(Input::Leave, Instant::now());
    let mut frame = Pixmap::new(window.0, window.1).unwrap();
    editor.render(
        &mut frame,
        Rect::new(0, 0, window.0 as i32, window.1 as i32),
    );
    save(&frame, &dir.join(format!("editor-{ratio}x.png")), s)?;
    save(
        &editor.result(),
        &dir.join(format!("result-{ratio}x.png")),
        s,
    )
}

fn main() -> io::Result<()> {
    let dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/editor-text"));
    std::fs::create_dir_all(&dir)?;
    for ratio in [1, 2] {
        scene(&dir, ratio)?;
    }
    Ok(())
}
