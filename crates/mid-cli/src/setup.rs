//! One-time machine setup: register `mid` as the browsers' native-messaging host, and
//! (optionally) start `mid daemon` at login. Everything is per-user; nothing needs admin.
//!
//! The text of each file is built by a pure function (unit-tested); only [`install_browser`],
//! [`install_service`] and their `uninstall_*` twins touch the machine.

use anyhow::{bail, Context, Result};
use mid_core::browser;
use std::path::{Path, PathBuf};
use std::process::Command;

/// launchd label / systemd unit / Windows Run-key value for the background daemon.
const SERVICE: &str = "ai.bsa.mid";

fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("cannot locate the mid executable")
}

/// Run a setup command; a non-zero exit is an error carrying the tool's own message.
fn run(program: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("could not run {program}"))?;
    if !out.status.success() {
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

// ---- browser integration (the logic lives in mid_core::browser, shared with the app) ----

fn config_dir() -> Result<PathBuf> {
    dirs::config_dir().context("no per-user config directory")
}

/// Register `mid` as the native-messaging host for every installed Chromium-family browser.
pub fn install_browser() -> Result<()> {
    let exe = exe()?;
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        // macOS does not let a browser read these folders, so a host launched from one of
        // them hangs behind a permission prompt instead of answering.
        if ["Documents", "Desktop", "Downloads"]
            .iter()
            .any(|d| exe.starts_with(home.join(d)))
        {
            eprintln!(
                "warning: {} is inside a folder macOS protects from browsers; \
                 install mid elsewhere (e.g. ~/.local/bin) and run this again",
                exe.display()
            );
        }
    }
    let browsers = browser::register(&exe, &config_dir()?, &crate::data_dir())?;
    if browsers.is_empty() {
        bail!("no supported browser found (Chrome, Edge, Chromium or Brave)");
    }
    println!("registered with {}", browsers.join(", "));
    println!(
        "extension id: {} (load the unpacked `extension/` folder)",
        browser::EXTENSION_ID
    );
    Ok(())
}

/// Undo [`install_browser`].
pub fn uninstall_browser() -> Result<()> {
    let browsers = browser::unregister(&config_dir()?, &crate::data_dir());
    println!(
        "unregistered from {}",
        if browsers.is_empty() {
            "no browser".into()
        } else {
            browsers.join(", ")
        }
    );
    Ok(())
}

// ---- PATH (Windows: the installer runs `mid path install`, the uninstaller `uninstall`) ----

/// Whether a PATH entry names `dir` (case-insensitive, ignoring a trailing backslash).
fn same_dir(entry: &str, dir: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches('\\').to_lowercase();
    norm(entry) == norm(dir)
}

/// `path` with `dir` appended, or `None` when it is already there. Every other entry is kept
/// byte for byte (including `%VARS%`).
pub fn path_with(path: &str, dir: &str) -> Option<String> {
    if path.split(';').any(|e| same_dir(e, dir)) {
        return None;
    }
    let kept = path.trim_end_matches(';');
    Some(if kept.is_empty() {
        dir.to_string()
    } else {
        format!("{kept};{dir}")
    })
}

/// `path` without `dir`, or `None` when it was not there.
pub fn path_without(path: &str, dir: &str) -> Option<String> {
    let entries: Vec<&str> = path.split(';').collect();
    let kept: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|e| !same_dir(e, dir))
        .collect();
    (kept.len() != entries.len()).then(|| kept.join(";"))
}

/// The folder this `mid` lives in, which is what goes on PATH.
fn exe_dir() -> Result<PathBuf> {
    Ok(exe()?
        .parent()
        .context("the mid executable has no folder")?
        .to_path_buf())
}

/// Put this `mid` on the user's PATH.
pub fn install_path() -> Result<()> {
    let dir = exe_dir()?;
    edit_user_path(|p| path_with(p, &dir.to_string_lossy()))?;
    println!(
        "{} is on your PATH (open a new terminal to use it)",
        dir.display()
    );
    Ok(())
}

/// Take this `mid` off the user's PATH.
pub fn uninstall_path() -> Result<()> {
    let dir = exe_dir()?;
    edit_user_path(|p| path_without(p, &dir.to_string_lossy()))?;
    println!("{} is no longer on your PATH", dir.display());
    Ok(())
}

/// Rewrite the per-user PATH (`HKCU\Environment`, the raw value, unexpanded, written back with
/// the registry type it had so `%VARS%` keep their meaning) with `change`, then tell running
/// programs the environment changed.
#[cfg(windows)]
fn edit_user_path(change: impl FnOnce(&str) -> Option<String>) -> Result<()> {
    if edit_path_value("Environment", change)? {
        broadcast_environment_change();
    }
    Ok(())
}

