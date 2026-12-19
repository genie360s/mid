//! `mid` — command-line download manager.
//!
//! - Standalone commands (`get`, `probe`, `grab`, `spider`, `verify`, `scan`) need nothing
//!   running.
//! - Remote commands (`add`, `list`, `pause`, `resume`, `stop`, `accept <id>`, `shutdown`)
//!   talk to the running host — the desktop app or `mid daemon` — see [`remote`].
//! - `daemon` is that host without a window ([`daemon`]); `browser` and `service` set the
//!   machine up for it ([`setup`]).

mod daemon;
mod remote;
mod setup;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use indicatif::{ProgressBar, ProgressStyle};
use mid_core::control::Control;
use mid_core::detect::ResourceKind;
use mid_core::download::{DownloadOptions, Downloader, Progress, Source, DEFAULT_CONNECTIONS};
use mid_core::nmh::{CaptureRequest, HostMessage};
use mid_core::safety::{self, Verdict};
use mid_core::site::{self, Quality};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Exit status when a download or scan ends with the file held in quarantine.
const EXIT_QUARANTINED: i32 = 2;

/// Where mid keeps its state (`$MID_DATA_DIR`, else the OS app-data directory).
fn data_dir() -> PathBuf {
    mid_core::host::data_dir(dirs::data_dir())
}

#[derive(Parser)]
#[command(
    name = "mid",
    version,
    about = "mid — a fast, segmented download manager"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Detect and download a URL.
    Get {
        /// The URL to download.
        url: String,
        /// Number of concurrent connections.
        #[arg(short = 'c', long, default_value_t = DEFAULT_CONNECTIONS)]
        connections: u32,
        /// Output directory.
        #[arg(short = 'd', long, default_value = ".")]
        dir: PathBuf,
        /// Save as this filename (overrides detection).
        #[arg(short = 'o', long)]
        output: Option<String>,
        /// Overwrite an existing file.
        #[arg(long)]
        overwrite: bool,
        /// Verify the finished file against a checksum (`sha256:<hex>` or bare hex).
        #[arg(long)]
        checksum: Option<String>,
        /// Deliver the file without the malware screen (no scan, no quarantine).
        #[arg(long)]
        no_screen: bool,
        /// For video pages: 360, 720, 1080 or 4k (MP4), or mp3, wav, flac (sound only).
        #[arg(short = 'q', long, default_value = "1080")]
        quality: Quality,
    },
    /// Probe a URL and print what mid detects, without downloading.
    Probe {
        /// The URL to probe.
        url: String,
    },
    /// Grab an HLS/DASH media stream into a single file (standalone, no running app needed).
    Grab {
        /// The manifest or media URL (.m3u8 / .mpd).
        url: String,
        /// Output directory.
        #[arg(short = 'd', long, default_value = ".")]
        dir: PathBuf,
        /// Save as this filename.
        #[arg(short = 'o', long)]
        output: Option<String>,
    },
    /// Screen a file for malware the way finished downloads are screened.
    Scan {
        /// Path to the file.
        path: PathBuf,
    },
    /// Accept a quarantined download: an id from `mid list`, or a `.quarantined` file path.
    Accept {
        /// Download id in the running host, or path to a held file.
        target: String,
        /// Release even a file a scanner identified as malware.
        #[arg(long)]
        force: bool,
    },
    /// Run mid in the background with no window (serves the browser extension and this CLI).
    Daemon {
        /// Start it as a detached background process and return.
        #[arg(long)]
        detach: bool,
    },
    /// Stop the running host (daemon or desktop app).
    Shutdown,
    /// Register (or unregister) mid with Chrome/Edge so the extension can reach it.
    Browser {
        #[command(subcommand)]
        action: SetupAction,
    },
    /// Turn support for video sites (YouTube and others) on or off; run `install` again to
    /// update it. Installs the open-source yt-dlp in mid's data directory.
    Video {
        #[command(subcommand)]
        action: SetupAction,
    },
    /// Start `mid daemon` automatically at login (or stop doing so).
    Service {
        #[command(subcommand)]
        action: SetupAction,
    },
    /// Put this `mid` on your PATH (or take it off). The Windows installer runs this.
    Path {
        #[command(subcommand)]
        action: SetupAction,
    },
    /// List downloads in the running mid app.
    List,
    /// Pause a download in the running mid app.
    Pause {
        /// Download id (see `mid list`).
        id: u64,
    },
    /// Resume a download in the running mid app.
    Resume {
        /// Download id (see `mid list`).
        id: u64,
    },
    /// Stop a download in the running mid app.
    Stop {
        /// Download id (see `mid list`).
        id: u64,
    },
    /// Add a URL to the running mid app's queue.
    Add {
        /// The URL to add.
        url: String,
        /// Save as this filename (otherwise detected).
        #[arg(short = 'o', long)]
        output: Option<String>,
        /// For video pages: 360, 720, 1080 or 4k (MP4), or mp3, wav, flac (sound only).
        #[arg(short = 'q', long, default_value = "1080")]
        quality: Quality,
    },
    /// Verify a file against a SHA-256 checksum (`sha256:<hex>` or bare hex).
    Verify {
        /// Path to the file.
        path: PathBuf,
        /// Expected checksum.
        checksum: String,
    },
    /// Spider a web page for downloadable links ("Grabber" / Download All).
    Spider {
        /// The page URL to scan.
        url: String,
        /// Keep only links on the same host as the page.
        #[arg(long)]
        same_host: bool,
        /// Keep only these file extensions (comma-separated, e.g. mp4,zip).
        #[arg(long, value_delimiter = ',')]
        ext: Vec<String>,
        /// Queue all found links to the running mid app instead of just listing them.
        #[arg(long)]
        download: bool,
    },
}

