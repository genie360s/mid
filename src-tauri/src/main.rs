// mid desktop app: a thin Tauri shell over `mid_core::host::Host` — the same host the
// headless `mid daemon` runs. Commands only delegate; manager events are streamed to the UI
// as `download:changed` / `download:removed`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use mid_core::category::Category;
use mid_core::detect::ResourceKind;
use mid_core::host::{Host, Stop};
use mid_core::manager::{DownloadEntry, DownloadId, ManagerEvent};
use mid_core::queue::Queue;
use mid_core::site::{is_video_site, Quality, NOT_INSTALLED};
use mid_core::store::Settings;
use serde::Serialize;
use tauri::{Emitter, Manager, State};

type App<'a> = State<'a, Arc<Host>>;

#[derive(Serialize)]
struct ProbeDto {
    final_url: String,
    filename: String,
    content_type: Option<String>,
    size: Option<u64>,
    resumable: bool,
    kind: &'static str,
    downloadable: bool,
}

#[derive(Serialize)]
struct CategoryDto {
    key: &'static str,
    label: &'static str,
}

// ---- downloads ----

#[tauri::command]
async fn probe(host: App<'_>, url: String) -> Result<ProbeDto, String> {
    let dl = host.manager.downloader().clone();
    if is_video_site(&url) {
        let tool = host.manager.video_tool().ok_or(NOT_INSTALLED)?;
        let video = tool
            .probe(&url, Quality::default())
            .await
            .map_err(|e| e.to_string())?;
        return Ok(ProbeDto {
            final_url: url,
            filename: video.filename,
            content_type: None,
            size: video.size,
            resumable: true,
            kind: "video page",
            downloadable: true,
        });
    }
    let info = dl.probe(&url).await.map_err(|e| e.to_string())?;
    Ok(ProbeDto {
        kind: match info.kind {
            ResourceKind::File => "file",
            ResourceKind::Media(_) => "media stream",
            ResourceKind::Webpage => "web page",
            ResourceKind::Unknown => "unknown",
        },
        downloadable: info.is_downloadable(),
        final_url: info.final_url,
        filename: info.filename,
        content_type: info.content_type,
        size: info.size,
        resumable: info.resumable,
    })
}

#[tauri::command]
fn add_download(
    host: App<'_>,
    url: String,
    dir: Option<String>,
    connections: Option<u32>,
    filename: Option<String>,
    quality: Option<Quality>,
) -> DownloadId {
    host.add(
        url,
        dir.map(PathBuf::from),
        connections,
        filename,
        quality.unwrap_or_default(),
    )
}

#[tauri::command]
fn pause(host: App<'_>, id: DownloadId) -> bool {
    let ok = host.manager.pause(id);
    host.save();
    ok
}

#[tauri::command]
fn resume(host: App<'_>, id: DownloadId) -> bool {
    let ok = host.manager.start(id);
    host.save();
    ok
}

#[tauri::command]
fn stop(host: App<'_>, id: DownloadId) -> bool {
    let ok = host.manager.stop(id);
    host.save();
    ok
}

#[tauri::command]
fn remove(host: App<'_>, id: DownloadId, delete_files: bool) -> bool {
    host.manager.remove(id, delete_files) // the host persists on the removal event
}

