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

#[cfg(windows)]
fn reg_command(args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW) // the desktop app runs this; no console flash
        .output()
}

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

/// The value of `(Default)` in `reg query <key> /ve` output.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_reg_default(output: &str) -> Option<PathBuf> {
    output.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("(Default)")?.trim_start();
        let (kind, value) = rest.split_once(char::is_whitespace)?;
        kind.starts_with("REG_")
            .then(|| PathBuf::from(value.trim()))
            .filter(|p| !p.as_os_str().is_empty())
    })
}

/// Chromium-family browsers installed on this machine (Windows: their "App Paths" entries,
/// per user first, then per machine). Empty on other systems, where the card is not shown.
pub fn installed_browsers() -> Vec<InstalledBrowser> {
    #[cfg(windows)]
    {
        BROWSERS
            .iter()
            .filter_map(|b| {
                ["HKCU", "HKLM"].iter().find_map(|root| {
                    let key = format!(
                        r"{root}\Software\Microsoft\Windows\CurrentVersion\App Paths\{}",
                        b.exe
                    );
                    let out = reg_command(&["query", &key, "/ve"]).ok()?;
                    // ponytail: a REG_EXPAND_SZ value with %VARS% is not expanded, so that
                    // browser is skipped; expand it if a real install ever registers one.
                    let exe = parse_reg_default(&String::from_utf8_lossy(&out.stdout))?;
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
/// download handed over while mid is closed starts it first (see [`launch_plan`]).
pub fn bridge(data_dir: &Path) -> Result<()> {
    let mut info = ipc::read_info(&ipc::ipc_path(data_dir)).ok();
    let (stdin, stdout) = (std::io::stdin(), std::io::stdout());
    nmh::serve(stdin.lock(), stdout.lock(), |msg| {
        let reply = reply_via(info.clone(), msg, || start_host(data_dir));
        // A host started for this message serves the next one too.
        if info.is_none() {
            info = ipc::read_info(&ipc::ipc_path(data_dir)).ok();
        }
        reply
    })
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

/// Whether `msg` is real work worth starting mid for. A ping is not: the extension pings at
/// every browser start, and that must not open the mid window.
fn needs_host(msg: &HostMessage) -> bool {
    matches!(msg, HostMessage::Capture(_))
}

/// The reply to one browser message: forwarded to the running host, or (for real work, when
/// nothing answers) to one `start` brings up. Only what a browser legitimately needs crosses.
fn reply_via(
    info: Option<ipc::IpcInfo>,
    msg: HostMessage,
    start: impl FnOnce() -> Option<ipc::IpcInfo>,
) -> HostReply {
    if !matches!(msg, HostMessage::Capture(_) | HostMessage::Ping { .. }) {
        return HostReply::error("not available to browser extensions");
    }
    if let Some(reply) = info.and_then(|i| ipc::send(&i, &msg).ok()) {
        return reply;
    }
    if !needs_host(&msg) {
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
                cmd.args(["daemon", "--detach"]);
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

    #[test]
    fn reads_the_default_value_from_reg_query_output() {
        let out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\msedge.exe\r\n    (Default)    REG_SZ    C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe\r\n\r\n";
        assert_eq!(
            parse_reg_default(out),
            Some(PathBuf::from(
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
            ))
        );
        let expand = "    (Default)    REG_EXPAND_SZ    %LOCALAPPDATA%\\x\\brave.exe\r\n";
        assert_eq!(
            parse_reg_default(expand),
            Some(PathBuf::from(r"%LOCALAPPDATA%\x\brave.exe"))
        );
        assert_eq!(parse_reg_default("    Path    REG_SZ    C:\\x\r\n"), None);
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
        let reply = reply_via(None, HostMessage::Shutdown, || panic!("never started"));
        assert_eq!(
            reply,
            HostReply::error("not available to browser extensions")
        );
    }

    #[test]
    fn each_browser_names_its_extensions_page() {
        assert_eq!(extensions_page("edge"), Some("edge://extensions"));
        assert_eq!(extensions_page("brave"), Some("brave://extensions"));
        assert_eq!(extensions_page("chrome"), Some("chrome://extensions"));
        assert_eq!(extensions_page("netscape"), None);
    }
}
