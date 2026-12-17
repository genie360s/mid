//! Download manager: tracks many downloads with status, speed and progress, and drives
//! pause/resume/stop/remove on top of the [`Downloader`]. This is the backbone the GUI and
//! the CLI's IPC client talk to.
//!
//! Pause/stop reuse the engine's cancellation ([`Control`]): the worker runs
//! [`Downloader::download_info_controlled`]; pausing cancels it (state persisted to `.mid`),
//! resuming spawns a fresh worker that resumes from the sidecar. Concurrency is bounded by a
//! semaphore, so added-but-not-yet-running downloads sit in `Queued`.

use crate::category::{category_of, Category};
use crate::control::Control;
use crate::detect;
use crate::download::{BrowserContext, DownloadOptions, Downloader, Progress, Source};
use crate::error::{Error, Result};
use crate::safety;
use crate::site::{self, Quality};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, Semaphore};

/// Opaque id for a managed download.
pub type DownloadId = u64;

/// Lifecycle state of a managed download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    /// Added, waiting for a concurrency slot.
    Queued,
    /// Probing the URL (detecting size/filename/resumability).
    Probing,
    /// Transferring bytes.
    Downloading,
    /// Cancelled by the user; resumable from the `.mid` sidecar.
    Paused,
    /// Finished successfully.
    Completed,
    /// Fully transferred but held back by the safety screen ([`crate::safety`]) until the user
    /// accepts or deletes it. `path` points at the held `.quarantined` file.
    Quarantined,
    /// Stopped by the user (not auto-resumed).
    Stopped,
    /// Ended in error.
    Failed,
}

impl DownloadStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            DownloadStatus::Queued | DownloadStatus::Probing | DownloadStatus::Downloading
        )
    }
    pub fn is_startable(&self) -> bool {
        matches!(
            self,
            DownloadStatus::Paused | DownloadStatus::Stopped | DownloadStatus::Failed
        )
    }
}

/// A snapshot of one managed download (serializable for persistence and the UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadEntry {
    pub id: DownloadId,
    pub url: String,
    pub filename: String,
    pub category: Category,
    pub content_type: Option<String>,
    pub size: Option<u64>,
    pub downloaded: u64,
    pub resumable: bool,
    pub status: DownloadStatus,
    /// Bytes/second (runtime estimate; 0 when not downloading).
    pub speed: u64,
    pub connections: u32,
    pub output_dir: PathBuf,
    /// User-forced filename, if any (otherwise detection decides).
    pub filename_override: Option<String>,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    pub added_at: u64,
    pub finished_at: Option<u64>,
    /// Result of the post-download safety screen, once it has run.
    #[serde(default)]
    pub safety: Option<safety::Report>,
    /// The page the download was found on and the browser's identity, when a browser handed
    /// it over; sent with every request for it (many servers require them).
    #[serde(default)]
    pub referrer: Option<String>,
    #[serde(default)]
    pub user_agent: Option<String>,
    /// What to save if this is a video page.
    #[serde(default, deserialize_with = "crate::site::lenient")]
    pub quality: Quality,
    /// True once this entry has claimed its own file name on disk (see `Inner::pin_free_name`).
    /// Until then `filename` is only a guess and no file under that name belongs to the entry.
    #[serde(default)]
    pub named: bool,
}

/// An event broadcast whenever a download changes or is removed.
#[derive(Debug, Clone)]
pub enum ManagerEvent {
    Changed(Box<DownloadEntry>),
    Removed(DownloadId),
}

struct Inner {
    entries: Mutex<HashMap<DownloadId, DownloadEntry>>,
    order: Mutex<Vec<DownloadId>>,
    /// One entry per live worker (inserted when it starts transferring, removed when it exits).
    controls: Mutex<HashMap<DownloadId, Arc<Control>>>,
    /// Downloads removed with `delete_files` while their worker was still running: the worker
    /// deletes these artifacts again on exit, after its final sidecar save.
    purge: Mutex<HashMap<DownloadId, PathBuf>>,
    /// Browser cookies for downloads handed over by a browser. Memory only: they are
    /// credentials, so they are never written to the store (a download resumed after a
    /// restart goes without them).
    cookies: Mutex<HashMap<DownloadId, String>>,
    next_id: AtomicU64,
    events: broadcast::Sender<ManagerEvent>,
    sem: Arc<Semaphore>,
    /// Automatic retry count for transient failures (0 = no retry).
    retries: AtomicU32,
    /// Safety policy applied to every download a worker starts from now on.
    safety: Mutex<safety::Policy>,
    /// mid's data directory, where optional video support lives (see [`crate::site`]).
    data_dir: Mutex<PathBuf>,
    /// Runtime the workers run on; captured so `add`/`start` work from any thread (UI command
    /// threads, the blocking IPC thread).
    runtime: tokio::runtime::Handle,
}

