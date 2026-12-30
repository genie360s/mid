//! The download engine: segmented, concurrent, resumable transfers.
//!
//! Strategy (mirrors `research/docs/03`):
//! - probe the URL ([`crate::detect`]);
//! - if the server supports ranges and the size is known, split into N segments
//!   ([`crate::segment`]) and fetch them concurrently, each into its own region of a
//!   pre-sized `.part` file, persisting progress to a `.mid` sidecar for resume;
//! - otherwise fall back to a single streaming GET.
//!
//! On success the sidecar is removed and the `.part` goes through the safety screen
//! ([`crate::safety`]): a clean file is renamed to its final name, anything else is held as
//! `<name>.quarantined` and reported as [`Error::Quarantined`].

use crate::config::{build_headers, ClientConfig};
use crate::control::Control;
use crate::detect::{self, ResourceInfo};
use crate::error::{Error, Result};
use crate::ratelimit::RateLimiter;
use crate::resume::DownloadState;
use crate::safety;
use crate::segment::{self, Segment};
use crate::site::{self, Quality};
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

/// Default and maximum number of concurrent connections per download.
pub const DEFAULT_CONNECTIONS: u32 = 8;
pub const MAX_CONNECTIONS: u32 = 16;
/// A connection is only opened for at least this much of the file.
pub const MIN_BYTES_PER_CONNECTION: u64 = 1024 * 1024;
/// Sent unless the user or the browser extension supplies another. Servers and CDNs routinely
/// throttle or refuse clients that do not look like a browser; the trailing token still says
/// who is asking.
const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) ",
    "Chrome/131.0.0.0 Safari/537.36 mid/",
    env!("CARGO_PKG_VERSION")
);

/// A progress snapshot handed to the progress callback.
#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub connections: u32,
}

/// Callback invoked periodically with progress. Must be cheap and thread-safe.
pub type ProgressCallback = Arc<dyn Fn(Progress) + Send + Sync>;

/// Options controlling a single download.
#[derive(Debug, Clone)]
pub struct DownloadOptions {
    pub connections: u32,
    pub output_dir: PathBuf,
    /// Override the detected filename.
    pub filename: Option<String>,
    /// Overwrite an existing completed file.
    pub overwrite: bool,
    /// How the finished file is screened before it is delivered.
    pub safety: safety::Policy,
    /// What to save when the address is a video page (ignored for ordinary files).
    pub quality: Quality,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        DownloadOptions {
            connections: DEFAULT_CONNECTIONS,
            output_dir: PathBuf::from("."),
            filename: None,
            overwrite: false,
            safety: safety::Policy::default(),
            quality: Quality::default(),
        }
    }
}

/// Where a download's bytes come from, once its address has been looked at.
pub enum Source {
    File(ResourceInfo),
    /// An HLS/DASH manifest, and the extension of the assembled file.
    Stream(ResourceInfo, &'static str),
    Video(Box<site::Video>),
}

/// What the browser knew about a download it handed over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserContext {
    /// The page the download was found on (sent as `Referer`).
    pub referrer: Option<String>,
    /// The browser's `User-Agent`.
    pub user_agent: Option<String>,
    /// The browser's cookies for the download's site (sent as `Cookie`). Never persisted.
    pub cookies: Option<String>,
}

impl BrowserContext {
    pub fn is_empty(&self) -> bool {
        self.referrer.is_none() && self.user_agent.is_none() && self.cookies.is_none()
    }
}

/// The engine. Clone-cheap (wraps a `reqwest::Client` and an optional shared speed limiter).
#[derive(Clone)]
pub struct Downloader {
    client: reqwest::Client,
    limiter: Option<Arc<RateLimiter>>,
    /// What the client was built from, so a variant for one download can be derived.
    config: ClientConfig,
}

impl Downloader {
    /// Build with a default client (generic user-agent, redirects followed).
    pub fn new() -> Result<Self> {
        let client = client_builder().user_agent(USER_AGENT).build()?;
        Ok(Downloader {
            client,
            limiter: None,
            config: ClientConfig::default(),
        })
    }

