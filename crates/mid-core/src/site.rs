//! Video sites: pages whose player has no downloadable file behind it.
//!
//! YouTube and similar sites send picture and sound as separate tracks, at addresses that only
//! work after solving a JavaScript challenge the site changes every few weeks. Every
//! "download this video" website keeps up with that the same way: it runs the open-source
//! [yt-dlp](https://github.com/yt-dlp/yt-dlp) and joins the tracks with ffmpeg. So does mid,
//! on the user's own machine.
//!
//! yt-dlp is **optional and never bundled**: the user turns it on ([`install`]) or has it
//! installed already. mid asks it what a page offers ([`Tool::probe`]), then has it fetch into
//! a working directory ([`Video::fetch`]); naming, screening and delivery stay mid's job.
//! The browser's cookies are deliberately not passed on: sites tie them to the account, and
//! automated use can get it suspended. DRM-protected video is refused (by yt-dlp itself).

use crate::control::{cancelled, Control};
use crate::download::{Downloader, Progress, ProgressCallback};
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

/// What to save from a video page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    #[serde(rename = "360")]
    P360,
    #[serde(rename = "720")]
    P720,
    #[default]
    #[serde(rename = "1080")]
    P1080,
    #[serde(rename = "4k")]
    P2160,
    #[serde(rename = "mp3")]
    Mp3,
    #[serde(rename = "wav")]
    Wav,
    #[serde(rename = "flac")]
    Flac,
}

/// Read a stored or received quality, falling back to the default for anything unknown (an
/// older or newer mid, a hand-edited file): a format preference must never make a whole
/// message or the whole store unreadable.
pub fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Quality, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(d)?;
    Ok(value
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

impl std::str::FromStr for Quality {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let plain = s.trim().to_ascii_lowercase();
        serde_json::from_value(plain.trim_end_matches('p').into())
            .map_err(|_| Error::other("quality is one of 360, 720, 1080, 4k, mp3, wav, flac"))
    }
}

impl Quality {
    /// The name used on the wire and in the CLI.
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::P360 => "360",
            Quality::P720 => "720",
            Quality::P1080 => "1080",
            Quality::P2160 => "4k",
            Quality::Mp3 => "mp3",
            Quality::Wav => "wav",
            Quality::Flac => "flac",
        }
    }

    /// The audio format to extract, or `None` for video.
    fn audio(self) -> Option<&'static str> {
        match self {
            Quality::Mp3 => Some("mp3"),
            Quality::Wav => Some("wav"),
            Quality::Flac => Some("flac"),
            _ => None,
        }
    }

    /// yt-dlp's format arguments. A video that does not exist in the wanted size comes in the
    /// nearest smaller one. Up to 1080p prefers H.264, which plays everywhere; sites offer 4K
    /// only in newer codecs, of which AV1 is the one MP4 players support best.
    fn args(self, have_ffmpeg: bool) -> Vec<String> {
        let args: Vec<String> = match (self.audio(), have_ffmpeg) {
            (Some(format), _) => [
                "-f",
                "ba/b",
                "-x",
                "--audio-quality",
                "0",
                "--audio-format",
                format,
            ]
            .map(String::from)
            .to_vec(),
            // Without ffmpeg tracks cannot be joined: only a ready-made file will do.
            (None, false) => ["-f", "b[ext=mp4]/b"].map(String::from).to_vec(),
            (None, true) => {
                let (height, codec) = match self {
                    Quality::P360 => (360, "h264"),
                    Quality::P720 => (720, "h264"),
                    Quality::P2160 => (2160, "av01"),
                    _ => (1080, "h264"),
                };
                vec![
                    "-f".into(),
                    "bv*+ba/b".into(),
                    "-S".into(),
                    format!("res:{height},fps,vcodec:{codec},acodec:aac"),
                    "--merge-output-format".into(),
                    "mp4".into(),
                ]
            }
        };
        args
    }
}

/// True for sites where the page address is the only thing that identifies the video, so mid
/// goes straight to [`Tool`] instead of looking for a file first. (Other sites are tried as
/// ordinary pages, with [`Tool`] as the fallback.)
pub fn is_video_site(url: &str) -> bool {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    ["youtube.com", "youtu.be", "youtube-nocookie.com"]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// What to tell the user when [`Tool::find`] comes back empty.
pub const NOT_INSTALLED: &str =
    "this site needs video support: turn it on in mid's Options, or run `mid video install`";

/// yt-dlp and the helpers it can use, as found on this machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    ytdlp: PathBuf,
    ffmpeg: Option<PathBuf>,
    /// `name:path` of each JavaScript runtime, for yt-dlp's `--js-runtimes`.
    runtimes: Vec<String>,
    /// The proxy every other download uses; video must not go around it.
    proxy: Option<String>,
}

