//! The long-running host: one [`Manager`] plus settings, queues, persistence and the loopback
//! IPC endpoint. The desktop app and the headless `mid daemon` both run exactly this, so the
//! browser extension and the CLI talk to either one the same way.
//!
//! Only one host serves a data directory at a time. A daemon *yields* to the desktop app when
//! asked ([`HostMessage::Yield`]) and takes over again once the app is gone; the app never
//! yields. Downloads that were in flight when a host closed are resumed by the next one.

use crate::detect::sanitize_filename;
use crate::download::{BrowserContext, DownloadOptions, Downloader};
use crate::error::{Error, Result};
use crate::ipc::{self, IpcInfo};
use crate::manager::{DownloadId, DownloadStatus, Manager, ManagerEvent};
use crate::nmh::{CaptureRequest, HostMessage, HostReply};
use crate::queue::Queue;
use crate::ratelimit::RateLimiter;
use crate::site::{is_video_site, Quality, NOT_INSTALLED};
use crate::store::{store_path, Settings, Store, STORE_VERSION};
use std::collections::BTreeMap;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Notify};

/// Why a host was asked to stop serving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Quit for good (`mid shutdown`).
    Shutdown,
    /// Step aside for the desktop app; come back when it is gone.
    Yield,
}

/// Where mid keeps its state: `$MID_DATA_DIR` if set (tests, portable installs), else the
/// OS app-data directory the caller resolved, else the current directory.
pub fn data_dir(os_default: Option<PathBuf>) -> PathBuf {
    std::env::var_os("MID_DATA_DIR")
        .map(PathBuf::from)
        .or(os_default)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The id recorded when an extension checked in from a browser it did not name.
const GENERIC_BROWSER: &str = "browser";

/// The id a ping's (untrusted) browser name is recorded under: one of the browsers mid knows,
/// or the generic id, so nothing the sender chose is stored verbatim.
pub fn browser_id(raw: &str) -> &'static str {
    crate::browser::known_id(raw).unwrap_or(GENERIC_BROWSER)
}

/// A running host. Shared behind an [`Arc`]; all methods take `&self`.
pub struct Host {
    pub manager: Manager,
    pub limiter: Arc<RateLimiter>,
    pub settings: Mutex<Settings>,
    pub queues: Mutex<Vec<Queue>>,
    /// Browsers whose extension has checked in (see [`Host::extensions_seen`]).
    extensions: Mutex<BTreeMap<String, u64>>,
    data_dir: PathBuf,
    /// Where downloads go when neither the request nor the settings name a directory.
    fallback_dir: PathBuf,
    /// Whether this host steps aside when the desktop app asks (true for the daemon).
    yields: bool,
    /// Set when closing starts: persisted state is frozen so in-flight downloads keep their
    /// active status on disk and resume on the next start, and new work is refused.
    frozen: AtomicBool,
    /// Set when closing is complete: the IPC thread stops answering.
    closing: AtomicBool,
    stop: watch::Sender<Option<Stop>>,
    /// Signalled when a second launch asks this app to show its window.
    show: Notify,
    ipc: Mutex<Option<IpcInfo>>,
    /// For the one request that has to wait on the network (a verified capture).
    runtime: tokio::runtime::Handle,
    /// Held while this host serves `data_dir`, so no second host can open it (see `lock_data`).
    lock: Mutex<Option<std::fs::File>>,
}

/// Take the exclusive lock on `<data-dir>/mid/host.lock` that marks a running host. The OS
/// drops it when the process ends, so a crash never leaves the data locked. Two hosts started
/// at once (two downloads captured while mid was closed) both pass `take_over`; this is what
/// stops the second one from serving the same store and partial files.
fn lock_data(data_dir: &Path) -> Result<std::fs::File> {
    let path = data_dir.join("mid").join("host.lock");
    std::fs::create_dir_all(path.parent().expect("has a parent"))?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    // ponytail: per-platform locks because File::try_lock needs Rust 1.89 and the MSRV is
    // 1.75; switch to it when the MSRV moves.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        // No sharing: a second open of the file fails while this handle lives.
        match options.share_mode(0).open(&path) {
            Ok(file) => Ok(file),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                Err(Error::AlreadyRunning)
            }
            Err(e) => Err(e.into()),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;
        let file = options.open(&path)?;
        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
            return Ok(file);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::WouldBlock {
            Err(Error::AlreadyRunning)
        } else {
            Err(e.into())
        }
    }
}