    /// Build a client from a [`ClientConfig`] (proxy, auth, cookies, referrer, headers).
    pub fn configured(cfg: &ClientConfig) -> Result<Self> {
        let ua = cfg
            .user_agent
            .clone()
            .unwrap_or_else(|| USER_AGENT.to_string());
        let mut builder = client_builder()
            .user_agent(ua)
            .default_headers(build_headers(cfg)?);
        if let Some(proxy) = &cfg.proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy)?);
        }
        Ok(Downloader {
            client: builder.build()?,
            limiter: None,
            config: cfg.clone(),
        })
    }

    /// The same engine, but every request also carries what a browser would send for this
    /// download: the page it was found on, the browser's identity, and its cookies for the
    /// site. Media and file servers often refuse a request without them. Values the browser
    /// did not supply keep the configured defaults; with none supplied this is just a clone.
    pub fn for_browser_request(&self, origin: &BrowserContext) -> Result<Self> {
        if origin.is_empty() {
            return Ok(self.clone());
        }
        let clean = |v: &Option<String>| v.clone().filter(|s| !s.chars().any(char::is_control));
        let mut cfg = self.config.clone();
        cfg.referrer = clean(&origin.referrer).or(cfg.referrer);
        cfg.user_agent = clean(&origin.user_agent).or(cfg.user_agent);
        cfg.cookies = clean(&origin.cookies).or(cfg.cookies);
        let mut derived = Downloader::configured(&cfg)?;
        derived.limiter = self.limiter.clone();
        Ok(derived)
    }

    /// Attach a shared speed limiter (returns self for chaining).
    pub fn with_limiter(mut self, limiter: Arc<RateLimiter>) -> Self {
        self.limiter = Some(limiter);
        self
    }

    /// Probe a URL without downloading.
    pub async fn probe(&self, url: &str) -> Result<ResourceInfo> {
        if crate::ftp::is_ftp(url) {
            return crate::ftp::probe(url).await;
        }
        detect::probe(&self.client, url).await
    }

    /// Probe `url`, and if it turns out to be a web page, look inside it for the file the
    /// user actually wants. People paste the address of a *download page* (a "thank you, your
    /// download is starting" page) at least as often as the file's own address. The page
    /// resolves to a file when it redirects to one (`<meta http-equiv="refresh">`) or links to
    /// exactly one downloadable file; otherwise this is an error that says what was found.
    pub async fn resolve(&self, url: &str) -> Result<ResourceInfo> {
        if crate::ftp::is_ftp(url) {
            return crate::ftp::probe(url).await;
        }
        let (info, probed) = detect::probe_keep(&self.client, url).await?;
        if info.kind != detect::ResourceKind::Webpage {
            detect::finish(probed).await;
            return Ok(info);
        }
        // Most pages ignore the probe's byte range and send themselves whole: read that answer
        // instead of asking again. A page that honoured it sent one byte, so ask for the rest.
        let plain = !probed
            .headers()
            .contains_key(reqwest::header::CONTENT_ENCODING);
        let resp = if probed.status() == reqwest::StatusCode::OK && plain {
            probed
        } else {
            self.client
                .get(&info.final_url)
                .send()
                .await?
                .error_for_status()?
        };
        let html = crate::media::text_capped(resp, MAX_PAGE_BYTES).await?;
        let candidates = crate::spider::download_targets(&html, &info.final_url);
        match candidates.as_slice() {
            [only] => {
                tracing::info!(target: "mid_core::download", page = %info.final_url, file = %only, "web page resolved to its download");
                self.probe(only).await
            }
            [] => Err(Error::WebPage(
                "this address is a web page, not a file, and it links to no downloadable file".into(),
            )),
            many => Err(Error::WebPage(format!(
                "this address is a web page linking to {} downloadable files; pick one (Grabber, or `mid spider`)",
                many.len()
            ))),
        }
    }

    /// Video support as found on this machine, using this engine's proxy.
    pub fn video_tool(&self, data_dir: &Path) -> Option<site::Tool> {
        site::Tool::find(data_dir, self.config.proxy.as_deref())
    }

    /// Work out what `url` is: a file, a stream, or a page with a video on it. Known video
    /// sites go straight to `tool`; any other page only once no file was found on it.
    pub async fn find_source(
        &self,
        tool: Option<&site::Tool>,
        url: &str,
        quality: Quality,
    ) -> Result<Source> {
        if !site::is_video_site(url) {
            match self.resolve(url).await {
                Ok(info) => {
                    return Ok(match info.kind {
                        detect::ResourceKind::Media(detect::MediaKindSer::Hls) => {
                            Source::Stream(info, "ts")
                        }
                        detect::ResourceKind::Media(detect::MediaKindSer::Dash) => {
                            Source::Stream(info, "mp4")
                        }
                        _ => Source::File(info),
                    })
                }
                Err(no_file @ Error::WebPage(_)) => {
                    // The page has no file; perhaps a video. If not, the first answer stands.
                    let Some(tool) = tool else {
                        return Err(no_file);
                    };
                    return match tool.probe(url, quality).await {
                        Ok(video) => Ok(Source::Video(Box::new(video))),
                        Err(e) => {
                            tracing::debug!(target: "mid_core::download", error = %e, "no video on the page either");
                            Err(no_file)
                        }
                    };
                }
                Err(e) => return Err(e),
            }
        }
        let tool = tool.ok_or_else(|| Error::other(site::NOT_INSTALLED))?;
        Ok(Source::Video(Box::new(tool.probe(url, quality).await?)))
    }

    /// Download a video page's `video` to `dest`. Work happens in the directory `<dest>.part`;
    /// cancelling leaves it there and the next attempt continues from it.
    pub async fn download_video(
        &self,
        video: &site::Video,
        dest: &Path,
        opts: &DownloadOptions,
        progress: Option<ProgressCallback>,
        control: Option<Arc<Control>>,
    ) -> Result<PathBuf> {
        if dest.exists() && !opts.overwrite {
            return Err(Error::other(format!(
                "{} already exists (use overwrite)",
                dest.display()
            )));
        }
        let work = with_suffix(dest, "part");
        let rate = self.limiter.as_ref().map_or(0, |l| l.rate());
        let media = video
            .fetch(&work, rate, progress.as_ref(), control.as_deref())
            .await?;
        let delivered = deliver(&media, dest, &video.url, &opts.safety).await;
        if matches!(delivered, Ok(_) | Err(Error::Quarantined { .. })) {
            let _ = tokio::fs::remove_dir_all(&work).await;
        }
        delivered
    }

    /// GET `url`, failing on an error status.
    pub(crate) async fn fetch(&self, url: &str) -> Result<reqwest::Response> {
        Ok(self.client.get(url).send().await?.error_for_status()?)
    }

    /// Spider a web page: fetch its HTML and return the downloadable links it references,
    /// filtered by `opts` (IDM's "Grabber" / "Download All"). Resolution is relative to the
    /// page's final URL after redirects.
    pub async fn grab_page(
        &self,
        url: &str,
        opts: &crate::spider::GrabOptions,
    ) -> Result<Vec<String>> {
        let resp = self.client.get(url).send().await?.error_for_status()?;
        let final_url = resp.url().to_string();
        let html = crate::media::text_capped(resp, MAX_PAGE_BYTES).await?;
        let links = crate::spider::find_downloads(&html, &final_url, opts);
        tracing::info!(target: "mid_core::spider", url = %final_url, found = links.len(), "spidered page");
        Ok(links)
    }

    /// Grab a media stream (HLS `.m3u8` / DASH `.mpd`): fetch the manifest, pick a variant if
    /// needed, then download and concatenate its segments into `dest`. The assembled file is
    /// screened like any other download. Refuses to replace an existing file.
    pub async fn grab_media(
        &self,
        manifest_url: &str,
        dest: &Path,
        policy: &safety::Policy,
        progress: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        let part = with_suffix(dest, "part");
        // Stream names repeat (`index.m3u8`, `master.m3u8`): never write over an earlier grab.
        if let Some(taken) = [dest, part.as_path()].into_iter().find(|p| p.exists()) {
            return Err(Error::other(format!("{} already exists", taken.display())));
        }
        crate::media::grab(&self.client, manifest_url, &part, progress).await?;
        deliver(&part, dest, manifest_url, policy).await
    }

    /// Download `url` into `opts.output_dir`, returning the final path.
    pub async fn download(
        &self,
        url: &str,
        opts: &DownloadOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        self.download_controlled(url, opts, progress, None).await
    }

    /// Like [`download`](Self::download) but cancellable via a [`Control`] (pause/stop).
    pub async fn download_controlled(
        &self,
        url: &str,
        opts: &DownloadOptions,
        progress: Option<ProgressCallback>,
        control: Option<Arc<Control>>,
    ) -> Result<PathBuf> {
        let info = self.probe(url).await?;
        if control.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Cancelled);
        }
        self.download_info_controlled(&info, opts, progress, control)
            .await
    }

    /// Download a resource already probed (used by the CLI after showing detection).
    pub async fn download_info(
        &self,
        info: &ResourceInfo,
        opts: &DownloadOptions,
        progress: Option<ProgressCallback>,
    ) -> Result<PathBuf> {
        self.download_info_controlled(info, opts, progress, None)
            .await
    }

    /// Like [`download_info`](Self::download_info) but cancellable via a [`Control`].
    pub async fn download_info_controlled(
        &self,
        info: &ResourceInfo,
        opts: &DownloadOptions,
        progress: Option<ProgressCallback>,
        control: Option<Arc<Control>>,
    ) -> Result<PathBuf> {
        tokio::fs::create_dir_all(&opts.output_dir).await?;
        let filename = opts
            .filename
            .clone()
            .unwrap_or_else(|| info.filename.clone());
        let dest = opts.output_dir.join(&filename);
        let part = with_suffix(&dest, "part");
        let state_path = with_suffix(&dest, "mid");

        if dest.exists() && !opts.overwrite {
            return Err(Error::other(format!(
                "{} already exists (use overwrite)",
                dest.display()
            )));
        }

        // Small files get few connections: eight requests for a 100 KB file buy nothing and
        // get the client rate-limited (real servers answer that with 429).
        let worthwhile = info
            .size
            .map_or(1, |s| (s / MIN_BYTES_PER_CONNECTION).max(1));
        let connections = opts
            .connections
            .clamp(1, MAX_CONNECTIONS)
            .min(worthwhile as u32);
        // One connection still takes the segmented path: it is the one that can resume.
        let segmented = info.resumable && matches!(info.size, Some(s) if s > 0);

        tracing::info!(
            target: "mid_core::download",
            file = %filename,
            size = info.size.unwrap_or(0),
            resumable = info.resumable,
            connections = if segmented { connections } else { 1 },
            mode = if segmented { "segmented" } else { "single" },
            "download start"
        );

        if crate::ftp::is_ftp(&info.final_url) {
            // FTP: single-stream with REST-based resume (append to the existing .part).
            let resume_from = tokio::fs::metadata(&part)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            crate::ftp::download_into(
                &info.final_url,
                &part,
                resume_from,
                progress.as_ref(),
                control.as_deref(),
            )
            .await?;
        } else if segmented {
            let size = info.size.unwrap();
            let outcome = self
                .download_segmented(
                    info,
                    size,
                    connections,
                    &part,
                    &state_path,
                    progress.clone(),
                    control.clone(),
                )
                .await;
            match outcome {
                // Some servers accept a range when probed and then answer the real request
                // with the whole file. Take it that way: one plain stream from the start.
                Err(Error::RangeIgnored) => {
                    tracing::warn!(target: "mid_core::download", "server ignored byte ranges; falling back to a single stream");
                    let _ = tokio::fs::remove_file(&state_path).await;
                    self.download_single(info, &part, progress, control).await?;
                }
                other => other?,
            }
        } else {
            // This path rewrites the `.part` from byte 0, so any earlier segmented progress
            // recorded in the sidecar no longer describes it.
            let _ = tokio::fs::remove_file(&state_path).await;
            self.download_single(info, &part, progress, control).await?;
        }

        // The sidecar goes only after delivery: if the process dies while a scanner is
        // running, the next start finds a complete `.part` + `.mid` and need not fetch again.
        let delivered = deliver(&part, &dest, &info.final_url, &opts.safety).await;
        if matches!(delivered, Ok(_) | Err(Error::Quarantined { .. })) {
            let _ = tokio::fs::remove_file(&state_path).await;
        }
        delivered
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_segmented(
        &self,
        info: &ResourceInfo,
        size: u64,
        connections: u32,
        part: &Path,
        state_path: &Path,
        progress: Option<ProgressCallback>,
        control: Option<Arc<Control>>,
    ) -> Result<()> {
        // Resume only from a sidecar that matches the remote resource, is internally
        // consistent, and sits next to a `.part` of the full pre-sized length; else start fresh.
        let part_len = tokio::fs::metadata(part).await.map(|m| m.len()).ok();
        let initial: Vec<Segment> = match DownloadState::load(state_path) {
            Ok(state) if state.matches(info) && state.is_consistent() && part_len == Some(size) => {
                state.segments
            }
            _ => {
                // Fresh: pre-size the part file so slots can seek into it.
                let f = tokio::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(part)
                    .await?;
                f.set_len(size).await?;
                segment::plan_segments(size, connections)
            }
        };

        // Shared registry of slots. A worker claims an unclaimed slot; when none remain it steals
        // half of the largest in-flight tail (research doc 03 §2), so a slow link never strands
        // the finish. The registry grows as steals create new slots.
        let registry: Arc<Mutex<Vec<Arc<Slot>>>> = Arc::new(Mutex::new(
            initial
                .iter()
                .map(|s| Arc::new(Slot::from_segment(s)))
                .collect(),
        ));

        // Background saver + progress ticker.
        // Connections in use now: fewer once a server has refused some.
        let in_use = Arc::new(AtomicU32::new(connections.max(1)));
        let saver = {
            let registry = registry.clone();
            let in_use = in_use.clone();
            let info = info.clone();
            let state_path = state_path.to_path_buf();
            let progress = progress.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(500));
                loop {
                    tick.tick().await;
                    let snapshot = snapshot_slots(&registry);
                    let done: u64 = snapshot.iter().map(|s| s.downloaded).sum();
                    if let Some(cb) = &progress {
                        cb(Progress {
                            downloaded: done,
                            total: Some(size),
                            connections: in_use.load(Ordering::Relaxed),
                        });
                    }
                    let st = DownloadState::new(&info, size, snapshot);
                    let _ = st.save(&state_path);
                }
            })
        };

        // Rounds of workers, each looping: claim or steal a slot, then download it. A worker
        // the server keeps refusing (or whose connection keeps dropping) hands its slot back and
        // retires, so the others take it whole and mid settles at the connections the server
        // allows. Slots the survivors could not reach in time go to another, smaller round;
        // only a round that gets nothing fails.
        let done_now = || {
            let reg = registry.lock().unwrap();
            reg.iter().map(|s| s.done().min(s.len())).sum::<u64>()
        };
        let mut pool = connections.max(1);
        let result = loop {
            let before = done_now();
            in_use.store(pool, Ordering::Relaxed);
            let outcome = self.run_round(info, part, &registry, pool, &control).await;
            let cancelled = control.as_ref().is_some_and(|c| c.is_cancelled());
            match outcome {
                Err(e) => break Err(e),
                Ok(_) if cancelled || done_now() >= size => break Ok(()),
                // Each further round must fetch something or have fewer connections, so this
                // ends: nothing fetched and nothing to shrink is final, failing with what the
                // server said (or, below, as incomplete).
                Ok(mut refused) if done_now() == before && (pool == 1 || refused.is_empty()) => {
                    break refused.pop().map_or(Ok(()), Err)
                }
                Ok(refused) => {
                    if !refused.is_empty() {
                        pool = pool.saturating_sub(refused.len() as u32).max(1);
                        tracing::info!(target: "mid_core::download", connections = pool, "fetching what is left with fewer connections");
                    }
                }
            }
        };
        // Wait for the saver to actually stop: it and the saves below share one temp file.
        saver.abort();
        let _ = saver.await;

        result?;

        // Final progress + state save, then verify completeness.
        let snapshot = snapshot_slots(&registry);
        let done: u64 = snapshot.iter().map(|s| s.downloaded).sum();
        if let Some(cb) = &progress {
            cb(Progress {
                downloaded: done,
                total: Some(size),
                connections,
            });
        }
        if control.as_ref().is_some_and(|c| c.is_cancelled()) {
            // Paused/stopped: persist for resume; report as cancellation, not a failure.
            let st = DownloadState::new(info, size, snapshot);
            let _ = st.save(state_path);
            tracing::info!(target: "mid_core::download", done, size, "download cancelled (state saved)");
            return Err(Error::Cancelled);
        }
        if done != size {
            // Persist so the user can resume; report the shortfall.
            let st = DownloadState::new(info, size, snapshot);
            let _ = st.save(state_path);
            return Err(Error::other(format!(
                "incomplete: {done}/{size} bytes; rerun to resume"
            )));
        }
        // Record the finished state explicitly — the periodic saver may never have run on a
        // fast transfer. Delivery (screening) comes next and can take a while; if the process
        // dies meanwhile, this is what lets the next start skip straight to delivery.
        let _ = DownloadState::new(info, size, snapshot).save(state_path);
        Ok(())
    }

    /// One round of `pool` workers over `registry`. Returns a hard error, or else the transient
    /// errors that retired workers gave up on (one per retired worker).
    async fn run_round(
        &self,
        info: &ResourceInfo,
        part: &Path,
        registry: &Arc<Mutex<Vec<Arc<Slot>>>>,
        pool: u32,
        control: &Option<Arc<Control>>,
    ) -> Result<Vec<Error>> {
        // No worker is running between rounds: every unfinished slot is up for claiming,
        // including one whose response ended short without an error.
        for slot in registry.lock().unwrap().iter() {
            slot.taken.store(false, Ordering::Relaxed);
        }
        let alive = Arc::new(AtomicU32::new(pool));
        let mut workers = Vec::new();
        for _ in 0..pool {
            let client = self.client.clone();
            let url = info.final_url.clone();
            let part = part.to_path_buf();
            let registry = registry.clone();
            let control = control.clone();
            let limiter = self.limiter.clone();
            let alive = alive.clone();
            workers.push(tokio::spawn(async move {
                let ended = loop {
                    if control.as_ref().is_some_and(|c| c.is_cancelled()) {
                        break Ok(None);
                    }
                    let Some(slot) = claim_or_steal(&registry) else {
                        break Ok(None);
                    };
                    let fetched = download_slot(
                        &client,
                        &url,
                        &slot,
                        &part,
                        control.as_deref(),
                        limiter.as_deref(),
                        &alive,
                    )
                    .await;
                    match fetched {
                        Ok(()) => {}
                        Err(e) if is_transient(&e) => {
                            // Hand the range back for another connection, or the next round.
                            slot.taken.store(false, Ordering::Relaxed);
                            tracing::warn!(target: "mid_core::download", segment = slot.index, error = %e, "connection retired; its range goes back to the others");
                            break Ok(Some(e));
                        }
                        Err(e) => break Err(e),
                    }
                };
                alive.fetch_sub(1, Ordering::SeqCst);
                ended
            }));
        }
        let (mut refused, mut hard) = (Vec::new(), None);
        for w in workers {
            match w.await {
                Ok(Ok(None)) => {}
                Ok(Ok(Some(e))) => refused.push(e),
                Ok(Err(e)) => hard = Some(e),
                Err(join) => hard = Some(Error::other(format!("task panicked: {join}"))),
            }
        }
        hard.map_or(Ok(refused), Err)
    }

    async fn download_single(
        &self,
        info: &ResourceInfo,
        part: &Path,
        progress: Option<ProgressCallback>,
        control: Option<Arc<Control>>,
    ) -> Result<()> {
        let file = tokio::fs::File::create(part).await?;
        let mut file = tokio::io::BufWriter::with_capacity(WRITE_BATCH, file);
        let resp = self
            .client
            .get(&info.final_url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(Error::Status(resp.status().as_u16()));
        }
        let total = info.size;
        let mut downloaded = 0u64;
        let mut stream = resp.bytes_stream();
        let mut last = std::time::Instant::now();
        while let Some(chunk) = next_chunk(&mut stream, control.as_deref()).await {
            let chunk = chunk?;
            if let Some(l) = &self.limiter {
                l.acquire(chunk.len() as u64).await;
            }
            file.write_all(&chunk).await?;
            downloaded += chunk.len() as u64;
            if let Some(cb) = &progress {
                if last.elapsed() >= Duration::from_millis(200) {
                    cb(Progress {
                        downloaded,
                        total,
                        connections: 1,
                    });
                    last = std::time::Instant::now();
                }
            }
        }
        file.flush().await?;
        // A single stream can't resume (no range support), so cancelling just stops.
        if control.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Cancelled);
        }
        if let Some(cb) = &progress {
            cb(Progress {
                downloaded,
                total: Some(downloaded),
                connections: 1,
            });
        }
        Ok(())
    }
}