#[derive(Subcommand)]
enum SetupAction {
    Install,
    Uninstall,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Browsers launch a native-messaging host as `<path> chrome-extension://<id>/ [...]`.
    // Recognising that here lets the host manifest point straight at this binary.
    if mid_core::browser::launched_by_browser() {
        return Ok(mid_core::browser::bridge(&data_dir())?);
    }
    let cli = Cli::parse();
    let dl = Downloader::new().context("failed to build HTTP client")?;

    match cli.command {
        Command::Daemon { detach: true } => daemon::detach()?,
        Command::Daemon { detach: false } => daemon::run().await?,
        Command::Shutdown => remote::control(HostMessage::Shutdown)?,
        Command::Browser {
            action: SetupAction::Install,
        } => setup::install_browser()?,
        Command::Browser {
            action: SetupAction::Uninstall,
        } => setup::uninstall_browser()?,
        Command::Path {
            action: SetupAction::Install,
        } => setup::install_path()?,
        Command::Path {
            action: SetupAction::Uninstall,
        } => setup::uninstall_path()?,
        Command::Video {
            action: SetupAction::Install,
        } => {
            println!("downloading the current yt-dlp…");
            println!(
                "video support is on (yt-dlp {})",
                site::install(&dl, &data_dir()).await?
            );
            for helper in site::Tool::find(&data_dir(), None)
                .iter()
                .flat_map(|t| t.missing())
            {
                println!("not found: {helper}");
            }
            println!(
                "only download what you have the right to; some sites' terms forbid downloading"
            );
        }
        Command::Video {
            action: SetupAction::Uninstall,
        } => println!(
            "{}",
            if site::uninstall(&data_dir()) {
                "video support removed"
            } else {
                "video support was not installed by mid"
            }
        ),
        Command::Service {
            action: SetupAction::Install,
        } => setup::install_service()?,
        Command::Service {
            action: SetupAction::Uninstall,
        } => setup::uninstall_service()?,
        Command::Scan { path } => scan(&path)?,
        Command::Accept { target, force } => match target.parse() {
            Ok(id) => remote::control(HostMessage::Accept { id, force })?,
            Err(_) => accept_file(Path::new(&target), force)?,
        },
        Command::List => remote::control(HostMessage::List)?,
        Command::Pause { id } => remote::control(HostMessage::Pause { id })?,
        Command::Resume { id } => remote::control(HostMessage::Resume { id })?,
        Command::Stop { id } => remote::control(HostMessage::Stop { id })?,
        Command::Add {
            url,
            output,
            quality,
        } => remote::control(HostMessage::Capture(CaptureRequest {
            url,
            filename: output,
            referrer: None,
            cookies: None,
            user_agent: None,
            quality,
            verify: false,
            expect_size: None,
        }))?,
        Command::Grab { url, dir, output } => grab(&dl, &url, dir, output).await?,
        Command::Spider {
            url,
            same_host,
            ext,
            download,
        } => spider(&dl, &url, same_host, ext, download).await?,
        Command::Verify { path, checksum } => {
            if mid_core::checksum::verify_file(&path, &checksum)? {
                println!("OK  {}", path.display());
            } else {
                eprintln!("MISMATCH  {}", path.display());
                std::process::exit(1);
            }
        }
        Command::Probe { url } => {
            let info = dl.probe(&url).await.context("probe failed")?;
            print_info(&info);
        }
        Command::Get {
            url,
            connections,
            dir,
            output,
            overwrite,
            checksum,
            no_screen,
            quality,
        } => {
            let tool = dl.video_tool(&data_dir());
            let source = dl
                .find_source(tool.as_ref(), &url, quality)
                .await
                .context("probe failed")?;
            let size = match &source {
                Source::Stream(..) => {
                    eprintln!(
                        "note: streaming manifest detected — assembling with the media grabber."
                    );
                    return grab(&dl, &url, dir, output).await;
                }
                Source::File(info) => {
                    print_info(info);
                    if !info.is_downloadable() {
                        eprintln!("warning: this URL does not look like a downloadable file.");
                    }
                    info.size
                }
                Source::Video(video) => {
                    println!("video:     {}", video.filename);
                    video.size
                }
            };

            let bar = make_bar(size);
            let bar_cb = bar.clone();
            let progress: Arc<dyn Fn(Progress) + Send + Sync> = Arc::new(move |p: Progress| {
                if let Some(total) = p.total {
                    bar_cb.set_length(total);
                }
                bar_cb.set_position(p.downloaded);
            });

            let opts = DownloadOptions {
                connections,
                output_dir: dir,
                filename: output,
                overwrite,
                safety: safety::Policy {
                    enabled: !no_screen,
                    ..Default::default()
                },
                quality,
            };

            // Ctrl-C pauses the download (persisting resume state) rather than killing it.
            let control = Control::new();
            let c = control.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    eprintln!("\npausing… (rerun the same command to resume)");
                    c.cancel();
                }
            });

            let result = match &source {
                Source::Video(video) => {
                    let name = opts
                        .filename
                        .as_ref()
                        .map_or_else(|| video.filename.clone(), |n| video.named(n));
                    dl.download_video(
                        video,
                        &opts.output_dir.join(name),
                        &opts,
                        Some(progress),
                        Some(control),
                    )
                    .await
                }
                Source::File(info) | Source::Stream(info, _) => {
                    dl.download_info_controlled(info, &opts, Some(progress), Some(control))
                        .await
                }
            };
            bar.finish_and_clear();
            // A held file is offered to the user; accepting it continues as a normal success.
            let result = match result {
                Err(mid_core::Error::Quarantined { path, report }) => keep_or_hold(&path, &report),
                other => other.map_err(anyhow::Error::new),
            };
            match result {
                Ok(path) => {
                    println!("saved to {}", path.display());
                    if let Some(sum) = checksum {
                        if mid_core::checksum::verify_file(&path, &sum)? {
                            println!("checksum OK");
                        } else {
                            eprintln!("checksum MISMATCH — file may be corrupt");
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) if e.downcast_ref().is_some_and(mid_core::Error::is_cancelled) => {
                    println!("paused — rerun the same command to resume.");
                }
                Err(e) => return Err(e).context("download failed"),
            }
        }
    }
    Ok(())
}

