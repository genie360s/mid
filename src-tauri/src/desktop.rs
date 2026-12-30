//! The app outside its window: the tray icon, closing to it, starting at login, and telling the
//! user about downloads and new versions. *When* something is worth telling is `mid_core::notify`; this is how.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mid_core::host::Host;
use mid_core::manager::{DownloadEntry, DownloadId, DownloadStatus, ManagerEvent};
use mid_core::notify::{overall, Notice, Overall, Prefs, Watcher};
use mid_core::store::Settings;
use mid_core::update::{self, Release};
use serde::Serialize;
use tauri::menu::MenuBuilder;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Emitter, Manager, UserAttentionType, WebviewWindow};

const TRAY: &str = "mid";
/// Whether the tray icon exists. Without one, a hidden window would strand the app.
static HAS_TRAY: AtomicBool = AtomicBool::new(false);

/// Whether the window can be out of sight while mid runs: something must bring it back, the
/// tray icon or, on macOS, the Dock icon.
fn can_hide() -> bool {
    HAS_TRAY.load(Ordering::SeqCst) || cfg!(target_os = "macos")
}

fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

/// Show the window and bring it to the front.
pub fn show(app: &AppHandle) {
    if let Some(w) = window(app) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

// ---- tray ----

/// Add the tray icon, then show the window unless mid was started hidden.
pub fn set_up(app: &AppHandle, host: &Arc<Host>, hidden: bool) {
    // Otherwise macOS shows mid's notifications under another app's name.
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(&app.config().identifier);
    sync_tray(app, host);
    if !hidden || !can_hide() {
        show(app);
    }
}

/// Add or remove the tray icon, as the settings say.
pub fn sync_tray(app: &AppHandle, host: &Arc<Host>) {
    let wanted = host.settings.lock().unwrap().tray_icon;
    let present = app.tray_by_id(TRAY).is_some();
    if wanted && !present {
        match add_tray(app, host.clone()) {
            Ok(()) => HAS_TRAY.store(true, Ordering::SeqCst),
            Err(e) => tracing::warn!(target: "mid_app", error = %e, "no tray icon"),
        }
    } else if !wanted && present {
        let _ = app.remove_tray_by_id(TRAY);
        HAS_TRAY.store(false, Ordering::SeqCst);
    }
}

fn add_tray(app: &AppHandle, host: Arc<Host>) -> tauri::Result<()> {
    let menu = MenuBuilder::new(app)
        .text("show", "Open mid")
        .text("folder", "Open the downloads folder")
        .separator()
        .text("quit", "Quit mid")
        .build()?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("mid")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "show" => show(app),
            "folder" => told(app, open_dir(&host.default_dir())),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// The user closed the window: hide it if mid is to keep running. Returns whether it was.
pub fn close_to_tray(app: &AppHandle, host: &Host) -> bool {
    let explain = {
        let mut settings = host.settings.lock().unwrap();
        if !settings.close_to_tray || !can_hide() {
            return false;
        }
        !std::mem::replace(&mut settings.tray_explained, true)
    };
    if let Some(w) = window(app) {
        let _ = w.hide();
    }
    if explain {
        host.save();
        notify(
            app,
            Message {
                title: "mid is still running".into(),
                lines: match (cfg!(target_os = "macos"), HAS_TRAY.load(Ordering::SeqCst)) {
                    (true, true) => [
                        "It watches for downloads from the menu bar.".into(),
                        "To quit, use its icon there or press Cmd+Q.".into(),
                    ],
                    (true, false) => [
                        "It watches for downloads in the background.".into(),
                        "Click its Dock icon to open it; Cmd+Q quits.".into(),
                    ],
                    (false, _) => [
                        "It watches for downloads from the tray, next to the clock.".into(),
                        "To quit, right-click its icon there.".into(),
                    ],
                },
                about: None,
            },
        );
    }
    true
}

/// Start at login, or not, as the settings say. Only a real installation does this: a debug
/// build or a sandboxed run (`MID_DATA_DIR`) must not take over the user's login entry.
pub fn sync_autostart(settings: &Settings) {
    if cfg!(debug_assertions) || std::env::var_os("MID_DATA_DIR").is_some() {
        return;
    }
    let (Ok(exe), Some(config)) = (std::env::current_exe(), dirs::config_dir()) else {
        return;
    };
    let from_env = |name| std::env::var_os(name).map(std::path::PathBuf::from);
    let lasting = mid_core::autostart::lasting_exe(&exe, from_env("APPIMAGE"), from_env("APPDIR"));
    if settings.start_at_login && lasting.is_none() {
        tracing::warn!(target: "mid_app", exe = %exe.display(), "not starting at login: this copy of mid is in a temporary folder");
        return;
    }
    let exe = lasting.unwrap_or(exe);
    if let Err(e) = mid_core::autostart::set(settings.start_at_login, &exe, &config) {
        tracing::warn!(target: "mid_app", error = %e, "could not change start at login");
    }
}

// ---- opening what was downloaded ----

/// Open a finished download with its usual program. Only by id: the page never names a path.
pub fn open_file(host: &Host, id: DownloadId) -> Result<(), String> {
    match host.manager.get(id) {
        Some(DownloadEntry {
            status: DownloadStatus::Completed,
            path: Some(path),
            ..
        }) if path.is_file() => {
            tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
        }
        Some(e) if e.status == DownloadStatus::Completed => {
            Err(format!("{} was moved or deleted", e.filename))
        }
        _ => Err("this download is not finished".into()),
    }
}

/// Show a download in its folder, selected if it is there; before that, just the folder.
pub fn show_in_folder(host: &Host, id: DownloadId) -> Result<(), String> {
    let entry = host.manager.get(id).ok_or("that download is gone")?;
    match entry.path.filter(|p| p.is_file()) {
        Some(path) => tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| e.to_string()),
        None => open_dir(&entry.output_dir),
    }
}

fn open_dir(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("{} does not exist", dir.display()));
    }
    tauri_plugin_opener::open_path(dir, None::<&str>).map_err(|e| e.to_string())
}