/// Hand a fully transferred `part` file over as `dest` — or, if the safety screen will not
/// vouch for it, hold it as `<dest>.quarantined` and return [`Error::Quarantined`]. The file
/// never appears under its final name unless it passed.
async fn deliver(part: &Path, dest: &Path, url: &str, policy: &safety::Policy) -> Result<PathBuf> {
    if policy.enabled {
        let name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (file, origin, policy) = (part.to_path_buf(), url.to_string(), policy.clone());
        // ponytail: the entry stays "downloading" while scanners run; add a scanning phase to
        // `Progress` if large files make that pause noticeable.
        let report = tokio::task::spawn_blocking(move || {
            safety::mark_origin(&file, &origin);
            safety::screen(&file, &name, Some(&origin), &policy)
        })
        .await
        .map_err(|e| Error::other(format!("safety screen panicked: {e}")))?;
        if report.verdict != safety::Verdict::Clean {
            let held = safety::quarantine_path(dest);
            tokio::fs::rename(part, &held).await?;
            tracing::warn!(target: "mid_core::download", path = %held.display(), verdict = ?report.verdict, reasons = ?report.reasons, "download quarantined");
            return Err(Error::Quarantined { path: held, report });
        }
    }
    if dest.exists() {
        tokio::fs::remove_file(dest).await?;
    }
    tokio::fs::rename(part, dest).await?;
    tracing::info!(target: "mid_core::download", path = %dest.display(), "download complete");
    Ok(dest.to_path_buf())
}

