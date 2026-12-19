//! Persistent application state: the download list, queues, and settings, serialized as JSON.
//!
//! Mirrors the role of IDM's `projects2.dat` / settings `.dat` files (research doc 03 §7) but
//! in a documented, human-readable JSON schema instead of an opaque binary format. Writes are
//! atomic (temp file + rename). Path resolution (app-data dir) is the application's job — pass
//! a path to [`Store::load`]/[`Store::save`]; [`store_path`] is a convenience that appends the
//! standard `mid/store.json` under a given base dir.

use crate::config::ClientConfig;
use crate::error::{Error, Result};
use crate::manager::{DownloadEntry, DownloadStatus};
use crate::queue::Queue;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Bump on incompatible schema changes.
pub const STORE_VERSION: u32 = 1;

/// User-configurable settings (surfaced by the Options dialog in the UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Max simultaneous downloads.
    pub max_concurrent: usize,
    /// Default connections per download.
    pub default_connections: u32,
    /// Global speed limit in bytes/second (0 = unlimited).
    pub speed_limit: u64,
    /// Automatic retries on transient failure.
    pub retries: u32,
    /// Default download directory (None = app decides).
    pub download_dir: Option<PathBuf>,
    /// Network/auth/proxy configuration.
    pub client: ClientConfig,
    /// How finished downloads are screened for malware.
    pub safety: crate::safety::Policy,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            max_concurrent: 4,
            default_connections: crate::download::DEFAULT_CONNECTIONS,
            speed_limit: 0,
            retries: 0,
            download_dir: None,
            client: ClientConfig::default(),
            safety: crate::safety::Policy::default(),
        }
    }
}

/// The complete persisted state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    pub version: u32,
    pub downloads: Vec<DownloadEntry>,
    pub queues: Vec<Queue>,
    pub settings: Settings,
    /// Browsers whose mid extension has checked in: browser id -> unix seconds last seen.
    #[serde(default)]
    pub extensions: BTreeMap<String, u64>,
    /// Downloads that were mid-flight when the store was last saved (filled by [`Store::load`],
    /// never persisted). The host resumes these on startup.
    #[serde(skip)]
    pub interrupted: Vec<crate::manager::DownloadId>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            version: STORE_VERSION,
            downloads: Vec::new(),
            queues: Vec::new(),
            settings: Settings::default(),
            extensions: BTreeMap::new(),
            interrupted: Vec::new(),
        }
    }
}

impl Store {
    /// Load from `path`. A missing file yields a fresh default store (first run). Any download
    /// that was mid-flight when the app last closed is reloaded as `Paused` so it can be
    /// resumed (nothing is actually running after a restart).
    pub fn load(path: &Path) -> Result<Store> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::debug!(target: "mid_core::store", path = %path.display(), "no store; starting fresh");
                return Ok(Store::default());
            }
            Err(e) => return Err(Error::Io(e)),
        };
        let mut store: Store = serde_json::from_slice(&bytes)?;
        if store.version != STORE_VERSION {
            return Err(Error::other(format!(
                "store version {} != {STORE_VERSION}",
                store.version
            )));
        }
        store.reset_active_to_paused();
        tracing::info!(target: "mid_core::store", downloads = store.downloads.len(), queues = store.queues.len(), "store loaded");
        Ok(store)
    }

    /// Atomically write to `path` (temp file + rename), creating parent dirs as needed.
    pub fn save(&self, path: &Path) -> Result<()> {
        // Saves come from command handlers and the event task at once, and share one temp
        // name; serialize them so two writers never interleave.
        static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one_at_a_time = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        tracing::debug!(target: "mid_core::store", path = %path.display(), "store saved");
        Ok(())
    }

    /// Convert any active (Queued/Probing/Downloading) download to `Paused` — used on load, as
    /// nothing is actually running after a restart — and remember them in `interrupted`.
    pub fn reset_active_to_paused(&mut self) {
        for d in &mut self.downloads {
            if d.status.is_active() {
                d.status = DownloadStatus::Paused;
                d.speed = 0;
                self.interrupted.push(d.id);
            }
        }
    }
}

/// Standard store path under a base directory (e.g. the OS app-data dir): `<base>/mid/store.json`.
pub fn store_path(base_dir: &Path) -> PathBuf {
    base_dir.join("mid").join("store.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::category::Category;

    fn entry(id: u64, status: DownloadStatus) -> DownloadEntry {
        DownloadEntry {
            id,
            url: format!("https://host/f{id}.bin"),
            filename: format!("f{id}.bin"),
            category: Category::Other,
            content_type: Some("application/octet-stream".into()),
            size: Some(1000),
            downloaded: 400,
            resumable: true,
            status,
            speed: 123,
            connections: 8,
            output_dir: PathBuf::from("/tmp/dl"),
            filename_override: None,
            path: None,
            error: None,
            added_at: 1,
            finished_at: None,
            safety: None,
            referrer: None,
            user_agent: None,
            quality: Default::default(),
            named: false,
        }
    }

    #[test]
    fn roundtrip_completed_store() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(dir.path());
        let store = Store {
            downloads: vec![entry(1, DownloadStatus::Completed)],
            queues: vec![Queue::new(1, "Main")],
            settings: Settings {
                max_concurrent: 6,
                ..Settings::default()
            },
            ..Store::default()
        };
        store.save(&p).unwrap();
        let back = Store::load(&p).unwrap();
        assert_eq!(store, back, "completed store must round-trip unchanged");
    }

    #[test]
    fn active_downloads_reload_as_paused() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(dir.path());
        let store = Store {
            downloads: vec![
                entry(1, DownloadStatus::Downloading),
                entry(2, DownloadStatus::Queued),
                entry(3, DownloadStatus::Completed),
            ],
            ..Store::default()
        };
        store.save(&p).unwrap();
        let back = Store::load(&p).unwrap();
        assert_eq!(back.downloads[0].status, DownloadStatus::Paused);
        assert_eq!(back.downloads[0].speed, 0);
        assert_eq!(back.downloads[1].status, DownloadStatus::Paused);
        assert_eq!(back.downloads[2].status, DownloadStatus::Completed);
    }

    #[test]
    fn missing_file_is_fresh_default() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(dir.path()); // does not exist
        assert_eq!(Store::load(&p).unwrap(), Store::default());
    }

    #[test]
    fn version_mismatch_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("store.json");
        std::fs::write(&p, br#"{"version":999,"downloads":[],"queues":[],"settings":{"max_concurrent":4,"default_connections":8,"speed_limit":0,"retries":0,"download_dir":null,"client":{"user_agent":null,"referrer":null,"cookies":null,"proxy":null,"headers":[],"auth":null}}}"#).unwrap();
        assert!(Store::load(&p).is_err());
    }

    #[test]
    fn atomic_write_leaves_no_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(dir.path());
        Store::default().save(&p).unwrap();
        assert!(p.exists());
        assert!(
            !p.with_extension("json.tmp").exists(),
            "temp file must be renamed away"
        );
    }
}