/// Print a screening report.
fn print_report(report: &safety::Report) {
    for reason in &report.reasons {
        eprintln!("  ! {reason}");
    }
    if !report.cleared_by.is_empty() {
        eprintln!("  cleared by: {}", report.cleared_by.join(", "));
    }
}

/// A finished download was quarantined at `held`. On a terminal, a merely suspicious file can
/// be accepted on the spot; otherwise it stays held and the process exits non-zero.
fn keep_or_hold(held: &Path, report: &safety::Report) -> Result<PathBuf> {
    eprintln!("quarantined: {}", held.display());
    print_report(report);
    if report.verdict == Verdict::Suspicious && std::io::stdin().is_terminal() {
        eprint!("mid could not vouch for this file. Keep it? [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if answer.trim().eq_ignore_ascii_case("y") {
            return Ok(safety::release(held)?);
        }
    }
    let force = if report.verdict == Verdict::Malicious {
        " --force"
    } else {
        ""
    };
    eprintln!("to keep it:   mid accept{force} \"{}\"", held.display());
    eprintln!("to discard:   delete that file");
    std::process::exit(EXIT_QUARANTINED);
}

/// The name a held file will have once released.
fn released_name(held: &Path) -> String {
    let name = held.file_name().unwrap_or_default().to_string_lossy();
    name.strip_suffix(safety::QUARANTINE_SUFFIX)
        .unwrap_or(&name)
        .to_string()
}