/// A live download slot: a byte range whose inclusive `end` can shrink when an idle worker
/// steals its tail. `downloaded` counts bytes written for this slot (relative to `start`).
struct Slot {
    start: u64,
    end: AtomicU64,
    downloaded: AtomicU64,
    taken: AtomicBool,
    index: u32,
}

impl Slot {
    fn from_segment(s: &Segment) -> Self {
        Slot {
            start: s.start,
            end: AtomicU64::new(s.end),
            downloaded: AtomicU64::new(s.downloaded),
            taken: AtomicBool::new(false),
            index: s.index,
        }
    }
    fn len(&self) -> u64 {
        self.end.load(Ordering::Relaxed) - self.start + 1
    }
    fn done(&self) -> u64 {
        self.downloaded.load(Ordering::Relaxed)
    }
    fn is_complete(&self) -> bool {
        self.done() >= self.len()
    }
    fn cursor(&self) -> u64 {
        self.start + self.done()
    }
}

/// Snapshot the live registry into resumable [`Segment`]s (for progress + the `.mid` sidecar).
fn snapshot_slots(registry: &Mutex<Vec<Arc<Slot>>>) -> Vec<Segment> {
    let reg = registry.lock().unwrap();
    reg.iter()
        .enumerate()
        .map(|(i, s)| {
            let len = s.len();
            Segment {
                index: i as u32,
                start: s.start,
                end: s.end.load(Ordering::Relaxed),
                // Clamp: a slot can briefly overshoot a just-shrunk end; cap for honest accounting.
                downloaded: s.done().min(len),
            }
        })
        .collect()
}

