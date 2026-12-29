//! One background operation with a non-blocking receiver and a UI wakeup.

use std::io;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

pub(crate) struct Job<T>(Receiver<io::Result<T>>);

struct Wake<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Wake<F> {
    fn drop(&mut self) {
        if let Some(wake) = self.0.take() {
            wake();
        }
    }
}

impl<T: Send + 'static> Job<T> {
    pub fn start(
        name: &str,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().name(name.into()).spawn(move || {
            // Drop the sender before waking on unwind as well, so polling
            // a failed worker cannot leave an opening stuck forever.
            let mut notify = Wake(Some(wake));
            let send = move || tx.send(work());
            if send().is_err() {
                notify.0 = None;
            }
        })?;
        Ok(Self(rx))
    }

    #[cfg(test)]
    pub fn completed(result: io::Result<T>) -> Self {
        let (tx, rx) = mpsc::channel();
        assert!(tx.send(result).is_ok());
        Self(rx)
    }

    pub fn poll(&self) -> Option<io::Result<T>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(io::Error::other("worker stopped"))),
        }
    }
}