impl Inner {
    fn emit(&self, ev: ManagerEvent) {
        let _ = self.events.send(ev);
    }

    /// Apply `f` to the entry, then broadcast the updated snapshot.
    fn update<F: FnOnce(&mut DownloadEntry)>(&self, id: DownloadId, f: F) {
        let snap = {
            let mut map = self.entries.lock().unwrap();
            match map.get_mut(&id) {
                Some(e) => {
                    f(e);
                    e.clone()
                }
                None => return,
            }
        };
        self.emit(ManagerEvent::Changed(Box::new(snap)));
    }

    fn status(&self, id: DownloadId) -> Option<DownloadStatus> {
        self.entries.lock().unwrap().get(&id).map(|e| e.status)
    }

    /// Give entry `id` a file name nothing else is using and record it, all under one lock so
    /// two downloads can never settle on the same name: `wanted`, or `stem (1).ext`, … — the
    /// first that no file, partial download, quarantined file or other entry occupies.
    fn pin_free_name(&self, id: DownloadId, dir: &Path, wanted: &str) -> String {
        // A server-chosen name must not collide with mid's own working files for another
        // download (`x.part`, `x.mid`, `x.quarantined`).
        let lower = wanted.to_ascii_lowercase();
        let reserved = [".part", ".mid", safety::QUARANTINE_SUFFIX];
        let wanted = match reserved.iter().any(|r| lower.ends_with(r)) {
            true => format!("{wanted}_"),
            false => wanted.to_string(),
        };
        let (stem, ext) = match wanted.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
            _ => (wanted.as_str(), String::new()),
        };
        let snap = {
            let mut entries = self.entries.lock().unwrap();
            let taken = |name: &str| {
                let on_disk = ["", ".part", ".mid", safety::QUARANTINE_SUFFIX]
                    .iter()
                    .any(|suffix| dir.join(format!("{name}{suffix}")).exists());
                on_disk
                    || entries
                        .values()
                        .any(|e| e.id != id && e.named && e.output_dir == dir && e.filename == name)
            };
            let name = (0u32..)
                .map(|n| match n {
                    0 => wanted.clone(),
                    n => format!("{stem} ({n}){ext}"),
                })
                .find(|name| !taken(name))
                .expect("an unused name exists");
            let Some(e) = entries.get_mut(&id) else {
                return name; // removed meanwhile; the worker notices right after
            };
            e.category = category_of(&name);
            e.filename = name.clone();
            e.filename_override = Some(name);
            e.named = true;
            e.clone()
        };
        let name = snap.filename.clone();
        self.emit(ManagerEvent::Changed(Box::new(snap)));
        name
    }
}

/// The download manager. Cheap to clone (shares one inner state).
#[derive(Clone)]
pub struct Manager {
    downloader: Downloader,
    inner: Arc<Inner>,
}

impl Manager {
    /// Create a manager running at most `max_concurrent` downloads at once. Must be called
    /// from within a Tokio runtime; workers are spawned on that runtime.
    pub fn new(downloader: Downloader, max_concurrent: usize) -> Self {
        let (tx, _rx) = broadcast::channel(256);
        Manager {
            downloader,
            inner: Arc::new(Inner {
                entries: Mutex::new(HashMap::new()),
                order: Mutex::new(Vec::new()),
                controls: Mutex::new(HashMap::new()),
                purge: Mutex::new(HashMap::new()),
                cookies: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                events: tx,
                sem: Arc::new(Semaphore::new(max_concurrent.max(1))),
                retries: AtomicU32::new(0),
                safety: Mutex::new(safety::Policy::default()),
                data_dir: Mutex::new(PathBuf::new()),
                runtime: tokio::runtime::Handle::current(),
            }),
        }
    }