/// Claim an unclaimed incomplete slot, or — if none remain — steal half of the largest in-flight
/// tail, creating a new slot for the stealing worker. Returns `None` when no work is left.
fn claim_or_steal(registry: &Mutex<Vec<Arc<Slot>>>) -> Option<Arc<Slot>> {
    let mut reg = registry.lock().unwrap();

    // 1. An unclaimed, incomplete slot.
    for s in reg.iter() {
        if !s.taken.load(Ordering::Relaxed) && !s.is_complete() {
            s.taken.store(true, Ordering::Relaxed);
            return Some(s.clone());
        }
    }

    // 2. Steal half of the largest in-flight tail.
    let mut victim: Option<usize> = None;
    let mut best_rem = 0u64;
    for (i, s) in reg.iter().enumerate() {
        if s.taken.load(Ordering::Relaxed) && !s.is_complete() {
            let rem = s.len().saturating_sub(s.done());
            if rem > best_rem {
                best_rem = rem;
                victim = Some(i);
            }
        }
    }
    let v = victim?;
    let cursor = reg[v].cursor();
    let end = reg[v].end.load(Ordering::Relaxed);
    let new_end = segment::steal_point(cursor, end)?;
    reg[v].end.store(new_end, Ordering::Relaxed);
    let victim_index = reg[v].index;
    let stealer = Arc::new(Slot {
        start: new_end + 1,
        end: AtomicU64::new(end),
        downloaded: AtomicU64::new(0),
        taken: AtomicBool::new(true),
        index: reg.len() as u32,
    });
    reg.push(stealer.clone());
    tracing::debug!(
        target: "mid_core::download",
        victim = victim_index,
        from = new_end + 1,
        to = end,
        "work-steal: split largest segment"
    );
    Some(stealer)
}