/// Rewrite the `Path` value of `HKCU\<subkey>` with `change`; `true` when it changed. Read and
/// written as UTF-16 with the type it had; any read error stops here, before anything is written.
#[cfg(windows)]
fn edit_path_value(subkey: &str, change: impl FnOnce(&str) -> Option<String>) -> Result<bool> {
    use mid_core::registry::{self, Kind, Root};
    // No user PATH yet is an empty one, created as the type Windows itself uses.
    let (kind, current) = registry::read(Root::CurrentUser, subkey, Some("Path"))
        .with_context(|| format!(r"could not read HKCU\{subkey}\Path"))?
        .unwrap_or((Kind::ExpandSz, String::new()));
    let Some(new) = change(&current) else {
        return Ok(false); // nothing to do
    };
    if new.is_empty() {
        registry::delete_value(Root::CurrentUser, subkey, "Path")
    } else {
        registry::write(Root::CurrentUser, subkey, "Path", kind, &new)
    }
    .with_context(|| format!(r"could not write HKCU\{subkey}\Path"))?;
    Ok(true)
}

#[cfg(not(windows))]
fn edit_user_path(change: impl FnOnce(&str) -> Option<String>) -> Result<()> {
    let _ = change;
    println!("add {} to PATH in your shell profile", exe_dir()?.display());
    Ok(())
}

/// `WM_SETTINGCHANGE` "Environment": Explorer re-reads the user environment, so terminals
/// opened after this see the new PATH without signing out.
#[cfg(windows)]
fn broadcast_environment_change() {
    #[link(name = "user32")]
    extern "system" {
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: *const u16,
            flags: u32,
            timeout_ms: u32,
            result: *mut usize,
        ) -> isize;
    }
    const HWND_BROADCAST: isize = 0xffff;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    let name: Vec<u16> = "Environment\0".encode_utf16().collect();
    let mut result = 0usize;
    // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call; `result` is a
    // valid out pointer. The call only posts a notification.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            name.as_ptr(),
            SMTO_ABORTIFHUNG,
            5000,
            &mut result,
        );
    }
}

// ---- background service (start `mid daemon` at login) ----

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// launchd user agent: start at login, restart only after a crash (so `mid shutdown` sticks).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn launchd_plist(exe: &Path, data_dir: Option<&Path>) -> String {
    let env = data_dir.map_or(String::new(), |d| {
        format!(
            "  <key>EnvironmentVariables</key>\n  <dict><key>MID_DATA_DIR</key><string>{}</string></dict>\n",
            xml_escape(&d.to_string_lossy())
        )
    });
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{SERVICE}</string>
  <key>ProgramArguments</key>
  <array><string>{exe}</string><string>daemon</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ProcessType</key><string>Background</string>
{env}</dict>
</plist>
"#,
        exe = xml_escape(&exe.to_string_lossy())
    )
}

/// systemd user unit: start at login, restart only after a crash.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn systemd_unit(exe: &Path, data_dir: Option<&Path>) -> String {
    let env = data_dir.map_or(String::new(), |d| {
        format!("Environment=\"MID_DATA_DIR={}\"\n", d.display())
    });
    format!(
        "[Unit]\nDescription=mid download manager (background host)\nAfter=network-online.target\n\n\
         [Service]\nExecStart=\"{}\" daemon\nRestart=on-failure\n{env}\n\
         [Install]\nWantedBy=default.target\n",
        exe.display()
    )
}

/// An explicit `MID_DATA_DIR` is carried into the service so it serves the same state.
#[cfg(not(windows))]
fn data_dir_override() -> Option<PathBuf> {
    std::env::var_os("MID_DATA_DIR").map(PathBuf::from)
}

/// Start `mid daemon` at every login, and now.
pub fn install_service() -> Result<()> {
    let exe = exe()?;
    #[cfg(target_os = "macos")]
    {
        let plist = launchd_path()?;
        std::fs::create_dir_all(plist.parent().expect("plist path has a parent"))?;
        std::fs::write(&plist, launchd_plist(&exe, data_dir_override().as_deref()))?;
        let domain = launchd_domain()?;
        let _ = run("launchctl", &["bootout", &format!("{domain}/{SERVICE}")]); // replace a previous install
        run(
            "launchctl",
            &["bootstrap", &domain, &plist.to_string_lossy()],
        )?;
        println!("installed launchd agent: {}", plist.display());
    }
    #[cfg(target_os = "linux")]
    {
        let unit = systemd_path()?;
        std::fs::create_dir_all(unit.parent().expect("unit path has a parent"))?;
        std::fs::write(&unit, systemd_unit(&exe, data_dir_override().as_deref()))?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", "--now", "mid.service"])?;
        println!("installed systemd user unit: {}", unit.display());
    }
    #[cfg(windows)]
    {
        // A per-user Run entry needs no admin rights (a logon-triggered scheduled task does).
        let command = format!("\"{}\" daemon --detach", exe.display());
        run(
            "reg",
            &[
                "add", RUN_KEY, "/v", SERVICE, "/t", "REG_SZ", "/d", &command, "/f",
            ],
        )?;
        crate::daemon::detach()?;
        println!("installed login entry: {RUN_KEY}\\{SERVICE}");
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    bail!(
        "no service manager integration for this OS; run `{} daemon --detach`",
        exe.display()
    );
    #[allow(unreachable_code)]
    Ok(())
}

/// Undo [`install_service`] and stop the daemon.
pub fn uninstall_service() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let _ = run(
            "launchctl",
            &["bootout", &format!("{}/{SERVICE}", launchd_domain()?)],
        );
        let _ = std::fs::remove_file(launchd_path()?);
    }
    #[cfg(target_os = "linux")]
    {
        let _ = run("systemctl", &["--user", "disable", "--now", "mid.service"]);
        let _ = std::fs::remove_file(systemd_path()?);
        let _ = run("systemctl", &["--user", "daemon-reload"]);
    }
    #[cfg(windows)]
    {
        let _ = run("reg", &["delete", RUN_KEY, "/v", SERVICE, "/f"]);
        let _ = crate::remote::control(mid_core::nmh::HostMessage::Shutdown);
    }
    println!("background service removed");
    Ok(())
}

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(target_os = "macos")]
fn launchd_path() -> Result<PathBuf> {
    let home = dirs::home_dir().context("no home directory")?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{SERVICE}.plist")))
}