/// The last look-up: the app's Add dialog looks a video up to show its name and size, and the
/// download asks the same a moment later. Each look-up takes seconds (YouTube: about 5).
// ponytail: one entry for the whole process; key it by page if several look-ups ever overlap.
static RECENT: std::sync::Mutex<Option<(std::time::Instant, Video)>> = std::sync::Mutex::new(None);
/// Well inside the hours YouTube's signed addresses last; a refused one is asked again anyway.
const RECENT_FOR: std::time::Duration = std::time::Duration::from_secs(600);

/// What a page offers, ready to be fetched.
#[derive(Debug, Clone)]
pub struct Video {
    /// The title as a file name, with the extension the fetched file will have.
    pub filename: String,
    /// Expected transfer size (an estimate for some sites).
    pub size: Option<u64>,
    /// The page it is on.
    pub url: String,
    tool: Tool,
    ext: String,
    quality: Quality,
    /// yt-dlp's own description of the video, handed back to it so it need not ask again.
    info: serde_json::Value,
}

/// The official yt-dlp build for this machine: the release file, and for a folder build (a
/// zip) the program inside it. macOS and Windows get the folder build: the one-file build
/// unpacks itself into a new temporary folder on every start, which the system's malware scan
/// then reads afresh, so each run started seconds late (macOS, measured: a YouTube look-up
/// took 13 s with the one-file build, 5 s with the folder build).
// ponytail: Linux and Windows on Arm keep the one-file build: Linux has no zip reader that is
// sure to be installed, and the Arm zip holds only the one-file program.
fn asset() -> Option<(&'static str, Option<&'static str>)> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => ("yt-dlp_macos.zip", Some("yt-dlp_macos")),
        ("windows", "aarch64") => ("yt-dlp_arm64.exe", None),
        ("windows", _) => ("yt-dlp_win.zip", Some("yt-dlp.exe")),
        ("linux", "x86_64") => ("yt-dlp_linux", None),
        ("linux", "aarch64") => ("yt-dlp_linux_aarch64", None),
        _ => return None,
    })
}

/// Where [`install`] puts the program: `<data>/mid/bin/yt-dlp.dir/<program>` for a folder
/// build, else `<data>/mid/bin/yt-dlp`.
fn installed_at(data_dir: &Path, program: Option<&str>) -> PathBuf {
    match program {
        Some(program) => folder_build(data_dir).join(program),
        None => bin(data_dir).join(format!("yt-dlp{}", std::env::consts::EXE_SUFFIX)),
    }
}

fn bin(data_dir: &Path) -> PathBuf {
    data_dir.join("mid").join("bin")
}

fn folder_build(data_dir: &Path) -> PathBuf {
    bin(data_dir).join("yt-dlp.dir")
}