/// `mid scan` — screen any file; exits 2 if it would be quarantined.
fn scan(path: &Path) -> Result<()> {
    if !path.is_file() {
        anyhow::bail!("{} is not a file", path.display());
    }
    let report = safety::screen(path, &released_name(path), None, &safety::Policy::default());
    println!("{:?}  {}", report.verdict, path.display());
    print_report(&report);
    if report.verdict != Verdict::Clean {
        std::process::exit(EXIT_QUARANTINED);
    }
    Ok(())
}

/// `mid accept <file>` — release a held file. It is screened again first, so a file a scanner
/// identifies as malware still needs `--force`.
fn accept_file(held: &Path, force: bool) -> Result<()> {
    let report = safety::screen(held, &released_name(held), None, &safety::Policy::default());
    if report.verdict == Verdict::Malicious && !force {
        print_report(&report);
        anyhow::bail!("flagged as malware; delete it, or pass --force to keep it anyway");
    }
    println!("released to {}", safety::release(held)?.display());
    Ok(())
}

/// `mid grab` — assemble an HLS/DASH stream into a single file (standalone, no running app).
async fn grab(dl: &Downloader, url: &str, dir: PathBuf, output: Option<String>) -> Result<()> {
    std::fs::create_dir_all(&dir).ok();
    let name = output
        .or_else(|| mid_core::detect::filename_from_url(url))
        .unwrap_or_else(|| "stream.ts".to_string());
    let dest = dir.join(name);

    let bar = ProgressBar::new_spinner();
    let bar_cb = bar.clone();
    let progress: Arc<dyn Fn(Progress) + Send + Sync> = Arc::new(move |p: Progress| {
        if let Some(total) = p.total {
            bar_cb.set_length(total);
        }
        bar_cb.set_position(p.downloaded);
    });

    let path = dl
        .grab_media(url, &dest, &safety::Policy::default(), Some(progress))
        .await
        .context("grab failed")?;
    bar.finish_and_clear();
    println!("saved to {}", path.display());
    Ok(())
}

/// `mid spider` — list downloadable links on a page, optionally queueing them to the running app.
async fn spider(
    dl: &Downloader,
    url: &str,
    same_host: bool,
    ext: Vec<String>,
    download: bool,
) -> Result<()> {
    let opts = mid_core::spider::GrabOptions {
        same_host,
        extensions: ext,
    };
    let links = dl.grab_page(url, &opts).await.context("spider failed")?;
    if links.is_empty() {
        println!("no downloadable links found");
        return Ok(());
    }
    if download {
        let info = remote::connect()?;
        let mut queued = 0;
        for l in &links {
            let msg = HostMessage::Capture(CaptureRequest {
                url: l.clone(),
                filename: None,
                referrer: Some(url.to_string()),
                cookies: None,
                user_agent: None,
                quality: Default::default(),
                verify: false,
                expect_size: None,
            });
            match mid_core::ipc::send(&info, &msg) {
                Ok(mid_core::nmh::HostReply::Ok { .. }) => queued += 1,
                Ok(mid_core::nmh::HostReply::Error { message }) => eprintln!("skip {l}: {message}"),
                Ok(_) => {}
                Err(e) => eprintln!("skip {l}: {e}"),
            }
        }
        println!("queued {queued}/{} link(s) to the mid app", links.len());
    } else {
        for l in &links {
            println!("{l}");
        }
        eprintln!(
            "\n{} link(s). Re-run with --download to queue them.",
            links.len()
        );
    }
    Ok(())
}

fn print_info(info: &mid_core::detect::ResourceInfo) {
    let kind = match info.kind {
        ResourceKind::File => "file",
        ResourceKind::Media(_) => "media stream",
        ResourceKind::Webpage => "web page",
        ResourceKind::Unknown => "unknown",
    };
    println!("url:       {}", info.final_url);
    println!("filename:  {}", info.filename);
    println!(
        "type:      {} ({})",
        info.content_type.as_deref().unwrap_or("?"),
        kind
    );
    match info.size {
        Some(s) => println!("size:      {}", indicatif::HumanBytes(s)),
        None => println!("size:      unknown"),
    }
    println!(
        "resumable: {}",
        if info.resumable {
            "yes (segmented)"
        } else {
            "no (single stream)"
        }
    );
}

fn make_bar(total: Option<u64>) -> ProgressBar {
    let bar = match total {
        Some(t) => ProgressBar::new(t),
        None => ProgressBar::new_spinner(),
    };
    bar.set_style(
        ProgressStyle::with_template(
            "{bar:40.cyan/blue} {bytes}/{total_bytes} ({bytes_per_sec}, {eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("##-"),
    );
    bar
}
