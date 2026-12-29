//! The preview cards: `shot-core` lays them out and draws them, `shot-platform` shows
//! them; this ties both to the clock, the mouse and the results of the background saves. A click
//! on a card asks for its capture in the editor.

mod retry;

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use shot_core::draw::{Pixmap, thumbnail};
use shot_core::geom::{Point, Rect};
use shot_core::image::BgrxView;
use shot_core::naming::capture_file_name;
use shot_core::preview::{
    Card, CardAction, Placed, Side, Stack, Status, display_for, failure_reason,
};
use shot_core::theme::Palette;
use shot_platform::sys::{self, Notifier, PreviewEvent, PreviewWindows, Sprite};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::MSG;

use crate::app::{folder_label, ms};
use crate::editor::{self, SavedFile, Source};
use crate::job::Job;
use crate::log::log;

pub struct Previews {
    stack: Stack,
    last: Last,
    wake_at: Option<Instant>,
    clipboard: Rc<sys::Clipboard>,
    attempt: Option<(u64, retry::Attempt)>,
    windows: PreviewWindows,
    shown: Vec<Shown>,
    gesture: Gesture,
    // Never evict the only remaining copy of a failed capture to make room for a new one.
    displaced: Vec<Displaced>,
    // A worker outlives the card. Only the thumbnail needs to survive a dismissal.
    pending: BTreeMap<u64, Pending>,
    next_key: u64,
    failure: bool,
    dark: bool,
    saved_tx: Sender<Delivery>,
    saved_rx: Receiver<Delivery>,
    // Key by capture, never by a native window slot that another card may now use.
    exports: BTreeMap<u64, (Instant, Job<SavedFile>)>,
    /// Captures to open in the editor, and when they were clicked.
    open: Vec<(Source, Instant)>,
}

/// Only the newest requested capture can become recallable, even when disk jobs
/// complete out of order or a previous capture is retried after "Forget".
#[derive(Default)]
struct Last {
    memory_since: Option<Instant>,
    action: Option<Instant>,
    key: Option<u64>,
    source: Option<Source>,
    expires: Option<Instant>,
}

impl Last {
    fn request(&mut self, key: u64, at: Instant) -> bool {
        if self.action.is_some_and(|last| at < last) {
            return false;
        }
        self.key = Some(key);
        self.action = Some(at);
        self.source = None;
        self.expires = None;
        true
    }

    fn record(&mut self, key: u64, source: &Source, now: Instant) {
        let Some(at) = self.action.filter(|_| self.key == Some(key)) else {
            return;
        };
        self.expires = match source {
            Source::File(_) => None,
            Source::Memory { png, .. }
                if self.memory_since.is_some_and(|start| start <= at)
                    && now < at + crate::regions::LIFETIME
                    && png.len() <= crate::app::MAX_LAST_PNG =>
            {
                Some(at + crate::regions::LIFETIME)
            }
            _ => return,
        };
        self.source = Some(source.clone());
    }

    fn clear(&mut self) {
        *self = Self {
            memory_since: self.memory_since,
            action: Some(Instant::now()),
            ..Self::default()
        };
    }

    fn expire(&mut self, now: Instant) {
        if self.expires.is_some_and(|end| now >= end) {
            // Expiry is not a newer user action. A newer editor save may still finish.
            self.key = None;
            self.source = None;
            self.expires = None;
        }
    }
}

/// With previews disabled a successful file capture needs no thumbnail.
/// The worker still has the pixels when it knows whether recovery is needed.
#[derive(Clone, Copy)]
pub struct Thumbnail {
    pub scale: f32,
    pub monitor: Option<usize>,
}

impl Thumbnail {
    fn card(self, image: &BgrxView, saved: bool) -> Card {
        let status = Status::Pending(if saved {
            "Сохранение…"
        } else {
            "Копирование…"
        });
        let mut card = Card::new(image, self.scale, status, Some("Открыть · потяните в чат"))
            .expect("non-empty capture on a valid display");
        if let Some(number) = self.monitor {
            card.identify_monitor(number, image);
        }
        card
    }
}

struct Ticket {
    key: u64,
    deferred: Option<Thumbnail>,
    copy_failed: bool,
}

impl Ticket {
    fn on_save(&self, image: &BgrxView, failed: bool) -> Option<Box<Card>> {
        self.deferred
            .filter(|_| failed || self.copy_failed)
            .map(|spec| Box::new(spec.card(image, true)))
    }
}

struct Delivery {
    key: u64,
    result: Completion,
    card: Option<Box<Card>>,
}

struct Pending {
    deferred: Option<Thumbnail>,
    hidden: Option<Card>,
    work: Rect,
    side: Side,
    clicked: Option<Instant>,
    copied: Option<bool>,
    folder: Option<PathBuf>,
    retry_drag: bool,
    scale: f32,
    cache_only: bool,
}

struct Completion {
    source: Option<Source>,
    error: Option<&'static str>,
}

impl Pending {
    fn relocate(&mut self, monitors: &[sys::Monitor]) {
        if let Some((work, scale)) = display_for(
            self.work,
            self.side,
            monitors.iter().map(|m| (m.work, m.scale)),
        ) {
            self.work = work;
            self.scale = scale;
        }
    }

    fn recovery_card(&mut self, status: &Status, result: &Completion) -> Option<Card> {
        let mut card = self.hidden.take()?;
        card.status = status.clone();
        card.set_recovery(self.recovery(result));
        // A worker can return the thumbnail at the DPI it saw before the
        // original monitor went away. Size it after adding recovery actions.
        card.fit(self.work, self.scale);
        Some(card)
    }

    fn finish(&self, result: &mut Completion, open: &mut Vec<(Source, Instant)>) -> Option<Status> {
        let status = self.status(result);
        if let Some(at) = self.clicked
            && let Some(source) = if status.stays() {
                result.source.clone()
            } else {
                result.source.take()
            }
        {
            open.push((source, at));
            if !status.stays() {
                return None;
            }
        }
        if self.retry_drag && !status.stays() {
            return Some(Status::Pending("Готово. Повторите перенос"));
        }
        Some(status)
    }