/// For actions started outside the window (tray, notification): a failure is shown in it.
fn told(app: &AppHandle, result: Result<(), String>) {
    if let Err(problem) = result {
        show(app);
        let _ = app.emit("problem", problem);
    }
}

// ---- telling the user ----

/// Forward manager events to the page, and announce what is worth announcing.
pub async fn follow(app: AppHandle, host: Arc<Host>) {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = host.manager.subscribe();
    let mut watcher = Watcher::new(&host.manager.list());
    let mut shown = Instant::now();
    loop {
        let changed = match events.recv().await {
            Ok(ManagerEvent::Changed(entry)) => {
                let _ = app.emit("download:changed", &*entry);
                vec![*entry]
            }
            Ok(ManagerEvent::Removed(id)) => {
                watcher.forget(id);
                let _ = app.emit("download:removed", id);
                vec![]
            }
            // Some events were missed; one of them may have been the end of a download.
            Err(RecvError::Lagged(_)) => host.manager.list(),
            Err(RecvError::Closed) => break,
        };
        for entry in &changed {
            if let Some(notice) = watcher.notice(entry) {
                announce(&app, &host, notice, entry);
            }
        }
        // Progress ticks come many times a second; everything else must show at once.
        let ticking = matches!(&changed[..], [e] if e.status == DownloadStatus::Downloading);
        if !ticking || shown.elapsed() > Duration::from_millis(500) {
            shown = Instant::now();
            let prefs = host.settings.lock().unwrap().notify.progress;
            show_progress(&app, overall(&host.manager.list()), prefs);
        }
    }
}

/// Overall progress on the taskbar button (if wanted) and in the tray icon's tooltip.
fn show_progress(app: &AppHandle, overall: Option<Overall>, taskbar: bool) {
    let percent = overall.and_then(|o| o.percent);
    if let Some(w) = window(app) {
        let status = match overall {
            Some(o) if taskbar && o.percent.is_some() => ProgressBarStatus::Normal,
            Some(_) if taskbar => ProgressBarStatus::Indeterminate,
            _ => ProgressBarStatus::None,
        };
        let _ = w.set_progress_bar(ProgressBarState {
            status: Some(status),
            progress: percent.map(u64::from),
        });
    }
    if let Some(tray) = app.tray_by_id(TRAY) {
        let text = match overall {
            None => "mid".to_string(),
            Some(o) => {
                let percent = percent.map_or(String::new(), |p| format!(", {p}%"));
                format!("mid: {} downloading{percent}", o.active)
            }
        };
        let _ = tray.set_tooltip(Some(text));
    }
}

