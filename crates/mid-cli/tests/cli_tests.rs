//! End-to-end tests of the real `mid` binary: the standalone commands, the quarantine flow,
//! the background daemon's whole lifecycle, and the native-messaging bridge a browser uses.
//! Every test runs against a private `MID_DATA_DIR`, so the user's own mid state is untouched.

#[path = "../../mid-core/tests/common/mod.rs"]
mod common;

use common::{make_body, start, Route, TestServer};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const EXTENSION_ORIGIN: &str = "chrome-extension://dfkmcdjbegohbdlnanbcppohdhhcmmpe/";

/// `mid`, pointed at a private data directory.
fn mid(data: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mid"));
    cmd.env("MID_DATA_DIR", data).stdin(Stdio::null());
    cmd
}

fn run(cmd: &mut Command) -> (i32, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = cmd.output().expect("mid runs");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    (status.code().unwrap_or(-1), text)
}

/// A minimal but real Windows-executable header ("MZ" … "PE\0\0") followed by filler.
fn fake_exe() -> Vec<u8> {
    let mut body = vec![0u8; 0x44];
    body[..2].copy_from_slice(b"MZ");
    body[0x3c] = 0x40;
    body[0x40..].copy_from_slice(b"PE\0\0");
    body.extend(make_body(4000));
    body
}

/// Serves `/clean.bin` (inert bytes) and `/invoice.pdf` (an executable in disguise).
fn server() -> (TestServer, Vec<u8>, Vec<u8>) {
    let (clean, exe) = (make_body(60_000), fake_exe());
    let (c, e) = (Arc::new(clean.clone()), Arc::new(exe.clone()));
    let server = start(move |path| {
        let body = match path {
            "/clean.bin" => c.clone(),
            "/invoice.pdf" => e.clone(),
            _ => return None,
        };
        Some(Route {
            body,
            content_type: "application/octet-stream".into(),
            content_disposition: None,
            etag: Some("v1".into()),
            supports_range: true,
            throttle: None,
        })
    });
    (server, clean, exe)
}

/// Poll until `check` holds (30 s limit, generous for slow CI machines).
fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn help_lists_every_command() {
    let (code, text) = run(mid(Path::new(".")).arg("--help"));
    assert_eq!(code, 0);
    for command in [
        "get", "probe", "grab", "spider", "verify", "scan", "accept", "daemon", "shutdown",
        "browser", "service", "add", "list", "pause", "resume", "stop",
    ] {
        assert!(
            text.contains(command),
            "--help does not mention `{command}`"
        );
    }
}

#[test]
fn remote_commands_explain_when_nothing_is_running() {
    let data = tempfile::tempdir().unwrap();
    let (code, text) = run(mid(data.path()).arg("list"));
    assert_ne!(code, 0);
    assert!(text.contains("mid is not running"), "{text}");
}

#[test]
fn get_delivers_clean_files_and_quarantines_a_disguised_executable() {
    let (server, clean, exe) = server();
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let get = |file: &str, extra: &[&str]| {
        let url = format!("{}/{file}", server.base_url());
        run(mid(data.path())
            .args(["get", &url, "-d"])
            .arg(out.path())
            .args(extra))
    };

    let (code, text) = get("clean.bin", &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(std::fs::read(out.path().join("clean.bin")).unwrap(), clean);

    // Not a terminal, so nobody can be asked: the file stays held and the exit code says so.
    let (code, text) = get("invoice.pdf", &[]);
    assert_eq!(code, 2, "{text}");
    assert!(
        text.contains("quarantined") && text.contains("Windows executable"),
        "{text}"
    );
    let held = out.path().join("invoice.pdf.quarantined");
    assert!(held.exists() && !out.path().join("invoice.pdf").exists());

    // `mid scan` agrees; `mid accept` releases it under its real name.
    let (code, text) = run(mid(data.path()).arg("scan").arg(&held));
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("Suspicious"), "{text}");
    let (code, text) = run(mid(data.path()).arg("accept").arg(&held));
    assert_eq!(code, 0, "{text}");
    assert_eq!(std::fs::read(out.path().join("invoice.pdf")).unwrap(), exe);
    assert!(!held.exists());

    // An honest file scans clean; and screening can be switched off explicitly.
    let (code, text) = run(mid(data.path())
        .arg("scan")
        .arg(out.path().join("clean.bin")));
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Clean"), "{text}");
    let (code, text) = get("invoice.pdf", &["--no-screen", "-o", "raw.pdf"]);
    assert_eq!(code, 0, "{text}");
    assert!(out.path().join("raw.pdf").exists());
}

