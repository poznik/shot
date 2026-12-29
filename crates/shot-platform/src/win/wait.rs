//! The main loop's wait: messages or a change in a watched folder, whichever comes first. Nothing
//! runs while neither comes (SPEC §5.4, item 7).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
};
use windows::core::HSTRING;

thread_local! {
    // A native menu, window resize or OLE drag can dispatch our messages under its own
    // message loop. Reposting there would spin. Preserve a single wake of each kind for
    // the outer loop, where it is safe to borrow the app again.
    static DEFERRED: RefCell<VecDeque<MSG>> = const { RefCell::new(VecDeque::new()) };
}

pub(super) fn defer(hwnd: HWND, message: u32) {
    DEFERRED.with_borrow_mut(|queue| {
        if !queue.iter().any(|m| m.hwnd == hwnd && m.message == message) {
            queue.push_back(MSG {
                hwnd,
                message,
                ..Default::default()
            });
        }
    });
}

pub(super) fn deferred(msg: &mut MSG) -> bool {
    match DEFERRED.with_borrow_mut(VecDeque::pop_front) {
        Some(m) => {
            *msg = m;
            true
        }
        None => false,
    }
}

/// Signals when a file in a folder is written, created, renamed or deleted.
pub struct FolderWatch(HANDLE);

impl FolderWatch {
    pub fn new(dir: &Path) -> windows::core::Result<Self> {
        let handle = unsafe {
            FindFirstChangeNotificationW(
                &HSTRING::from(dir),
                false,
                FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME,
            )
        }?;
        Ok(FolderWatch(handle))
    }
}

impl Drop for FolderWatch {
    fn drop(&mut self) {
        let _ = unsafe { FindCloseChangeNotification(self.0) };
    }
}

pub enum Wake {
    /// A message is in `msg`; dispatch it and call again.
    Message,
    /// The folder changed; the watch is armed again.
    Folder,
    /// `WM_QUIT`.
    Quit,
}

/// Takes the next queued message, or waits for one or for the folder to change.
pub fn next_event(msg: &mut MSG, folder: Option<&FolderWatch>) -> Wake {
    loop {
        // PeekMessage itself may dispatch sent messages and enter a nested loop.
        if deferred(msg)
            || unsafe { PeekMessageW(msg, None, 0, 0, PM_REMOVE) }.as_bool()
            || deferred(msg)
        {
            return if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                Wake::Quit
            } else {
                Wake::Message
            };
        }
        let handles = folder.map(|f| f.0);
        let woke = unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(handles.as_slice()),
                u32::MAX,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if let Some(f) = folder
            && woke == WAIT_OBJECT_0
        {
            let _ = unsafe { FindNextChangeNotification(f.0) };
            return Wake::Folder;
        }
    }
}