    /// Set the automatic retry count applied to transient download failures.
    pub fn set_retries(&self, retries: u32) {
        self.inner.retries.store(retries, Ordering::SeqCst);
    }

    /// Tell the manager where mid's data directory is.
    pub fn set_data_dir(&self, dir: &Path) {
        *self.inner.data_dir.lock().unwrap() = dir.to_path_buf();
    }

    /// Video support, if it is installed. Looked up each time, so turning it on takes effect
    /// for the next download.
    pub fn video_tool(&self) -> Option<site::Tool> {
        self.downloader
            .video_tool(&self.inner.data_dir.lock().unwrap())
    }

    /// Set how finished downloads are screened (applies to downloads started afterwards).
    pub fn set_safety(&self, policy: safety::Policy) {
        *self.inner.safety.lock().unwrap() = policy;
    }

    /// Subscribe to change/removal events.
    pub fn subscribe(&self) -> broadcast::Receiver<ManagerEvent> {
        self.inner.events.subscribe()
    }

    /// Add a download and begin it (subject to the concurrency limit). Returns its id.
    pub fn add(&self, url: impl Into<String>, opts: DownloadOptions) -> DownloadId {
        self.add_from_browser(url, opts, BrowserContext::default())
    }

    /// [`add`](Self::add) for a download a browser handed over, with what the browser would
    /// send for it (page address, identity, cookies).
    pub fn add_from_browser(
        &self,
        url: impl Into<String>,
        opts: DownloadOptions,
        origin: BrowserContext,
    ) -> DownloadId {
        let url = url.into();
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let filename = opts
            .filename
            .clone()
            .or_else(|| detect::filename_from_url(&url))
            .unwrap_or_else(|| "download".to_string());
        let entry = DownloadEntry {
            id,
            url: url.clone(),
            category: category_of(&filename),
            filename,
            content_type: None,
            size: None,
            downloaded: 0,
            resumable: false,
            status: DownloadStatus::Queued,
            speed: 0,
            connections: opts.connections,
            output_dir: opts.output_dir.clone(),
            filename_override: opts.filename.clone(),
            path: None,
            error: None,
            added_at: now_secs(),
            finished_at: None,
            safety: None,
            referrer: origin.referrer,
            user_agent: origin.user_agent,
            quality: opts.quality,
            named: false,
        };
        if let Some(cookies) = origin.cookies {
            self.inner.cookies.lock().unwrap().insert(id, cookies);
        }
        {
            let mut map = self.inner.entries.lock().unwrap();
            map.insert(id, entry.clone());
            self.inner.order.lock().unwrap().push(id);
        }
        self.inner.emit(ManagerEvent::Changed(Box::new(entry)));
        self.spawn_worker(id, url, opts);
        id
    }

    /// Repopulate from persisted entries on startup. Preserves ids and order and advances
    /// `next_id` past the highest restored id; it does NOT spawn workers (restored active
    /// downloads are already `Paused` via [`crate::store::Store::load`], ready to resume).
    /// Intended for a fresh manager; existing entries with colliding ids are overwritten.
    pub fn import(&self, entries: Vec<DownloadEntry>) {
        if entries.is_empty() {
            return;
        }
        let mut max_id = 0;
        {
            let mut map = self.inner.entries.lock().unwrap();
            let mut order = self.inner.order.lock().unwrap();
            for e in entries {
                max_id = max_id.max(e.id);
                if !order.contains(&e.id) {
                    order.push(e.id);
                }
                map.insert(e.id, e);
            }
        }
        self.inner.next_id.store(max_id + 1, Ordering::SeqCst);
        tracing::info!(target: "mid_core::manager", restored = self.list().len(), "imported persisted downloads");
    }

    /// Start (or resume) an existing non-active download.
    pub fn start(&self, id: DownloadId) -> bool {
        let (url, opts) = {
            let map = self.inner.entries.lock().unwrap();
            match map.get(&id) {
                Some(e) if e.status.is_startable() => (e.url.clone(), opts_from_entry(e)),
                _ => return false,
            }
        };
        self.inner.update(id, |e| e.status = DownloadStatus::Queued);
        self.spawn_worker(id, url, opts);
        true
    }

