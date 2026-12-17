//! One-time machine setup: register `mid` as the browsers' native-messaging host, and
//! (optionally) start `mid daemon` at login. Everything is per-user; nothing needs admin.
//!
//! The text of each file is built by a pure function (unit-tested); only [`install_browser`],
//! [`install_service`] and their `uninstall_*` twins touch the machine.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Native-messaging host name; must match `HOST` in `extension/background.js`.
pub const HOST_NAME: &str = "ai.bsa.mid";
/// ID of the extension in `extension/`, fixed by the `key` in its manifest (checked by
/// `tests/extension/unit.test.mjs`). Store-published builds get their own IDs; add them
/// to [`host_manifest`] when they exist.
pub const EXTENSION_ID: &str = "dfkmcdjbegohbdlnanbcppohdhhcmmpe";
/// launchd label / systemd unit / Windows Run-key value for the background daemon.
const SERVICE: &str = "ai.bsa.mid";

/// A Chromium-family browser and where it looks for native-messaging hosts: a directory under
/// the per-user config root on macOS and Linux, a registry key on Windows.
struct Browser {
    name: &'static str,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    mac: &'static str,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    linux: &'static str,
    #[cfg_attr(not(windows), allow(dead_code))]
    windows: &'static str,
}

const BROWSERS: &[Browser] = &[
    Browser {
        name: "Google Chrome",
        mac: "Google/Chrome",
        linux: "google-chrome",
        windows: r"Software\Google\Chrome",
    },
    Browser {
        name: "Microsoft Edge",
        mac: "Microsoft Edge",
        linux: "microsoft-edge",
        windows: r"Software\Microsoft\Edge",
    },
    Browser {
        name: "Chromium",
        mac: "Chromium",
        linux: "chromium",
        windows: r"Software\Chromium",
    },
    Browser {
        name: "Brave",
        mac: "BraveSoftware/Brave-Browser",
        linux: "BraveSoftware/Brave-Browser",
        windows: r"Software\BraveSoftware\Brave-Browser",
    },
];

/// The host manifest browsers read. `path` points straight at the `mid` binary: browsers
/// launch it with the calling extension's origin as the first argument, which `mid` recognises
/// (see `main`), so no wrapper script is needed on any OS.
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

// ---- browser integration ----

/// Each installed browser's `NativeMessagingHosts/ai.bsa.mid.json` path (macOS, Linux).
#[cfg(not(windows))]
fn host_manifest_paths() -> Vec<(&'static str, PathBuf)> {
    let Some(root) = dirs::config_dir() else {
        return Vec::new();
    };
    BROWSERS
        .iter()
        .map(|b| {
            (
                b.name,
                root.join(if cfg!(target_os = "macos") {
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
    let manifest = host_manifest(&exe);
    #[cfg(not(windows))]
    {
        let targets = host_manifest_paths();
        if targets.is_empty() {
            bail!("no supported browser found (Chrome, Edge, Chromium or Brave)");
        }
        for (name, path) in targets {
            std::fs::create_dir_all(path.parent().expect("manifest path has a parent"))?;
            std::fs::write(&path, &manifest)?;
            println!("registered with {name}: {}", path.display());
        }
    }
    #[cfg(windows)]
    {
        // Windows browsers find the manifest through a per-user registry key.
        let path = crate::data_dir()
            .join("mid")
            .join(format!("{HOST_NAME}.json"));
        std::fs::create_dir_all(path.parent().expect("manifest path has a parent"))?;
        std::fs::write(&path, &manifest)?;
        for b in BROWSERS {
            let key = format!(r"HKCU\{}\NativeMessagingHosts\{HOST_NAME}", b.windows);
            run(
                "reg",
                &[
                    "add",
                    &key,
                    "/ve",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &path.to_string_lossy(),
                    "/f",
                ],
            )?;
            println!("registered with {}", b.name);
        }
    }
    println!("extension id: {EXTENSION_ID} (load the unpacked `extension/` folder)");
    Ok(())
}

/// Undo [`install_browser`].
pub fn uninstall_browser() -> Result<()> {
    #[cfg(not(windows))]
    for (name, path) in host_manifest_paths() {
        if std::fs::remove_file(&path).is_ok() {
            println!("unregistered from {name}");
        }
    }
    #[cfg(windows)]
    for b in BROWSERS {
        let key = format!(r"HKCU\{}\NativeMessagingHosts\{HOST_NAME}", b.windows);
        if run("reg", &["delete", &key, "/f"]).is_ok() {
            println!("unregistered from {}", b.name);
        }
    }
    Ok(())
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
}