    fn status(&self, result: &Completion) -> Status {
        if let Some(reason) = result.error {
            return match (self.folder.is_some(), self.copied) {
                (true, Some(false)) => Status::Warning("Не сохранено и не скопировано"),
                (true, _) => Status::Failed { reason },
                (false, Some(false)) => Status::Warning("Снимок не скопирован"),
                _ => Status::Warning("Нет копии для редактора"),
            };
        }
        match (&self.folder, self.copied) {
            (Some(_), Some(false)) => Status::Warning("Файл записан, буфер недоступен"),
            (None, Some(false)) => Status::Warning("Буфер недоступен"),
            (Some(folder), None) => Status::Saved {
                folder: folder_label(folder),
            },
            (Some(_), Some(true)) => Status::CopiedAndSaved,
            (None, _) => Status::Copied,
        }
    }
}

struct Displaced {
    key: u64,
    card: Card,
    retry: retry::Retry,
    source: Source,
    temp: Option<SavedFile>,
}

impl Displaced {
    fn relocate(&mut self, monitors: &[sys::Monitor]) {
        let p = &mut self.retry.pending;
        p.relocate(monitors);
        self.card.fit(p.work, p.scale);
    }
}

/// Window slots are reused and the buttons may change under a held pointer.
/// Require the same live card and action at both ends of a click. A delayed
/// file job must never begin a drop from the close, retry or pin button.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Gesture {
    #[default]
    Idle,
    Press(u64, CardAction),
    Drag(u64),
}

impl Gesture {
    fn release(&mut self, id: u64, action: CardAction) -> CardAction {
        if std::mem::take(self) == Self::Press(id, action) {
            action
        } else {
            CardAction::Ignore
        }
    }

    fn start_drag(&mut self, id: u64) -> bool {
        if self.release(id, CardAction::Open) != CardAction::Open {
            return false;
        }
        *self = Self::Drag(id);
        true
    }
}

struct Shown {
    key: u64,
    /// The card's id in the stack.
    id: u64,
    card: Card,
    slot: usize,
    shadow: Option<(Pixmap, Point)>,
    /// What the editor opens: the saved file, or the capture kept in memory.
    source: Option<Source>,
    retry: Option<retry::Retry>,
    temp: Option<SavedFile>,
    hover: bool,
    dragging: bool,
    closing: bool,
    /// The look changed since the window got its pixels.
    stale: bool,
    drawn: Option<Placed>,
}

impl Shown {
    /// Opening a failed capture is not a successful retry. The recovery
    /// controls, including the only remaining copy, belong to the card.
    fn keep_after_use(&self, pinned: Option<u64>) -> bool {
        pinned == Some(self.id) || self.retry.is_some()
    }

    fn open(&mut self, pinned: Option<u64>) -> Option<Source> {
        if self.keep_after_use(pinned) {
            self.source.clone()
        } else {
            self.source.take()
        }
    }
}

/// Sends what a card opens to it, from the thread that saves or keeps the capture.
pub struct Reporter {
    tx: Sender<Delivery>,
    notifier: Notifier,
    tickets: Vec<Ticket>,
}

impl Reporter {
    pub fn saved(
        &mut self,
        key: u64,
        result: io::Result<PathBuf>,
        image: &BgrxView,
        fallback: impl FnOnce() -> Option<Source>,
    ) {
        let completion = match result.and_then(SavedFile::read) {
            Ok(file) => Completion {
                source: Some(Source::File(file)),
                error: None,
            },
            Err(e) => Completion {
                source: fallback(),
                error: Some(failure_reason(&e)),
            },
        };
        let card = self
            .tickets
            .iter()
            .find(|t| t.key == key)
            .and_then(|t| t.on_save(image, completion.error.is_some()));
        self.send(key, completion, card);
    }

    pub fn kept(&mut self, key: u64, source: Option<Source>) {
        let error = source.is_none().then_some("ошибка кодирования");
        self.send(key, Completion { source, error }, None);
    }

    fn send(&mut self, key: u64, result: Completion, card: Option<Box<Card>>) {
        self.tickets.retain(|t| t.key != key);
        if self.tx.send(Delivery { key, result, card }).is_ok() {
            self.notifier.notify();
        }
    }
}

// Includes failure to create a worker and early return before the last monitor.
impl Drop for Reporter {
    fn drop(&mut self) {
        for Ticket { key, .. } in std::mem::take(&mut self.tickets) {
            self.send(
                key,
                Completion {
                    source: None,
                    error: Some("обработка прервана"),
                },
                None,
            );
        }
    }
}

impl Previews {
    /// `spares`: how many cards one capture may show at once.
    pub fn new(
        dark: bool,
        spares: usize,
        clipboard: Rc<sys::Clipboard>,
    ) -> Result<Self, sys::Error> {
        let (saved_tx, saved_rx) = mpsc::channel();
        Ok(Self {
            stack: Stack::default(),
            last: Last::default(),
            wake_at: None,
            windows: PreviewWindows::new(spares)?,
            shown: Vec::new(),
            gesture: Gesture::Idle,
            displaced: Vec::new(),
            pending: BTreeMap::new(),
            next_key: 0,
            failure: false,
            dark,
            saved_tx,
            saved_rx,
            clipboard,
            attempt: None,
            exports: BTreeMap::new(),
            open: Vec::new(),
        })
    }

    pub fn refresh_displays(&mut self) {
        if !self.shown.is_empty() || !self.pending.is_empty() || !self.displaced.is_empty() {
            self.relocate_cards(&sys::monitors());
        }
    }

