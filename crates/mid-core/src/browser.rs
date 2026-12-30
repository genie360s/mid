//! Browser integration that every front end shares: registering mid as the browsers'
//! native-messaging host, and being that host.
//!
//! Both the `mid` CLI and the desktop app can be the host: a browser launches the registered
//! executable with the calling extension's origin as its first argument, and either binary
//! then runs [`bridge`]. The desktop app registers itself on start ([`register_if_missing`]),
//! so installing just the app is enough for the extension to work.

#[cfg(windows)]
use crate::error::Error;
use crate::error::Result;
use crate::ipc;
use crate::nmh::{self, HostMessage, HostReply};
use std::path::{Path, PathBuf};

/// Native-messaging host name; must match `HOST` in `extension/background.js`.
pub const HOST_NAME: &str = "ai.bsa.mid";
/// ID of the extension in `extension/`, fixed by the `key` in its manifest (checked by
/// `tests/extension/unit.test.mjs`). Store-published builds get their own IDs; add them to
/// [`host_manifest`] when they exist.
pub const EXTENSION_ID: &str = "dfkmcdjbegohbdlnanbcppohdhhcmmpe";

/// A Chromium-family browser and where it looks for native-messaging hosts: a directory under
/// the per-user config root on macOS and Linux, a registry key on Windows.
struct Browser {
    /// Short id the extension reports in its ping (see `host::browser_id`).
    id: &'static str,
    name: &'static str,
    /// Executable name under Windows' "App Paths", used to find and start the browser.
    #[cfg_attr(not(windows), allow(dead_code))] // read by the Windows browser lookup only
    exe: &'static str,
    /// The browser's own extensions page.
    page: &'static str,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    mac: &'static str,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    linux: &'static str,
    #[cfg_attr(not(windows), allow(dead_code))]
    windows: &'static str,
}

#[rustfmt::skip]
const BROWSERS: &[Browser] = &[
    Browser { id: "chrome", name: "Google Chrome", exe: "chrome.exe", page: "chrome://extensions", mac: "Google/Chrome", linux: "google-chrome", windows: r"Software\Google\Chrome" },
    Browser { id: "edge", name: "Microsoft Edge", exe: "msedge.exe", page: "edge://extensions", mac: "Microsoft Edge", linux: "microsoft-edge", windows: r"Software\Microsoft\Edge" },
    Browser { id: "chromium", name: "Chromium", exe: "chromium.exe", page: "chrome://extensions", mac: "Chromium", linux: "chromium", windows: r"Software\Chromium" },
    Browser { id: "brave", name: "Brave", exe: "brave.exe", page: "brave://extensions", mac: "BraveSoftware/Brave-Browser", linux: "BraveSoftware/Brave-Browser", windows: r"Software\BraveSoftware\Brave-Browser" },
];

/// True when this process was launched by a browser as a native-messaging host: browsers pass
/// the calling extension's origin as the first argument.
pub fn launched_by_browser() -> bool {
    std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
}

/// The host manifest browsers read. `path` points straight at the executable (the CLI or the
/// desktop app), so no wrapper script is needed on any OS.
pub fn host_manifest(exe: &Path) -> String {
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "mid download manager",
        "path": exe,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    format!("{manifest:#}\n")
}

/// Each installed browser's `NativeMessagingHosts/ai.bsa.mid.json` under `config_dir` (the
/// per-user config root: `~/Library/Application Support`, `~/.config`).
#[cfg(not(windows))]
fn manifest_paths(config_dir: &Path) -> Vec<(&'static str, PathBuf)> {
    BROWSERS
        .iter()
        .map(|b| {
            (
                b.name,
                config_dir.join(if cfg!(target_os = "macos") {
                    b.mac
                } else {
                    b.linux
                }),
            )
        })
        .filter(|(_, profile)| profile.is_dir()) // only browsers that are actually installed
        .map(|(name, profile)| {
            (
                name,
                profile
                    .join("NativeMessagingHosts")
                    .join(format!("{HOST_NAME}.json")),
            )
        })
        .collect()
}

/// Windows `CreateProcess` flag: run a console program without opening a console window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Set on a daemon started for one download. It leaves if another host is already serving;
/// a daemon started at login or by a service manager stands by for later handovers instead.
pub const DAEMON_ON_DEMAND: &str = "MID_DAEMON_ON_DEMAND";