/// The copy [`install`] put in place, preferring this machine's build over a one-file copy
/// an older mid installed.
fn managed_path(data_dir: &Path) -> Option<PathBuf> {
    [
        installed_at(data_dir, asset().and_then(|(_, p)| p)),
        installed_at(data_dir, None),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Find `name` on the `PATH`, or in the usual places a desktop app's `PATH` leaves out.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from))
        .chain([home.join(".local/bin"), home.join(".deno/bin")])
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
}

impl Tool {
    /// The copy mid installed, else one the user installed.
    pub fn find(data_dir: &Path, proxy: Option<&str>) -> Option<Tool> {
        Some(Tool {
            ytdlp: managed_path(data_dir).or_else(|| which("yt-dlp"))?,
            ffmpeg: which("ffmpeg"),
            runtimes: [("deno", "deno"), ("node", "node")]
                .iter()
                .filter_map(|(name, exe)| Some(format!("{name}:{}", which(exe)?.display())))
                .collect(),
            proxy: proxy.map(String::from),
        })
    }

    /// Helpers that are missing and what is lost without them (for the UI and CLI).
    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.ffmpeg.is_none() {
            missing.push("ffmpeg (needed for MP3/WAV/FLAC and anything above 360p)");
        }
        if self.runtimes.is_empty() {
            missing
                .push("Deno or Node.js 22+ (without it YouTube may offer fewer formats, or none)");
        }
        missing
    }

    /// yt-dlp's version.
    pub async fn version(&self) -> Result<String> {
        let mut out = String::new();
        self.run(vec!["--version".into()], None, None, |line| {
            out = line.to_string()
        })
        .await?;
        Ok(out)
    }

    /// Ask what `url` offers in `quality`, without downloading anything.
    pub async fn probe(&self, url: &str, quality: Quality) -> Result<Video> {
        if quality.audio().is_some() && self.ffmpeg.is_none() {
            return Err(Error::other(
                "saving audio needs ffmpeg, which is not installed",
            ));
        }
        if let Some(video) = self.recent(url, quality) {
            return Ok(video);
        }
        let mut args = quality.args(self.ffmpeg.is_some());
        // `--` ends the options, so an address can never be read as one. Two entries are
        // enough to tell a single video from a list without walking a whole channel.
        args.extend(["--playlist-end", "2", "-J", "--", url].map(String::from));
        let mut json = String::new();
        // YouTube's robot check comes and goes; it is often gone moments later.
        for wait in [5, 15, 0] {
            match self
                .run(args.clone(), None, None, |line| json = line.to_string())
                .await
            {
                Err(Error::Other(e)) if e == ROBOT_CHECK && wait > 0 => {
                    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                }
                other => {
                    other?;
                    break;
                }
            }
        }
        let video = self.describe(url, &json, quality)?;
        *RECENT.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((std::time::Instant::now(), video.clone()));
        Ok(video)
    }

    /// The last look-up, if it was this page in this format by this same tool, not long ago.
    fn recent(&self, url: &str, quality: Quality) -> Option<Video> {
        let recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        let (at, video) = recent.as_ref()?;
        (at.elapsed() < RECENT_FOR
            && video.url == url
            && video.quality == quality
            && video.tool == *self)
            .then(|| video.clone())
    }

    /// Turn yt-dlp's description of `url` into a [`Video`].
    fn describe(&self, url: &str, json: &str, quality: Quality) -> Result<Video> {
        let mut info: serde_json::Value = serde_json::from_str(json)?;
        if let Some(entries) = info.get_mut("entries").and_then(|e| e.as_array_mut()) {
            let mut videos: Vec<_> = entries.drain(..).filter(|e| !e.is_null()).collect();
            info =
                match (videos.pop(), videos.is_empty()) {
                    (Some(only), true) => only,
                    (None, _) => return Err(Error::other("no video found on this page")),
                    _ => return Err(Error::other(
                        "this address is a list of videos; open one of them and use its address",
                    )),
                };
        }
        if info["is_live"] == true {
            return Err(Error::other(
                "this is a live broadcast; it can be saved once it has ended",
            ));
        }
        let size_of =
            |f: &serde_json::Value| f["filesize"].as_u64().or(f["filesize_approx"].as_u64());
        let size = match info["requested_formats"].as_array() {
            Some(tracks) => tracks.iter().map(size_of).sum(),
            None => size_of(&info),
        };
        let ext = match quality.audio() {
            Some(audio) => audio,
            // Joined tracks are always put into MP4; a single ready-made file keeps its type.
            None if info["requested_formats"].is_array() => "mp4",
            None => info["ext"].as_str().unwrap_or("mp4"),
        };
        let ext = crate::detect::sanitize_filename(ext);
        // A title is not a path: "AC/DC" must not turn into "DC".
        let title = info["title"]
            .as_str()
            .unwrap_or("video")
            .replace(['/', '\\'], "-");
        // Leave room for the extension and mid's suffixes within the usual 255-byte limit.
        let mut stem = crate::detect::sanitize_filename(&title);
        while stem.len() > 180 {
            stem.pop();
        }
        Ok(Video {
            filename: format!("{}.{ext}", stem.trim_end_matches(['.', ' '])),
            size,
            url: url.to_string(),
            tool: self.clone(),
            ext,
            quality,
            info,
        })
    }

    /// Run yt-dlp, feeding each line it prints to `on_line`. Fails with its own error message.
    async fn run(
        &self,
        args: Vec<String>,
        cwd: Option<&Path>,
        control: Option<&Control>,
        mut on_line: impl FnMut(&str),
    ) -> Result<()> {
        let mut cmd = tokio::process::Command::new(&self.ytdlp);
        // The user's own yt-dlp configuration must not change what mid asked for.
        cmd.args(["--ignore-config", "--no-playlist", "--socket-timeout", "30"]);
        if let Some(ffmpeg) = &self.ffmpeg {
            cmd.arg("--ffmpeg-location").arg(ffmpeg);
        }
        if let Some(proxy) = &self.proxy {
            cmd.args(["--proxy", proxy]);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for runtime in &self.runtimes {
            cmd.args(["--js-runtimes", runtime]);
        }
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own process group, so stopping it also stops the helpers it starts.
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(crate::browser::CREATE_NO_WINDOW);
        let mut running = Running(Some(cmd.spawn()?));
        let child = running.0.as_mut().expect("just started");
        let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Error::other("could not read from the video tool"));
        };

        let errors = tokio::spawn(async move {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text).await;
            String::from_utf8_lossy(&text).into_owned()
        });
        let mut lines = BufReader::new(stdout).lines();
        loop {
            let line = tokio::select! {
                line = lines.next_line() => line?,
                _ = cancelled(control) => return Err(Error::Cancelled), // `running` stops it
            };
            match line {
                Some(line) => on_line(&line),
                None => break,
            }
        }
        let status = tokio::select! {
            status = child.wait() => status?,
            _ = cancelled(control) => return Err(Error::Cancelled),
        };
        running.0 = None; // finished by itself
        if status.success() {
            return Ok(());
        }
        Err(Error::other(explain(&errors.await.unwrap_or_default())))
    }
}