    pub fn relocate_cards(&mut self, monitors: &[sys::Monitor]) {
        for p in self.pending.values_mut() {
            p.relocate(monitors);
        }
        for d in &mut self.displaced {
            d.relocate(monitors);
        }
        for s in &mut self.shown {
            if let Some(retry) = &mut s.retry {
                retry.pending.relocate(monitors);
            }
        }
        let changed = self.stack.relocate_cards(
            self.shown.iter_mut().map(|s| (s.id, &mut s.card)),
            monitors.iter().map(|m| (m.work, m.scale)),
        );
        if !changed.is_empty() {
            self.gesture = Gesture::Idle;
            for s in self.shown.iter_mut().filter(|s| changed.contains(&s.id)) {
                s.shadow = None;
                s.stale = true;
                s.hover = false;
            }
        }
        if !changed.is_empty() || !self.displaced.is_empty() {
            let now = Instant::now();
            self.update_hover(now);
            self.sync(now);
        }
    }

    pub fn remember(&self) -> bool {
        self.last.memory_since.is_some()
    }

    pub fn toggle_remember(&mut self) {
        self.last.memory_since = (!self.remember()).then(Instant::now);
        if matches!(self.last.source, Some(Source::Memory { .. })) {
            self.forget();
        }
    }

    pub fn forget(&mut self) {
        self.last.clear();
        self.arm_timer(Instant::now());
    }

    pub fn has_last(&self) -> bool {
        self.last.source.is_some()
    }

    pub fn recall(&mut self, now: Instant) -> Option<(u64, Source)> {
        self.last.expire(now);
        Some((self.last.key?, self.last.source.clone()?))
    }

    pub fn invalidate(&mut self, key: u64) {
        if self.last.key == Some(key) {
            self.forget();
        }
    }

    /// The cursor monitor, not the fastest worker, wins a multi-monitor capture.
    pub fn requested(&mut self, key: Option<u64>) {
        if let Some(key) = key {
            self.last.request(key, Instant::now());
        } else {
            self.last.clear();
        }
        self.arm_timer(Instant::now());
    }

    pub fn editor_output(&mut self, (at, source): (Instant, Option<Source>)) {
        self.next_key += 1;
        let now = Instant::now();
        if self.last.request(self.next_key, at)
            && let Some(source) = source
        {
            self.last.record(self.next_key, &source, now);
        }
        self.arm_timer(now);
    }

    pub fn wake_at(&mut self, when: Option<Instant>) {
        if self.wake_at != when {
            self.wake_at = when;
            self.arm_timer(Instant::now());
        }
    }

    /// Wakes the main loop from another thread.
    pub fn notifier(&self) -> Notifier {
        self.windows.notifier()
    }

    pub fn reporter(&self, keys: Vec<u64>) -> Reporter {
        Reporter {
            tickets: keys
                .into_iter()
                .map(|key| {
                    let p = &self.pending[&key];
                    Ticket {
                        key,
                        deferred: p.deferred,
                        copy_failed: p.copied == Some(false),
                    }
                })
                .collect(),
            tx: self.saved_tx.clone(),
            notifier: self.windows.notifier(),
        }
    }

    /// The theme changed: cards drawn from now on use it.
    pub fn set_dark(&mut self, dark: bool) {
        if self.dark != dark {
            self.dark = dark;
            for s in &mut self.shown {
                s.stale = true;
                s.shadow = None;
            }
            self.sync(Instant::now());
        }
    }

    pub fn take_failure(&mut self) -> bool {
        std::mem::take(&mut self.failure)
    }

    pub fn busy(&self) -> bool {
        !self.pending.is_empty() || !self.exports.is_empty()
    }

    pub fn recovery_full(&self) -> bool {
        self.displaced.len() >= 3
    }

    pub fn full(&self) -> bool {
        self.pending.len() >= 3
    }

    pub fn notice(&mut self, work: Rect, scale: f32, side: Side, message: &'static str) {
        if let Some(card) = Card::notice(scale, message) {
            self.next_key += 1;
            let _ = self.put(self.next_key, card, work, side, None);
        }
    }

    pub fn inform(&mut self, work: Rect, scale: f32, side: Side, message: &'static str) {
        if let Some(mut card) = Card::notice(scale, message) {
            self.next_key += 1;
            card.status = Status::Info(message);
            let _ = self.put(
                self.next_key,
                card,
                work,
                side,
                Some(Duration::from_secs(5)),
            );
        }
    }

    /// A successful clipboard-only shot with previews disabled needs no thumbnail.
    pub fn cache_only(&mut self, work: Rect, side: Side, scale: f32) -> u64 {
        self.next_key += 1;
        self.pending.insert(
            self.next_key,
            Pending {
                deferred: None,
                hidden: None,
                work,
                side,
                clicked: None,
                copied: Some(true),
                folder: None,
                retry_drag: false,
                scale,
                cache_only: true,
            },
        );
        self.next_key
    }

    pub fn add(
        &mut self,
        spec: Thumbnail,
        image: &BgrxView,
        placement: (Rect, Side),
        timeout: Option<Duration>,
        folder: Option<PathBuf>,
    ) -> u64 {
        let (work, side) = placement;
        self.next_key += 1;
        let key = self.next_key;
        // A clipboard-only failure can arrive with previews disabled. It has
        // no file worker to build its recovery card, so keep that one now.
        let deferred = (timeout.is_none() && folder.is_some()).then_some(spec);
        let hidden = if deferred.is_some() {
            None
        } else {
            let card = spec.card(image, folder.is_some());
            if timeout.is_some() {
                self.put(key, card, work, side, timeout)
            } else {
                Some(card)
            }
        };
        self.pending.insert(
            key,
            Pending {
                hidden,
                deferred,
                work,
                side,
                clicked: None,
                copied: None,
                folder,
                retry_drag: false,
                scale: spec.scale,
                cache_only: false,
            },
        );
        key
    }

    /// The clipboard reports synchronously. A failed copy needs a card even with previews off.
    pub fn copied(&mut self, key: u64, ok: bool) {
        let Some(p) = self.pending.get_mut(&key) else {
            return;
        };
        p.copied = Some(ok);
        if let Some(s) = self.shown.iter_mut().find(|s| s.key == key) {
            s.card.status = match (ok, p.folder.is_some()) {
                (true, true) => Status::Pending("Скопировано, сохраняем…"),
                (true, false) => Status::Copied,
                (false, true) => Status::Warning("Нет буфера, сохраняем…"),
                (false, false) => Status::Warning("Буфер недоступен"),
            };
            s.stale = true;
            if !ok {
                self.stack.keep(s.id);
            }
            self.sync(Instant::now());
        }
    }