/// The id of a browser mid knows, if `raw` names one.
pub fn known_id(raw: &str) -> Option<&'static str> {
    BROWSERS.iter().find(|b| b.id == raw).map(|b| b.id)
}

#[cfg(windows)]
fn reg_command(args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW) // the desktop app runs this; no console flash
        .output()
}

// ponytail: a second way to write the registry next to `registry.rs` (writing through reg.exe
// is exact; reading its output is what garbles). Move to `registry::write`/`delete_tree` when a
// Windows test can cover registration without touching the developer's own browser keys.
#[cfg(windows)]
fn reg(args: &[&str]) -> Result<()> {
    let out = reg_command(args)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::other(format!(
            "reg {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Register `exe` as the native-messaging host for every installed Chromium-family browser.
/// Returns the browsers it was registered with. `config_dir` is the per-user config root;
/// `data_dir` is mid's data directory (Windows keeps the manifest file there).
pub fn register(exe: &Path, config_dir: &Path, data_dir: &Path) -> Result<Vec<&'static str>> {
    let manifest = host_manifest(exe);
    let mut done = Vec::new();
    #[cfg(not(windows))]
    {
        let _ = data_dir;
        for (name, path) in manifest_paths(config_dir) {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, &manifest)?;
            done.push(name);
        }
    }
    #[cfg(windows)]
    {
        // Windows browsers find the manifest through a per-user registry key.
        let _ = config_dir;
        let path = data_dir.join("mid").join(format!("{HOST_NAME}.json"));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, &manifest)?;
        for b in BROWSERS {
            let key = format!(r"HKCU\{}\NativeMessagingHosts\{HOST_NAME}", b.windows);
            reg(&[
                "add",
                &key,
                "/ve",
                "/t",
                "REG_SZ",
                "/d",
                &path.to_string_lossy(),
                "/f",
            ])?;
            done.push(b.name);
        }
    }
    Ok(done)
}

/// What the desktop app does on start: make sure browsers can reach mid, without disturbing a
/// registration that already works (for instance one pointing at the `mid` CLI).
pub fn register_if_missing(
    exe: &Path,
    config_dir: &Path,
    data_dir: &Path,
) -> Result<Vec<&'static str>> {
    #[cfg(not(windows))]
    let manifests: Vec<PathBuf> = manifest_paths(config_dir)
        .into_iter()
        .map(|(_, p)| p)
        .collect();
    #[cfg(windows)]
    let manifests = [data_dir.join("mid").join(format!("{HOST_NAME}.json"))];
    // A registration works if its manifest names an executable that still exists.
    let works = |path: &PathBuf| {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|m| m["path"].as_str().map(|p| Path::new(p).exists()))
            .unwrap_or(false)
    };
    if !manifests.is_empty() && manifests.iter().all(works) {
        return Ok(Vec::new());
    }
    register(exe, config_dir, data_dir)
}

/// Undo [`register`]. Returns the browsers it was removed from. `data_dir` is mid's data
/// directory, where Windows keeps the manifest file the registry keys point at.
pub fn unregister(config_dir: &Path, data_dir: &Path) -> Vec<&'static str> {
    let mut done = Vec::new();
    #[cfg(not(windows))]
    for (name, path) in manifest_paths(config_dir) {
        if std::fs::remove_file(&path).is_ok() {
            done.push(name);
        }
    }
    #[cfg(not(windows))]
    let _ = data_dir;
    #[cfg(windows)]
    {
        let _ = config_dir;
        for b in BROWSERS {
            let key = format!(r"HKCU\{}\NativeMessagingHosts\{HOST_NAME}", b.windows);
            if reg(&["delete", &key, "/f"]).is_ok() {
                done.push(b.name);
            }
        }
        remove_manifest_file(data_dir);
    }
    done
}

/// Delete the manifest file Windows' registry keys point at (kept in mid's data directory).
#[cfg_attr(not(windows), allow(dead_code))]
fn remove_manifest_file(data_dir: &Path) {
    let _ = std::fs::remove_file(data_dir.join("mid").join(format!("{HOST_NAME}.json")));
}

/// A browser found on this machine, for the app's "Connect your browser" card.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InstalledBrowser {
    pub id: &'static str,
    pub name: &'static str,
    pub exe: PathBuf,
}