/// YouTube's reaction to many requests from one connection.
const ROBOT_CHECK: &str = "YouTube is asking this connection to prove it is not a robot, usually \
                           after many downloads; wait a few minutes and resume";

/// yt-dlp's last error, without its prefixes.
fn explain(stderr: &str) -> String {
    if stderr.contains("not a bot") {
        return ROBOT_CHECK.into();
    }
    if stderr.contains("no such option") {
        return "the installed yt-dlp is too old for mid; turn on video support in Options \
                (or run `mid video install`) to get a current copy"
            .into();
    }
    let error = stderr
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("ERROR: "))
        .unwrap_or("the video tool failed");
    let short: String = error.chars().take(300).collect();
    // yt-dlp warns about its own age; sites change often enough that an old copy is a likely
    // cause, and the user may not know mid is using one installed by something else.
    let hint = if stderr.contains("is older than 90 days") {
        "the yt-dlp mid is using is more than 90 days old, and sites refuse old copies: \
         update video support in Options or run `mid video install`"
    } else {
        "if this keeps happening, update video support in Options or with `mid video install`"
    };
    format!("{short} ({hint})")
}

/// A started yt-dlp; stopped with everything it launched if dropped before it finished.
struct Running(Option<tokio::process::Child>);

impl Drop for Running {
    fn drop(&mut self) {
        let Some(pid) = self.0.as_ref().and_then(|c| c.id()) else {
            return;
        };
        // yt-dlp's standalone build is a launcher plus a child, so killing one process is not
        // enough; a polite signal to the group also lets it keep its partial files.
        #[cfg(unix)]
        let stop = std::process::Command::new("kill")
            .args(["-TERM", "--", &format!("-{pid}")])
            .stderr(Stdio::null())
            .status();
        #[cfg(windows)]
        let stop = {
            use std::os::windows::process::CommandExt;
            std::process::Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(crate::browser::CREATE_NO_WINDOW) // no console flash
                .status()
        };
        if let Err(e) = stop {
            tracing::warn!(target: "mid_core::site", error = %e, "could not stop the video tool");
        }
    }
}

impl Video {
    /// Whether `dir` holds an earlier attempt at this video in this format (see `fetch`).
    pub fn owns(&self, dir: &Path) -> bool {
        std::fs::read_to_string(dir.join("mid-video"))
            .is_ok_and(|f| f == format!("{}\n{}\n", self.url, self.quality.as_str()))
    }

    /// `wanted` with this video's extension, unless it already has it.
    pub fn named(&self, wanted: &str) -> String {
        if wanted
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", self.ext))
        {
            wanted.to_string()
        } else {
            format!("{wanted}.{}", self.ext)
        }
    }