    fn put(
        &mut self,
        key: u64,
        card: Card,
        work: Rect,
        side: Side,
        timeout: Option<Duration>,
    ) -> Option<Card> {
        let remaining = self.insert(key, card, work, side, timeout);
        self.sync(Instant::now());
        remaining
    }

    fn insert(
        &mut self,
        key: u64,
        card: Card,
        work: Rect,
        side: Side,
        timeout: Option<Duration>,
    ) -> Option<Card> {
        let slot = match self.windows.acquire() {
            Ok(slot) => slot,
            Err(e) => {
                log!("preview window: {e}");
                return Some(card);
            }
        };
        let now = Instant::now();
        let g = card.geometry;
        let timeout = timeout.filter(|_| !card.status.stays());
        let id = self
            .stack
            .add(now, (g.width, g.height), work, side, g.scale, timeout);
        self.shown.push(Shown {
            key,
            id,
            card,
            slot,
            shadow: None,
            source: None,
            retry: None,
            temp: None,
            hover: false,
            dragging: false,
            closing: false,
            stale: true,
            drawn: None,
        });
        None
    }

    /// Handles a message to the preview windows; false when it is not theirs.
    #[cfg(windows)]
    pub fn event(&mut self, msg: &MSG) -> bool {
        let Some(event) = self.windows.event(msg) else {
            return false;
        };
        self.handle(event);
        true
    }

    /// Applies what happened to the cards.
    pub fn handle(&mut self, event: PreviewEvent) {
        let now = Instant::now();
        match event {
            PreviewEvent::Enter(slot) | PreviewEvent::Leave(slot) => {
                let enter = matches!(event, PreviewEvent::Enter(_));
                if let Some(s) = self.shown.iter_mut().find(|s| s.slot == slot) {
                    s.hover = enter;
                    s.stale = true;
                }
                self.update_hover(now);
            }
            PreviewEvent::Press { slot, at } => {
                self.gesture = self
                    .shown
                    .iter()
                    .find(|s| {
                        s.slot == slot
                            && !s.closing
                            && !s.dragging
                            && self.attempt.as_ref().is_none_or(|(k, _)| *k != s.key)
                    })
                    .map_or(Gesture::Idle, |s| {
                        Gesture::Press(s.id, s.card.hit(at, s.hover))
                    });
                return;
            }
            PreviewEvent::Click { slot, at } => {
                if let Some(s) = self.shown.iter_mut().find(|s| s.slot == slot)
                    && !s.closing
                    && !s.dragging
                {
                    let key = s.key;
                    if self.attempt.as_ref().is_some_and(|(k, _)| *k == key) {
                        return;
                    }
                    match self.gesture.release(s.id, s.card.hit(at, s.hover)) {
                        CardAction::Pin => {
                            let next = (self.stack.pinned() != Some(s.id)).then_some(s.id);
                            self.stack.pin(next, now);
                            for card in &mut self.shown {
                                if let Some(pinned) = &mut card.card.pin
                                    && *pinned != (Some(card.id) == next)
                                {
                                    *pinned = Some(card.id) == next;
                                    card.hover = false;
                                    card.stale = true;
                                }
                            }
                            self.update_hover(now);
                            self.sync(now);
                            return;
                        }
                        CardAction::Open => {
                            if let Some(source) = s.open(self.stack.pinned()) {
                                self.open.push((source, now));
                                if s.keep_after_use(self.stack.pinned()) {
                                    return;
                                }
                            } else if let Some(p) = self.pending.get_mut(&key) {
                                p.clicked = Some(now);
                            }
                        }
                        action @ (CardAction::Retry | CardAction::ChooseFolder) => {
                            self.retry(key, action == CardAction::ChooseFolder);
                            self.sync(now);
                            return;
                        }
                        CardAction::Close => {}
                        CardAction::Ignore => return,
                    }
                    // The cursor stays over a card that fades: it no longer holds the stack.
                    s.closing = true;
                    s.hover = false;
                    self.stack.close(now, s.id);
                    self.update_hover(now);
                }
            }
            PreviewEvent::Drag { slot, .. } => self.start_drag(slot, now),
            PreviewEvent::DragEnded { slot, result } => self.finish_drag(slot, result, now),
            PreviewEvent::Internal => return,
            PreviewEvent::Timer => {}
            PreviewEvent::Notify => self.poll(),
        }
        self.sync(now);
    }

    fn update_hover(&mut self, now: Instant) {
        let hover = self.shown.iter().any(|s| {
            (s.hover && self.stack.pinned() != Some(s.id))
                || s.dragging
                || self.exports.contains_key(&s.key)
        });
        self.stack.hover(now, hover);
    }

    /// The captures clicked since the last call, and when, to open in the editor.
    pub fn take_open(&mut self) -> Vec<(Source, Instant)> {
        std::mem::take(&mut self.open)
    }

    fn start_drag(&mut self, slot: usize, now: Instant) {
        let Some(key) = self
            .shown
            .iter()
            .find(|s| s.slot == slot)
            .filter(|s| {
                !s.closing
                    && !s.dragging
                    && self.gesture.start_drag(s.id)
                    && self.attempt.as_ref().is_none_or(|(k, _)| *k != s.key)
            })
            .map(|s| s.key)
        else {
            return;
        };
        if let Some(p) = self.pending.get_mut(&key) {
            p.retry_drag = true;
            if let Some(s) = self.shown.iter_mut().find(|s| s.key == key) {
                s.card.status = Status::Pending("Готовим файл для переноса…");
                self.stack.hold(s.id);
                s.stale = true;
            }
            return;
        }
        self.prepare_drag(key, now);
    }