/// The path in the default value of `root\subkey`, if there is one.
#[cfg(windows)]
fn default_path(root: crate::registry::Root, subkey: &str) -> Option<PathBuf> {
    match crate::registry::read(root, subkey, None) {
        Ok(Some((crate::registry::Kind::Sz, path))) if !path.is_empty() => {
            Some(PathBuf::from(path))
        }
        // ponytail: a REG_EXPAND_SZ value (%VARS%) is not expanded, so that browser is
        // skipped; expand it if a real install ever registers one.
        _ => None,
    }
}

/// Chromium-family browsers installed on this machine (Windows: their "App Paths" entries,
/// per user first, then per machine). Empty on other systems, where the card is not shown.
pub fn installed_browsers() -> Vec<InstalledBrowser> {
    #[cfg(windows)]
    {
        use crate::registry::Root;
        BROWSERS
            .iter()
            .filter_map(|b| {
                [Root::CurrentUser, Root::LocalMachine]
                    .iter()
                    .find_map(|root| {
                        let key = format!(
                            r"Software\Microsoft\Windows\CurrentVersion\App Paths\{}",
                            b.exe
                        );
                        let exe = default_path(*root, &key)?;
                        exe.is_file().then_some(InstalledBrowser {
                            id: b.id,
                            name: b.name,
                            exe,
                        })
                    })
            })
            .collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// The extensions page of browser `id` (`edge://extensions`, ...), where mid's extension is
/// loaded.
pub fn extensions_page(id: &str) -> Option<&'static str> {
    BROWSERS.iter().find(|b| b.id == id).map(|b| b.page)
}

/// Where mid's extension stands in one browser, read from its profiles' own settings files.
/// Ordered worst to best, so the best of several profiles is the `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExtensionState {
    NotLoaded,
    TurnedOff,
    Loaded,
}

/// What the card tells the user about one browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Not in any profile: steps 1 and 2 still to do.
    NotLoaded,
    /// Loaded but disabled (by hand, or because Developer mode was turned off).
    TurnedOff,
    /// Loaded and on, but it has not checked in: reloading it on the extensions page retries.
    NotReaching,
    Connected,
}

/// mid's extension in the `Preferences` / `Secure Preferences` JSON of the profile folder
/// `profile`: `None` when it is not there, its folder is gone (browsers keep the entry of an
/// unpacked extension that was moved or deleted, but do not load it), or the file is not JSON.
pub fn extension_in_prefs(json: &str, profile: &Path) -> Option<ExtensionState> {
    let prefs: serde_json::Value = serde_json::from_str(json).ok()?;
    let me = prefs
        .get("extensions")?
        .get("settings")?
        .get(EXTENSION_ID)?;
    // Unpacked: an absolute path. From a store: relative to the profile's Extensions folder.
    let folder = profile.join("Extensions").join(me.get("path")?.as_str()?);
    if !folder.join("manifest.json").is_file() {
        return None;
    }
    // `disable_reasons` is a list in current Chromium, a bitmask in older builds; older
    // builds also mark a disabled extension with `state: 0`.
    let disabled = match me.get("disable_reasons") {
        Some(serde_json::Value::Array(reasons)) => !reasons.is_empty(),
        Some(serde_json::Value::Number(mask)) => mask.as_u64() != Some(0),
        _ => false,
    } || me.get("state").and_then(|v| v.as_u64()) == Some(0);
    Some(if disabled {
        ExtensionState::TurnedOff
    } else {
        ExtensionState::Loaded
    })
}

/// The best state of mid's extension across the profiles (`Default`, `Profile N`) of a
/// browser's user-data folder. Read-only; a missing or unreadable folder is "not loaded".
// ponytail: re-reads every profile's settings (a few MB) on each call; fine for a 2 s poll
// while the card is open, cache by file mtime if it is ever polled more.
pub fn extension_state(user_data: &Path) -> ExtensionState {
    let Ok(entries) = std::fs::read_dir(user_data) else {
        return ExtensionState::NotLoaded;
    };
    entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name == "Default" || name.starts_with("Profile ")
        })
        .flat_map(|e| ["Secure Preferences", "Preferences"].map(|f| (e.path(), f)))
        .filter_map(|(profile, f)| {
            let json = std::fs::read_to_string(profile.join(f)).ok()?;
            extension_in_prefs(&json, &profile)
        })
        .max()
        .unwrap_or(ExtensionState::NotLoaded)
}

