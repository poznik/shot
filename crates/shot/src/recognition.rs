//! The OCR worker hands a completed result to the UI. Only an explicit copy action writes it
//! to the clipboard. Neither recognized text nor pixels are logged or saved by this window.

use std::rc::Rc;

use shot_core::geom::{Point, Rect};
use shot_core::image::Decoded;
use shot_core::ui::Input;
use shot_core::ui::recognition::{Action, Recognition};
use shot_platform::sys::{self, FormEvent, FormHandler, FormRef, FormWindow};

struct Review {
    model: Recognition,
    clipboard: Rc<sys::Clipboard>,
}

impl FormHandler for Review {
    fn private(&self) -> bool {
        true
    }

    fn event(&mut self, window: &mut FormWindow, event: FormEvent) {
        let action = match event {
            FormEvent::Refresh => Action::Redraw,
            FormEvent::Input(input) => {
                if let Input::Resize { scale, .. } = input
                    && let Some(work) = window.available_client().filter(|r| !r.is_empty())
                {
                    let (w, h) = Recognition::size(scale, work);
                    if window.size() != (w, h) {
                        // The OS may round or decline a physical size. Paint the
                        // current client even if no second resize event follows.
                        window.set_client_size(w, h);
                    }
                }
                self.model.event(input)
            }
        };
        match action {
            Action::Idle => return,
            Action::Close => return window.close(),
            Action::Copy => {
                if self.clipboard.set_text(self.model.text()).is_ok() {
                    return window.close();
                }
                self.model.copy_failed();
            }
            Action::Redraw => {}
        }
        if let Some(mut dst) = window.canvas() {
            self.model.draw(&mut dst);
        }
        let (w, h) = window.size();
        window.present(Rect::new(0, 0, w as i32, h as i32));
    }
}

pub fn open(
    image: Decoded,
    text: String,
    clipboard: Rc<sys::Clipboard>,
    dark: bool,
    follow_system: bool,
) -> Result<FormRef, &'static str> {
    const FAILED: &str = "Не удалось открыть окно проверки текста";
    let monitors = sys::monitors();
    let (x, y) = sys::cursor_pos();
    let monitor = monitors
        .iter()
        .min_by_key(|m| m.rect.distance_sq(Point::new(x, y)))
        .ok_or(FAILED)?;
    let work = FormWindow::client_area(monitor.work, monitor.scale);
    if work.is_empty() {
        return Err(FAILED);
    }
    let (w, h) = Recognition::size(monitor.scale, work);
    let client = Rect::new(
        work.x + (work.width - w as i32) / 2,
        work.y + (work.height - h as i32) / 2,
        w as i32,
        h as i32,
    );
    let model = Recognition::new(image, text, dark).ok_or(FAILED)?;
    FormWindow::open(
        "Проверка текста — Shot",
        client,
        monitor.scale,
        dark,
        follow_system,
        Box::new(Review { model, clipboard }),
    )
    .map_err(|_| FAILED)
}