    fn prepare_drag(&mut self, key: u64, now: Instant) {
        let Some(s) = self
            .shown
            .iter_mut()
            .find(|s| s.key == key && !s.closing && !s.dragging)
        else {
            return;
        };
        if self.exports.contains_key(&key) {
            return;
        }
        let Some(source) = s.source.clone() else {
            return;
        };
        if self.exports.len() >= 3 {
            self.stack.keep(s.id);
            s.card.status = Status::Warning("Повторите перенос позже");
            s.stale = true;
            return;
        }
        let temp = s.temp.clone();
        let notifier = self.windows.notifier();
        match Job::start(
            "shot-export",
            move || export(source, temp),
            move || notifier.notify(),
        ) {
            Ok(job) => {
                self.exports.insert(key, (now, job));
                self.stack.hover(now, true);
            }
            Err(e) => self.drag_ready(key, now, Err(e)),
        }
    }

    fn drag_ready(&mut self, key: u64, t0: Instant, result: io::Result<SavedFile>) {
        let now = Instant::now();
        self.update_hover(now);
        let Some(s) = self
            .shown
            .iter_mut()
            .find(|s| s.key == key && !s.closing && !s.dragging)
        else {
            return;
        };
        let slot = s.slot;
        let file = match result {
            Ok(file) => file,
            Err(e) => {
                log!("preview: export failed: {:?}", e.kind());
                if matches!(s.source, Some(Source::File(_))) {
                    s.card.status = Status::Warning("Файл изменён или удалён");
                    s.card.action = None;
                } else {
                    s.card.status = Status::Failed {
                        reason: failure_reason(&e),
                    };
                }
                s.stale = true;
                self.stack.keep(s.id);
                return;
            }
        };
        if matches!(s.source, Some(Source::Memory { .. })) {
            s.temp = Some(file.clone());
        }
        if self.gesture != Gesture::Drag(s.id) || !self.windows.drag_held(slot) {
            if !s.card.status.stays() {
                s.card.status = Status::Pending("Готово. Повторите перенос");
            }
            s.stale = true;
            self.stack.hold(s.id);
            return;
        }
        self.gesture = Gesture::Idle;
        let path = file.path;
        let scaled = {
            let Some(s) = self.shown.iter_mut().find(|s| s.key == key) else {
                return;
            };
            s.dragging = true;
            let view = editor::view_of(&s.card.thumb);
            let k = (editor::DRAG_IMAGE * s.card.geometry.scale
                / view.width.max(view.height) as f32)
                .min(1.0);
            let size = |side: u32| ((side as f32 * k).round() as u32).max(1);
            (k < 1.0)
                .then(|| thumbnail(&view, size(view.width), size(view.height)))
                .flatten()
        };
        self.stack.hover(now, true);
        log!("preview: drag ready in {:.1} ms", ms(t0.elapsed()));
        let outcome = {
            let Some(s) = self.shown.iter().find(|s| s.key == key) else {
                return;
            };
            let image = scaled
                .as_ref()
                .map_or_else(|| editor::view_of(&s.card.thumb), editor::view_of);
            self.windows.drag_file(slot, &path, Some(image))
        };
        if let Some(result) = outcome {
            self.finish_drag(slot, result, Instant::now());
        }
    }

    fn finish_drag(
        &mut self,
        slot: usize,
        result: Result<(bool, String), sys::Error>,
        now: Instant,
    ) {
        let dropped = match result {
            Ok((dropped, how)) => {
                let what = if dropped { "dropped" } else { "dropped off" };
                log!("preview: drag {what} ({how})");
                dropped
            }
            Err(e) => {
                log!("preview: drag failed: {e}");
                false
            }
        };
        let Some(active) = self.shown.iter().find(|s| s.slot == slot && s.dragging) else {
            return;
        };
        if dropped && !active.keep_after_use(self.stack.pinned()) {
            if let Some(s) = self.shown.iter_mut().find(|s| s.slot == slot) {
                s.dragging = false;
                s.closing = true;
                s.hover = false;
                s.source = None;
                self.stack.close(now, s.id);
            }
        } else {
            let inside = self.windows.cursor_over(slot);
            if let Some(s) = self.shown.iter_mut().find(|s| s.slot == slot) {
                s.dragging = false;
                if s.hover != inside {
                    s.hover = inside;
                    s.stale = true;
                }
            }
        }
        self.update_hover(now);
    }

    pub fn poll(&mut self) {
        self.last.expire(Instant::now());
        let mut changed = self.poll_retry();
        while let Ok(Delivery { key, result, card }) = self.saved_rx.try_recv() {
            if let Some(p) = self.pending.get_mut(&key)
                && p.deferred.take().is_some()
            {
                p.hidden = card.map(|v| *v).or_else(|| {
                    // Failure to start a worker or premature worker exit.
                    if result.error.is_some() {
                        Card::notice(p.scale, "Обработка прервана")
                    } else {
                        None
                    }
                });
            }
            self.apply_result(key, result);
            changed = true;
        }
        while let Some((key, t0, result)) = self
            .exports
            .iter()
            .find_map(|(&key, (t0, job))| job.poll().map(|result| (key, *t0, result)))
        {
            self.exports.remove(&key);
            self.drag_ready(key, t0, result);
            changed = true;
        }
        if changed {
            self.sync(Instant::now());
        }
    }