/// Shuts the daemon down when the test ends, pass or fail.
struct Daemon(PathBuf);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = mid(&self.0).arg("shutdown").output();
    }
}

/// Start a detached daemon whose downloads go to `out` (via a pre-seeded settings store).
fn start_daemon(data: &Path, out: &Path) -> Daemon {
    let store = serde_json::json!({
        "version": 1, "downloads": [], "queues": [],
        "settings": {
            "max_concurrent": 4, "default_connections": 4, "speed_limit": 0, "retries": 0,
            "download_dir": out,
            "client": { "user_agent": null, "referrer": null, "cookies": null, "proxy": null, "headers": [], "auth": null },
        },
    });
    std::fs::create_dir_all(data.join("mid")).unwrap();
    std::fs::write(data.join("mid/store.json"), store.to_string()).unwrap();
    let (code, text) = run(mid(data).args(["daemon", "--detach"]));
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("running in the background"), "{text}");
    Daemon(data.to_path_buf())
}

/// Speak the browser's native-messaging protocol to `mid`: one framed request, one framed reply.
fn native_message(data: &Path, request: &str) -> serde_json::Value {
    let mut child = mid(data)
        .arg(EXTENSION_ORIGIN) // exactly how Chrome and Edge launch a host
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(&(request.len() as u32).to_le_bytes())
        .unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    drop(stdin); // EOF ends the host, as when the browser closes the port
    let mut reply = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut reply)
        .unwrap();
    assert!(child.wait().unwrap().success());
    let len = u32::from_le_bytes(reply[..4].try_into().unwrap()) as usize;
    assert_eq!(reply.len(), 4 + len, "exactly one framed reply");
    serde_json::from_slice(&reply[4..]).unwrap()
}