/// How long a check-in outranks the profile files: browsers write those up to ~10 s late.
pub const CHECK_IN_FRESH_SECS: u64 = 30;

/// The profile files say whether the extension is there and on; only a check-in proves it
/// reaches mid. `checked_in` is how many seconds ago it last did. A check-in fresher than the
/// files wins; an old one from an extension since removed counts for nothing.
pub fn verdict(state: ExtensionState, checked_in: Option<u64>) -> Verdict {
    match (state, checked_in) {
        (_, Some(age)) if age <= CHECK_IN_FRESH_SECS => Verdict::Connected,
        (ExtensionState::NotLoaded, _) => Verdict::NotLoaded,
        (ExtensionState::TurnedOff, _) => Verdict::TurnedOff,
        (ExtensionState::Loaded, None) => Verdict::NotReaching,
        (ExtensionState::Loaded, Some(_)) => Verdict::Connected,
    }
}

/// One installed browser's line in the card's setup check.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BrowserCheck {
    pub id: &'static str,
    pub name: &'static str,
    pub page: &'static str,
    pub verdict: Verdict,
}

/// The setup check for every installed browser. `check_ins` maps each browser whose extension
/// checked in to when it last did, in Unix seconds (`Host::extension_check_ins`). Windows
/// only, like the card: empty elsewhere.
pub fn check_setup(check_ins: &std::collections::BTreeMap<String, u64>) -> Vec<BrowserCheck> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return Vec::new();
    };
    installed_browsers()
        .into_iter()
        .filter_map(|found| BROWSERS.iter().find(|b| b.id == found.id))
        .map(|b| {
            // `Software\Google\Chrome` -> `%LOCALAPPDATA%\Google\Chrome\User Data`
            let folder = b.windows.trim_start_matches(r"Software\");
            let state = extension_state(&local.join(folder).join("User Data"));
            BrowserCheck {
                id: b.id,
                name: b.name,
                page: b.page,
                verdict: verdict(state, check_ins.get(b.id).map(|t| now.saturating_sub(*t))),
            }
        })
        .collect()
}

/// Bring the installed browser `id` forward, asking it for its extensions page, and return that
/// page's address. Browsers may refuse an internal page asked for from outside (Edge opens a
/// new tab instead), so callers also offer the address to paste.
pub fn open_extensions_page(id: &str) -> Result<&'static str> {
    let page = extensions_page(id)
        .ok_or_else(|| crate::error::Error::other(format!("unknown browser {id}")))?;
    let installed = installed_browsers()
        .into_iter()
        .find(|b| b.id == id)
        .ok_or_else(|| crate::error::Error::other(format!("{id} is not installed")))?;
    std::process::Command::new(installed.exe)
        .arg(page)
        .spawn()?;
    Ok(page)
}

/// Be the native-messaging host: read framed messages from the browser on stdin, forward each
/// to the running mid host (the desktop app or the daemon) over loopback IPC, and write the
/// reply to stdout. Blocking: a short-lived process the browser launches per message. A
/// download handed over while mid is closed starts it first (see [`launch_plan`]); one merely
/// offered that the user's rules leave to the browser is answered right here.
pub fn bridge(data_dir: &Path) -> Result<()> {
    let mut info = ipc::read_info(&ipc::ipc_path(data_dir)).ok();
    let (stdin, stdout) = (std::io::stdin(), std::io::stdout());
    nmh::serve(stdin.lock(), stdout.lock(), |msg| {
        let Some(msg) = judged(msg, || rules(data_dir)) else {
            return HostReply::error("left to the browser");
        };
        let reply = reply_via(info.clone(), msg, || start_host(data_dir));
        // A host started for this message serves the next one too.
        if info.is_none() {
            info = ipc::read_info(&ipc::ipc_path(data_dir)).ok();
        }
        reply
    })
}

/// The user's rules, as last saved (the defaults if there is nothing readable).
fn rules(data_dir: &Path) -> crate::capture::Rules {
    let store = crate::store::Store::load(&crate::store::store_path(data_dir));
    store.unwrap_or_default().settings.capture
}

/// An offered download as the capture it becomes if the user's rules want it, `None` if they
/// do not; any other message as it is.
fn judged(msg: HostMessage, rules: impl FnOnce() -> crate::capture::Rules) -> Option<HostMessage> {
    match msg {
        HostMessage::Offer(c) => rules()
            .wants(c.filename.as_deref(), c.expect_size)
            .then_some(HostMessage::Capture(c)),
        msg => Some(msg),
    }
}