    fn apply_result(&mut self, key: u64, mut result: Completion) {
        let Some(mut pending) = self.pending.remove(&key) else {
            return;
        };
        if let Some(source) = &result.source
            && (matches!(source, Source::File(_)) || pending.copied == Some(true))
        {
            self.last.record(key, source, Instant::now());
        }
        if pending.cache_only {
            if result.source.is_none() && self.last.key == Some(key) && self.remember() {
                self.inform(
                    pending.work,
                    pending.scale,
                    pending.side,
                    "В буфере, без копии в памяти",
                );
            }
            return;
        }
        let Some(status) = pending.finish(&mut result, &mut self.open) else {
            return;
        };
        self.failure |= status.stays();
        let actionable = result.source.is_some();
        let recovery = pending.recovery(&result);
        let retry_drag = pending.retry_drag;
        if !self.shown.iter().any(|s| s.key == key)
            && status.stays()
            && let Some(card) = pending.recovery_card(&status, &result)
            && let Some(card) = self.put(key, card, pending.work, pending.side, None)
        {
            // Allocation or display-affinity failure must not discard the only
            // source of a failed capture. Retry when the stack can show it.
            if recovery.is_some()
                && let Some(source) = result.source
            {
                self.displaced.push(Displaced {
                    key,
                    card,
                    source,
                    temp: None,
                    retry: retry::Retry {
                        pending,
                        error: result.error,
                    },
                });
            }
            return;
        }
        if let Some(s) = self.shown.iter_mut().find(|s| s.key == key) {
            if status.stays() {
                self.stack.keep(s.id);
                s.closing = false;
            }
            s.card.pin = (actionable && !status.stays()).then_some(false);
            s.card.status = status;
            if !actionable {
                s.card.action = None;
            }
            s.source = result.source;
            if recovery.is_some() {
                s.card.set_recovery(recovery);
                s.shadow = None;
                self.stack
                    .resize_recovery(s.id, &mut s.card, pending.scale, Instant::now());
                s.retry = Some(retry::Retry {
                    pending,
                    error: result.error,
                });
            }
            s.stale = true;
        }
        if retry_drag
            && actionable
            && self.shown.iter().any(|s| {
                s.key == key
                    && self.gesture == Gesture::Drag(s.id)
                    && self.windows.drag_held(s.slot)
            })
        {
            self.prepare_drag(key, Instant::now());
        }
    }

    fn restore_displaced(&mut self) {
        while let Some(index) = self.displaced.iter().position(|d| {
            let g = d.card.geometry;
            let p = &d.retry.pending;
            self.stack.has_room(g.height, p.work, p.side, g.scale)
        }) {
            let Displaced {
                key,
                card,
                retry,
                source,
                temp,
            } = self.displaced.remove(index);
            let p = &retry.pending;
            if let Some(card) = self.insert(key, card, p.work, p.side, None) {
                self.displaced.push(Displaced {
                    key,
                    card,
                    retry,
                    source,
                    temp,
                });
                break;
            }
            let s = self.shown.last_mut().expect("inserted card");
            s.retry = Some(retry);
            s.source = Some(source);
            s.temp = temp;
        }
    }

    /// Brings the windows in line with the stack and sets the timer for its next change.
    fn sync(&mut self, now: Instant) {
        self.stack.update(now);
        let mut placed: Vec<Placed> = self.stack.placed(now).collect();
        let mut removed = false;
        for i in (0..self.shown.len()).rev() {
            if !placed.iter().any(|p| p.id == self.shown[i].id) {
                let s = self.shown.swap_remove(i);
                self.windows.release(s.slot);
                removed = true;
                if let Some(p) = self.pending.get_mut(&s.key) {
                    p.hidden = Some(s.card);
                } else if !s.closing
                    && let (Some(retry), Some(source)) = (s.retry, s.source)
                {
                    self.displaced.push(Displaced {
                        key: s.key,
                        card: s.card,
                        retry,
                        source,
                        temp: s.temp,
                    });
                }
            }
        }
        if removed {
            self.update_hover(now);
        }
        if removed || !self.displaced.is_empty() {
            self.restore_displaced();
            placed.clear();
            placed.extend(self.stack.placed(now));
        }
        let windows = &mut self.windows;
        let palette = Palette::of(self.dark);
        for p in &placed {
            let Some(s) = self.shown.iter_mut().find(|s| s.id == p.id) else {
                continue;
            };
            if !s.stale && s.drawn == Some(*p) {
                continue;
            }
            let card = s.stale.then(|| s.card.render(palette, s.hover)).flatten();
            let new_shadow = s.shadow.is_none();
            if new_shadow {
                s.shadow = s.card.render_shadow(palette);
            }
            let Some((shadow, offset)) = &s.shadow else {
                continue;
            };
            let shadow_at = Point::new(p.at.x - offset.x, p.at.y - offset.y);
            let result = windows.update(
                s.slot,
                card.as_ref().map(sprite),
                p.at,
                new_shadow.then(|| sprite(shadow)),
                shadow_at,
                p.alpha,
            );
            if let Err(e) = result {
                log!("preview: {e}");
                continue;
            }
            s.stale = false;
            s.drawn = Some(*p);
        }
        self.arm_timer(now);
    }

    fn arm_timer(&mut self, now: Instant) {
        self.last.expire(now);
        let deadline = self
            .stack
            .next_deadline(now)
            .into_iter()
            .chain(self.last.expires)
            .chain(self.wake_at)
            .min();
        self.windows
            .set_timer(deadline.map(|t| t.saturating_duration_since(now)));
    }
}

/// Run every filesystem operation, including stale-file checks, off the window thread.
fn export(source: Source, temp: Option<SavedFile>) -> io::Result<SavedFile> {
    match source {
        Source::File(file) if file.current() => Ok(file),
        Source::File(_) => Err(io::ErrorKind::NotFound.into()),
        Source::Memory { png, time } => {
            if let Some(file) = temp
                && file.current()
            {
                return Ok(file);
            }
            let path = editor::write_bytes_for_drag(&png, &capture_file_name(time, None))?;
            SavedFile::read(path)
        }
    }
}