    /// Fetch this video into `dir` (created if needed) and return the finished file inside it.
    /// Cancelling keeps what was transferred, so fetching into the same `dir` resumes.
    // ponytail: the speed limit is read once, at the start; yt-dlp cannot change it mid-way.
    pub async fn fetch(
        &self,
        dir: &Path,
        rate: u64,
        progress: Option<&ProgressCallback>,
        control: Option<&Control>,
    ) -> Result<PathBuf> {
        // `dir` is ours only if it is new, or holds an earlier attempt at this same video in
        // this same format: anything else (another video's work, a user's own folder, a
        // plain file) is never resumed into or deleted.
        let marker = dir.join("mid-video");
        let owner = format!("{}\n{}\n", self.url, self.quality.as_str());
        match tokio::fs::read_to_string(&marker).await {
            Ok(found) if found == owner => {}
            _ if !dir.exists() => {
                tokio::fs::create_dir_all(dir).await?;
                tokio::fs::write(&marker, &owner).await?;
            }
            _ => {
                return Err(Error::other(format!(
                    "{} is in the way; move or delete it and try again",
                    dir.display()
                )))
            }
        }
        let info = dir.join("info.json");
        tokio::fs::write(&info, serde_json::to_vec(&self.info)?).await?;

        let mut args = self.quality.args(self.tool.ffmpeg.is_some());
        args.extend(
            [
                "--quiet",
                "--progress",
                "--newline",
                "--progress-template",
                "download:MID %(progress.downloaded_bytes)s",
                "--retries",
                "5",
                "--fragment-retries",
                "5",
            ]
            .map(String::from),
        );
        if rate > 0 {
            args.extend(["--limit-rate".into(), rate.to_string()]);
        }
        // A relative output name, run from inside `dir`: yt-dlp expands `%(…)s`, `$VAR` and
        // `~` in output paths, so neither the folder nor the video's title may appear in it.
        args.extend(["-o", "media.%(ext)s"].map(String::from));

        // YouTube now and then refuses a track part-way through (HTTP 403), even on addresses
        // it signed moments earlier; asked again, it signs new ones that work. The saved
        // description holds the refused addresses, so a retry has yt-dlp read the page afresh,
        // and it carries on from the part already saved.
        let mut source = ["--load-info-json", "info.json"].map(String::from).to_vec();
        // Picture and sound arrive one after the other, each counting from zero.
        let (mut earlier, mut current) = (0u64, 0u64);
        for retries_left in (0..3).rev() {
            let attempt = [args.as_slice(), &source].concat();
            let ran = self
                .tool
                .run(attempt, Some(dir), control, |line| {
                    let Some(bytes) = line
                        .strip_prefix("MID ")
                        .and_then(|n| n.trim().parse::<u64>().ok())
                    else {
                        return;
                    };
                    if bytes < current {
                        earlier += current;
                    }
                    current = bytes;
                    if let Some(report) = progress {
                        let downloaded = earlier + current;
                        report(Progress {
                            downloaded,
                            total: self.size.map(|s| s.max(downloaded)),
                            connections: 1,
                        });
                    }
                })
                .await;
            match ran {
                Err(Error::Other(e)) if e.contains("HTTP Error 403") && retries_left > 0 => {
                    tracing::info!(target: "mid_core::site", "refused part-way; asking the page again");
                    source = vec!["--".into(), self.url.clone()];
                }
                other => {
                    other?;
                    break;
                }
            }
        }

        let media = dir.join(format!("media.{}", self.ext));
        let size = tokio::fs::metadata(&media)
            .await
            .map_err(|_| Error::other("the video tool finished without producing a file"))?
            .len();
        if let Some(report) = progress {
            report(Progress {
                downloaded: size,
                total: Some(size),
                connections: 1,
            });
        }
        Ok(media)
    }
}

/// Turn video support on (or bring it up to date): download the current official yt-dlp
/// build for this machine, check it against the checksum published with the same release, and
/// put it in mid's data directory. Returns its version. Sites change often, so this is also
/// the fix when downloads from one stop working.
pub async fn install(downloader: &Downloader, data_dir: &Path) -> Result<String> {
    let Some((asset, program)) = asset() else {
        return Err(Error::other(format!(
            "there is no ready-made yt-dlp for {}/{}; install it yourself and mid will find it",
            std::env::consts::OS,
            std::env::consts::ARCH
        )));
    };
    install_from(
        downloader,
        data_dir,
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download",
        asset,
        program,
    )
    .await
}