/// What starts mid when a browser needs it and nothing is serving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// The desktop app (run with no arguments).
    App(PathBuf),
    /// This `mid` CLI, as `mid daemon --detach`.
    Daemon(PathBuf),
}

/// Prefer the desktop app: `exe` itself when it is the app, else the app the installer puts
/// next to the CLI's `bin` folder; with no app installed, the CLI's background daemon.
pub fn launch_plan(exe: &Path) -> Launch {
    let app_name = format!("mid-app{}", std::env::consts::EXE_SUFFIX);
    if exe.file_name().is_some_and(|n| n == app_name.as_str()) {
        return Launch::App(exe.to_path_buf());
    }
    match exe
        .parent()
        .and_then(Path::parent)
        .map(|d| d.join(&app_name))
    {
        Some(app) if app.is_file() => Launch::App(app),
        _ => Launch::Daemon(exe.to_path_buf()),
    }
}

/// The reply to one browser message: forwarded to the running host, or (for real work, when
/// nothing answers) to one `start` brings up. Only what a browser legitimately needs crosses.
fn reply_via(
    info: Option<ipc::IpcInfo>,
    msg: HostMessage,
    start: impl FnOnce() -> Option<ipc::IpcInfo>,
) -> HostReply {
    if !matches!(
        msg,
        HostMessage::Capture(_) | HostMessage::Ping { .. } | HostMessage::TakeType { .. }
    ) {
        return HostReply::error("not available to browser extensions");
    }
    if let Some(info) = info {
        match ipc::send(&info, &msg) {
            Ok(reply) => return reply,
            // mid is there but did not answer in time: it may have taken the download
            // already, and starting and asking again could add it twice.
            Err(_)
                if matches!(
                    ipc::send(&info, &HostMessage::Ping { browser: None }),
                    Ok(HostReply::Pong)
                ) =>
            {
                return HostReply::error("mid did not answer in time");
            }
            Err(_) => {}
        }
    }
    // Only real work starts mid. Not a ping: the extension pings at every browser start, and
    // that must not open the mid window.
    if !matches!(msg, HostMessage::Capture(_)) {
        return HostReply::error("mid is not running");
    }
    start()
        .and_then(|i| ipc::send(&i, &msg).ok())
        .unwrap_or_else(|| HostReply::error("mid is not running"))
}

