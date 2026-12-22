//! Start the desktop app, hidden, when the user logs in: a per-user entry on every system,
//! no admin rights. (`mid service install` does the same for the windowless daemon.)

use crate::error::Result;
use std::path::Path;
#[cfg(not(windows))]
use std::path::PathBuf;

/// The argument that makes the app start in the tray, with no window.
pub const HIDDEN: &str = "--hidden";

/// Windows: `HKCU\<RUN_KEY>\mid`. The uninstaller (`src-tauri/windows/hooks.nsh`) deletes it.
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "mid";

/// Make the app at `exe` start at login, or stop it from doing so. `config_dir` is the
/// per-user configuration directory (unused on Windows). Safe to repeat: it rewrites the entry
/// only if it changed, and a user who switched mid off in Task Manager keeps it off there.
#[cfg(windows)]
pub fn set(on: bool, exe: &Path, _config_dir: &Path) -> Result<()> {
    set_in(RUN_KEY, on, exe)
}

#[cfg(windows)]
fn set_in(key: &str, on: bool, exe: &Path) -> Result<()> {
    use crate::registry::{delete_value, read, write, Kind, Root};
    if !on {
        return Ok(delete_value(Root::CurrentUser, key, RUN_VALUE)?);
    }
    let command = format!("\"{}\" {HIDDEN}", exe.display());
    let current = read(Root::CurrentUser, key, Some(RUN_VALUE)).ok().flatten();
    if current.is_some_and(|(_, c)| c == command) {
        return Ok(());
    }
    Ok(write(
        Root::CurrentUser,
        key,
        RUN_VALUE,
        Kind::Sz,
        &command,
    )?)
}

#[cfg(not(windows))]
pub fn set(on: bool, exe: &Path, config_dir: &Path) -> Result<()> {
    let (path, text) = entry(exe, config_dir);
    if !on {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    if std::fs::read_to_string(&path).is_ok_and(|t| t == text) {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().expect("has a parent"))?;
    Ok(std::fs::write(&path, text)?)
}

/// macOS: a launch agent (`config_dir` is `~/Library/Application Support`).
#[cfg(target_os = "macos")]
fn entry(exe: &Path, config_dir: &Path) -> (PathBuf, String) {
    let exe = exe.to_string_lossy();
    let exe = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let library = config_dir.parent().unwrap_or(config_dir);
    let text = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>ai.bsa.mid.app</string>
  <key>ProgramArguments</key>
  <array><string>{exe}</string><string>{HIDDEN}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    );
    (library.join("LaunchAgents/ai.bsa.mid.app.plist"), text)
}

/// Elsewhere: an XDG autostart entry.
#[cfg(not(any(windows, target_os = "macos")))]
fn entry(exe: &Path, config_dir: &Path) -> (PathBuf, String) {
    // Inside the quotes the spec wants `\ " ` $` escaped, and a literal percent doubled.
    let mut quoted = String::new();
    for c in exe.to_string_lossy().chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"), // once for the quotes, once for the string value
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    let text = format!("[Desktop Entry]\nType=Application\nName=mid\nExec=\"{quoted}\" {HIDDEN}\n");
    (config_dir.join("autostart/mid.desktop"), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_login_entry_comes_and_goes() {
        use crate::registry::{delete_tree, read, Root};
        let key = format!(r"Software\mid-test-{}-autostart", std::process::id());
        let value = || {
            read(Root::CurrentUser, &key, Some(RUN_VALUE))
                .unwrap()
                .map(|(_, v)| v)
        };
        set_in(&key, false, Path::new("x")).unwrap(); // nothing to remove is fine
        for exe in [
            r"C:\Users\José B\mid\mid-app.exe",
            r"C:\elsewhere\mid-app.exe",
        ] {
            set_in(&key, true, Path::new(exe)).unwrap();
            set_in(&key, true, Path::new(exe)).unwrap();
            assert_eq!(value(), Some(format!("\"{exe}\" --hidden")), "follows mid");
        }
        set_in(&key, false, Path::new("x")).unwrap();
        let gone = value();
        delete_tree(Root::CurrentUser, &key).unwrap();
        assert_eq!(gone, None);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_login_entry_comes_and_goes() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        let exe = Path::new("/opt/my apps/mid-app");
        set(false, exe, &config).unwrap(); // nothing to remove is fine
        set(true, exe, &config).unwrap();
        let (path, text) = entry(exe, &config);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(text.contains("/opt/my apps/mid-app") && text.contains(HIDDEN));
        set(false, exe, &config).unwrap();
        assert!(!path.exists());
    }
}
