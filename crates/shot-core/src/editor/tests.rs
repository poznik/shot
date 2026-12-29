//! The editor driven by input events, as the platform drives it: the scenario of SPEC §3.3.

use super::*;

/// A 400 × 300 image in a 960 × 600 window at 100%: it is shown at (280, 172), 1 : 1.
const IMAGE_AT: (f32, f32) = (280.0, 172.0);

fn image() -> Pixmap {
    let mut p = Pixmap::new(400, 300).unwrap();
    for (i, c) in p.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % 400, i / 400);
        *c = [(x / 2) as u8, (y / 2) as u8, 180, 255];
    }
    p
}

fn options(destination: Destination, has_file: bool) -> Open {
    Open {
        image: image(),
        image_scale: 1.0,
        name: "Shot 2026-10-22 17-03-15.png".into(),
        has_file,
        window: (960, 600),
        scale: 1.0,
        dark: false,
        destination,
        os: Os::Windows,
    }
}

fn open(destination: Destination, has_file: bool) -> Editor {
    Editor::new(options(destination, has_file), Instant::now())
}

fn private_editor() -> Editor {
    Editor::new_private(options(Destination::Both, true), Instant::now())
}

fn editor() -> Editor {
    open(Destination::Both, true)
}

/// Window px of image point (`x`, `y`).
fn at(x: f32, y: f32) -> (f32, f32) {
    (IMAGE_AT.0 + x, IMAGE_AT.1 + y)
}

fn now(e: &Editor) -> Instant {
    e.now
}

fn drag(e: &mut Editor, from: (f32, f32), to: (f32, f32)) {
    let t = now(e);
    let shift = false;
    e.handle(
        Input::Move {
            x: from.0,
            y: from.1,
            shift,
        },
        t,
    );
    e.handle(
        Input::Down {
            x: from.0,
            y: from.1,
            shift,
        },
        t,
    );
    let mid = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
    e.handle(
        Input::Move {
            x: mid.0,
            y: mid.1,
            shift,
        },
        t,
    );
    e.handle(
        Input::Move {
            x: to.0,
            y: to.1,
            shift,
        },
        t,
    );
    e.handle(
        Input::Up {
            x: to.0,
            y: to.1,
            shift,
        },
        t,
    );
}

fn click(e: &mut Editor, p: (f32, f32)) {
    drag(e, p, p);
}

fn key(e: &mut Editor, key: Key, ctrl: bool, shift: bool) {
    let t = now(e);
    e.handle(Input::Key { key, ctrl, shift }, t);
}

fn char(e: &mut Editor, c: char) {
    key(e, Key::Char(c), false, false);
}

fn ctrl(e: &mut Editor, c: char) {
    key(e, Key::Char(c), true, false);
}

/// Window px of the middle of a toolbar control.
fn button(e: &Editor, b: Button) -> (f32, f32) {
    let r = e.toolbar.button_rect(b);
    ((r.x + r.width / 2) as f32, (r.y + r.height / 2) as f32)
}

#[test]
fn draws_an_arrow_and_undoes_it() {
    let mut e = editor();
    assert_eq!(e.tool(), Tool::Arrow);
    assert!(!e.dirty());
    assert_eq!(e.title(), "Shot 2026-10-22 17-03-15.png");

    drag(&mut e, at(20.0, 30.0), at(120.0, 80.0));
    assert_eq!(e.objects().len(), 1);
    assert_eq!(
        e.objects()[0].shape,
        Shape::Arrow {
            a: Pt::new(20.0, 30.0),
            b: Pt::new(120.0, 80.0)
        }
    );
    assert_eq!((e.objects()[0].color, e.objects()[0].width), (0, Width::M));
    assert_eq!(e.selected(), Some(0));
    assert!(e.dirty());
    assert_eq!(e.title(), "* Shot 2026-10-22 17-03-15.png");

    ctrl(&mut e, 'z');
    assert!(e.objects().is_empty());
    assert!(!e.dirty());
    key(&mut e, Key::Char('z'), true, true);
    assert_eq!(e.objects().len(), 1);
    ctrl(&mut e, 'z');
    ctrl(&mut e, 'y');
    assert_eq!(e.objects().len(), 1);
    ctrl(&mut e, 'y');
    assert_eq!(e.objects().len(), 1, "nothing left to redo");
}

#[test]
fn a_click_draws_nothing_and_drawing_stays_on_the_image() {
    let mut e = editor();
    click(&mut e, at(50.0, 50.0));
    assert!(e.objects().is_empty());
    assert!(!e.history.can_undo());

    char(&mut e, 'r');
    drag(&mut e, at(350.0, 250.0), at(600.0, 500.0));
    assert_eq!(
        e.objects()[0].shape,
        Shape::Rect {
            a: Pt::new(350.0, 250.0),
            b: Pt::new(400.0, 300.0)
        }
    );
}

#[test]
fn shift_squares_a_rect() {
    let mut e = editor();
    char(&mut e, 'r');
    let t = now(&e);
    let (x0, y0) = at(10.0, 10.0);
    let (x1, y1) = at(110.0, 60.0);
    e.handle(
        Input::Down {
            x: x0,
            y: y0,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Move {
            x: x1,
            y: y1,
            shift: true,
        },
        t,
    );
    e.handle(
        Input::Up {
            x: x1,
            y: y1,
            shift: true,
        },
        t,
    );
    let Shape::Rect { a, b } = e.objects()[0].shape else {
        panic!()
    };
    assert_eq!((b.x - a.x).abs(), (b.y - a.y).abs());
}

#[test]
fn select_move_resize_nudge_and_delete() {
    let mut e = editor();
    char(&mut e, 'r');
    drag(&mut e, at(100.0, 100.0), at(200.0, 160.0));
    char(&mut e, 'v');
    assert_eq!(e.tool(), Tool::Select);

    // Off the rect, a click lets the selection go.
    click(&mut e, at(300.0, 250.0));
    assert_eq!(e.selected(), None);
    assert_eq!(e.cursor(), Cursor::Arrow);

    // Its outline takes it: a drag there moves it.
    e.handle(
        Input::Move {
            x: at(100.0, 130.0).0,
            y: at(100.0, 130.0).1,
            shift: false,
        },
        now(&e),
    );
    assert_eq!(e.cursor(), Cursor::Move);
    drag(&mut e, at(100.0, 130.0), at(105.0, 135.0));
    assert_eq!(e.selected(), Some(0));

    // So does its inside.
    click(&mut e, at(300.0, 250.0));
    e.handle(
        Input::Move {
            x: at(155.0, 140.0).0,
            y: at(155.0, 140.0).1,
            shift: false,
        },
        now(&e),
    );
    assert_eq!(e.cursor(), Cursor::Move);
    drag(&mut e, at(155.0, 140.0), at(160.0, 145.0));
    assert_eq!(e.selected(), Some(0));
    assert_eq!(
        e.objects()[0].shape,
        Shape::Rect {
            a: Pt::new(110.0, 110.0),
            b: Pt::new(210.0, 170.0)
        }
    );

    // The bottom-right handle resizes.
    e.handle(
        Input::Move {
            x: at(210.0, 170.0).0,
            y: at(210.0, 170.0).1,
            shift: false,
        },
        now(&e),
    );
    assert_eq!(e.cursor(), Cursor::Resize(Axis::Falling));
    drag(&mut e, at(210.0, 170.0), at(250.0, 200.0));
    assert_eq!(
        e.objects()[0].shape,
        Shape::Rect {
            a: Pt::new(110.0, 110.0),
            b: Pt::new(250.0, 200.0)
        }
    );

    // Three nudges, one step back.
    key(&mut e, Key::Right, false, false);
    key(&mut e, Key::Right, false, false);
    key(&mut e, Key::Down, false, true);
    assert_eq!(
        e.objects()[0].shape,
        Shape::Rect {
            a: Pt::new(112.0, 120.0),
            b: Pt::new(252.0, 210.0)
        }
    );
    ctrl(&mut e, 'z');
    assert_eq!(
        e.objects()[0].shape,
        Shape::Rect {
            a: Pt::new(110.0, 110.0),
            b: Pt::new(250.0, 200.0)
        }
    );

    key(&mut e, Key::Delete, false, false);
    assert!(e.objects().is_empty());
    ctrl(&mut e, 'z');
    assert_eq!(e.objects().len(), 1);
    assert_eq!(e.selected(), Some(0));
}

#[test]
fn inside_a_shape_what_lies_in_it_wins() {
    let mut e = editor();
    drag(&mut e, at(100.0, 150.0), at(200.0, 150.0));
    char(&mut e, 'r');
    drag(&mut e, at(250.0, 50.0), at(300.0, 100.0));
    drag(&mut e, at(20.0, 20.0), at(380.0, 280.0));
    char(&mut e, 'v');

    // The arrow under the big rect, the small rect in it, the big rect's own inside.
    click(&mut e, at(150.0, 150.0));
    assert_eq!(e.selected(), Some(0));
    click(&mut e, at(275.0, 75.0));
    assert_eq!(e.selected(), Some(1));
    click(&mut e, at(60.0, 250.0));
    assert_eq!(e.selected(), Some(2));
}

#[test]
fn escape_drops_a_drag_in_progress() {
    let mut e = editor();
    let t = now(&e);
    let (x, y) = at(10.0, 10.0);
    e.handle(Input::Down { x, y, shift: false }, t);
    e.handle(
        Input::Move {
            x: x + 50.0,
            y: y + 50.0,
            shift: false,
        },
        t,
    );
    assert_eq!(e.objects().len(), 1);
    key(&mut e, Key::Escape, false, false);
    assert!(e.objects().is_empty());
    e.handle(
        Input::Up {
            x: x + 50.0,
            y: y + 50.0,
            shift: false,
        },
        t,
    );
    assert!(e.objects().is_empty());
    assert!(e.take_requests().is_empty(), "the Esc did not close");
}

#[test]
fn moving_keeps_the_object_on_the_image() {
    let mut e = editor();
    char(&mut e, 'l');
    drag(&mut e, at(10.0, 10.0), at(50.0, 10.0));
    char(&mut e, 'v');
    drag(&mut e, at(30.0, 10.0), (0.0, 0.0));
    let Shape::Line { a, b } = e.objects()[0].shape else {
        panic!()
    };
    // The middle rests on the image's corner.
    assert_eq!(
        Pt::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0),
        Pt::new(0.0, 0.0)
    );
}

