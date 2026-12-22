//! # mid-core
//!
//! The download engine behind **mid**: a segmented, resumable downloader with content
//! detection, inspired by the static reverse-engineering of IDM in this repository's
//! `research/` directory.
//!
//! ## Modules
//! - [`detect`] — probe a URL and classify it (file / media manifest / web page),
//!   resolve the filename, size and range support.
//! - [`segment`] — pure planning of byte-range segments for multi-connection fetches.
//! - [`download`] — the concurrent, resumable engine ([`download::Downloader`]).
//! - [`control`] — cancellation ([`control::Control`]) for pausing/stopping a download.
//! - [`resume`] — the `.mid` sidecar state for validated resume.
//! - [`mime`] — MIME/extension intelligence (downloadable allow-list, HLS/DASH).
//! - [`safety`] — post-download malware screen and quarantine-until-accepted.
//! - [`manager`] — many downloads with status, pause/resume/stop and events.
//! - [`update`] — is there a newer mid?
//! - [`host`] — the long-running host both the desktop app and `mid daemon` run.
//!
//! ## Example
//! ```no_run
//! use mid_core::download::{Downloader, DownloadOptions};
//! # async fn run() -> mid_core::Result<()> {
//! let dl = Downloader::new()?;
//! let info = dl.probe("https://example.com/file.zip").await?;
//! println!("{} ({:?} bytes, resumable={})", info.filename, info.size, info.resumable);
//! let opts = DownloadOptions { connections: 8, ..Default::default() };
//! let path = dl.download_info(&info, &opts, None).await?;
//! println!("saved to {}", path.display());
//! # Ok(()) }
//! ```

pub mod autostart;
pub mod browser;
pub mod capture;
pub mod category;
pub mod checksum;
pub mod config;
pub mod control;
pub mod detect;
pub mod download;
pub mod error;
pub mod ftp;
pub mod host;
pub mod ipc;
pub mod logging;
pub mod manager;
pub mod media;
pub mod mime;
pub mod nmh;
pub mod notify;
pub mod queue;
pub mod ratelimit;
#[cfg(windows)]
pub mod registry;
pub mod resume;
pub mod safety;
pub mod segment;
pub mod site;
pub mod spider;
pub mod store;
pub mod update;

pub use error::{Error, Result};
