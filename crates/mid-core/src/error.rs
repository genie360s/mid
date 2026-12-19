//! Error types for the mid core engine.

use thiserror::Error;

/// Result alias used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors produced by detection and downloading.
#[derive(Debug, Error)]
pub enum Error {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid url: {0}")]
    Url(#[from] url::ParseError),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("server returned status {0}")]
    Status(u16),

    /// The on-disk resume state does not match the current remote resource
    /// (size/etag/url changed), so resuming would corrupt the file.
    #[error("resume state is stale: {0}")]
    StaleResume(String),

    /// The download was cancelled (paused or stopped) by the caller. Progress has been
    /// persisted to the `.mid` sidecar; the download can be resumed later.
    #[error("cancelled")]
    Cancelled,

    /// The file was fully transferred but the safety screen ([`crate::safety`]) would not
    /// vouch for it. It is held at `path` (never at its final name) until the user accepts it.
    #[error("quarantined at {}: {}", path.display(), report.reasons.join("; "))]
    Quarantined {
        path: std::path::PathBuf,
        report: crate::safety::Report,
    },

    /// The server answered a ranged request with the whole resource (HTTP 200): it does not
    /// honour byte ranges after all, so the download falls back to a single stream.
    #[error("server ignored the byte range")]
    RangeIgnored,

    /// The address is a web page and no single file on it is obviously the download.
    #[error("{0}")]
    WebPage(String),

    /// Another mid (the desktop app or the daemon) is already serving this data directory.
    #[error("mid is already running")]
    AlreadyRunning,

    #[error("{0}")]
    Other(String),
}

impl Error {
    /// True if this error is a caller-requested cancellation (pause/stop), not a failure.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::Cancelled)
    }
}

impl Error {
    /// Whether trying the same download again could help. Cancellation and quarantine are
    /// deliberate outcomes, not failures.
    pub fn is_retryable(&self) -> bool {
        !matches!(self, Error::Cancelled | Error::Quarantined { .. })
    }

    pub fn other(msg: impl Into<String>) -> Self {
        Error::Other(msg.into())
    }
}