/// Bounded retries for a stalled/dropped slot, resuming from its cursor (IDM's "alternative
/// connection" failover, research doc 03 §2). Only transient network errors (`Error::Http`) are
/// retried; a 206-capability error, a disk error, or cancellation are not.
const SEGMENT_RETRIES: u32 = 4;

/// Worth another try: a dropped/stalled connection, or the server asking us to slow down (429)
/// or stumbling (5xx).
fn is_transient(e: &Error) -> bool {
    matches!(e, Error::Http(_) | Error::Status(429 | 500..=599))
}

/// `alive` counts this round's workers still running.
async fn download_slot(
    client: &reqwest::Client,
    url: &str,
    slot: &Slot,
    part: &Path,
    control: Option<&Control>,
    limiter: Option<&RateLimiter>,
    alive: &AtomicU32,
) -> Result<()> {
    for attempt in 0..=SEGMENT_RETRIES {
        match stream_slot(client, url, slot, part, control, limiter).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                let cancelled = control.is_some_and(|c| c.is_cancelled());
                // "Too many requests" while other connections are working means this one is
                // one too many: give up at once and let them take its range.
                // ponytail: a server slow to free a finished connection can retire a good one
                // too, so a download may end on fewer connections than allowed; read
                // `Retry-After` and re-grow the pool if that is ever measured to matter.
                let one_too_many =
                    matches!(e, Error::Status(429)) && alive.load(Ordering::SeqCst) > 1;
                if cancelled || !is_transient(&e) || one_too_many || attempt == SEGMENT_RETRIES {
                    return Err(e);
                }
                // Being told to slow down deserves a real pause, not a quick reconnect.
                let base = if matches!(e, Error::Status(_)) {
                    1000
                } else {
                    200
                };
                let backoff = Duration::from_millis((base << attempt).min(8000));
                tracing::warn!(
                    target: "mid_core::download",
                    segment = slot.index,
                    attempt = attempt + 1,
                    at = slot.done(),
                    error = %e,
                    "segment failed mid-flight; retrying from cursor"
                );
                tokio::time::sleep(backoff).await;
            }
        }
    }
    unreachable!("loop returns on the final attempt")
}