/// [`lock_data`], waiting up to a second while the lock is taken. A child process that
/// another thread is starting holds a copy of every open file until it runs its program, so a
/// lock released at that moment still looks taken (seen on macOS, where each delivered file
/// starts `xattr`).
// ponytail: a fixed wait; a host that is really running costs a second-host start one second.
fn lock_data_patiently(data_dir: &Path) -> Result<std::fs::File> {
    for _ in 0..20 {
        match lock_data(data_dir) {
            Err(Error::AlreadyRunning) => std::thread::sleep(std::time::Duration::from_millis(50)),
            other => return other,
        }
    }
    lock_data(data_dir)
}

impl Host {
    /// Load persisted state from `data_dir` and start managing downloads. Must be called from
    /// within a Tokio runtime (workers and the persistence task are spawned on it).
    pub fn open(data_dir: &Path, fallback_dir: PathBuf, yields: bool) -> Result<Arc<Host>> {
        let lock = lock_data_patiently(data_dir)?;
        let path = store_path(data_dir);
        let store = Store::load(&path).unwrap_or_else(|e| {
            // Keep the unreadable file for the user instead of overwriting it on the next save.
            let kept = path.with_extension("json.unreadable");
            let _ = std::fs::rename(&path, &kept);
            tracing::warn!(target: "mid_core::host", error = %e, kept = %kept.display(), "store unreadable; starting fresh");
            Store::default()
        });

        let settings = store.settings;
        let limiter = RateLimiter::new(settings.speed_limit);
        let downloader = Downloader::configured(&settings.client)?.with_limiter(limiter.clone());
        let manager = Manager::new(downloader, settings.max_concurrent.max(1));
        manager.set_retries(settings.retries);
        manager.set_safety(settings.safety.clone());
        manager.set_data_dir(data_dir);
        manager.import(store.downloads);

        let host = Arc::new(Host {
            manager,
            limiter,
            settings: Mutex::new(settings),
            queues: Mutex::new(store.queues),
            extensions: Mutex::new(store.extensions),
            data_dir: data_dir.to_path_buf(),
            fallback_dir,
            yields,
            frozen: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            stop: watch::channel(None).0,
            show: Notify::new(),
            ipc: Mutex::new(None),
            runtime: tokio::runtime::Handle::current(),
            lock: Mutex::new(Some(lock)),
        });

        // Persist whenever a download settles or disappears. Progress ticks are skipped: the
        // `.mid` sidecar already tracks byte offsets.
        let mut events = host.manager.subscribe();
        let weak = Arc::downgrade(&host);
        tokio::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                // "Probing" is included because that is when a download claims its file name,
                // which must be on disk before a crash can make the next host guess again.
                let settled = match events.recv().await {
                    Ok(ManagerEvent::Changed(e)) => {
                        !e.status.is_active() || e.status == DownloadStatus::Probing
                    }
                    Ok(ManagerEvent::Removed(_)) | Err(RecvError::Lagged(_)) => true,
                    Err(RecvError::Closed) => break,
                };
                match weak.upgrade() {
                    Some(host) if settled => host.save(),
                    Some(_) => {}
                    None => break,
                }
            }
        });

        for id in store.interrupted {
            host.manager.start(id);
        }
        Ok(host)
    }

    /// Persist current state; a failure is logged, never fatal.
    pub fn save(&self) {
        if self.frozen.load(Ordering::SeqCst) {
            return;
        }
        let store = Store {
            version: STORE_VERSION,
            downloads: self.manager.list(),
            queues: self.queues.lock().unwrap().clone(),
            settings: self.settings.lock().unwrap().clone(),
            extensions: self.extensions.lock().unwrap().clone(),
            interrupted: Vec::new(),
        };
        if let Err(e) = store.save(&store_path(&self.data_dir)) {
            tracing::warn!(target: "mid_core::host", error = %e, "failed to save store");
        }
    }

    /// The directory downloads go to by default.
    pub fn default_dir(&self) -> PathBuf {
        let configured = self.settings.lock().unwrap().download_dir.clone();
        configured.unwrap_or_else(|| self.fallback_dir.clone())
    }

    /// Queue a download, filling unspecified options from the settings.
    pub fn add(
        &self,
        url: String,
        dir: Option<PathBuf>,
        connections: Option<u32>,
        filename: Option<String>,
        quality: Quality,
    ) -> DownloadId {
        self.add_from_browser(
            url,
            dir,
            connections,
            filename,
            quality,
            BrowserContext::default(),
        )
    }

    /// [`add`](Self::add) for a download a browser handed over.
    pub fn add_from_browser(
        &self,
        url: String,
        dir: Option<PathBuf>,
        connections: Option<u32>,
        filename: Option<String>,
        quality: Quality,
        origin: BrowserContext,
    ) -> DownloadId {
        let opts = DownloadOptions {
            connections: connections
                .unwrap_or_else(|| self.settings.lock().unwrap().default_connections)
                .max(1),
            output_dir: dir.unwrap_or_else(|| self.default_dir()),
            filename,
            overwrite: true,
            quality,
            ..Default::default() // the manager applies its safety policy
        };
        let id = self.manager.add_from_browser(url, opts, origin);
        self.save();
        id
    }

    /// Turn video support on, or update it; returns the installed version.
    pub async fn install_video_support(&self) -> Result<String> {
        crate::site::install(self.manager.downloader(), &self.data_dir).await
    }

    /// Replace the settings. Speed limit, retries and the safety policy apply immediately.
    // ponytail: tokio's Semaphore cannot shrink, so `max_concurrent` applies on the next start;
    // rebuild the manager's semaphore if live tuning is ever needed.
    pub fn apply_settings(&self, mut settings: Settings) {
        settings.capture = settings.capture.cleaned();
        self.limiter.set_rate(settings.speed_limit);
        self.manager.set_retries(settings.retries);
        self.manager.set_safety(settings.safety.clone());
        *self.settings.lock().unwrap() = settings;
        self.save();
    }

    /// A browser or CLI asked for a download. This is a trust boundary: only fetchable URLs
    /// are accepted and the suggested name is reduced to a bare file name.
    fn capture(&self, req: CaptureRequest) -> HostReply {
        let scheme = req
            .url
            .split_once("://")
            .map(|(s, _)| s.to_ascii_lowercase());
        if !matches!(scheme.as_deref(), Some("http" | "https" | "ftp")) {
            return HostReply::error("only http, https and ftp URLs can be downloaded");
        }
        // Say so now, where the user is looking, rather than in a failed download later.
        if is_video_site(&req.url) && self.manager.video_tool().is_none() {
            return HostReply::error(NOT_INSTALLED);
        }
        let origin = BrowserContext {
            referrer: req.referrer.clone(),
            user_agent: req.user_agent.clone(),
            cookies: req.cookies.clone(),
        };
        if req.verify {
            if let Err(why) = self.can_fetch_like_the_browser(&req, &origin) {
                return HostReply::error(format!("{why}; left to the browser"));
            }
        }
        let filename = req.filename.as_deref().map(sanitize_filename);
        tracing::info!(target: "mid_core::host", url = %req.url, "captured download");
        let id = self.add_from_browser(req.url, None, None, filename, req.quality, origin);
        HostReply::ok(format!("queued #{id}"))
    }

    /// The browser already has this download and offers to hand it over. Only accept if mid,
    /// sending what the browser sends (page address, identity, cookies), reaches the same file: the probe must
    /// succeed, must not land on a web page (a login or error page), and must agree on the
    /// size when both sides know it. Blocks on the network: IPC threads only, never async code.
    fn can_fetch_like_the_browser(
        &self,
        req: &CaptureRequest,
        origin: &BrowserContext,
    ) -> std::result::Result<(), String> {
        let downloader = self
            .manager
            .downloader()
            .for_browser_request(origin)
            .map_err(|e| e.to_string())?;
        let url = req.url.clone();
        let probed = self.runtime.block_on(async move {
            tokio::time::timeout(std::time::Duration::from_secs(10), downloader.probe(&url)).await
        });
        let info = match probed {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => return Err(format!("mid could not reach this download ({e})")),
            Err(_) => return Err("mid could not reach this download in time".into()),
        };
        if info.kind == crate::detect::ResourceKind::Webpage {
            return Err("mid gets a web page instead of the file (it may need your login)".into());
        }
        match (req.expect_size, info.size) {
            (Some(browser), Some(mid)) if browser != mid => Err(format!(
                "mid sees a different file ({mid} bytes, the browser has {browser})"
            )),
            _ => Ok(()),
        }
    }

    /// Browsers whose mid extension has checked in, by id (`edge`, `chrome`, `brave`,
    /// `chromium`, or `browser` when the browser is not known), sorted.
    pub fn extensions_seen(&self) -> Vec<String> {
        self.extensions.lock().unwrap().keys().cloned().collect()
    }

    /// Each browser whose extension checked in, with when it last did (Unix seconds).
    pub fn extension_check_ins(&self) -> BTreeMap<String, u64> {
        self.extensions.lock().unwrap().clone()
    }

    fn checked_in(&self, id: &str) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let changed = {
            let mut seen = self.extensions.lock().unwrap();
            let changed = !seen.contains_key(id)
                || (id != GENERIC_BROWSER && seen.contains_key(GENERIC_BROWSER));
            if id != GENERIC_BROWSER {
                seen.remove(GENERIC_BROWSER);
            }
            seen.insert(id.to_string(), now);
            changed
        };
        if changed {
            self.save();
        }
    }

    /// Answer one IPC request.
    pub fn handle(&self, msg: HostMessage) -> HostReply {
        let done = |ok: bool, yes: &str, no: String| {
            self.save();
            if ok {
                HostReply::ok(yes)
            } else {
                HostReply::error(no)
            }
        };
        match msg {
            HostMessage::Ping { browser } => {
                if let Some(b) = browser {
                    self.checked_in(browser_id(&b));
                }
                HostReply::Pong
            }
            _ if self.frozen.load(Ordering::SeqCst) => HostReply::error("mid is shutting down"),
            HostMessage::Capture(req) => {
                // Only the extension sends a user agent; one from before pings existed still
                // proves an extension is installed somewhere.
                if req.user_agent.is_some() && self.extensions.lock().unwrap().is_empty() {
                    self.checked_in(GENERIC_BROWSER);
                }
                self.capture(req)
            }
            // The browser bridge has already judged these; none reach the host.
            HostMessage::Offer(_) => HostReply::error("left to the browser"),
            HostMessage::TakeType { ext } => {
                let added = self.settings.lock().unwrap().capture.add_type(&ext);
                done(
                    added.is_some(),
                    "mid takes these from now on",
                    "that is not a file type".into(),
                )
            }
            HostMessage::List => HostReply::Downloads {
                downloads: self.manager.list(),
            },
            HostMessage::Pause { id } => done(
                self.manager.pause(id),
                "paused",
                format!("#{id} is not active"),
            ),
            HostMessage::Stop { id } => done(
                self.manager.stop(id),
                "stopped",
                format!("#{id} is not active"),
            ),
            HostMessage::Resume { id } => done(
                self.manager.start(id),
                "resuming",
                format!("#{id} cannot be resumed"),
            ),
            HostMessage::Accept { id, force } => match self.manager.release(id, force) {
                Ok(path) => HostReply::ok(format!("released to {}", path.display())),
                Err(e) => HostReply::error(e.to_string()),
            },
            HostMessage::Shutdown => {
                self.stop.send_replace(Some(Stop::Shutdown));
                HostReply::ok("shutting down")
            }
            HostMessage::Show if !self.yields => {
                self.show.notify_one();
                HostReply::ok("showing")
            }
            HostMessage::Show => HostReply::error("mid is running without a window"),
            HostMessage::Yield if self.yields => {
                self.stop.send_replace(Some(Stop::Yield));
                HostReply::ok("yielding")
            }
            HostMessage::Yield => HostReply::error("the mid desktop app is already running"),
        }
    }

    /// Resolves once this host has been asked to stop, with the reason.
    pub async fn stopped(&self) -> Stop {
        let mut rx = self.stop.subscribe();
        loop {
            if let Some(stop) = *rx.borrow_and_update() {
                return stop;
            }
            if rx.changed().await.is_err() {
                return Stop::Shutdown;
            }
        }
    }

    /// Resolves each time a second launch of the app asks this one to show its window.
    pub async fn show_requested(&self) {
        self.show.notified().await;
    }

    /// Bind the loopback IPC endpoint, publish it in `<data-dir>/mid/ipc.json`, and serve
    /// requests on a background thread until [`close`](Self::close).
    pub fn serve_ipc(self: &Arc<Self>) -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let info = IpcInfo {
            port: listener.local_addr()?.port(),
            token: ipc::gen_token()?,
        };
        ipc::write_info(&ipc::ipc_path(&self.data_dir), &info)?;
        tracing::info!(target: "mid_core::host", port = info.port, "IPC listener ready");
        *self.ipc.lock().unwrap() = Some(info.clone());

        let host = self.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if host.closing.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = conn else { continue };
                // One short-lived thread per request, so a slow or hostile local client can
                // only hold up itself.
                let (host, token) = (host.clone(), info.token.clone());
                std::thread::spawn(move || {
                    let reply = match ipc::recv(&mut stream, &token) {
                        Ok(msg) => host.handle(msg),
                        Err(e) => HostReply::error(e.to_string()),
                    };
                    let _ = ipc::reply(&mut stream, &reply);
                });
            }
        });
        Ok(())
    }

    /// For a second launch of the desktop app: ask the running one to show its window.
    pub fn show_running(data_dir: &Path) {
        if let Ok(info) = ipc::read_info(&ipc::ipc_path(data_dir)) {
            let _ = ipc::send(&info, &HostMessage::Show);
        }
    }

    /// For the desktop app, before [`open`](Self::open): ask a daemon serving `data_dir` to
    /// step aside and wait until it has. Returns `false` when the running host will not yield
    /// (another desktop app) — the caller should exit instead of starting a second host.
    pub fn take_over(data_dir: &Path) -> bool {
        let rendezvous = ipc::ipc_path(data_dir);
        let Ok(info) = ipc::read_info(&rendezvous) else {
            return true;
        };
        match ipc::send(&info, &HostMessage::Yield) {
            Err(_) => true, // stale rendezvous: nobody is serving
            Ok(HostReply::Ok { .. }) => {
                for _ in 0..100 {
                    if !ipc::is_alive(&rendezvous) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                true
            }
            Ok(_) => false,
        }
    }

    /// Stop serving: persist state as it is (in-flight downloads stay "active" on disk so the
    /// next host resumes them), stop the workers, and withdraw the IPC rendezvous.
    pub async fn close(&self) {
        self.save();
        self.frozen.store(true, Ordering::SeqCst);
        // Keep answering pings until the workers have flushed: the next host must not start
        // on these files while this one is still writing them.
        self.manager.shutdown().await;
        self.lock.lock().unwrap().take(); // the next host may open the data now
        self.closing.store(true, Ordering::SeqCst);
        if let Some(info) = self.ipc.lock().unwrap().take() {
            ipc::remove_info(&ipc::ipc_path(&self.data_dir), &info.token);
            let _ = TcpStream::connect(("127.0.0.1", info.port)); // wake the accept loop
        }
    }
}