    /// Pause a running download (persist state; resumable later).
    pub fn pause(&self, id: DownloadId) -> bool {
        self.cancel_to(id, DownloadStatus::Paused)
    }

    /// Stop a running download (persist state; not auto-resumed).
    pub fn stop(&self, id: DownloadId) -> bool {
        self.cancel_to(id, DownloadStatus::Stopped)
    }

    fn cancel_to(&self, id: DownloadId, target: DownloadStatus) -> bool {
        // Check and change the status under one lock: a download that completed (or was
        // quarantined) a moment ago must not be flipped back to paused.
        let snap = {
            let mut entries = self.inner.entries.lock().unwrap();
            match entries.get_mut(&id) {
                Some(e) if e.status.is_active() => {
                    e.status = target;
                    e.speed = 0;
                    e.clone()
                }
                _ => return false,
            }
        };
        // A download still waiting for a concurrency slot has no control yet; its worker checks
        // the status once it gets the slot and bows out.
        if let Some(c) = self.inner.controls.lock().unwrap().get(&id) {
            c.cancel();
        }
        self.inner.emit(ManagerEvent::Changed(Box::new(snap)));
        true
    }

    /// Accept a quarantined download: move it to its final name and mark it completed. A file
    /// a scanner flagged as malicious is only released with `force`.
    pub fn release(&self, id: DownloadId, force: bool) -> Result<PathBuf> {
        let (held, report) = match self.get(id) {
            Some(DownloadEntry {
                status: DownloadStatus::Quarantined,
                path: Some(p),
                safety,
                ..
            }) => (p, safety),
            _ => return Err(Error::other(format!("#{id} is not quarantined"))),
        };
        if !force && report.is_some_and(|r| r.verdict == safety::Verdict::Malicious) {
            return Err(Error::other(format!(
                "#{id} was flagged as malicious; delete it, or force the release"
            )));
        }
        let dest = safety::release(&held)?;
        tracing::warn!(target: "mid_core::manager", id, path = %dest.display(), "quarantined download released by user");
        self.inner.update(id, |e| {
            e.status = DownloadStatus::Completed;
            e.path = Some(dest.clone());
        });
        Ok(dest)
    }

    /// Stop every worker without touching the entries' statuses first, and wait (bounded) for
    /// them to persist their resume state. Used when the host process is going away.
    pub async fn shutdown(&self) {
        self.inner.sem.close(); // queued workers give up instead of starting
        for c in self.inner.controls.lock().unwrap().values() {
            c.cancel();
        }
        for _ in 0..100 {
            if self.inner.controls.lock().unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tracing::warn!(target: "mid_core::manager", "workers still busy after 5s; exiting anyway");
    }

    /// Remove a download. With `delete_files`, also delete its `.part`/`.mid`/final file.
    pub fn remove(&self, id: DownloadId, delete_files: bool) -> bool {
        let live = match self.inner.controls.lock().unwrap().get(&id) {
            Some(c) => {
                c.cancel();
                true
            }
            None => false,
        };
        let entry = self.inner.entries.lock().unwrap().remove(&id);
        self.inner.order.lock().unwrap().retain(|x| *x != id);
        self.inner.cookies.lock().unwrap().remove(&id);
        let Some(e) = entry else { return false };
        // Files exist for this entry only once it has claimed its name; before that the
        // provisional name may be another download's, or a file the user already had.
        if delete_files && e.named {
            let dest = e
                .path
                .clone()
                .unwrap_or_else(|| e.output_dir.join(&e.filename));
            if e.path.is_some() {
                let _ = std::fs::remove_file(&dest); // the final/held file this entry produced
            }
            delete_artifacts(&dest);
            if live {
                // The worker is still winding down and will save its sidecar once more.
                self.inner.purge.lock().unwrap().insert(id, dest);
            }
        }
        self.inner.emit(ManagerEvent::Removed(id));
        true
    }

    /// Remove all completed downloads from the list (keeps their files).
    pub fn clear_completed(&self) {
        let ids: Vec<DownloadId> = self
            .inner
            .entries
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.status == DownloadStatus::Completed)
            .map(|e| e.id)
            .collect();
        for id in ids {
            self.remove(id, false);
        }
    }