#[test]
fn counters_number_on_and_n_switches_to_letters() {
    let mut e = editor();
    char(&mut e, 'n');
    assert_eq!(e.tool(), Tool::Counter(Counting::Numbers));
    click(&mut e, at(50.0, 50.0));
    click(&mut e, at(150.0, 50.0));
    let ns: Vec<u32> = e
        .objects()
        .iter()
        .filter_map(|o| match o.shape {
            Shape::Counter { n, .. } => Some(n),
            _ => None,
        })
        .collect();
    assert_eq!(ns, [1, 2]);
    // One undo per counter.
    ctrl(&mut e, 'z');
    assert_eq!(e.objects().len(), 1);

    char(&mut e, 'n');
    assert_eq!(e.tool(), Tool::Counter(Counting::Letters));
    // A drag places a counter where it ends.
    drag(&mut e, at(200.0, 200.0), at(220.0, 210.0));
    assert_eq!(
        e.objects()[1].shape,
        Shape::Counter {
            at: Pt::new(220.0, 210.0),
            counting: Counting::Letters,
            n: 1
        }
    );
    // Another tool, then N: the counting last used.
    char(&mut e, 'a');
    char(&mut e, 'n');
    assert_eq!(e.tool(), Tool::Counter(Counting::Letters));
}