fn announce(app: &AppHandle, host: &Arc<Host>, notice: Notice, entry: &DownloadEntry) {
    let prefs = host.settings.lock().unwrap().notify.clone();
    let message = message(notice, entry);
    if notice != Notice::Started {
        return alert(app, &prefs, message);
    }
    if !prefs.started {
        return;
    }
    // A download that is over in a blink gets one notification, the one that says it is done.
    let (app, host, id) = (app.clone(), host.clone(), entry.id);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let running = host.manager.get(id).map(|e| e.status) == Some(DownloadStatus::Downloading);
        if running {
            notify(&app, message);
        }
    });
}

/// What a desktop notification says.
pub struct Message {
    title: String,
    lines: [String; 2],
    /// The download it is about, which its buttons act on, and what happened to it.
    #[cfg_attr(not(windows), allow(dead_code))] // buttons are Windows only
    about: Option<(DownloadId, Notice)>,
}

fn message(notice: Notice, e: &DownloadEntry) -> Message {
    let folder = e.path.as_deref().and_then(Path::parent);
    let folder = folder.unwrap_or(&e.output_dir).display();
    let (title, detail) = match notice {
        Notice::Started => ("Downloading with mid", format!("Going to {folder}")),
        Notice::Completed => ("Download complete", format!("Saved in {folder}")),
        Notice::Held => (
            "Download held for your decision",
            "mid cannot vouch for this file. Open mid to keep or delete it.".into(),
        ),
        Notice::Failed => (
            "Download failed",
            e.error.clone().unwrap_or_else(|| "Unknown error".into()),
        ),
    };
    Message {
        title: title.into(),
        lines: [e.filename.clone(), detail],
        about: Some((e.id, notice)),
    }
}

/// Ask for attention in every way the user has switched on.
fn alert(app: &AppHandle, prefs: &Prefs, message: Message) {
    #[derive(Clone, Serialize)]
    struct Sound<'a> {
        sound: &'a str,
    }
    // The page plays it (ui/src/sounds.js); it keeps running while the window is hidden.
    let _ = app.emit(
        "notice",
        Sound {
            sound: &prefs.sound,
        },
    );
    if prefs.desktop {
        notify(app, message);
    }
    if prefs.raise {
        show(app);
    } else if prefs.flash {
        flash(app);
    }
}

/// Flash the taskbar button; on macOS, bounce the Dock icon once. From the tray there is no
/// button, so the window comes back minimized (macOS keeps its Dock icon).
fn flash(app: &AppHandle) {
    let Some(w) = window(app) else { return };
    if w.is_focused().unwrap_or(false) {
        return;
    }
    if cfg!(not(target_os = "macos")) && !w.is_visible().unwrap_or(true) {
        let _ = w.minimize();
        let _ = w.show();
    }
    let _ = w.request_user_attention(Some(UserAttentionType::Informational));
}

/// The *Try it* button in Options: the settings as they stand in the dialog, saved or not.
pub fn preview(app: &AppHandle, prefs: &Prefs, dir: PathBuf) {
    let message = Message {
        title: "Download complete".into(),
        lines: ["example.zip".into(), format!("Saved in {}", dir.display())],
        about: None,
    };
    alert(app, prefs, message);
}

/// Do what a notification's button (or a click on its body) asks for.
#[cfg(windows)]
fn clicked(app: &AppHandle, about: Option<(DownloadId, Notice)>, button: Option<&str>) {
    let host = app.state::<Arc<Host>>();
    match (about, button) {
        (Some((id, _)), Some("open")) => told(app, open_file(&host, id)),
        (Some((id, _)), Some("folder")) => told(app, show_in_folder(&host, id)),
        (Some((id, Notice::Completed)), _) => told(app, show_in_folder(&host, id)),
        _ => show(app),
    }
}