    /// Stop every active download.
    pub fn stop_all(&self) {
        for id in self.active_ids() {
            self.stop(id);
        }
    }

    fn active_ids(&self) -> Vec<DownloadId> {
        self.inner
            .entries
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.status.is_active())
            .map(|e| e.id)
            .collect()
    }

    /// The shared engine, e.g. to probe a URL before creating a managed download.
    pub fn downloader(&self) -> &Downloader {
        &self.downloader
    }

    /// All entries, in the order they were added.
    pub fn list(&self) -> Vec<DownloadEntry> {
        let map = self.inner.entries.lock().unwrap();
        self.inner
            .order
            .lock()
            .unwrap()
            .iter()
            .filter_map(|id| map.get(id).cloned())
            .collect()
    }

    /// One entry by id.
    pub fn get(&self, id: DownloadId) -> Option<DownloadEntry> {
        self.inner.entries.lock().unwrap().get(&id).cloned()
    }

    fn spawn_worker(&self, id: DownloadId, url: String, mut opts: DownloadOptions) {
        let downloader = self.downloader.clone();
        let inner = self.inner.clone();
        let tool = self.video_tool();
        self.inner.runtime.spawn(async move {
            opts.safety = inner.safety.lock().unwrap().clone();
            // Requests for this download carry what its browser would send.
            let origin = {
                let entries = inner.entries.lock().unwrap();
                let entry = entries.get(&id);
                BrowserContext {
                    referrer: entry.and_then(|e| e.referrer.clone()),
                    user_agent: entry.and_then(|e| e.user_agent.clone()),
                    cookies: inner.cookies.lock().unwrap().get(&id).cloned(),
                }
            };
            let downloader = match downloader.for_browser_request(&origin) {
                Ok(d) => d,
                Err(e) => {
                    inner.update(id, |en| {
                        en.status = DownloadStatus::Failed;
                        en.error = Some(e.to_string());
                    });
                    return;
                }
            };
            // Wait for a concurrency slot (stays Queued until acquired).
            let _permit = match inner.sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => return, // semaphore closed; shutting down
            };
            // A previous worker for this id (pause → immediate resume) may still be flushing
            // its resume state; two workers must never share one `.part`.
            // ponytail: 20ms poll; swap for a per-id async lock if this ever shows up in a profile.
            while inner.controls.lock().unwrap().contains_key(&id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // If paused/stopped/removed while queued, don't start.
            match inner.status(id) {
                Some(DownloadStatus::Queued) => {}
                _ => return,
            }

            let control = Control::new();
            inner.controls.lock().unwrap().insert(id, control.clone());

            let tracker = Arc::new(Mutex::new((Instant::now(), 0u64)));
            let cb = {
                let inner = inner.clone();
                let tracker = tracker.clone();
                Arc::new(move |p: Progress| {
                    let speed = {
                        let mut t = tracker.lock().unwrap();
                        let (last_t, last_b) = *t;
                        let dt = last_t.elapsed().as_secs_f64();
                        if dt >= 0.3 && p.downloaded >= last_b {
                            let s = ((p.downloaded - last_b) as f64 / dt) as u64;
                            *t = (Instant::now(), p.downloaded);
                            Some(s)
                        } else {
                            None
                        }
                    };
                    inner.update(id, |e| {
                        e.downloaded = p.downloaded;
                        if let Some(tot) = p.total {
                            e.size = Some(tot);
                        }
                        if let Some(s) = speed {
                            e.speed = s;
                        }
                        e.connections = p.connections;
                    });
                }) as crate::download::ProgressCallback
            };

            // Probe + download, retrying transient failures with linear backoff (IDM's
            // "number of retries"). Cancellation is never retried; a retry resumes from the
            // `.mid` sidecar.
            let max_retries = inner.retries.load(Ordering::SeqCst);
            let mut attempt = 0u32;
            let res: Result<PathBuf> = loop {
                inner.update(id, |e| {
                    if e.status != DownloadStatus::Downloading {
                        e.status = DownloadStatus::Probing;
                    }
                });
                // Raced against cancel: a server that never answers must not pin the slot.
                let probed = tokio::select! {
                    r = downloader.find_source(tool.as_ref(), &url, opts.quality) => r,
                    _ = control.cancelled() => Err(Error::Cancelled),
                };
                let source = match probed {
                    Ok(i) => i,
                    Err(e) if e.is_retryable() && attempt < max_retries => {
                        attempt += 1;
                        tracing::warn!(target: "mid_core::manager", id, attempt, max_retries, error = %e, "retrying");
                        let msg = format!("retry {attempt}/{max_retries}: {e}");
                        inner.update(id, |en| {
                            en.error = Some(msg);
                            en.speed = 0;
                        });
                        tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                        if control.is_cancelled() {
                            break Err(Error::Cancelled);
                        }
                        continue;
                    }
                    Err(e) => break Err(e),
                };
                if control.is_cancelled() {
                    break Err(Error::Cancelled); // paused/stopped while probing
                }
                let (guess, size, ext) = match &source {
                    Source::File(info) => (&info.filename, info.size, None),
                    // A stream manifest is not the download — the media it describes is.
                    // `index.m3u8` is saved as `index.ts`, the assembled stream.
                    Source::Stream(info, ext) => (&info.filename, info.size, Some(*ext)),
                    Source::Video(video) => (&video.filename, video.size, None),
                };
                // First run of this entry: claim a name of its own, so it never writes over an
                // existing file or shares a `.part`. The name is recorded, so a resume reuses it.
                if !inner.entries.lock().unwrap().get(&id).is_some_and(|e| e.named) {
                    let mut wanted = opts.filename.clone().unwrap_or_else(|| guess.clone());
                    if let Some(ext) = ext {
                        let stem = wanted.rsplit_once('.').map_or(wanted.as_str(), |(stem, _)| stem);
                        wanted = format!("{stem}.{ext}");
                    } else if let Source::Video(video) = &source {
                        wanted = video.named(&wanted);
                    }
                    opts.filename = Some(inner.pin_free_name(id, &opts.output_dir, &wanted));
                }

                inner.update(id, |e| {
                    if let Source::File(info) | Source::Stream(info, _) = &source {
                        e.content_type = info.content_type.clone();
                        e.resumable = info.resumable;
                    } else {
                        e.resumable = true;
                    }
                    e.size = size;
                    e.status = DownloadStatus::Downloading;
                    e.error = None;
                });

                let dest = opts.output_dir.join(opts.filename.as_deref().unwrap_or(guess));
                let r = match &source {
                    Source::File(info) => {
                        downloader
                            .download_info_controlled(info, &opts, Some(cb.clone()), Some(control.clone()))
                            .await
                    }
                    Source::Stream(info, _) => {
                        // A retry starts the assembly over; clear this entry's own earlier attempt.
                        let _ = tokio::fs::remove_file(format!("{}.part", dest.display())).await;
                        // ponytail: the grabber cannot be paused mid-stream; pause takes effect
                        // only between attempts. Thread `Control` through `media::grab` to fix.
                        downloader
                            .grab_media(&info.final_url, &dest, &opts.safety, Some(cb.clone()))
                            .await
                    }
                    Source::Video(video) => {
                        downloader
                            .download_video(video, &dest, &opts, Some(cb.clone()), Some(control.clone()))
                            .await
                    }
                };
                match r {
                    Err(ref e) if e.is_retryable() && attempt < max_retries => {
                        attempt += 1;
                        tracing::warn!(target: "mid_core::manager", id, attempt, max_retries, error = %e, "retrying");
                        let msg = format!("retry {attempt}/{max_retries}: {e}");
                        inner.update(id, |en| {
                            en.error = Some(msg);
                            en.speed = 0;
                        });
                        tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                        if control.is_cancelled() {
                            break r;
                        }
                        continue;
                    }
                    _ => break r,
                }
            };
            inner.controls.lock().unwrap().remove(&id);
            if let Some(dest) = inner.purge.lock().unwrap().remove(&id) {
                delete_artifacts(&dest);
            }

            match res {
                Ok(path) => {
                    tracing::info!(target: "mid_core::manager", id, path = %path.display(), "download completed");
                    inner.update(id, |e| {
                        e.status = DownloadStatus::Completed;
                        e.path = Some(path);
                        e.speed = 0;
                        if let Some(sz) = e.size {
                            e.downloaded = sz;
                        }
                        e.finished_at = Some(now_secs());
                        e.error = None;
                    })
                }
                Err(Error::Quarantined { path, report }) => {
                    tracing::warn!(target: "mid_core::manager", id, path = %path.display(), reasons = ?report.reasons, "download quarantined");
                    inner.update(id, |e| {
                        e.status = DownloadStatus::Quarantined;
                        e.path = Some(path);
                        e.safety = Some(report);
                        e.speed = 0;
                        if let Some(sz) = e.size {
                            e.downloaded = sz;
                        }
                        e.finished_at = Some(now_secs());
                        e.error = None;
                    })
                }
                Err(e) if e.is_cancelled() => {
                    tracing::info!(target: "mid_core::manager", id, "download paused/stopped");
                    inner.update(id, |en| {
                        // pause()/stop() already set Paused/Stopped; anything still active was
                        // interrupted by a host shutdown and keeps its status so it resumes.
                        en.speed = 0;
                    })
                }
                Err(e) => {
                    tracing::warn!(target: "mid_core::manager", id, error = %e, "download failed");
                    inner.update(id, |en| {
                        en.status = DownloadStatus::Failed;
                        en.error = Some(e.to_string());
                        en.speed = 0;
                    })
                }
            }
        });
    }
}