#[test]
fn toolbar_picks_tools_colors_and_widths() {
    let mut e = editor();
    let rect = button(&e, Button::Tool(Tool::Rect));
    e.handle(
        Input::Move {
            x: rect.0,
            y: rect.1,
            shift: false,
        },
        now(&e),
    );
    assert_eq!(e.cursor(), Cursor::Arrow);
    click(&mut e, rect);
    assert_eq!(e.tool(), Tool::Rect);

    // A press that leaves the button does nothing.
    let t = now(&e);
    let ellipse = button(&e, Button::Tool(Tool::Ellipse));
    e.handle(
        Input::Down {
            x: ellipse.0,
            y: ellipse.1,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Up {
            x: 5.0,
            y: 300.0,
            shift: false,
        },
        t,
    );
    assert_eq!(e.tool(), Tool::Rect);

    drag(&mut e, at(10.0, 10.0), at(100.0, 100.0));
    // With an object selected, a color is its color, as one step.
    let b = button(&e, Button::Color(3));
    click(&mut e, b);
    let b = button(&e, Button::Width(Width::L));
    click(&mut e, b);
    assert_eq!((e.objects()[0].color, e.objects()[0].width), (3, Width::L));
    ctrl(&mut e, 'z');
    assert_eq!((e.objects()[0].color, e.objects()[0].width), (3, Width::M));
    // And the next object takes them too.
    drag(&mut e, at(150.0, 150.0), at(200.0, 200.0));
    assert_eq!((e.objects()[1].color, e.objects()[1].width), (3, Width::L));

    // Undo and redo on the toolbar; a disabled one does nothing.
    let b = button(&e, Button::Undo);
    click(&mut e, b);
    assert_eq!(e.objects().len(), 1);
    let b = button(&e, Button::Redo);
    click(&mut e, b);
    assert_eq!(e.objects().len(), 2);
    let b = button(&e, Button::Redo);
    click(&mut e, b);
    assert_eq!(e.objects().len(), 2);
}

#[test]
fn closing_with_edits_saves_them() {
    let mut e = editor();
    key(&mut e, Key::Escape, false, false);
    assert_eq!(e.take_requests(), [Request::Close]);

    // Esc, the close button and the window's own close all save, with no question.
    let save = [Request::SaveAndClose {
        file: true,
        copy: true,
    }];
    let mut e = editor();
    drag(&mut e, at(10.0, 10.0), at(100.0, 100.0));
    key(&mut e, Key::Escape, false, false);
    assert_eq!(e.take_requests(), save);

    let b = button(&e, Button::Close);
    click(&mut e, b);
    assert_eq!(e.take_requests(), save);

    let t = now(&e);
    e.handle(Input::Close, t);
    assert_eq!(e.take_requests(), save);
}

#[test]
fn enter_finishes_by_the_destination() {
    for (destination, has_file, edit, want) in [
        (Destination::Both, true, true, (true, true)),
        // Verify that the file still holds the unedited image.
        (Destination::Both, true, false, (false, true)),
        (Destination::File, true, false, (false, false)),
        (Destination::Clipboard, false, true, (false, true)),
        (Destination::File, false, false, (true, false)),
    ] {
        let mut e = open(destination, has_file);
        if edit {
            drag(&mut e, at(10.0, 10.0), at(100.0, 100.0));
        }
        key(&mut e, Key::Enter, false, false);
        assert_eq!(
            e.take_requests(),
            [if destination.file() && has_file && !edit {
                Request::EnsureFileAndClose { copy: want.1 }
            } else {
                Request::SaveAndClose {
                    file: want.0,
                    copy: want.1,
                }
            }],
            "{destination:?} {has_file} {edit}"
        );
    }
}

#[test]
fn enter_hint_follows_output_mode_and_yields_to_the_pen_and_notices() {
    for (mode, expected) in [
        (Destination::Clipboard, "Enter — в буфер и закрыть"),
        (Destination::File, "Enter — в файл и закрыть"),
        (Destination::Both, "Enter — в файл и буфер, затем закрыть"),
    ] {
        let mut e = open(mode, true);
        assert_eq!(e.enter_hint(), expected);
        for (width, height, scale) in [(960, 600, 1.0), (580, 360, 1.0), (480, 600, 2.0)] {
            e.handle(
                Input::Resize {
                    width,
                    height,
                    scale,
                },
                e.now,
            );
            let hint = e.visible_hint().unwrap();
            let at = hint.at;
            let bounds = hint.rect();
            assert!(at.x >= 0 && at.y >= 0 && bounds.right() <= width as i32);
            for other in [
                chrome::drag_out_rect(e.window(), scale),
                chrome::zoom_label_rect(e.window(), scale, 800),
            ] {
                assert!(bounds.intersect(&other).is_none());
            }
            e.handle(
                Input::Move {
                    x: at.x as f32,
                    y: at.y as f32,
                    shift: false,
                },
                e.now,
            );
            assert!(e.visible_hint().is_none());
            e.handle(Input::Leave, e.now);
            assert!(e.visible_hint().is_some());
        }
        e.failed("нет доступа к папке", e.now);
        assert!(e.visible_hint().is_none());
        e.tick(e.now + NOTICE_ERROR);
        assert!(e.visible_hint().is_some());
    }
}

#[test]
fn save_copy_is_a_separate_output_with_and_without_edits() {
    for file in [true, false] {
        let mut e = open(Destination::Both, file);
        let at_button = button(&e, Button::SaveCopy);
        click(&mut e, at_button);
        assert_eq!(e.take_requests(), [Request::SaveCopyAndClose]);
        char(&mut e, 't');
        click(&mut e, at(10.0, 10.0));
        assert_eq!(e.enter_hint(), "Enter — принять текст");
        e.insert_text("Редакция", e.now);
        key(&mut e, Key::Char('s'), true, true);
        assert_eq!(e.take_requests(), [Request::SaveCopyAndClose]);
        assert!(!e.typing());
        assert_eq!(e.enter_hint(), "Enter — в файл и буфер, затем закрыть");
        e.failed("нет доступа к папке", e.now);
        assert!(e.dirty());
        ctrl(&mut e, 's');
        assert_eq!(
            e.take_requests(),
            [Request::SaveAndClose {
                file: true,
                copy: true
            }]
        );
    }
}

#[test]
fn copying_and_saving_close_the_editor() {
    // What copying and saving write: (file, copy).
    for (has_file, edit, copying, saving) in [
        // The edits go into the capture's file either way.
        (true, true, (true, true), (true, true)),
        // Nothing new to write: the file already holds it.
        (true, false, (false, true), (false, true)),
        // A capture only on the clipboard gets a file from saving, not from copying.
        (false, true, (false, true), (true, true)),
        (false, false, (false, true), (true, true)),
    ] {
        let opened = || {
            let mut e = open(Destination::Clipboard, has_file);
            if edit {
                drag(&mut e, at(10.0, 10.0), at(100.0, 100.0));
            }
            e
        };
        for (c, b, want) in [('c', Button::Copy, copying), ('s', Button::Save, saving)] {
            let want = [if c == 's' && has_file && !edit {
                Request::EnsureFileAndClose { copy: true }
            } else {
                Request::SaveAndClose {
                    file: want.0,
                    copy: want.1,
                }
            }];
            let mut e = opened();
            ctrl(&mut e, c);
            assert_eq!(e.take_requests(), want, "{c} {has_file} {edit}");
            let mut e = opened();
            let at = button(&e, b);
            click(&mut e, at);
            assert_eq!(e.take_requests(), want, "{b:?} {has_file} {edit}");
        }
    }
}

#[test]
fn a_failed_save_keeps_the_edits() {
    let mut e = editor();
    drag(&mut e, at(10.0, 10.0), at(100.0, 100.0));
    ctrl(&mut e, 's');
    assert_eq!(e.take_requests().len(), 1);
    e.failed("нет доступа к папке", now(&e));
    assert!(e.dirty());
    assert_eq!(
        e.notice.as_ref().map(|n| n.notice),
        Some(Notice::Failed("нет доступа к папке"))
    );
    let result = e.result();
    assert_eq!((result.width(), result.height()), (400, 300));
}

#[test]
fn every_edit_undoes_and_redoes() {
    let mut e = editor();
    let mut states = vec![e.objects().to_vec()];
    let edit = |e: &mut Editor, states: &mut Vec<Vec<Object>>, what: &dyn Fn(&mut Editor)| {
        what(e);
        assert_ne!(
            states.last().unwrap(),
            e.objects(),
            "an edit changes the objects"
        );
        states.push(e.objects().to_vec());
    };
    edit(&mut e, &mut states, &|e| {
        drag(e, at(20.0, 20.0), at(80.0, 60.0))
    });
    edit(&mut e, &mut states, &|e| {
        char(e, 'r');
        drag(e, at(100.0, 100.0), at(200.0, 160.0));
    });
    edit(&mut e, &mut states, &|e| {
        char(e, 'v');
        drag(e, at(100.0, 130.0), at(110.0, 140.0));
    });
    edit(&mut e, &mut states, &|e| {
        drag(e, at(210.0, 170.0), at(250.0, 200.0))
    });
    edit(&mut e, &mut states, &|e| {
        let b = button(e, Button::Color(2));
        click(e, b);
    });
    edit(&mut e, &mut states, &|e| {
        let b = button(e, Button::Width(Width::S));
        click(e, b);
    });
    // A series of nudges is one step.
    edit(&mut e, &mut states, &|e| {
        key(e, Key::Left, false, false);
        key(e, Key::Up, false, true);
        key(e, Key::Up, false, false);
    });
    edit(&mut e, &mut states, &|e| key(e, Key::Delete, false, false));

    for want in states.iter().rev().skip(1) {
        ctrl(&mut e, 'z');
        assert_eq!(e.objects(), want.as_slice());
    }
    ctrl(&mut e, 'z');
    assert!(e.objects().is_empty());
    assert!(!e.dirty());
    for want in &states[1..] {
        key(&mut e, Key::Char('z'), true, true);
        assert_eq!(e.objects(), want.as_slice());
    }

    // A new edit drops what could be redone.
    for _ in 0..4 {
        ctrl(&mut e, 'z');
    }
    assert_eq!(e.objects(), states[4].as_slice());
    char(&mut e, 'o');
    drag(&mut e, at(300.0, 200.0), at(350.0, 250.0));
    let drawn = e.objects().to_vec();
    assert_eq!(drawn.len(), 3);
    key(&mut e, Key::Char('z'), true, true);
    ctrl(&mut e, 'y');
    assert_eq!(e.objects(), drawn.as_slice());
    ctrl(&mut e, 'z');
    assert_eq!(e.objects(), states[4].as_slice());
}

#[test]
fn zoom_and_pan() {
    let mut e = editor();
    assert_eq!(e.zoom(), 1.0);
    let t = now(&e);
    let (x, y) = at(200.0, 150.0);
    e.handle(Input::Zoom { x, y, steps: 2 }, t);
    assert_eq!(e.zoom(), 2.0);
    // The image point under the cursor stays.
    assert!(e.view.to_image(x, y).dist(Pt::new(200.0, 150.0)) < 1.0);

    // Space and a drag pan.
    let before = e.view.shown();
    key(&mut e, Key::Space, false, false);
    e.handle(Input::Move { x, y, shift: false }, t);
    assert_eq!(e.cursor(), Cursor::Grab);
    e.handle(Input::Down { x, y, shift: false }, t);
    assert_eq!(e.cursor(), Cursor::Grabbing);
    e.handle(
        Input::Move {
            x: x + 30.0,
            y: y + 20.0,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Up {
            x: x + 30.0,
            y: y + 20.0,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::KeyUp {
            key: Key::Space,
            shift: false,
        },
        t,
    );
    // 800 px wide fit the area: only the height scrolls.
    assert_eq!(e.view.shown(), before.offset(0, 20));
    assert!(e.objects().is_empty());

    e.handle(Input::Scroll { dx: 0.0, dy: -40.0 }, t);
    assert_eq!(e.view.shown().y, before.y + 20 - 40);

    ctrl(&mut e, '0');
    assert_eq!(e.zoom(), 1.0);
    e.handle(Input::Zoom { x, y, steps: -1 }, t);
    assert_eq!(e.zoom(), 0.67);
    // The label switches 100% and fit.
    let label = chrome::zoom_label_rect(e.window(), 1.0, 67);
    click(&mut e, ((label.x + 4) as f32, (label.y + 4) as f32));
    assert_eq!(e.zoom(), 1.0);
}

#[test]
fn a_tooltip_waits_and_a_press_hides_it() {
    let mut e = editor();
    let t0 = now(&e);
    let (x, y) = button(&e, Button::Save);
    e.handle(Input::Move { x, y, shift: false }, t0);
    assert_eq!(e.next_deadline(), Some(t0 + TOOLTIP_DELAY));
    e.take_damage();
    e.tick(t0 + TOOLTIP_DELAY);
    assert!(e.tooltip_sprite.is_some());
    assert!(!e.take_damage().is_empty());
    assert_eq!(e.next_deadline(), None);

    e.handle(Input::Down { x, y, shift: false }, t0 + TOOLTIP_DELAY);
    assert!(e.tooltip_sprite.is_none());
    // Colors have no tooltip.
    let (x, y) = button(&e, Button::Color(1));
    e.handle(Input::Up { x, y, shift: false }, t0 + TOOLTIP_DELAY);
    e.handle(Input::Move { x, y, shift: false }, t0 + TOOLTIP_DELAY);
    assert_eq!(e.next_deadline(), None);
}

#[test]
fn a_notice_fades_in_and_out() {
    let mut e = editor();
    let t0 = now(&e);
    e.show(Notice::DragHint, t0);
    assert_eq!(e.notice_alpha, 0);
    assert_eq!(e.next_deadline(), Some(t0 + FRAME));
    e.tick(t0 + FADE);
    assert_eq!(e.notice_alpha, 255);
    // Still: nothing to do until it fades out.
    assert_eq!(e.next_deadline(), Some(t0 + NOTICE - FADE));
    e.tick(t0 + NOTICE - FADE / 2);
    assert!((100..160).contains(&e.notice_alpha), "{}", e.notice_alpha);
    e.tick(t0 + NOTICE);
    assert!(e.notice.is_none() && e.notice_sprite.is_none());
    assert_eq!(e.next_deadline(), None);
}

#[test]
fn the_drag_out_button_drags_the_file() {
    let mut e = editor();
    let t = now(&e);
    let r = chrome::drag_out_rect(e.window(), 1.0);
    let (x, y) = ((r.x + r.width / 2) as f32, (r.y + r.height / 2) as f32);
    e.handle(Input::Move { x, y, shift: false }, t);
    assert_eq!(e.cursor(), Cursor::Grab);
    assert!(e.drag_sprite.is_some());

    // A press that moves less than a drag's reach is still a click.
    e.handle(Input::Down { x, y, shift: false }, t);
    assert_eq!(e.cursor(), Cursor::Grabbing);
    e.handle(
        Input::Move {
            x: x + 2.0,
            y,
            shift: false,
        },
        t,
    );
    assert!(e.take_requests().is_empty());
    // The drag asks for the file once and leaves the edits alone.
    e.handle(
        Input::Move {
            x: x + 12.0,
            y: y - 8.0,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Move {
            x: x + 40.0,
            y: y - 30.0,
            shift: false,
        },
        t,
    );
    assert_eq!(e.take_requests(), [Request::DragFile]);
    assert!(e.objects().is_empty());
    // The platform ran the drag; the button comes back as the pointer finds it.
    // Dropped off: the window stays.
    e.handle(Input::DragEnded { dropped: false }, t);
    assert!(e.take_requests().is_empty());
    e.handle(Input::Move { x, y, shift: false }, t);
    assert_eq!(e.cursor(), Cursor::Grab);
    assert!(e.notice.is_none());

    // A click only explains the button.
    click(&mut e, (x, y));
    assert!(e.take_requests().is_empty());
    assert_eq!(e.notice.as_ref().map(|n| n.notice), Some(Notice::DragHint));
    // A press on the button that ends elsewhere does nothing.
    let mut e = editor();
    e.handle(Input::Down { x, y, shift: false }, t);
    e.handle(Input::Blur, t);
    assert!(e.take_requests().is_empty() && e.notice.is_none());

    // A drop closes the window, saving the edits as any close does.
    for (edit, want) in [
        (false, Request::Close),
        (
            true,
            Request::SaveAndClose {
                file: true,
                copy: true,
            },
        ),
    ] {
        let mut e = editor();
        if edit {
            drag(&mut e, at(10.0, 10.0), at(100.0, 100.0));
        }
        e.handle(Input::Down { x, y, shift: false }, t);
        e.handle(
            Input::Move {
                x: x + 40.0,
                y: y - 30.0,
                shift: false,
            },
            t,
        );
        assert_eq!(e.take_requests(), [Request::DragFile]);
        // A drop on the desktop takes the focus before the drag reports it.
        e.handle(Input::Blur, t);
        e.handle(Input::DragEnded { dropped: true }, t);
        assert_eq!(e.take_requests(), [want]);
    }
}

/// Draws the whole window.
fn full(e: &Editor) -> Pixmap {
    let (w, h) = e.window();
    let mut out = Pixmap::new(w, h).unwrap();
    e.render(&mut out, Rect::new(0, 0, w as i32, h as i32));
    out
}

/// Redraws only the damage into `frame`, as the platform does: each part with a margin of
/// [`EDGE`] that is not shown.
fn repaint(e: &mut Editor, frame: &mut Pixmap) -> i64 {
    let mut area = 0;
    for r in e.take_damage() {
        area += r.area();
        let canvas = r.inflate(EDGE);
        let mut part = Pixmap::new(canvas.width as u32, canvas.height as u32).unwrap();
        e.render(&mut part, canvas);
        let (pw, w) = (canvas.width as usize * 4, frame.width() as usize * 4);
        for row in 0..r.height as usize {
            let from = (row + EDGE as usize) * pw + EDGE as usize * 4;
            let src = &part.data()[from..from + r.width as usize * 4];
            let start = (r.y as usize + row) * w + r.x as usize * 4;
            frame.data_mut()[start..start + src.len()].copy_from_slice(src);
        }
    }
    area
}

/// The colors of two frames, alpha bytes aside.
fn same(a: &Pixmap, b: &Pixmap) -> bool {
    a.data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data().as_chunks::<4>().0)
        .all(|(p, q)| p[..3] == q[..3])
}

#[test]
fn redrawing_the_damage_matches_a_full_redraw() {
    let mut e = editor();
    let mut frame = Pixmap::new(960, 600).unwrap();
    assert_eq!(repaint(&mut e, &mut frame), 960 * 600);

    let t = now(&e);
    type Step = Box<dyn Fn(&mut Editor)>;
    let steps: Vec<Step> = vec![
        Box::new(|e| drag(e, at(20.0, 30.0), at(120.0, 80.0))),
        Box::new(|e| char(e, 'r')),
        Box::new(|e| drag(e, at(200.0, 100.0), at(300.0, 200.0))),
        Box::new(|e| char(e, 'v')),
        Box::new(|e| drag(e, at(200.0, 150.0), at(220.0, 170.0))),
        Box::new(|e| key(e, Key::Left, false, true)),
        Box::new(|e| {
            let b = button(e, Button::Color(4));
            click(e, b)
        }),
        Box::new(|e| ctrl(e, 'z')),
        Box::new(|e| click(e, at(5.0, 5.0))),
        Box::new(|e| {
            e.handle(
                Input::Zoom {
                    x: 500.0,
                    y: 300.0,
                    steps: 1,
                },
                e.now,
            )
        }),
        Box::new(|e| {
            e.handle(
                Input::Scroll {
                    dx: -25.0,
                    dy: 10.0,
                },
                e.now,
            )
        }),
        Box::new(|e| e.show(Notice::DragHint, e.now)),
        Box::new(|e| e.tick(e.now + FADE / 2)),
        Box::new(|e| key(e, Key::Escape, false, false)),
        Box::new(|e| key(e, Key::Escape, false, false)),
    ];
    for (i, step) in steps.iter().enumerate() {
        step(&mut e);
        repaint(&mut e, &mut frame);
        assert!(same(&frame, &full(&e)), "step {i}");
    }
    // Moving over the image with nothing under the cursor redraws nothing.
    e.handle(
        Input::Move {
            x: 600.0,
            y: 400.0,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Move {
            x: 610.0,
            y: 410.0,
            shift: false,
        },
        t,
    );
    e.take_damage();
    e.handle(
        Input::Move {
            x: 620.0,
            y: 420.0,
            shift: false,
        },
        t,
    );
    assert!(e.take_damage().is_empty());
}

#[test]
fn drawing_redraws_a_small_part() {
    let mut e = editor();
    let mut frame = Pixmap::new(960, 600).unwrap();
    repaint(&mut e, &mut frame);
    let t = now(&e);
    let (x, y) = at(100.0, 100.0);
    e.handle(Input::Down { x, y, shift: false }, t);
    e.handle(
        Input::Move {
            x: x + 40.0,
            y: y + 30.0,
            shift: false,
        },
        t,
    );
    repaint(&mut e, &mut frame);
    e.handle(
        Input::Move {
            x: x + 50.0,
            y: y + 35.0,
            shift: false,
        },
        t,
    );
    let area = repaint(&mut e, &mut frame);
    assert!(area > 0 && area < 120 * 100, "{area}");
    assert!(same(&frame, &full(&e)));
}

#[test]
fn hover_outlines_and_the_theme_switches() {
    let mut e = editor();
    drag(&mut e, at(20.0, 30.0), at(120.0, 80.0));
    char(&mut e, 'v');
    click(&mut e, at(5.0, 290.0));
    assert_eq!(e.selected(), None);
    e.take_damage();
    let t = now(&e);
    let (x, y) = at(70.0, 55.0);
    e.handle(Input::Move { x, y, shift: false }, t);
    assert_eq!(e.hovered, Some(0));
    assert!(!e.take_damage().is_empty());
    e.handle(Input::Leave, t);
    assert_eq!(e.hovered, None);

    e.handle(Input::Theme { dark: true }, t);
    let damage = e.take_damage();
    assert_eq!(damage, [Rect::new(0, 0, 960, 600)]);
    e.handle(
        Input::Resize {
            width: 1200,
            height: 800,
            scale: 1.25,
        },
        t,
    );
    assert_eq!(e.window(), (1200, 800));
    assert_eq!(e.take_damage(), [Rect::new(0, 0, 1200, 800)]);
}

#[test]
fn release_supplies_the_last_point_and_losing_focus_cancels_buttons() {
    let mut e = editor();
    let t = now(&e);
    let (x, y) = at(20.0, 40.0);
    e.handle(Input::Down { x, y, shift: false }, t);
    e.handle(
        Input::Up {
            x: x + 120.0,
            y,
            shift: false,
        },
        t,
    );
    assert_eq!(
        e.objects()[0].shape,
        Shape::Arrow {
            a: Pt::new(20.0, 40.0),
            b: Pt::new(140.0, 40.0)
        }
    );
    e.handle(
        Input::Down {
            x: x + 120.0,
            y,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Move {
            x: x + 100.0,
            y,
            shift: false,
        },
        t,
    );
    e.handle(
        Input::Up {
            x: x + 90.0,
            y,
            shift: false,
        },
        t,
    );
    assert_eq!(
        e.objects()[0].shape,
        Shape::Arrow {
            a: Pt::new(20.0, 40.0),
            b: Pt::new(110.0, 40.0)
        }
    );
    for action in [
        Button::Save,
        Button::SaveCopy,
        Button::Copy,
        Button::Close,
        Button::Undo,
    ] {
        let (x, y) = button(&e, action);
        e.handle(Input::Down { x, y, shift: false }, t);
        e.handle(Input::Blur, t);
        e.handle(Input::Up { x, y, shift: false }, t);
        assert!(e.take_requests().is_empty());
        assert_eq!(e.objects().len(), 1);
    }
}

fn press(e: &mut Editor, b: Button) {
    let p = button(e, b);
    click(e, p);
}

fn content(e: &Editor) -> &str {
    e.selected_caption().unwrap().text.as_str()
}

#[test]
fn text_is_editable_without_touching_neighboring_objects() {
    let mut e = editor();
    drag(&mut e, at(20.0, 30.0), at(120.0, 80.0));
    let arrow = e.objects()[0].clone();
    press(&mut e, Button::Tool(Tool::Text));
    press(&mut e, Button::Color(4));
    click(&mut e, at(45.0, 100.0));
    assert!(e.typing());
    for c in "Ёж, тест! VLAR №5".chars() {
        e.handle(Input::Text(c), e.now);
    }
    assert_eq!(content(&e), "Ёж, тест! VLAR №5");
    assert_eq!(e.tool(), Tool::Text);
    key(&mut e, Key::Enter, false, false);
    assert!(!e.typing() && e.take_requests().is_empty());
    let caption = e.objects()[1].clone();
    assert_eq!(caption.color, 4);
    assert_eq!(e.objects()[0], arrow);
    ctrl(&mut e, 'z');
    assert_eq!(e.objects(), std::slice::from_ref(&arrow));
    ctrl(&mut e, 'y');
    assert_eq!(e.objects()[1], caption);
    click(&mut e, at(60.0, 100.0));
    assert!(e.typing());
    ctrl(&mut e, 'a');
    e.insert_text("Новая строка\r\nВторая!", e.now);
    assert_eq!(content(&e), "Новая строка\nВторая!");
    key(&mut e, Key::Escape, false, false);
    assert_eq!(e.objects()[1], caption);
    click(&mut e, at(60.0, 100.0));
    ctrl(&mut e, 'a');
    e.insert_text("Пример", e.now);
    key(&mut e, Key::Left, false, true);
    ctrl(&mut e, 'c');
    assert_eq!(e.take_requests(), [Request::CopyText("р".into())]);
    assert!(e.typing());
    key(&mut e, Key::Backspace, false, false);
    assert_eq!(content(&e), "Приме");
    key(&mut e, Key::Left, false, false);
    key(&mut e, Key::Delete, false, false);
    key(&mut e, Key::Enter, false, true);
    e.handle(Input::Text('Я'), e.now);
    assert_eq!(content(&e), "Прим\nЯ");
    key(&mut e, Key::Enter, false, false);
    ctrl(&mut e, 'z');
    assert_eq!(e.objects()[1], caption);
    ctrl(&mut e, 'y');
    assert_eq!(content(&e), "Прим\nЯ");
    key(&mut e, Key::Delete, false, false);
    assert_eq!(e.objects(), std::slice::from_ref(&arrow));
    ctrl(&mut e, 'z');
    assert_eq!(content(&e), "Прим\nЯ");
    assert_eq!(e.objects()[0], arrow);
}

#[test]
fn blank_text_is_not_an_edit_and_giant_paste_preserves_selection() {
    let mut e = editor();
    char(&mut e, 't');
    click(&mut e, at(20.0, 70.0));
    assert!(!e.dirty());
    e.insert_text("  \r\n", e.now);
    key(&mut e, Key::Enter, false, false);
    assert!(!e.history.can_undo() && e.objects().is_empty());
    click(&mut e, at(20.0, 70.0));
    e.insert_text("42", e.now);
    ctrl(&mut e, 'a');
    e.insert_text(&"Я".repeat(4097), e.now);
    assert_eq!(content(&e), "42");
    assert_eq!(e.notice.as_ref().map(|n| n.notice), Some(Notice::TextLimit));
    e.insert_text("ОК", e.now);
    assert_eq!(content(&e), "ОК");
    key(&mut e, Key::Enter, false, false);
    click(&mut e, at(25.0, 70.0));
    ctrl(&mut e, 'a');
    key(&mut e, Key::Delete, false, false);
    key(&mut e, Key::Enter, false, false);
    assert!(e.objects().is_empty());
    ctrl(&mut e, 'z');
    assert_eq!(content(&e), "ОК");
}

#[test]
fn text_style_move_and_resize_undo_as_individual_steps() {
    let mut e = editor();
    char(&mut e, 't');
    click(&mut e, at(70.0, 80.0));
    e.insert_text("Текст", e.now);
    key(&mut e, Key::Enter, false, false);
    let original = e.objects()[0].clone();
    let mut states = vec![original];
    for b in [
        Button::Color(6),
        Button::Larger,
        Button::Outline,
        Button::Shadow,
    ] {
        let pixels = e.result();
        press(&mut e, b);
        assert!(!same(&pixels, &e.result()), "{b:?}");
        states.push(e.objects()[0].clone());
    }
    assert_eq!(
        e.selected_caption().unwrap().style,
        TextStyle {
            size: 26,
            outline: false,
            shadow: true
        }
    );
    char(&mut e, 'v');
    let origin = e.selected_caption().unwrap().at;
    drag(&mut e, at(80.0, 80.0), at(110.0, 90.0));
    let moved = e.selected_caption().unwrap().at;
    assert!(moved.dist(origin + Pt::new(30.0, 10.0)) < 0.01);
    states.push(e.objects()[0].clone());
    let handle = e.selected_caption().unwrap().bounds(e.k).max;
    let next = handle + (handle - moved);
    drag(&mut e, at(handle.x, handle.y), at(next.x, next.y));
    assert_eq!(e.selected_caption().unwrap().style.size, 52);
    states.push(e.objects()[0].clone());
    for want in states.iter().rev().skip(1) {
        ctrl(&mut e, 'z');
        assert_eq!(&e.objects()[0], want);
    }
    for want in &states[1..] {
        ctrl(&mut e, 'y');
        assert_eq!(&e.objects()[0], want);
    }
}

#[test]
fn typing_save_drag_and_zoom_export_the_same_pixels_without_the_caret() {
    use crate::image::{Compression, decode_png, encode_png};
    for (dark, scale) in [(false, 1.0), (true, 2.0)] {
        let mut e = editor();
        e.k = scale;
        e.handle(Input::Theme { dark }, e.now);
        e.handle(
            Input::Resize {
                width: 960,
                height: 600,
                scale,
            },
            e.now,
        );
        let p = e.view.to_window(Pt::new(45.0, 100.0));
        char(&mut e, 't');
        click(&mut e, p);
        e.insert_text("Тест!\nShot", e.now);
        press(&mut e, Button::Shadow);
        let result = e.result();
        assert!(!same(&result, &image()));
        e.take_damage();
        let mut frame = full(&e);
        for action in [Key::Left, Key::Up, Key::Down] {
            key(&mut e, action, false, true);
            repaint(&mut e, &mut frame);
            let actual = full(&e);
            // tiny-skia rounds a few antialiased glyph-edge pixels differently
            // after a translation. The PNG round trip below is exact.
            let mut off = 0;
            let mut worst = 0;
            for (p, q) in frame
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .zip(actual.data().as_chunks::<4>().0)
            {
                let delta = (0..3).map(|i| p[i].abs_diff(q[i])).max().unwrap();
                worst = worst.max(delta);
                off += usize::from(delta > 2);
            }
            assert!(
                off <= 24 && worst <= 16,
                "{scale} {action:?}: {off} pixels off, worst {worst}"
            );
        }
        e.handle(
            Input::Zoom {
                x: p.0,
                y: p.1,
                steps: 2,
            },
            e.now,
        );
        repaint(&mut e, &mut frame);
        assert!(same(&frame, &full(&e)));
        assert!(same(&result, &e.result()));
        ctrl(&mut e, 's');
        assert_eq!(
            e.take_requests(),
            [Request::SaveAndClose {
                file: true,
                copy: true
            }]
        );
        assert!(!e.typing());
        assert!(same(&result, &e.result()));
        let mut bytes = vec![];
        encode_png(
            canvas_of(&mut e.result()).view(),
            &mut bytes,
            Compression::Fast,
            None,
        )
        .unwrap();
        let png = decode_png(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(result.data(), png.data.as_slice());
        let drag = chrome::drag_out_rect(e.window(), scale);
        let x = drag.x as f32 + 5.0;
        let y = drag.y as f32 + 5.0;
        e.handle(Input::Down { x, y, shift: false }, e.now);
        e.handle(
            Input::Move {
                x: x + 40.0,
                y,
                shift: false,
            },
            e.now,
        );
        assert_eq!(e.take_requests(), [Request::DragFile]);
        assert!(same(&result, &e.result()));
    }
}

fn pixel(image: &Pixmap, x: i32, y: i32) -> [u8; 4] {
    image.data().as_chunks::<4>().0[y as usize * image.width() as usize + x as usize]
}

#[test]
fn redact_overwrites_bgra_even_at_the_last_row_and_column() {
    let mut e = editor();
    let original = e.snapshot();
    char(&mut e, 'h');
    assert_eq!(e.tool(), Tool::Redact);
    assert!(e.button_rect(Button::Width(Width::M)).is_empty());
    drag(&mut e, at(490., 330.), at(302.25, 218.75));
    press(&mut e, Button::Color(4));
    let c = objects::SWATCHES[4].color;
    let mask = [c.b, c.g, c.r, 255];
    let snapshot = e.snapshot();
    let out = snapshot.render();
    assert!(snapshot.matches(&e));
    assert!(!original.matches(&e));
    assert_eq!(out.data(), e.result().data());
    for y in 0..300 {
        for x in 0..400 {
            let expected = if x >= 302 && y >= 218 {
                mask
            } else {
                pixel(&e.image, x, y)
            };
            assert_eq!(pixel(&out, x, y), expected, "{x},{y}");
        }
    }
    ctrl(&mut e, 'z');
    assert_ne!(pixel(&e.result(), 399, 299), mask);
    ctrl(&mut e, 'z');
    assert!(original.matches(&e));
    assert!(!e.dirty());
    ctrl(&mut e, 'y');
    ctrl(&mut e, 'y');
    assert!(snapshot.matches(&e));
    assert_eq!(out.data(), e.result().data());
}

#[test]
fn redact_moves_resizes_and_undoes_without_fractional_edges() {
    let mut e = editor();
    press(&mut e, Button::Tool(Tool::Redact));
    drag(&mut e, at(10., 10.), at(40., 40.));
    let first = e.snapshot();
    char(&mut e, 'v');
    click(&mut e, at(37., 39.));
    assert!(first.matches(&e));
    drag(&mut e, at(25., 25.), at(45.75, 50.2));
    assert_eq!(e.objects[0].bounds(1.).min, Pt::new(31., 35.));
    let moved = e.snapshot();
    drag(&mut e, at(62., 66.), at(97.1, 81.7));
    assert_eq!(e.objects[0].bounds(1.).max, Pt::new(97., 82.));
    ctrl(&mut e, 'z');
    assert!(moved.matches(&e));
    key(&mut e, Key::Right, false, false);
    assert_eq!(e.objects[0].bounds(1.).min, Pt::new(32., 35.));
    ctrl(&mut e, 'z');
    ctrl(&mut e, 'z');
    assert!(first.matches(&e));
    drag(&mut e, at(25., 25.), at(-50., -50.));
    let corner = e.objects[0].bounds(1.).min;
    assert_eq!(corner, Pt::new(-15., -15.));
    let c = objects::SWATCHES[6].color;
    assert_eq!(pixel(&e.result(), 0, 0), [c.b, c.g, c.r, 255]);
}

#[test]
fn crop_clips_existing_objects_and_preserves_coordinates_across_undo_zoom_and_nested_crops() {
    let mut e = editor();
    // A horizontal stroke crosses the crop edge and avoids zoom-dependent
    // curve tessellation. Every exported pixel must equal the original slice.
    char(&mut e, 'l');
    drag(&mut e, at(20., 80.), at(210., 80.));
    char(&mut e, 'h');
    drag(&mut e, at(120., 120.), at(390., 250.));
    let before = e.snapshot();
    let original = before.render();
    press(&mut e, Button::Tool(Tool::Crop));
    assert!(e.button_rect(Button::Color(1)).is_empty());
    drag(&mut e, at(299., 229.), at(100., 50.));
    let cropped = e.snapshot();
    assert!(e.dirty());
    assert_eq!(e.tool(), Tool::Select);
    assert_eq!(e.view.crop(), Rect::new(100, 50, 200, 180));
    assert!(e.title().contains("200 × 180"));
    assert!(!before.matches(&e));
    let out = cropped.render();
    assert_eq!((out.width(), out.height()), (200, 180));
    assert_eq!(out.data(), e.result().data());
    for y in 0..180 {
        for x in 0..200 {
            let p = pixel(&out, x, y);
            let q = pixel(&original, x + 100, y + 50);
            assert_eq!(p, q, "{x},{y}");
        }
    }
    let shown = e.view.shown();
    let frame = full(&e);
    assert_eq!(pixel(&frame, shown.x, shown.y), pixel(&out, 0, 0));
    assert_eq!(
        pixel(&frame, shown.right() - 1, shown.bottom() - 1),
        pixel(&out, 199, 179)
    );
    e.handle(
        Input::Zoom {
            x: 480.,
            y: 322.,
            steps: 2,
        },
        e.now,
    );
    let at_source = |p| e.view.to_window(p);
    let a = at_source(Pt::new(199., 130.));
    let b = at_source(Pt::new(249., 164.));
    char(&mut e, 'c');
    drag(&mut e, a, b);
    let nested = e.snapshot();
    assert_eq!(e.view.crop(), Rect::new(199, 130, 51, 35));
    assert!(!cropped.matches(&e));
    let mask = pixel(&out, 199, 179);
    assert!(
        e.result()
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == mask)
    );
    ctrl(&mut e, 'z');
    assert!(cropped.matches(&e));
    ctrl(&mut e, 'z');
    assert!(before.matches(&e));
    ctrl(&mut e, 'y');
    ctrl(&mut e, 'y');
    assert!(nested.matches(&e));
}

#[test]
fn crop_gesture_damages_exactly_the_moving_outline_and_dim_and_can_be_cancelled() {
    let mut e = private_editor();
    char(&mut e, 'c');
    let original = e.snapshot();
    let mut frame = full(&e);
    e.take_damage();
    let t = e.now;
    let (x, y) = at(100., 120.);
    e.handle(Input::Down { x, y, shift: false }, t);
    for (x, y) in [
        at(110., 170.),
        at(250., 220.),
        at(280., 219.),
        at(45., 280.),
        at(-30., -20.),
    ] {
        e.handle(Input::Move { x, y, shift: false }, t);
        assert!(original.matches(&e));
        repaint(&mut e, &mut frame);
        assert!(same(&frame, &full(&e)), "{x},{y}");
    }
    key(&mut e, Key::Enter, false, false);
    ctrl(&mut e, 's');
    ctrl(&mut e, 'c');
    key(&mut e, Key::Escape, false, false);
    e.handle(Input::Up { x, y, shift: false }, t);
    assert!(e.take_requests().is_empty());
    assert!(!e.dirty());
    assert!(e.crop_preview().is_none());
    repaint(&mut e, &mut frame);
    assert!(same(&frame, &full(&e)));
    click(&mut e, at(10., 10.));
    assert!(!e.dirty());
    drag(&mut e, at(120., 90.), at(420., 320.));
    assert!(e.dirty());
    assert_eq!(e.view.crop(), Rect::new(120, 90, 280, 210));
    ctrl(&mut e, 'z');
    assert!(original.matches(&e));
    assert!(!e.dirty());
}

#[test]
fn private_editor_closes_without_output_and_honours_only_confirmed_destinations() {
    for dest in [Destination::Clipboard, Destination::File, Destination::Both] {
        let mut e = Editor::new_private(options(dest, true), Instant::now());
        assert!(e.is_private() && !e.has_file && e.tool() == Tool::Redact);
        assert!(e.title().contains("Сначала правки"));
        assert!(e.enter_hint().contains("Esc"));
        drag(&mut e, at(10., 20.), at(150., 160.));
        assert!(e.take_requests().is_empty());
        key(&mut e, Key::Enter, false, false);
        assert_eq!(
            e.take_requests(),
            [Request::SaveAndClose {
                file: dest.file(),
                copy: dest.clipboard()
            }]
        );
    }
    for (shortcut, button, want) in [
        (
            (Key::Char('c'), true, false),
            Button::Copy,
            Request::SaveAndClose {
                file: false,
                copy: true,
            },
        ),
        (
            (Key::Char('s'), true, false),
            Button::Save,
            Request::SaveAndClose {
                file: true,
                copy: false,
            },
        ),
        (
            (Key::Char('s'), true, true),
            Button::SaveCopy,
            Request::SaveCopyAndClose,
        ),
        ((Key::Escape, false, false), Button::Close, Request::Close),
    ] {
        for use_button in [false, true] {
            let mut e = private_editor();
            drag(&mut e, at(10., 20.), at(150., 160.));
            if use_button {
                press(&mut e, button);
            } else {
                key(&mut e, shortcut.0, shortcut.1, shortcut.2);
            }
            assert_eq!(e.take_requests().as_slice(), std::slice::from_ref(&want));
        }
    }
    let mut e = private_editor();
    drag(&mut e, at(10., 20.), at(150., 160.));
    key(&mut e, Key::Char('c'), true, true);
    key(&mut e, Key::Enter, true, false);
    e.handle(Input::Blur, e.now);
    assert!(e.take_requests().is_empty());
    e.handle(Input::Close, e.now);
    assert_eq!(e.take_requests(), [Request::Close]);
}

#[test]
fn private_editor_never_copies_a_caption_or_commits_a_cancelled_gesture() {
    let mut e = private_editor();
    let (x, y) = at(110., 80.);
    e.handle(Input::Down { x, y, shift: false }, e.now);
    e.handle(
        Input::Move {
            x: x + 100.,
            y: y + 50.,
            shift: false,
        },
        e.now,
    );
    ctrl(&mut e, 'c');
    key(&mut e, Key::Escape, false, false);
    e.handle(Input::Up { x, y, shift: false }, e.now);
    assert!(!e.dirty());
    char(&mut e, 't');
    click(&mut e, (x, y));
    e.insert_text("секрет", e.now);
    ctrl(&mut e, 'c');
    ctrl(&mut e, 'a');
    ctrl(&mut e, 'c');
    assert!(e.typing());
    assert!(e.take_requests().is_empty());
    key(&mut e, Key::Escape, false, false);
    assert!(!e.typing() && !e.dirty());
    assert!(e.take_requests().is_empty());
    key(&mut e, Key::Escape, false, false);
    assert_eq!(e.take_requests(), [Request::Close]);
}

#[test]
fn private_drag_requires_motion_before_release_and_never_issues_secondary_output() {
    let mut e = private_editor();
    drag(&mut e, at(15., 25.), at(160., 110.));
    let r = chrome::drag_out_rect(e.window(), 1.);
    let (x, y) = (r.x as f32 + 5., r.y as f32 + 5.);
    let down = Input::Down { x, y, shift: false };
    let movement = Input::Move {
        x: x + 80.,
        y,
        shift: false,
    };
    let up = Input::Up {
        x: x + 80.,
        y,
        shift: false,
    };
    let t = e.now;
    for event in [down, up, down, Input::Blur, movement, up, down] {
        e.handle(event, t);
    }
    ctrl(&mut e, 's');
    key(&mut e, Key::Escape, false, false);
    e.handle(movement, t);
    e.handle(up, t);
    assert!(e.take_requests().is_empty());
    for dropped in [false, true] {
        e.handle(down, t);
        e.handle(movement, t);
        assert_eq!(e.take_requests(), [Request::DragFile]);
        e.handle(Input::Blur, t);
        e.handle(Input::DragEnded { dropped }, t);
        if dropped {
            assert_eq!(e.take_requests(), [Request::Close]);
        } else {
            assert!(e.take_requests().is_empty());
        }
    }
}

#[test]
fn scaled_down_redactions_cover_the_entire_pointer_pixel_at_every_edge() {
    for zoom in [0.1, 0.33, 0.5, 0.67, 1.] {
        let mut e = private_editor();
        e.view.zoom_at(zoom, 480., 322.);
        e.tick(e.now);
        let shown = e.view.shown();
        let top = (shown.x as f32, shown.y as f32);
        let bottom = ((shown.right() - 1) as f32, (shown.bottom() - 1) as f32);
        char(&mut e, 'c');
        click(&mut e, top);
        assert!(!e.dirty());
        char(&mut e, 'h');
        drag(&mut e, bottom, top);
        let mask = objects::SWATCHES[6].color;
        let expected = [mask.b, mask.g, mask.r, 255];
        let out = e.snapshot().render();
        assert!(
            out.data().as_chunks::<4>().0.iter().all(|p| *p == expected),
            "{zoom}"
        );
    }
}

#[test]
fn crop_and_redaction_follow_displayed_pixels_at_fractional_zoom() {
    // At 150%, display column 31 samples source column 21, not column 20.
    // At 50% a fractional pointer x still touches an entire two-pixel footprint.
    for (zoom, start, end, src) in [
        (1.5, 31.0, 61.0, Rect::new(21, 21, 21, 21)),
        (0.5, 31.75, 61.75, Rect::new(62, 62, 62, 62)),
    ] {
        let mut e = private_editor();
        e.view.zoom_at(zoom, 480., 322.);
        e.tick(e.now);
        let shown = e.view.shown();
        let p = |d: f32| (shown.x as f32 + d, shown.y as f32 + d);
        drag(&mut e, p(end), p(start));
        let out = e.snapshot().render();
        let c = objects::SWATCHES[6].color;
        let mask = [c.b, c.g, c.r, 255];
        assert_eq!(
            pixel(&out, src.right() - 1, src.bottom() - 1),
            mask,
            "{zoom}"
        );
        assert_eq!(pixel(&out, src.x, src.y), mask, "{zoom}");
        assert_eq!(
            pixel(&out, src.x - 1, src.y),
            pixel(&e.image, src.x - 1, src.y)
        );
        ctrl(&mut e, 'z');
        char(&mut e, 'c');
        drag(&mut e, p(start), p(end));
        assert_eq!(e.view.crop(), src, "{zoom}");
        assert_eq!(pixel(&e.result(), 0, 0), pixel(&e.image, src.x, src.y));
    }
}

#[test]
fn click_inside_a_handle_does_not_change_the_document() {
    for tool in ['t', 'a', 'r'] {
        let mut e = editor();
        char(&mut e, tool);
        if tool == 't' {
            click(&mut e, at(40., 40.));
            e.insert_text("A", e.now);
            key(&mut e, Key::Enter, false, false);
        } else {
            drag(&mut e, at(100., 100.), at(40., 40.));
        }
        let original = e.snapshot();
        let point = e.objects[0].handles_at(e.k)[0].1;
        let (x, y) = e.view.to_window(point);
        click(&mut e, (x - 4., y - 4.));
        assert!(original.matches(&e), "{tool}");
        ctrl(&mut e, 'z');
        assert!(e.objects.is_empty());
    }
}

#[test]
fn magnified_mask_does_not_hide_unredacted_neighboring_pixels() {
    let mut e = private_editor();
    e.view.zoom_at(1.5, 480., 322.);
    e.tick(e.now);
    let shown = e.view.shown();
    let p = |d: i32| ((shown.x + d) as f32, (shown.y + d) as f32);
    drag(&mut e, p(30), p(60));
    char(&mut e, 'h'); // deselect so there are no handles or selection outline
    let frame = full(&e);
    let export = e.result();
    for d in 27..=65 {
        let src = (d * 2 + 1) / 3;
        assert_eq!(
            pixel(&frame, shown.x + d, shown.y + 45),
            pixel(&export, src, 30),
            "column {d}"
        );
        assert_eq!(
            pixel(&frame, shown.x + 45, shown.y + d),
            pixel(&export, 30, src),
            "row {d}"
        );
    }
}

#[test]
fn view_changes_with_a_stationary_handle_do_not_uncover_source_pixels() {
    let mut e = private_editor();
    drag(&mut e, at(50., 100.), at(349., 199.));
    let covered = e.snapshot();
    let (x, y) = at(350., 150.);
    e.handle(Input::Down { x, y, shift: false }, e.now);
    e.handle(Input::Zoom { x, y, steps: 1 }, e.now);
    assert_eq!(e.zoom(), 1.5);
    assert_eq!(e.objects[0].bounds(e.k).max.x, 350.);
    e.handle(Input::Up { x, y, shift: false }, e.now);
    assert!(covered.matches(&e));
    ctrl(&mut e, 'z');
    assert!(e.objects.is_empty());
}

#[test]
fn move_and_resize_resume_with_only_the_actual_motion_in_the_new_view() {
    for (x0, handle) in [(350., true), (250., false)] {
        let mut e = private_editor();
        drag(&mut e, at(50., 100.), at(349., 199.));
        char(&mut e, 'v');
        let covered = e.snapshot();
        let (x, y) = at(x0, 150.);
        e.handle(Input::Down { x, y, shift: false }, e.now);
        e.handle(
            Input::Move {
                x: x - 10.,
                y,
                shift: false,
            },
            e.now,
        );
        let dragged = e.snapshot();
        assert_eq!(e.objects[0].bounds(e.k).max.x, 340.);
        let x = x - 10.;
        for event in [
            Input::Zoom { x, y, steps: 3 },
            Input::Scroll { dx: 32., dy: -14. },
            Input::Resize {
                width: 1020,
                height: 650,
                scale: 1.25,
            },
            Input::Move { x, y, shift: false },
        ] {
            e.handle(event, e.now);
            assert!(dragged.matches(&e), "{event:?}");
        }
        assert_eq!(e.zoom(), 3.);
        // The last physical movement can arrive only with button-up.
        e.handle(
            Input::Up {
                x: x + 15.,
                y,
                shift: false,
            },
            e.now,
        );
        let bounds = e.objects[0].bounds(e.k);
        assert_eq!(bounds.max.x, 345.);
        assert_eq!(bounds.min.x, if handle { 50. } else { 45. });
        assert_eq!(bounds.min.y, 100.);
        ctrl(&mut e, 'z');
        assert!(covered.matches(&e));
    }
}

#[test]
fn releasing_a_stationary_draw_or_crop_after_resize_keeps_the_last_source_pixels() {
    for tool in ['h', 'c', 'a'] {
        let mut e = private_editor();
        char(&mut e, tool);
        let (x, y) = at(315., 195.);
        // A four-pixel arrow was already large enough when drawn at 100%.
        let a = if tool == 'a' {
            at(311., 195.)
        } else {
            at(130., 80.)
        };
        e.handle(
            Input::Down {
                x: a.0,
                y: a.1,
                shift: false,
            },
            e.now,
        );
        let motion = Input::Move { x, y, shift: false };
        e.handle(motion, e.now);
        let snapshot = e.snapshot();
        e.handle(
            Input::Resize {
                width: 620,
                height: 360,
                scale: 1.5,
            },
            e.now,
        );
        e.handle(motion, e.now);
        assert!(snapshot.matches(&e));
        e.handle(Input::Up { x, y, shift: false }, e.now);
        if tool == 'c' {
            assert_eq!(e.view.crop(), Rect::new(130, 80, 186, 116));
        } else {
            assert!(snapshot.matches(&e));
        }
        assert!(e.dirty());
        ctrl(&mut e, 'z');
        assert!(!e.dirty());
    }
}

#[test]
fn a_stationary_text_selection_does_not_change_with_the_window() {
    let mut e = private_editor();
    char(&mut e, 't');
    let (x, y) = at(100., 120.);
    click(&mut e, (x, y));
    e.insert_text("проверить номер заказа", e.now);
    e.handle(Input::Down { x, y, shift: false }, e.now);
    let x = x + 80.;
    e.handle(Input::Move { x, y, shift: false }, e.now);
    let selection = e.writing.as_ref().unwrap().selection();
    assert!(!selection.is_empty());
    e.handle(
        Input::Resize {
            width: 1100,
            height: 650,
            scale: 1.,
        },
        e.now,
    );
    e.handle(Input::Blur, e.now);
    assert_eq!(e.writing.as_ref().unwrap().selection(), selection);
}

#[test]
fn editing_a_cropped_caption_does_not_bring_hidden_text_back() {
    let mut e = private_editor();
    char(&mut e, 't');
    click(&mut e, at(20., 80.));
    e.insert_text("секрет · подпись", e.now);
    key(&mut e, Key::Enter, false, false);
    let origin = e.selected_caption().unwrap().at;
    char(&mut e, 'c');
    drag(&mut e, at(120., 30.), at(399., 290.));
    let cropped = e.snapshot();
    char(&mut e, 't');
    let p = e.view.to_window(Pt::new(145., 80.));
    click(&mut e, p);
    assert_eq!(content(&e), "секрет · подпись");
    key(&mut e, Key::Left, true, false);
    key(&mut e, Key::Backspace, false, false);
    assert!(cropped.matches(&e));
    press(&mut e, Button::Shadow);
    assert_eq!(e.selected_caption().unwrap().at, origin);
    key(&mut e, Key::Right, true, false);
    e.insert_text("!", e.now);
    assert_eq!(e.selected_caption().unwrap().at, origin);
    key(&mut e, Key::Enter, false, false);
    ctrl(&mut e, 'z');
    assert!(cropped.matches(&e));
}