#[test]
fn daemon_serves_cli_and_browser_until_shut_down() {
    let (server, clean, exe) = server();
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());

    // With no host running, the browser bridge says so instead of hanging or crashing.
    let down = native_message(data.path(), r#"{"type":"ping"}"#);
    assert_eq!(down["type"], "error");

    let _daemon = start_daemon(data.path(), out.path());
    let (code, text) = run(mid(data.path()).args(["daemon", "--detach"]));
    assert!(
        code == 0 && text.contains("already running"),
        "a second start is a no-op: {text}"
    );

    // CLI → daemon: a clean download completes.
    let (code, text) =
        run(mid(data.path()).args(["add", &format!("{}/clean.bin", server.base_url())]));
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("queued #1"), "{text}");
    wait_until("clean.bin", || out.path().join("clean.bin").exists());
    assert_eq!(std::fs::read(out.path().join("clean.bin")).unwrap(), clean);

    // Browser → daemon, through the native-messaging bridge: the disguised executable is
    // downloaded but held in quarantine.
    let capture = format!(
        r#"{{"type":"capture","url":"{}/invoice.pdf"}}"#,
        server.base_url()
    );
    assert_eq!(native_message(data.path(), &capture)["type"], "ok");
    let held = out.path().join("invoice.pdf.quarantined");
    wait_until("the quarantined file", || held.exists());
    // The file is renamed a moment before the list entry changes status; wait for the entry.
    wait_until("the entry to show as quarantined", || {
        run(mid(data.path()).arg("list")).1.contains("quarantined")
    });
    let (_, listing) = run(mid(data.path()).arg("list"));
    assert!(
        listing.contains("completed") && listing.contains("quarantined"),
        "{listing}"
    );
    assert!(
        listing.contains("Windows executable"),
        "the reason is shown: {listing}"
    );
    assert!(!out.path().join("invoice.pdf").exists());

    // The bridge carries captures only: a web page's extension cannot drive the host.
    assert_eq!(
        native_message(data.path(), r#"{"type":"list"}"#)["type"],
        "error"
    );
    assert_eq!(
        native_message(data.path(), r#"{"type":"shutdown"}"#)["type"],
        "error"
    );

    // The user accepts the held file by id.
    let (code, text) = run(mid(data.path()).args(["accept", "2"]));
    assert_eq!(code, 0, "{text}");
    assert_eq!(std::fs::read(out.path().join("invoice.pdf")).unwrap(), exe);

    // Shutdown stops it and withdraws the rendezvous; state survives for the next start.
    let (code, _) = run(mid(data.path()).arg("shutdown"));
    assert_eq!(code, 0);
    wait_until("the daemon to exit", || {
        !data.path().join("mid/ipc.json").exists()
    });
    let (code, _) = run(mid(data.path()).arg("list"));
    assert_ne!(code, 0);
    let store = std::fs::read_to_string(data.path().join("mid/store.json")).unwrap();
    assert!(store.contains("clean.bin") && store.contains("invoice.pdf"));
}

/// A service manager's stop (SIGTERM) must end the daemon even if it arrives while the daemon
/// is handing over to the desktop app.
#[cfg(unix)]
#[test]
fn daemon_honours_sigterm_during_a_handover() {
    use mid_core::ipc;
    use mid_core::nmh::{HostMessage, HostReply};

    let data = tempfile::tempdir().unwrap();
    let mut daemon = mid(data.path())
        .arg("daemon")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let rendezvous = ipc::ipc_path(data.path());
    wait_until("the daemon to serve", || ipc::is_alive(&rendezvous));

    // The desktop app asks it to step aside (the app itself never shows up in this test).
    let info = ipc::read_info(&rendezvous).unwrap();
    assert_eq!(
        ipc::send(&info, &HostMessage::Yield).unwrap(),
        HostReply::ok("yielding")
    );
    std::thread::sleep(Duration::from_millis(700));

    let killed = Command::new("kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    wait_until("the daemon to exit", || {
        daemon.try_wait().unwrap().is_some()
    });
    assert!(
        daemon.wait().unwrap().success(),
        "a requested stop is a clean exit"
    );
}

/// Two downloads arriving while mid is closed start two daemons. The second must leave, or it
/// stands by forever and takes over after every `mid shutdown`.
#[test]
fn a_second_daemon_started_for_a_download_leaves() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = start_daemon(data.path(), out.path());
    let mut second = mid(data.path())
        .arg("daemon")
        .env(mid_core::browser::DAEMON_ON_DEMAND, "1") // as the browser bridge starts it
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the second daemon to leave", || {
        second.try_wait().unwrap().is_some()
    });
    assert!(second.wait().unwrap().success());
    drop(first);
}

/// `mid get` never resumes into, or deletes, a `.part` folder that is not its own attempt.
#[cfg(unix)]
#[test]
fn get_leaves_a_folder_that_is_not_its_own_alone() {
    use std::os::unix::fs::PermissionsExt;
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let bin = data.path().join("mid/bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A stand-in yt-dlp: one video called "clip"; fetching writes the file where it runs.
    let tool = bin.join("yt-dlp");
    std::fs::write(&tool, "#!/bin/sh\ncase \"$*\" in *\" -J \"*) echo '{\"title\":\"clip\",\"ext\":\"mp4\"}';; *) printf video > media.mp4;; esac\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Someone's own folder happens to have the working name.
    let theirs = out.path().join("clip.mp4.part");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::write(theirs.join("thesis.txt"), "keep me").unwrap();
    let get = || {
        run(mid(data.path())
            .args(["get", "https://youtu.be/x", "-d"])
            .arg(out.path()))
    };
    let (code, text) = get();
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("is in the way"), "{text}");
    assert_eq!(
        std::fs::read_to_string(theirs.join("thesis.txt")).unwrap(),
        "keep me"
    );

    // With it out of the way the download works, and its own working folder is cleaned up.
    std::fs::remove_dir_all(&theirs).unwrap();
    let (code, text) = get();
    assert_eq!(code, 0, "{text}");
    assert_eq!(
        std::fs::read(out.path().join("clip.mp4")).unwrap(),
        b"video"
    );
    assert!(!theirs.exists());
}