/// Stream one slot's current range into its region of `part`, updating `downloaded` as it goes
/// and stopping early if the slot's `end` shrinks (its tail was stolen).
async fn stream_slot(
    client: &reqwest::Client,
    url: &str,
    slot: &Slot,
    part: &Path,
    control: Option<&Control>,
    limiter: Option<&RateLimiter>,
) -> Result<()> {
    if control.is_some_and(|c| c.is_cancelled()) {
        return Ok(());
    }
    let cursor = slot.cursor();
    let end = slot.end.load(Ordering::Relaxed);
    if cursor > end {
        return Ok(()); // nothing left (e.g. tail already stolen)
    }

    let mut file = tokio::fs::OpenOptions::new().write(true).open(part).await?;
    file.seek(std::io::SeekFrom::Start(cursor)).await?;

    let range = format!("bytes={cursor}-{end}");
    let resp = client
        .get(url)
        .header(reqwest::header::RANGE, range)
        .header(reqwest::header::ACCEPT_ENCODING, "identity") // ranges of raw bytes; see detect::probe
        .send()
        .await?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        let code = resp.status().as_u16();
        if matches!(code, 429 | 500..=599) {
            return Err(Error::Status(code)); // transient: retried with backoff by the caller
        }
        if code == 200 {
            return Err(Error::RangeIgnored);
        }
        tracing::warn!(target: "mid_core::download", segment = slot.index, status = resp.status().as_u16(), "segment: expected 206");
        return Err(Error::other(format!(
            "segment {}: expected 206, got {}",
            slot.index,
            resp.status().as_u16()
        )));
    }

    let mut written = slot.done();
    // Network chunks are small (often 16 KiB); each write is a trip to tokio's blocking pool,
    // so they are gathered and written together.
    let mut pending: Vec<u8> = Vec::with_capacity(WRITE_BATCH);
    let mut saved_at = Instant::now();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = next_chunk(&mut stream, control).await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) => {
                save(&mut file, &mut pending, &mut written, slot).await?; // keep what arrived
                return Err(e.into());
            }
        };
        let cap = slot.len(); // re-read: end may have shrunk (tail stolen)
        let have = written + pending.len() as u64;
        if have >= cap {
            break;
        }
        let take = (chunk.len() as u64).min(cap - have) as usize;
        if let Some(l) = limiter {
            l.acquire(take as u64).await;
        }
        pending.extend_from_slice(&chunk[..take]);
        let full = have + take as u64 >= cap;
        // Often enough that progress moves smoothly on a slow connection too.
        if full || pending.len() >= WRITE_BATCH || saved_at.elapsed() >= SAVE_EVERY {
            save(&mut file, &mut pending, &mut written, slot).await?;
            saved_at = Instant::now();
        }
        if full {
            break;
        }
    }
    save(&mut file, &mut pending, &mut written, slot).await?;
    tracing::debug!(target: "mid_core::download", segment = slot.index, bytes = written, "segment done");
    Ok(())
}