#[cfg(windows)]
fn notify(app: &AppHandle, message: Message) {
    use tauri_winrt_notification::Toast;
    // Windows only shows notifications from an app it knows, and it knows mid by the Start menu
    // shortcut the installer makes. Running from a build folder, borrow PowerShell's name.
    let installed = std::env::current_exe().is_ok_and(|exe| {
        let built = |d: &Path| d.ends_with("target/debug") || d.ends_with("target/release");
        !exe.parent().is_some_and(built)
    });
    let id = match installed {
        true => app.config().identifier.as_str(),
        false => Toast::POWERSHELL_APP_ID,
    };
    let Message {
        title,
        lines,
        about,
    } = message;
    let buttons: &[(&str, &str)] = match about {
        Some((_, Notice::Completed)) => &[("Open file", "open"), ("Show in folder", "folder")],
        Some((_, Notice::Started)) => &[("Open mid", "show"), ("Open folder", "folder")],
        Some(_) => &[("Open mid", "show")],
        None => &[],
    };
    let mut toast = Toast::new(id)
        .title(&title)
        .text1(&lines[0])
        .text2(&lines[1])
        .sound(None); // mid plays its own, if any
    for (label, action) in buttons {
        toast = toast.add_button(label, action);
    }
    let handle = app.clone();
    let shown = toast
        .on_activated(move |button| {
            clicked(&handle, about, button.as_deref());
            Ok(())
        })
        .show();
    if let Err(e) = shown {
        tracing::warn!(target: "mid_app", error = %e, "notification not shown");
    }
}

// ponytail: no buttons on macOS and Linux (notify-rust supports them only by blocking a thread
// per notification); the row in mid has the same two. Add them if anyone there asks.
#[cfg(not(windows))]
fn notify(_app: &AppHandle, message: Message) {
    let Message { title, lines, .. } = message;
    // Showing one can wait on the desktop's notification service.
    std::thread::spawn(move || {
        let shown = notify_rust::Notification::new()
            .appname("mid")
            .summary(&title)
            .body(&lines.join("\n"))
            .show();
        if let Err(e) = shown {
            tracing::warn!(target: "mid_app", error = %e, "notification not shown");
        }
    });
}

// ---- new versions of mid ----

/// The newer version found by the last check, if any.
static UPDATE: Mutex<Option<Release>> = Mutex::new(None);

pub fn known_update() -> Option<Release> {
    UPDATE.lock().unwrap().clone()
}

/// Ask whether there is a newer mid, and tell the page. `MID_UPDATE_URL` replaces GitHub's
/// address, to try this out.
pub async fn check_update(app: &AppHandle) -> Result<Option<Release>, String> {
    let from = std::env::var("MID_UPDATE_URL").ok();
    let found = update::check(env!("CARGO_PKG_VERSION"), from.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    UPDATE.lock().unwrap().clone_from(&found);
    let _ = app.emit("update", &found);
    Ok(found)
}

/// Check soon after starting and then once a day, if the user wants that. Each new version is
/// announced once; after that the window goes on showing it.
pub async fn watch_updates(app: AppHandle, host: Arc<Host>) {
    let mut wait = Duration::from_secs(20); // let the computer finish starting up
    loop {
        tokio::time::sleep(wait).await;
        wait = Duration::from_secs(24 * 3600);
        if !host.settings.lock().unwrap().check_updates {
            continue;
        }
        let release = match check_update(&app).await {
            Ok(Some(release)) => release,
            Ok(None) => continue,
            Err(e) => {
                tracing::info!(target: "mid_app", error = %e, "could not check for updates");
                wait = Duration::from_secs(3600); // offline, most likely
                continue;
            }
        };
        let announce = {
            let mut settings = host.settings.lock().unwrap();
            let told = settings.update_told.replace(release.version.clone());
            told.as_ref() != Some(&release.version) && settings.notify.desktop
        };
        host.save();
        if announce {
            notify(
                &app,
                Message {
                    title: format!("mid {} is available", release.version),
                    lines: [
                        "Open mid to see what is new and to get it.".into(),
                        String::new(),
                    ],
                    about: None,
                },
            );
        }
    }
}

pub fn open_update_page() -> Result<(), String> {
    let release = known_update().ok_or("mid is up to date")?;
    tauri_plugin_opener::open_url(release.url, None::<&str>).map_err(|e| e.to_string())
}