fn opts_from_entry(e: &DownloadEntry) -> DownloadOptions {
    DownloadOptions {
        connections: e.connections,
        output_dir: e.output_dir.clone(),
        filename: e.filename_override.clone(),
        overwrite: true,                   // resuming/restarting an entry we own
        safety: safety::Policy::default(), // the worker applies the manager's policy
        quality: e.quality,
    }
}

/// Delete a download's `.part` / `.mid` working files (missing files are fine).
fn delete_artifacts(dest: &Path) {
    for suffix in [".part", ".mid"] {
        let mut p = dest.as_os_str().to_os_string();
        p.push(suffix);
        let p = PathBuf::from(p);
        // A video's working area is a directory; everything else is a file.
        let _ = std::fs::remove_file(&p).or_else(|_| std::fs::remove_dir_all(&p));
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_predicates() {
        assert!(DownloadStatus::Downloading.is_active());
        assert!(DownloadStatus::Queued.is_active());
        assert!(!DownloadStatus::Completed.is_active());
        assert!(DownloadStatus::Paused.is_startable());
        assert!(
            !DownloadStatus::Queued.is_startable(),
            "a queued download already has a worker; starting it again would run two"
        );
        assert!(!DownloadStatus::Quarantined.is_active());
        assert!(!DownloadStatus::Quarantined.is_startable());
        assert!(!DownloadStatus::Completed.is_startable());
    }

    fn mk(id: u64) -> DownloadEntry {
        DownloadEntry {
            id,
            url: format!("u{id}"),
            filename: format!("f{id}"),
            category: Category::Other,
            content_type: None,
            size: Some(100),
            downloaded: 10,
            resumable: true,
            status: DownloadStatus::Paused,
            speed: 0,
            connections: 4,
            output_dir: PathBuf::from("."),
            filename_override: None,
            path: None,
            error: None,
            added_at: 0,
            finished_at: None,
            safety: None,
            referrer: None,
            user_agent: None,
            quality: Quality::default(),
            named: false,
        }
    }

    #[tokio::test]
    async fn import_preserves_ids_and_advances_next_id() {
        let mgr = Manager::new(Downloader::new().unwrap(), 2);
        mgr.import(vec![mk(5), mk(9)]);
        let ids: Vec<_> = mgr.list().iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![5, 9], "import preserves ids and order");
        // Next add() must not collide with a restored id (its worker fails fast; we only
        // assert the assigned id).
        let new_id = mgr.add("http://127.0.0.1:1/x", opts_from_entry(&mk(0)));
        assert_eq!(new_id, 10);
    }
}