fn sprite(p: &Pixmap) -> Sprite<'_> {
    Sprite {
        data: p.data(),
        width: p.width(),
        height: p.height(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pending() -> Pending {
        Pending {
            deferred: None,
            hidden: None,
            work: Rect::new(0, 0, 800, 600),
            side: Side::Right,
            clicked: None,
            copied: None,
            folder: Some("shots".into()),
            retry_drag: false,
            scale: 1.0,
            cache_only: false,
        }
    }
    fn memory() -> Completion {
        Completion {
            source: Some(Source::Memory {
                png: vec![0; 4].into(),
                time: sys::local_time(),
            }),
            error: None,
        }
    }

    fn screen(work: Rect, scale: f32) -> sys::Monitor {
        sys::Monitor {
            id: 1,
            rect: work,
            work,
            scale,
            primary: true,
        }
    }

    #[test]
    fn a_late_failure_with_previews_off_follows_the_remaining_display() {
        let mut p = pending();
        p.work = Rect::new(-2048, 0, 2048, 1280);
        p.scale = 2.;
        p.copied = Some(false);
        p.deferred = Some(Thumbnail {
            scale: p.scale,
            monitor: Some(2),
        });
        let worker = Ticket {
            key: 1,
            deferred: p.deferred,
            copy_failed: true,
        };
        let right = screen(Rect::new(0, 0, 1024, 700), 1.);
        p.relocate(&[right]);
        p.relocate(&[]);
        assert_eq!((p.work, p.scale), (right.work, 1.));

        // The outstanding job still has the old screen and reports both failures.
        let data = [11, 33, 99, 255].repeat(480 * 480);
        let image = BgrxView {
            data: &data,
            width: 480,
            height: 480,
            stride: 480 * 4,
        };
        p.hidden = worker.on_save(&image, true).map(|card| *card);
        assert_eq!(p.hidden.as_ref().unwrap().geometry.scale, 2.);
        let mut result = memory();
        result.error = Some("disk");
        let card = p.recovery_card(&p.status(&result), &result).unwrap();
        assert_eq!(card.geometry.scale, 1.);
        let y = card.geometry.height - 20;
        assert_eq!(card.hit(Point::new(30, y), false), CardAction::Retry);
        assert_eq!(
            card.hit(Point::new(180, y), false),
            CardAction::ChooseFolder
        );

        // Even when no native window was available, the only copy can
        // re-enter an empty column on a smaller replacement desktop.
        let mut displaced = Displaced {
            key: 1,
            card,
            source: result.source.unwrap(),
            retry: retry::Retry {
                pending: p,
                error: result.error,
            },
            temp: None,
        };
        let small = screen(Rect::new(-320, 10, 320, 240), 1.5);
        displaced.relocate(&[small]);
        let g = displaced.card.geometry;
        let p = &displaced.retry.pending;
        assert_eq!(p.work, small.work);
        let mut stack = Stack::default();
        assert!(stack.has_room(g.height, p.work, p.side, g.scale));
        let now = Instant::now();
        stack.add(now, (g.width, g.height), p.work, p.side, g.scale, None);
        let at = stack.placed(now).next().unwrap().at;
        assert!(small.work.contains(at.x, at.y));
        assert!(small.work.contains(at.x + g.width - 1, at.y + g.height - 1));
        assert_eq!(
            displaced.card.hit(Point::new(20, g.height - 10), false),
            CardAction::Retry
        );
    }

    #[test]
    fn hidden_preview_only_builds_a_thumbnail_for_failed_destinations() {
        let data = [14, 52, 77, 0].repeat(32 * 12);
        let frame = BgrxView {
            width: 32,
            height: 12,
            data: &data,
            stride: 128,
        };
        let spec = Thumbnail {
            scale: 1.25,
            monitor: Some(2),
        };
        let visible = spec.card(&frame, true);
        for copy_failed in [false, true] {
            for failed in [false, true] {
                let ticket = Ticket {
                    key: 7,
                    deferred: Some(spec),
                    copy_failed,
                };
                let card = ticket.on_save(&frame, failed);
                assert_eq!(card.is_some(), copy_failed || failed);
                if let Some(card) = card {
                    assert_eq!(card.geometry, visible.geometry);
                    assert_eq!(card.thumb.data(), visible.thumb.data());
                    assert_eq!(
                        card.render(Palette::of(true), false).unwrap().data(),
                        visible.render(Palette::of(true), false).unwrap().data()
                    );
                }
                let already_shown = Ticket {
                    deferred: None,
                    ..ticket
                };
                assert!(already_shown.on_save(&frame, failed).is_none());
            }
        }
    }

    #[test]
    #[ignore = "synthetic release timings"]
    fn measure_preview_paths() {
        use std::hint::black_box;
        let (width, height) = (3840, 2160);
        let data = [14, 52, 77, 0].repeat(width * height);
        let frame = BgrxView {
            width: width as u32,
            height: height as u32,
            data: &data,
            stride: width * 4,
        };
        for scale in [1., 2.] {
            let spec = Thumbnail {
                scale,
                monitor: Some(2),
            };
            let ticket = Ticket {
                key: 1,
                deferred: Some(spec),
                copy_failed: false,
            };
            let mut shown = spec.card(&frame, true);
            shown.pin = Some(true);
            let bench = |label: &str, work: &mut dyn FnMut()| {
                let mut times = Vec::new();
                for i in 0..103 {
                    let t = Instant::now();
                    work();
                    if i >= 3 {
                        times.push(t.elapsed());
                    }
                }
                times.sort_unstable();
                println!(
                    "{label} scale={scale} p50 {:?} p95 {:?}",
                    times[49], times[94]
                );
            };
            bench("eager thumbnail", &mut || {
                black_box(spec.card(black_box(&frame), true));
            });
            bench("deferred success", &mut || {
                black_box(black_box(&ticket).on_save(black_box(&frame), false));
            });
            bench("deferred recovery", &mut || {
                black_box(ticket.on_save(black_box(&frame), true));
            });
            bench("pinned card repaint", &mut || {
                black_box(shown.render(Palette::of(true), true).unwrap());
            });
        }
    }

    #[test]
    fn press_targets_survive_hover_changes_and_delayed_completions() {
        use CardAction::*;
        for action in [Close, Retry, ChooseFolder, Pin, Ignore] {
            let mut gesture = Gesture::Press(1, action);
            assert!(!gesture.start_drag(1));
            assert_ne!(gesture, Gesture::Drag(1));
            // Leaving a button is a cancellation, never "open".
            assert_eq!(Gesture::Press(1, action).release(1, Open), Ignore);
            assert_eq!(Gesture::Press(1, Open).release(1, action), Ignore);
        }
        let mut gesture = Gesture::Press(1, Open);
        assert!(!gesture.start_drag(2));
        assert_eq!(Gesture::Press(1, Close).release(2, Close), Ignore);
        assert_eq!(Gesture::Press(1, Pin).release(1, Pin), Pin);
        assert_eq!(Gesture::Press(1, Open).release(1, Open), Open);
        let mut gesture = Gesture::Press(1, Open);
        assert!(gesture.start_drag(1));
        assert_eq!(gesture, Gesture::Drag(1));
        assert_eq!(gesture.release(1, Open), Ignore);
        assert_eq!(gesture, Gesture::Idle);
    }

    #[test]
    fn opening_the_only_recoverable_copy_keeps_its_retry_and_source() {
        let mut card = Shown {
            key: 3,
            id: 5,
            card: Card::notice(1., "Ошибка").unwrap(),
            slot: 0,
            shadow: None,
            source: memory().source,
            retry: Some(retry::Retry {
                pending: pending(),
                error: Some("disk"),
            }),
            temp: None,
            hover: true,
            dragging: false,
            closing: false,
            stale: false,
            drawn: None,
        };
        assert!(card.open(None).is_some());
        assert!(card.retry.is_some() && card.source.is_some());
        assert!(card.keep_after_use(None));
        card.retry = None;
        assert!(card.open(Some(5)).is_some());
        assert!(card.source.is_some());
        assert!(card.open(Some(7)).is_some());
        assert!(card.source.is_none());
    }

    #[test]
    fn recall_memory_is_opt_in_bounded_and_never_resurrected_by_late_jobs() {
        let mut last = Last::default();
        let now = Instant::now();
        let source = memory().source.unwrap();
        last.request(1, now);
        last.record(1, &source, now);
        assert!(last.source.is_none());
        last.memory_since = Some(now + Duration::from_secs(1));
        last.record(1, &source, now + Duration::from_secs(2));
        assert!(last.source.is_none());
        let now = now + Duration::from_secs(3);
        last.request(2, now);
        assert!(!last.request(7, now - Duration::from_secs(1)));
        last.record(1, &source, now);
        assert!(last.source.is_none());
        last.record(2, &source, now);
        last.expire(now + Duration::from_secs(299));
        assert!(last.source.is_some());
        last.expire(now + Duration::from_secs(300));
        assert!(last.source.is_none());
        last.request(3, now + Duration::from_secs(301));
        last.record(
            3,
            &Source::Memory {
                png: vec![0; crate::app::MAX_LAST_PNG + 1].into(),
                time: sys::local_time(),
            },
            now,
        );
        assert!(last.source.is_none());
        last.clear();
        assert!(!last.request(9, Instant::now() - Duration::from_secs(1)));
        last.record(3, &source, now);
        assert!(last.source.is_none());
    }

    #[test]
    fn drag_checks_the_original_and_reuses_an_unchanged_temporary_file() {
        let path = std::env::temp_dir().join(format!(
            "shot-preview-export-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::File::create_new(&path).unwrap();
        let file = SavedFile::read(path.clone()).unwrap();
        let source = Source::File(file.clone());
        assert_eq!(export(source.clone(), None).unwrap().path, path);
        assert_eq!(
            export(memory().source.unwrap(), Some(file)).unwrap().path,
            path
        );
        std::fs::write(&path, b"changed outside Shot").unwrap();
        assert!(export(source.clone(), None).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(export(source, None).is_err());
    }

    #[test]
    fn only_failed_destinations_are_offered_for_recovery() {
        use shot_core::preview::Recovery::*;
        let mut p = pending();
        let mut result = memory();
        result.error = Some("disk");
        for (copied, expected) in [(None, Save), (Some(true), Save), (Some(false), Both)] {
            p.copied = copied;
            assert_eq!(p.recovery(&result), Some(expected));
        }
        let folder = p.folder.clone();
        let mut open = Vec::new();
        // Dismissing a picker restores the same failure and the same capture.
        assert!(p.finish(&mut result, &mut open).unwrap().stays());
        assert_eq!(p.folder, folder);
        assert_eq!(p.recovery(&result), Some(Both));
        result.error = None;
        assert_eq!(p.recovery(&result), Some(Copy));
        p.folder = None;
        assert_eq!(p.recovery(&result), Some(Copy));
        p.copied = Some(true);
        assert_eq!(p.recovery(&result), None);
        p.copied = Some(false);
        result.source = None;
        assert_eq!(p.recovery(&result), None);
    }

    #[test]
    fn clipboard_and_file_results_are_independent() {
        let mut p = pending();
        let mut result = memory();
        assert_eq!(
            p.status(&result),
            Status::Saved {
                folder: "shots".into()
            }
        );
        p.copied = Some(true);
        assert_eq!(p.status(&result), Status::CopiedAndSaved);
        p.copied = Some(false);
        assert!(p.status(&result).stays());
        result.error = Some("disk");
        assert!(p.status(&result).stays());
        p.folder = None;
        result.error = None;
        assert!(p.status(&result).stays());
        p.copied = Some(true);
        assert_eq!(p.status(&result), Status::Copied);
    }
    #[test]
    fn an_early_click_keeps_the_error_and_opens_the_recovered_capture_once() {
        let mut p = pending();
        let at = Instant::now();
        p.clicked = Some(at);
        let mut open = Vec::new();
        let mut failed = memory();
        failed.error = Some("disk");
        assert!(p.finish(&mut failed, &mut open).unwrap().stays());
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1, at);
        assert!(failed.source.is_some());
        assert!(p.finish(&mut memory(), &mut open).is_none());
        assert_eq!(open.len(), 2);
        let mut no_image = Completion {
            source: None,
            error: Some("encode"),
        };
        p.folder = None;
        assert!(p.finish(&mut no_image, &mut open).unwrap().stays());
        assert_eq!(open.len(), 2);
    }
    #[test]
    fn a_deferred_drag_never_hides_an_error() {
        let mut p = pending();
        p.retry_drag = true;
        let mut result = memory();
        assert!(matches!(
            p.finish(&mut result, &mut Vec::new()),
            Some(Status::Pending(_))
        ));
        assert!(result.source.is_some());
        result.error = Some("disk");
        assert!(p.finish(&mut result, &mut Vec::new()).unwrap().stays());
    }
}