/// Release a quarantined download to its real name (the user accepted the risk).
#[tauri::command]
fn accept(host: App<'_>, id: DownloadId, force: bool) -> Result<String, String> {
    host.manager
        .release(id, force)
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_completed(host: App<'_>) {
    host.manager.clear_completed();
}

#[tauri::command]
fn stop_all(host: App<'_>) {
    host.manager.stop_all();
    host.save();
}

#[tauri::command]
fn list_downloads(host: App<'_>) -> Vec<DownloadEntry> {
    host.manager.list()
}

// ---- video sites ----

#[derive(Serialize)]
struct VideoSupportDto {
    installed: bool,
    /// Helpers that are missing, and what is lost without them.
    missing: Vec<&'static str>,
}

#[tauri::command]
fn video_support(host: App<'_>) -> VideoSupportDto {
    let tool = host.manager.video_tool();
    VideoSupportDto {
        installed: tool.is_some(),
        missing: tool.map(|t| t.missing()).unwrap_or_default(),
    }
}

/// Turn video support on, or update it; returns the installed version.
#[tauri::command]
async fn install_video_support(host: App<'_>) -> Result<String, String> {
    host.install_video_support()
        .await
        .map_err(|e| e.to_string())
}

// ---- settings, queues, categories ----

#[tauri::command]
fn get_settings(host: App<'_>) -> Settings {
    host.settings.lock().unwrap().clone()
}

#[tauri::command]
fn set_settings(host: App<'_>, settings: Settings) {
    host.apply_settings(settings);
}

#[tauri::command]
fn set_speed_limit(host: App<'_>, bytes_per_sec: u64) {
    let mut settings = host.settings.lock().unwrap().clone();
    settings.speed_limit = bytes_per_sec;
    host.apply_settings(settings);
}

#[tauri::command]
fn list_queues(host: App<'_>) -> Vec<Queue> {
    host.queues.lock().unwrap().clone()
}

#[tauri::command]
fn create_queue(host: App<'_>, name: String) -> Queue {
    let queue = {
        let mut queues = host.queues.lock().unwrap();
        let id = queues.iter().map(|q| q.id).max().unwrap_or(0) + 1;
        queues.push(Queue::new(id, name));
        queues.last().expect("just pushed").clone()
    };
    host.save();
    queue
}

#[tauri::command]
fn remove_queue(host: App<'_>, id: u64) {
    host.queues.lock().unwrap().retain(|q| q.id != id);
    host.save();
}

#[tauri::command]
fn categories() -> Vec<CategoryDto> {
    Category::all()
        .iter()
        .map(|c| CategoryDto {
            key: c.key(),
            label: c.label(),
        })
        .collect()
}

// ---- browser extension setup (the "Connect your browser" card) ----

#[derive(Serialize)]
struct BrowserSetupDto {
    /// Whether the app guides the setup on this OS (Windows for now).
    supported: bool,
    browsers: Vec<mid_core::browser::InstalledBrowser>,
    /// Browsers whose extension has checked in (`browser` when it did not say which).
    connected: Vec<String>,
    /// The unpacked extension to drag onto the browser's extensions page ("" if missing).
    extension_dir: String,
}

/// The installer puts `extension/` next to the app; running from source, use the repo's.
fn extension_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    let bundled = app.path().resource_dir().ok().map(|d| d.join("extension"));
    let source = cfg!(debug_assertions)
        .then(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../extension")));
    [bundled, source]
        .into_iter()
        .flatten()
        .find(|d| d.join("manifest.json").is_file())
        .map(|d| d.canonicalize().unwrap_or(d))
}

#[tauri::command]
fn browser_setup(app: tauri::AppHandle, host: App<'_>) -> BrowserSetupDto {
    BrowserSetupDto {
        supported: cfg!(windows),
        browsers: mid_core::browser::installed_browsers(),
        connected: host.extensions_seen(),
        extension_dir: extension_dir(&app)
            .map(|d| {
                d.display()
                    .to_string()
                    .trim_start_matches(r"\\?\")
                    .to_string()
            })
            .unwrap_or_default(),
    }
}

#[tauri::command]
fn open_extensions_page(id: String) -> Result<String, String> {
    let page = mid_core::browser::open_extensions_page(&id).map_err(|e| e.to_string())?;
    copy_to_clipboard(page);
    Ok(page.to_string())
}

/// Copy browser `id`'s extensions address again, without opening the browser.
#[tauri::command]
fn copy_extensions_page(id: String) -> Result<String, String> {
    let page =
        mid_core::browser::extensions_page(&id).ok_or_else(|| format!("unknown browser {id}"))?;
    copy_to_clipboard(page);
    Ok(page.to_string())
}

/// Each installed browser's setup verdict. Reads the browsers' profile files, so it runs off
/// the UI thread; the card polls it every 2 s while it is open.
#[tauri::command]
async fn check_setup(host: App<'_>) -> Result<Vec<mid_core::browser::BrowserCheck>, String> {
    let check_ins = host.extension_check_ins();
    tauri::async_runtime::spawn_blocking(move || mid_core::browser::check_setup(&check_ins))
        .await
        .map_err(|e| e.to_string())
}

/// Put `text` on the clipboard for the user to paste. Done here, not in the page: the WebView
/// asks the user for clipboard permission, which would be a confusing prompt mid-setup.
fn copy_to_clipboard(text: &str) {
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::process::CommandExt;
        let child = std::process::Command::new("clip")
            .stdin(std::process::Stdio::piped())
            .creation_flags(mid_core::browser::CREATE_NO_WINDOW)
            .spawn();
        if let Ok(mut child) = child {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }
    #[cfg(not(windows))]
    let _ = text;
}

/// Open Explorer with the extension folder selected, ready to drag.
#[tauri::command]
fn show_extension_folder(app: tauri::AppHandle) -> Result<(), String> {
    let dir = extension_dir(&app).ok_or("the extension folder is missing; reinstall mid")?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let dir = dir.display().to_string();
        let dir = dir.trim_start_matches(r"\\?\");
        // Explorer wants `/select,"path"` as one raw argument (paths cannot contain quotes).
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{dir}\""))
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err("not supported on this system yet".into())
    }
}