async fn install_from(
    dl: &Downloader,
    data_dir: &Path,
    base: &str,
    asset: &str,
    program: Option<&str>,
) -> Result<String> {
    let sums =
        crate::media::text_capped(dl.fetch(&format!("{base}/SHA2-256SUMS")).await?, 64 * 1024)
            .await?;
    let expected = sums
        .lines()
        .filter_map(|l| l.split_once(char::is_whitespace))
        .find(|(_, name)| name.trim() == asset)
        .map(|(sum, _)| sum.to_ascii_lowercase())
        .ok_or_else(|| Error::other(format!("no published checksum for {asset}")))?;
    // Checked in memory, before anything is written: an unverified program never touches disk.
    let bytes = dl.fetch(&format!("{base}/{asset}")).await?.bytes().await?;
    if crate::checksum::sha256_hex(&bytes) != expected {
        return Err(Error::other(
            "the downloaded yt-dlp does not match its published checksum",
        ));
    }
    // The folder for a folder build, the program itself otherwise.
    let target = match program {
        Some(_) => folder_build(data_dir),
        None => installed_at(data_dir, None),
    };
    let bin = bin(data_dir);
    tokio::fs::create_dir_all(&bin).await?;
    // Names of its own, so two installs at once cannot interleave.
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let new = bin.join(format!("yt-dlp-{}-{unique}.new", std::process::id()));
    let old = new.with_extension("old");
    let placed = async {
        match program {
            Some(program) => {
                tokio::fs::create_dir(&new).await?;
                unzip(&bytes, &new).await?;
                if !new.join(program).is_file() {
                    return Err(Error::other(format!("{asset} holds no {program}")));
                }
                // Swapped whole: the program and its libraries must come from one release.
                // ponytail: a video download running during an update may load a late library
                // from the new release; refuse to update while one runs if that ever bites.
                if target.exists() {
                    rename_patiently(&target, &old).await?;
                }
                rename_patiently(&new, &target).await?;
                let _ = tokio::fs::remove_dir_all(&old).await;
                // A one-file copy an older mid installed is not needed any more.
                let _ = tokio::fs::remove_file(installed_at(data_dir, None)).await;
            }
            None => {
                tokio::fs::write(&new, &bytes).await?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    tokio::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))
                        .await?;
                }
                tokio::fs::rename(&new, &target).await?;
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = placed {
        let _ = tokio::fs::remove_dir_all(&new).await;
        let _ = tokio::fs::remove_file(&new).await;
        if old.exists() && !target.exists() {
            let _ = tokio::fs::rename(&old, &target).await; // put the working copy back
        }
        return Err(Error::other(format!(
            "could not put yt-dlp in place ({e}); is a video download running?"
        )));
    }
    Tool::find(data_dir, None)
        .ok_or_else(|| Error::other("yt-dlp was not installed"))?
        .version()
        .await
}