/// Start mid per [`launch_plan`] and wait until it serves IPC.
fn start_host(data_dir: &Path) -> Option<ipc::IpcInfo> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().ok()?;
    let command = || {
        let mut cmd = match launch_plan(&exe) {
            Launch::App(app) => Command::new(app),
            Launch::Daemon(cli) => {
                let mut cmd = Command::new(cli);
                cmd.args(["daemon", "--detach"]).env(DAEMON_ON_DEMAND, "1");
                cmd
            }
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    };
    #[cfg(windows)]
    let spawned = {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // The browser runs its native host in a job it may close with the host; break away so
        // mid outlives this short-lived bridge. Some jobs forbid that: then start it inside.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
        command()
            .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .or_else(|_| command().creation_flags(flags).spawn())
    };
    #[cfg(not(windows))]
    let spawned = command().spawn();
    if let Err(e) = spawned {
        tracing::warn!(target: "mid_core::browser", error = %e, "could not start mid");
        return None;
    }
    // ponytail: waits at most 10 s for mid to come up; a cold start on a slow disk that takes
    // longer loses this one download (the browser keeps it). Lengthen if that is ever seen.
    let rendezvous = ipc::ipc_path(data_dir);
    for _ in 0..100 {
        if ipc::is_alive(&rendezvous) {
            return ipc::read_info(&rendezvous).ok();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_manifest_is_what_browsers_expect() {
        let m: serde_json::Value =
            serde_json::from_str(&host_manifest(Path::new("/opt/mid/bin/mid"))).unwrap();
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["type"], "stdio");
        assert_eq!(m["path"], "/opt/mid/bin/mid");
        assert_eq!(
            m["allowed_origins"][0],
            "chrome-extension://dfkmcdjbegohbdlnanbcppohdhhcmmpe/"
        );
        // Chrome extension ids are 32 characters in a–p.
        assert!(
            EXTENSION_ID.len() == 32 && EXTENSION_ID.bytes().all(|b| (b'a'..=b'p').contains(&b))
        );
    }

    /// The desktop app registers itself for installed browsers, keeps a registration that
    /// works, and repairs one whose executable is gone.
    #[cfg(not(windows))]
    #[test]
    fn app_registers_itself_only_where_needed() {
        let dir = tempfile::tempdir().unwrap();
        let (config, data) = (dir.path().join("config"), dir.path().join("data"));
        let chrome = config.join(if cfg!(target_os = "macos") {
            "Google/Chrome"
        } else {
            "google-chrome"
        });
        std::fs::create_dir_all(&chrome).unwrap(); // Chrome is "installed"; Edge is not
        let manifest = chrome.join("NativeMessagingHosts/ai.bsa.mid.json");
        let (app, cli) = (dir.path().join("mid-app"), dir.path().join("mid"));
        std::fs::write(&app, b"").unwrap();
        let path_in = |file: &Path| {
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(file).unwrap()).unwrap()
                ["path"]
                .clone()
        };

        assert_eq!(
            register_if_missing(&app, &config, &data).unwrap(),
            vec!["Google Chrome"]
        );
        assert_eq!(path_in(&manifest), app.to_str().unwrap());
        assert!(
            register_if_missing(&app, &config, &data)
                .unwrap()
                .is_empty(),
            "already working"
        );

        // A registration pointing at the CLI is left alone while the CLI exists…
        std::fs::write(&cli, b"").unwrap();
        register(&cli, &config, &data).unwrap();
        assert!(register_if_missing(&app, &config, &data)
            .unwrap()
            .is_empty());
        assert_eq!(path_in(&manifest), cli.to_str().unwrap());
        // …and replaced once that executable is gone.
        std::fs::remove_file(&cli).unwrap();
        assert_eq!(
            register_if_missing(&app, &config, &data).unwrap(),
            vec!["Google Chrome"]
        );
        assert_eq!(path_in(&manifest), app.to_str().unwrap());

        assert_eq!(unregister(&config, &data), vec!["Google Chrome"]);
        assert!(!manifest.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_browser_under_a_non_ascii_profile_is_found() {
        use crate::registry::{delete_tree, write, Kind, Root};
        let key = format!(r"Software\mid-test-{}-apppath", std::process::id());
        let exe = r"C:\Users\José\AppData\Local\Chromium\chrome.exe";
        write(Root::CurrentUser, &key, "", Kind::Sz, exe).unwrap();
        let found = default_path(Root::CurrentUser, &key);
        delete_tree(Root::CurrentUser, &key).unwrap();
        assert_eq!(found, Some(PathBuf::from(exe)));
    }

    #[test]
    fn every_browser_has_an_id_an_exe_and_an_extensions_page() {
        let ids: std::collections::BTreeSet<_> = BROWSERS.iter().map(|b| b.id).collect();
        assert_eq!(ids.len(), BROWSERS.len(), "ids are unique");
        for b in BROWSERS {
            assert!(b.exe.ends_with(".exe"), "{}", b.exe);
            assert!(b.page.ends_with("://extensions"), "{}", b.page);
        }
    }

    fn prefs_with(settings: &str) -> String {
        format!(r#"{{"extensions":{{"settings":{{{settings}}}}}}}"#)
    }

    /// A prefs entry for mid's extension, loaded from `folder`, plus `fields`.
    fn me(folder: &Path, fields: &str) -> String {
        let path = serde_json::to_string(&folder.display().to_string()).unwrap();
        let comma = if fields.is_empty() { "" } else { "," };
        prefs_with(&format!(
            r#""{EXTENSION_ID}":{{"path":{path}{comma}{fields}}}"#
        ))
    }

    /// A folder holding an extension, as the user dragged it in.
    fn unpacked(dir: &Path) -> PathBuf {
        let folder = dir.join("extension");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), "{}").unwrap();
        folder
    }

    #[test]
    fn extension_state_in_one_prefs_file() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let ext = unpacked(profile);
        let read = |json: &str| extension_in_prefs(json, profile);
        assert_eq!(
            read(&me(&ext, r#""disable_reasons":[]"#)),
            Some(ExtensionState::Loaded)
        );
        assert_eq!(
            read(&me(&ext, r#""location":4"#)),
            Some(ExtensionState::Loaded)
        );
        assert_eq!(
            read(&me(&ext, r#""disable_reasons":[1]"#)),
            Some(ExtensionState::TurnedOff)
        );
        assert_eq!(
            read(&me(&ext, r#""disable_reasons":2"#)),
            Some(ExtensionState::TurnedOff),
            "older bitmask"
        );
        assert_eq!(
            read(&me(&ext, r#""disable_reasons":0"#)),
            Some(ExtensionState::Loaded)
        );
        assert_eq!(
            read(&me(&ext, r#""state":0"#)),
            Some(ExtensionState::TurnedOff),
            "older builds"
        );
        assert_eq!(read(&prefs_with(r#""someoneelse":{}"#)), None);
        assert_eq!(read("{}"), None);
        assert_eq!(read("not json"), None);
    }

    /// The browser keeps the entry of an unpacked extension whose folder was moved or deleted,
    /// but does not load it: that is "not loaded", not something to reload.
    #[test]
    fn an_extension_whose_folder_is_gone_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let gone = profile.join("moved-away");
        assert_eq!(extension_in_prefs(&me(&gone, ""), profile), None);
        let no_path = prefs_with(&format!(r#""{EXTENSION_ID}":{{"location":4}}"#));
        assert_eq!(extension_in_prefs(&no_path, profile), None);
        // A store-style relative path is under the profile's Extensions folder.
        unpacked(&profile.join("Extensions").join(EXTENSION_ID));
        let rel = format!("{EXTENSION_ID}/extension");
        assert_eq!(
            extension_in_prefs(&me(Path::new(&rel), ""), profile),
            Some(ExtensionState::Loaded)
        );
    }

    #[test]
    fn the_best_profile_wins() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ext = unpacked(root);
        assert_eq!(
            extension_state(&root.join("missing")),
            ExtensionState::NotLoaded
        );
        assert_eq!(extension_state(root), ExtensionState::NotLoaded);
        let put = |profile: &str, file: &str, fields: &str| {
            std::fs::create_dir_all(root.join(profile)).unwrap();
            std::fs::write(root.join(profile).join(file), me(&ext, fields)).unwrap();
        };
        put("Crashpad", "Preferences", r#""disable_reasons":[]"#);
        assert_eq!(
            extension_state(root),
            ExtensionState::NotLoaded,
            "not a profile"
        );
        put("Default", "Secure Preferences", r#""disable_reasons":[1]"#);
        assert_eq!(extension_state(root), ExtensionState::TurnedOff);
        put("Profile 2", "Preferences", r#""disable_reasons":[]"#);
        assert_eq!(extension_state(root), ExtensionState::Loaded);
    }

    #[test]
    fn verdict_combines_profile_state_and_check_in() {
        use ExtensionState::*;
        let old = Some(CHECK_IN_FRESH_SECS + 1);
        assert_eq!(verdict(NotLoaded, None), Verdict::NotLoaded);
        assert_eq!(
            verdict(NotLoaded, old),
            Verdict::NotLoaded,
            "removed after checking in"
        );
        assert_eq!(verdict(TurnedOff, old), Verdict::TurnedOff);
        assert_eq!(verdict(Loaded, None), Verdict::NotReaching);
        assert_eq!(verdict(Loaded, old), Verdict::Connected);
    }

    /// Browsers write their profile files up to ~10 s late, while the check-in arrives at once:
    /// a fresh check-in wins over a file that does not show the extension yet.
    #[test]
    fn a_fresh_check_in_beats_a_profile_file_not_written_yet() {
        use ExtensionState::*;
        assert_eq!(verdict(NotLoaded, Some(1)), Verdict::Connected);
        assert_eq!(
            verdict(TurnedOff, Some(CHECK_IN_FRESH_SECS)),
            Verdict::Connected
        );
    }

    /// Uninstalling removes the manifest file the registry keys pointed at, not just the keys.
    /// (Calls the file step only: `unregister` itself would delete this machine's real keys.)
    #[test]
    fn unregister_removes_the_manifest_file() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("mid").join(format!("{HOST_NAME}.json"));
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(&manifest, "{}").unwrap();
        remove_manifest_file(dir.path());
        assert!(!manifest.exists());
    }

    fn exe_name(stem: &str) -> String {
        format!("{stem}{}", std::env::consts::EXE_SUFFIX)
    }

    #[test]
    fn launch_plan_prefers_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join(exe_name("mid-app"));
        let cli = dir.path().join("bin").join(exe_name("mid"));
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, b"").unwrap();
        assert_eq!(
            launch_plan(&cli),
            Launch::Daemon(cli.clone()),
            "no app installed"
        );
        std::fs::write(&app, b"").unwrap();
        assert_eq!(
            launch_plan(&cli),
            Launch::App(app.clone()),
            "the installer's layout"
        );
        assert_eq!(
            launch_plan(&app),
            Launch::App(app.clone()),
            "the app is the host"
        );
    }

    fn capture_msg() -> HostMessage {
        HostMessage::Capture(nmh::CaptureRequest {
            url: "https://example.com/file.zip".into(),
            filename: None,
            referrer: None,
            cookies: None,
            user_agent: Some("Mozilla/5.0".into()),
            quality: Default::default(),
            verify: false,
            expect_size: None,
        })
    }

    #[test]
    fn ping_never_launches() {
        let ping = HostMessage::Ping {
            browser: Some("edge".into()),
        };
        let reply = reply_via(None, ping, || panic!("a ping must not start mid"));
        assert_eq!(reply, HostReply::error("mid is not running"));
    }

    /// A host that is up but slow may already have taken the download: no second start.
    #[test]
    fn a_slow_host_is_not_started_again() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let info = ipc::IpcInfo {
            port: listener.local_addr().unwrap().port(),
            token: "t".into(),
        };
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let req: Option<ipc::IpcRequest> = crate::nmh::read_message(&mut stream).unwrap();
                if matches!(req.map(|r| r.msg), Some(HostMessage::Ping { .. })) {
                    crate::nmh::write_message(&mut stream, &HostReply::Pong).unwrap();
                } // a capture: taken, but no reply in time
            }
        });
        let reply = reply_via(Some(info), capture_msg(), || {
            panic!("mid is already running")
        });
        assert_eq!(reply, HostReply::error("mid did not answer in time"));
    }

    #[test]
    fn bridge_reply_when_host_never_comes_up() {
        let mut tried = false;
        let reply = reply_via(None, capture_msg(), || {
            tried = true;
            None
        });
        assert!(tried, "a download starts mid");
        assert_eq!(reply, HostReply::error("mid is not running"));
    }

    #[test]
    fn the_bridge_only_carries_what_a_browser_needs() {
        for msg in [HostMessage::Shutdown, HostMessage::Show, HostMessage::List] {
            let reply = reply_via(None, msg, || panic!("never started"));
            assert_eq!(
                reply,
                HostReply::error("not available to browser extensions")
            );
        }
    }

    /// Every browser download is offered, so a small file must be turned down by the bridge
    /// itself: reaching the host would start mid for it. The rules are the ones on disk.
    #[test]
    fn an_offer_is_judged_by_the_saved_rules() {
        let capture = |name: &str| match capture_msg() {
            HostMessage::Capture(c) => nmh::CaptureRequest {
                filename: Some(name.into()),
                ..c
            },
            _ => unreachable!(),
        };
        let dir = tempfile::tempdir().unwrap();
        let taken = |name: &str| {
            let msg = judged(HostMessage::Offer(capture(name)), || rules(dir.path()));
            assert!(matches!(msg, None | Some(HostMessage::Capture(_))));
            msg.is_some()
        };
        // Nothing saved yet: Smart.
        assert!(taken("ubuntu.iso"));
        assert!(!taken("poster.psd"));
        let by_hand = HostMessage::Capture(capture("poster.psd"));
        assert!(judged(by_hand, || panic!("no rule applies")).is_some());

        let mut store = crate::store::Store::default();
        store.settings.capture.add_type("psd");
        store.save(&crate::store::store_path(dir.path())).unwrap();
        assert!(taken("poster.psd"), "taught");
        assert!(!taken("notes.txt"));
    }

    #[test]
    fn each_browser_names_its_extensions_page() {
        assert_eq!(extensions_page("edge"), Some("edge://extensions"));
        assert_eq!(extensions_page("brave"), Some("brave://extensions"));
        assert_eq!(extensions_page("chrome"), Some("chrome://extensions"));
        assert_eq!(extensions_page("netscape"), None);
    }
}
