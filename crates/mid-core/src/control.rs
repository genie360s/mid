//! Cancellation control for in-flight downloads.
//!
//! A [`Control`] is a cheap, shared flag the download workers poll between chunks. Setting
//! it cancels the download: workers flush what they have, the engine persists the `.mid`
//! sidecar, and [`crate::download::Downloader::download`] returns [`crate::Error::Cancelled`].
//!
//! Both **pause** and **stop** are expressed as a cancel. The difference lives one layer up
//! (the manager): pause keeps the `.part`/`.mid` and later resumes via a fresh download that
//! loads the sidecar; stop keeps the files but does not auto-resume; cancel/delete also
//! removes the files. This reuses the existing resume machinery instead of parking live
//! futures.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// A shared cancellation flag for one download.
#[derive(Debug, Default)]
pub struct Control {
    cancelled: AtomicBool,
}

impl Control {
    /// A fresh, uncancelled control.
    pub fn new() -> Arc<Control> {
        Arc::new(Control::default())
    }

    /// Request cancellation. Idempotent; safe from any thread.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves once cancellation has been requested. Raced against network reads so a pause
    /// takes effect even while a connection is silent.
    // ponytail: 50ms poll; a `tokio::sync::Notify` would make it instant if that ever matters.
    pub async fn cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

/// [`Control::cancelled`] for an optional control: never resolves when there is none.
pub(crate) async fn cancelled(control: Option<&Control>) {
    match control {
        Some(c) => c.cancelled().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_uncancelled_then_cancels() {
        let c = Control::new();
        assert!(!c.is_cancelled());
        c.cancel();
        assert!(c.is_cancelled());
        c.cancel(); // idempotent
        assert!(c.is_cancelled());
    }
}