/// Windows refuses to rename a folder while anything has a file in it open, and its malware
/// scan opens freshly unpacked files for a moment.
async fn rename_patiently(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..4 {
        if tokio::fs::rename(from, to).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    tokio::fs::rename(from, to).await
}

/// Unpack the zip `bytes` into the empty directory `dir` with the system's own `tar`
/// (bsdtar, on macOS and on Windows 10 and later), which refuses entries that would land
/// outside `dir`.
async fn unzip(bytes: &[u8], dir: &Path) -> Result<()> {
    let zip = dir.join("asset.zip");
    tokio::fs::write(&zip, bytes).await?;
    // The system's copy by its full path: another `tar` on the PATH (Git's) cannot read zip.
    let tar = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
            .join("System32")
            .join("tar.exe")
    } else {
        PathBuf::from("/usr/bin/tar")
    };
    let mut cmd = tokio::process::Command::new(tar);
    cmd.args(["-xf", "asset.zip"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(crate::browser::CREATE_NO_WINDOW);
    let out = cmd.output().await?;
    let _ = tokio::fs::remove_file(&zip).await;
    if !out.status.success() {
        return Err(Error::other(format!(
            "could not unpack yt-dlp: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/// Remove the copy [`install`] put in place. Returns whether there was one.
pub fn uninstall(data_dir: &Path) -> bool {
    let folder = std::fs::remove_dir_all(folder_build(data_dir)).is_ok();
    std::fs::remove_file(installed_at(data_dir, None)).is_ok() || folder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_video_sites_and_not_lookalikes() {
        for url in [
            "https://www.youtube.com/watch?v=x",
            "https://youtu.be/x",
            "https://m.youtube.com/shorts/x",
            "https://www.youtube-nocookie.com/embed/x",
        ] {
            assert!(is_video_site(url), "{url}");
        }
        for url in [
            "https://notyoutube.com/x",
            "https://youtube.com.evil.example/",
            "x",
            "https://a.example/youtube.com",
        ] {
            assert!(!is_video_site(url), "{url}");
        }
    }

    #[test]
    fn qualities_parse_and_choose_formats() {
        for (text, want) in [
            ("360", Quality::P360),
            ("720p", Quality::P720),
            ("4K", Quality::P2160),
            ("FLAC", Quality::Flac),
        ] {
            assert_eq!(text.parse::<Quality>().unwrap(), want);
        }
        assert!("8k".parse::<Quality>().is_err() && "".parse::<Quality>().is_err());
        let has = |q: Quality, ffmpeg, arg: &str| q.args(ffmpeg).iter().any(|a| a == arg);
        assert!(has(
            Quality::P720,
            true,
            "res:720,fps,vcodec:h264,acodec:aac"
        ));
        assert!(has(
            Quality::P2160,
            true,
            "res:2160,fps,vcodec:av01,acodec:aac"
        ));
        assert!(has(Quality::Wav, true, "wav") && has(Quality::Wav, true, "-x"));
        assert!(
            has(Quality::P1080, false, "b[ext=mp4]/b"),
            "no ffmpeg: ready-made files only"
        );
    }

    fn parse(json: &str, quality: Quality) -> Result<Video> {
        let tool = Tool {
            ytdlp: PathBuf::new(),
            ffmpeg: None,
            runtimes: Vec::new(),
            proxy: None,
        };
        tool.describe("https://a.example/", json, quality)
    }

    #[test]
    fn describes_what_a_page_offers() {
        let two_tracks = r#"{"title":"AC/DC: Live?","ext":"webm","is_live":false,
            "requested_formats":[{"filesize":700},{"filesize_approx":300}]}"#;
        let v = parse(two_tracks, Quality::P1080).unwrap();
        assert_eq!(
            (v.filename.as_str(), v.size),
            ("AC-DC Live.mp4", Some(1000))
        );
        assert_eq!(
            parse(two_tracks, Quality::Mp3).unwrap().filename,
            "AC-DC Live.mp3"
        );

        let ready_made = r#"{"title":"x","ext":"webm","filesize":5}"#;
        assert_eq!(parse(ready_made, Quality::P360).unwrap().filename, "x.webm");
        // An unknown track size makes the total unknown, not wrong.
        let unknown = r#"{"title":"x","requested_formats":[{"filesize":700},{}]}"#;
        assert_eq!(parse(unknown, Quality::P360).unwrap().size, None);

        let long = format!(r#"{{"title":"{}"}}"#, "é".repeat(400));
        assert!(parse(&long, Quality::P360).unwrap().filename.len() < 200);
        // One embedded video is that video; several are not guessed between.
        let one = r#"{"entries":[{"title":"only","ext":"mp4"}]}"#;
        assert_eq!(parse(one, Quality::P360).unwrap().filename, "only.mp4");
        for bad in [
            r#"{"entries":[{},{}]}"#,
            r#"{"entries":[]}"#,
            r#"{"title":"x","is_live":true}"#,
            "not json",
        ] {
            assert!(parse(bad, Quality::P360).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_unknown_quality_falls_back_instead_of_failing() {
        #[derive(Deserialize)]
        struct Msg {
            #[serde(default, deserialize_with = "lenient")]
            quality: Quality,
        }
        let q = |json: &str| serde_json::from_str::<Msg>(json).unwrap().quality;
        assert_eq!(q(r#"{"quality":"720"}"#), Quality::P720);
        for odd in [
            r#"{"quality":"1440"}"#,
            r#"{"quality":""}"#,
            r#"{"quality":null}"#,
            r#"{"quality":7}"#,
            "{}",
        ] {
            assert_eq!(q(odd), Quality::P1080, "{odd}");
        }
    }

    /// A stand-in release: serves `asset` and the checksum list `sums`.
    fn serve(sums: String, asset: Vec<u8>) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut req = [0u8; 2048];
                let n = stream.read(&mut req).unwrap_or(0);
                let body = if String::from_utf8_lossy(&req[..n]).contains("SUMS") {
                    sums.as_bytes()
                } else {
                    &asset
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
        });
        base
    }

    #[tokio::test]
    async fn install_puts_only_a_verified_program_in_place() {
        let program = b"#!/bin/sh\necho 2099.01.01\n";
        let good = crate::checksum::sha256_hex(program);
        let dl = Downloader::new().unwrap();
        let data = tempfile::tempdir().unwrap();
        let bad = serve(format!("{} prog\n", "0".repeat(64)), program.to_vec());
        let err = install_from(&dl, data.path(), &bad, "prog", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match"), "{err}");
        assert!(managed_path(data.path()).is_none());
        assert!(
            std::fs::read_dir(data.path()).map_or(true, |mut d| d.next().is_none()),
            "nothing written"
        );

        let sums = format!("{good}  other\n{}  prog\n", good.to_uppercase());
        let ok = serve(sums, program.to_vec());
        let _ = install_from(&dl, data.path(), &ok, "prog", None).await; // runs it on Unix only
        let placed = installed_at(data.path(), None);
        assert_eq!(std::fs::read(&placed).unwrap(), program);
        let leftovers: Vec<_> = std::fs::read_dir(placed.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }

    /// The folder build: unpacked whole, swapped in for an earlier one, and preferred over a
    /// one-file copy from an older mid, which goes.
    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn install_unpacks_a_folder_build_in_place_of_the_old_copy() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("prog"), "#!/bin/sh\necho 2099.01.01\n").unwrap();
        std::fs::create_dir(src.path().join("_internal")).unwrap();
        std::fs::write(src.path().join("_internal").join("lib"), "new").unwrap();
        let made = std::process::Command::new("tar")
            .args(["-a", "-cf", "asset.zip", "prog", "_internal"])
            .current_dir(src.path())
            .status()
            .unwrap();
        assert!(made.success());
        let zip = std::fs::read(src.path().join("asset.zip")).unwrap();
        let base = serve(
            format!("{}  asset.zip\n", crate::checksum::sha256_hex(&zip)),
            zip,
        );

        let data = tempfile::tempdir().unwrap();
        let folder = installed_at(data.path(), Some("prog"));
        let folder = folder.parent().unwrap();
        std::fs::create_dir_all(folder.join("_internal")).unwrap();
        std::fs::write(folder.join("_internal").join("stale"), "old").unwrap();
        std::fs::write(installed_at(data.path(), None), "one-file").unwrap();

        let dl = Downloader::new().unwrap();
        let _ = install_from(&dl, data.path(), &base, "asset.zip", Some("prog")).await;
        assert!(folder.join("prog").is_file());
        assert_eq!(
            std::fs::read_to_string(folder.join("_internal").join("lib")).unwrap(),
            "new"
        );
        assert!(
            !folder.join("_internal").join("stale").exists(),
            "swapped whole"
        );
        assert!(
            !installed_at(data.path(), None).exists(),
            "old one-file copy removed"
        );
        let bin: Vec<_> = std::fs::read_dir(folder.parent().unwrap())
            .unwrap()
            .collect();
        assert_eq!(bin.len(), 1, "nothing left over");
        assert!(uninstall(data.path()) && !folder.exists());
    }

    /// The Add dialog's look-up serves the download that follows; another format asks again.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_same_look_up_twice_runs_the_tool_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (count, program) = (dir.path().join("count"), dir.path().join("yt-dlp"));
        let script = format!(
            "#!/bin/sh\necho run >> '{}'\necho '{{\"title\":\"clip\",\"ext\":\"mp4\"}}'\n",
            count.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tool = Tool {
            ytdlp: program,
            ffmpeg: None,
            runtimes: vec![],
            proxy: None,
        };
        let runs = || std::fs::read_to_string(&count).unwrap().lines().count();
        let url = "https://www.youtube.com/watch?v=look-up-once";
        assert_eq!(
            tool.probe(url, Quality::P720).await.unwrap().filename,
            "clip.mp4"
        );
        tool.probe(url, Quality::P720).await.unwrap();
        assert_eq!(runs(), 1);
        tool.probe(url, Quality::P360).await.unwrap();
        assert_eq!(runs(), 2);
    }

    #[test]
    fn errors_are_the_tools_own_words() {
        let text = explain("WARNING: x\nERROR: [youtube] abc: Video unavailable\n");
        assert!(text.starts_with("[youtube] abc: Video unavailable (if this keeps"));
        let bot = "ERROR: [youtube] x: Sign in to confirm you’re not a bot. Use --cookies";
        assert_eq!(explain(bot), ROBOT_CHECK);
        assert!(explain("yt-dlp: error: no such option: --js-runtimes").contains("too old"));
        assert!(explain("").starts_with("the video tool failed"));
        let stale = "WARNING: Your yt-dlp version (2026.08.19) is older than 90 days!\n\
                     ERROR: unable to download video data: HTTP Error 403: Forbidden\n";
        assert!(
            explain(stale).starts_with("unable to download video data: HTTP Error 403")
                && explain(stale).contains("more than 90 days old"),
            "{}",
            explain(stale)
        );
    }
}