/// How much a segment gathers before writing, and how long at most.
const WRITE_BATCH: usize = 256 * 1024;
const SAVE_EVERY: Duration = Duration::from_millis(200);

/// Write `pending` at the file's position and count it in the slot.
async fn save(
    file: &mut tokio::fs::File,
    pending: &mut Vec<u8>,
    written: &mut u64,
    slot: &Slot,
) -> Result<()> {
    // Part of the range may have been handed to another connection meanwhile.
    pending.truncate(slot.len().saturating_sub(*written) as usize);
    if pending.is_empty() {
        return Ok(());
    }
    file.write_all(pending).await?;
    // tokio's `write_all` only queues the write; `flush` is what reports a failed one (disk
    // full). Count the bytes only once they are known to be written, or a later resume would
    // skip a hole.
    file.flush().await?;
    *written += pending.len() as u64;
    slot.downloaded.store(*written, Ordering::Relaxed);
    pending.clear();
    Ok(())
}

/// A spidered page is HTML; refuse to buffer more than this.
const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;

/// Client defaults shared by every [`Downloader`]: without these a server that accepts the
/// connection and then goes silent would hold a download (and its concurrency slot) forever,
/// and the per-segment retry would never get the error it reacts to.
fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(45))
}

/// The next chunk of `stream`, or `None` at its end — or as soon as `control` is cancelled,
/// even if the connection is silent.
async fn next_chunk<S: futures_util::Stream + Unpin>(
    stream: &mut S,
    control: Option<&Control>,
) -> Option<S::Item> {
    tokio::select! {
        chunk = stream.next() => chunk,
        _ = crate::control::cancelled(control) => None,
    }
}

/// Append a sidecar suffix, e.g. `movie.mp4` + `part` → `movie.mp4.part`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".");
    s.push(suffix);
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_suffix_appends() {
        assert_eq!(
            with_suffix(Path::new("a/movie.mp4"), "part"),
            PathBuf::from("a/movie.mp4.part")
        );
        assert_eq!(
            with_suffix(Path::new("file"), "mid"),
            PathBuf::from("file.mid")
        );
    }

    #[test]
    fn snapshot_reads_slot_progress() {
        let reg: Mutex<Vec<Arc<Slot>>> = Mutex::new(
            segment::plan_segments(100, 2)
                .iter()
                .map(|s| Arc::new(Slot::from_segment(s)))
                .collect(),
        );
        {
            let g = reg.lock().unwrap();
            g[0].downloaded.store(10, Ordering::Relaxed);
            g[1].downloaded.store(50, Ordering::Relaxed);
        }
        let snap = snapshot_slots(&reg);
        assert_eq!(snap[0].downloaded, 10);
        assert_eq!(snap[1].downloaded, 50);
    }

    #[test]
    fn options_default_sane() {
        let o = DownloadOptions::default();
        assert_eq!(o.connections, DEFAULT_CONNECTIONS);
        assert!(!o.overwrite);
    }
}
