//! Start the desktop app, hidden, when the user logs in: a per-user entry on every system,
//! no admin rights. (`mid service install` does the same for the windowless daemon.)

use crate::error::Result;
use std::path::{Path, PathBuf};

/// The argument that makes the app start in the tray, with no window.
pub const HIDDEN: &str = "--hidden";

/// The path that will still be mid at the next login, or `None` if this copy will not last.
/// A Linux AppImage runs from a folder mounted under /tmp and names its real file in `$APPIMAGE`
/// (`appdir` is that folder, `$APPDIR`); macOS runs a freshly downloaded app from a temporary
/// "translocated" copy. A login entry pointing there would break, or run whatever another user
/// puts at that path later.
pub fn lasting_exe(
    exe: &Path,
    appimage: Option<PathBuf>,
    appdir: Option<PathBuf>,
) -> Option<PathBuf> {
    // The variables are inherited, so they may describe another AppImage that started mid.
    let ours = appdir.is_some_and(|dir| !dir.as_os_str().is_empty() && exe.starts_with(dir));
    let lasting = appimage
        .filter(|_| ours)
        .unwrap_or_else(|| exe.to_path_buf());
    let temporary = is_temporary(&lasting);
    (lasting.has_root() && !temporary).then_some(lasting)
}

/// Compares the path as written and with links resolved: one folder can have two names (macOS's
/// /tmp is a link to /private/tmp).
fn is_temporary(path: &Path) -> bool {
    let both = |p: PathBuf| [p.canonicalize().unwrap_or_else(|_| p.clone()), p];
    let roots = [
        std::env::temp_dir(),
        "/tmp".into(),
        "/var/tmp".into(),
        "/private/tmp".into(),
        "/private/var/tmp".into(),
    ]
    .map(both)
    .concat();
    both(path.to_path_buf()).iter().any(|path| {
        roots.iter().any(|root| path.starts_with(root))
            || path.iter().any(|part| part == "AppTranslocation")
    })
}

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

    #[test]
    fn a_login_entry_never_points_at_a_temporary_copy() {
        let mounted = "/tmp/.mount_midAb12/usr/bin/mid-app";
        let lasting = |exe: &str, image: Option<&str>, dir: Option<&str>| {
            lasting_exe(Path::new(exe), image.map(Into::into), dir.map(Into::into))
        };
        let dir = Some("/tmp/.mount_midAb12");
        let image = Some("/home/a/mid.AppImage");
        assert_eq!(lasting(mounted, image, dir), image.map(PathBuf::from));
        assert_eq!(lasting(mounted, None, None), None);
        assert_eq!(lasting(mounted, Some("/tmp/mid.AppImage"), dir), None);
        assert_eq!(lasting(mounted, Some("mid.AppImage"), dir), None);
        let moved = "/private/var/folders/x/d/AppTranslocation/1/d/mid.app/Contents/MacOS/mid-app";
        assert_eq!(lasting(moved, None, None), None);
        for other_name in ["/private/tmp/mid-app", "/private/var/tmp/mid-app"] {
            assert_eq!(lasting(other_name, None, None), None);
        }
        let temp = tempfile::tempdir().unwrap();
        let resolved = temp.path().canonicalize().unwrap().join("mid-app");
        assert_eq!(lasting_exe(&resolved, None, None), None);
        // Installed normally, even when another AppImage (a terminal, say) started it.
        let installed = "/usr/bin/mid-app";
        for (image, dir) in [(None, None), (image, dir), (image, Some(""))] {
            assert_eq!(lasting(installed, image, dir), Some(installed.into()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_hide_a_temporary_copy() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("mid-app");
        std::fs::write(&exe, "").unwrap();
        // Outside the temporary folders: the crate's own directory.
        let link = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".test-link-{}", std::process::id()));
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        let hidden = is_temporary(&link);
        std::fs::remove_file(&link).unwrap();
        assert!(hidden);
    }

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