/// The caller's launchd GUI domain, `gui/<uid>`.
#[cfg(target_os = "macos")]
fn launchd_domain() -> Result<String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .context("could not run id")?;
    Ok(format!(
        "gui/{}",
        String::from_utf8_lossy(&out.stdout).trim()
    ))
}

#[cfg(target_os = "linux")]
fn systemd_path() -> Result<PathBuf> {
    let config = dirs::config_dir().context("no config directory")?;
    Ok(config.join("systemd/user/mid.service"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_definitions_run_the_daemon() {
        let exe = Path::new("/opt/m&d/mid");
        let plist = launchd_plist(exe, Some(Path::new("/tmp/data")));
        assert!(plist.contains("<string>/opt/m&amp;d/mid</string><string>daemon</string>"));
        assert!(plist.contains("<key>MID_DATA_DIR</key><string>/tmp/data</string>"));
        assert!(!launchd_plist(exe, None).contains("EnvironmentVariables"));

        let unit = systemd_unit(exe, None);
        assert!(unit.contains("ExecStart=\"/opt/m&d/mid\" daemon"));
        assert!(unit.contains("Restart=on-failure") && unit.contains("WantedBy=default.target"));
        assert!(
            systemd_unit(exe, Some(Path::new("/d"))).contains("Environment=\"MID_DATA_DIR=/d\"")
        );
    }

    #[cfg(windows)]
    struct TestKey(String);
    #[cfg(windows)]
    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = mid_core::registry::delete_tree(mid_core::registry::Root::CurrentUser, &self.0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn editing_the_path_keeps_non_ascii_entries_and_the_type() {
        use mid_core::registry::{read, write, Kind, Root};
        let key = TestKey(format!(r"Software\mid-test-{}-path", std::process::id()));
        let before = r"C:\Users\José\bin;%USERPROFILE%\tools";
        write(Root::CurrentUser, &key.0, "Path", Kind::ExpandSz, before).unwrap();
        assert!(edit_path_value(&key.0, |p| path_with(p, r"C:\mid\bin")).unwrap());
        assert_eq!(
            read(Root::CurrentUser, &key.0, Some("Path")).unwrap(),
            Some((Kind::ExpandSz, format!(r"{before};C:\mid\bin")))
        );
        assert!(edit_path_value(&key.0, |p| path_without(p, r"C:\mid\bin")).unwrap());
        assert_eq!(
            read(Root::CurrentUser, &key.0, Some("Path")).unwrap(),
            Some((Kind::ExpandSz, before.to_string()))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_path_is_created_expandable() {
        use mid_core::registry::{read, Kind, Root};
        let key = TestKey(format!(r"Software\mid-test-{}-newpath", std::process::id()));
        assert!(edit_path_value(&key.0, |p| path_with(p, r"C:\mid\bin")).unwrap());
        assert_eq!(
            read(Root::CurrentUser, &key.0, Some("Path")).unwrap(),
            Some((Kind::ExpandSz, r"C:\mid\bin".to_string()))
        );
    }

    #[test]
    fn path_with_appends_once() {
        let mid = r"C:\mid\bin";
        assert_eq!(
            path_with(r"C:\a;%USERPROFILE%\b", mid).as_deref(),
            Some(r"C:\a;%USERPROFILE%\b;C:\mid\bin")
        );
        assert_eq!(
            path_with(r"C:\a;", mid).as_deref(),
            Some(r"C:\a;C:\mid\bin")
        );
        assert_eq!(path_with("", mid).as_deref(), Some(mid));
        assert_eq!(path_with(r"c:\MID\bin\;C:\a", mid), None, "already there");
    }

    #[test]
    fn path_without_removes_only_mid() {
        let mid = r"C:\mid\bin";
        assert_eq!(
            path_without(r"C:\a;C:\mid\bin\;%X%", mid).as_deref(),
            Some(r"C:\a;%X%")
        );
        assert_eq!(path_without(r"C:\a;%X%", mid), None, "not there");
    }
}