// ---- tools ----

/// Grab a media stream (HLS/DASH) into the download folder; returns the saved path. Runs
/// outside the managed list. A stream the safety screen holds back is reported as an error.
#[tauri::command]
async fn grab(host: App<'_>, url: String, dir: Option<String>) -> Result<String, String> {
    let dl = host.manager.downloader().clone();
    let name = mid_core::detect::filename_from_url(&url).unwrap_or_else(|| "stream.ts".into());
    let dest = dir
        .map(PathBuf::from)
        .unwrap_or_else(|| host.default_dir())
        .join(name);
    let policy = host.settings.lock().unwrap().safety.clone();
    let path = dl
        .grab_media(&url, &dest, &policy, None)
        .await
        .map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

fn main() {
    let data_dir = mid_core::host::data_dir(dirs::data_dir());
    // A browser launched this executable as its native-messaging host (the app registers
    // itself as that below): relay the extension's message to the running app and exit,
    // without opening a window.
    if mid_core::browser::launched_by_browser() {
        let _ = mid_core::browser::bridge(&data_dir);
        return;
    }
    mid_core::logging::init(cfg!(debug_assertions));

    // One host per data directory: a background daemon steps aside for the app; a second
    // copy of the app does not start.
    if !Host::take_over(&data_dir) {
        eprintln!("mid is already running");
        return;
    }
    let opened = tauri::async_runtime::block_on(async {
        let downloads = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
        let host = Host::open(&data_dir, downloads, false)?;
        if let Err(e) = host.serve_ipc() {
            // The app still works; only the browser extension and CLI cannot reach it.
            tracing::warn!(target: "mid_app", error = %e, "IPC unavailable");
        }
        // Installing just the app must be enough for the browser extension to work.
        if let (Ok(exe), Some(config)) = (std::env::current_exe(), dirs::config_dir()) {
            match mid_core::browser::register_if_missing(&exe, &config, &data_dir) {
                Ok(browsers) if !browsers.is_empty() => {
                    tracing::info!(target: "mid_app", ?browsers, "registered as the browsers' native-messaging host")
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(target: "mid_app", error = %e, "browser registration failed")
                }
            }
        }
        mid_core::Result::Ok(host)
    });
    let host = match opened {
        Ok(host) => host,
        // Started at the same moment as another copy (two downloads captured while mid was
        // closed): that copy serves, and this one's browser bridge reaches it.
        Err(mid_core::Error::AlreadyRunning) => {
            eprintln!("mid is already running");
            return;
        }
        Err(e) => panic!("failed to initialize the download engine: {e}"),
    };

    let app = tauri::Builder::default()
        .manage(host.clone())
        .setup({
            let host = host.clone();
            move |app| {
                // Forward manager events to the frontend (the host persists them itself).
                let mut events = host.manager.subscribe();
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tokio::sync::broadcast::error::RecvError;
                    loop {
                        match events.recv().await {
                            Ok(ManagerEvent::Changed(entry)) => {
                                let _ = handle.emit("download:changed", &*entry);
                            }
                            Ok(ManagerEvent::Removed(id)) => {
                                let _ = handle.emit("download:removed", id);
                            }
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => break,
                        }
                    }
                });
                // `mid shutdown` from the CLI quits the app.
                let (host, handle) = (host.clone(), app.handle().clone());
                tauri::async_runtime::spawn(async move {
                    if host.stopped().await == Stop::Shutdown {
                        handle.exit(0);
                    }
                });
                Ok(())
            }
        })
        .invoke_handler(tauri::generate_handler![
            probe,
            add_download,
            video_support,
            install_video_support,
            pause,
            resume,
            stop,
            remove,
            accept,
            clear_completed,
            stop_all,
            list_downloads,
            get_settings,
            set_settings,
            set_speed_limit,
            list_queues,
            create_queue,
            remove_queue,
            grab,
            categories,
            browser_setup,
            open_extensions_page,
            copy_extensions_page,
            check_setup,
            show_extension_folder,
        ])
        .build(tauri::generate_context!())
        .expect("error while building mid");

    app.run(move |_, event| {
        if let tauri::RunEvent::Exit = event {
            // Persist and stop workers so in-flight downloads resume on the next start.
            tauri::async_runtime::block_on(host.close());
        }
    });
}
