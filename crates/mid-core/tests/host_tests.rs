//! Integration tests for the host (what the desktop app and `mid daemon` both run): IPC
//! control, the capture trust boundary, quarantine-until-accepted, and resume across restarts.

mod common;

use common::{make_body, start, Route};
use mid_core::host::{Host, Stop};
use mid_core::ipc::{self, IpcInfo};
use mid_core::manager::{DownloadEntry, DownloadStatus};
use mid_core::nmh::{CaptureRequest, HostMessage, HostReply};
use mid_core::safety::Verdict;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn route(body: Vec<u8>, name: &str, throttle: Option<(usize, u64)>) -> Route {
    Route {
        body: Arc::new(body),
        content_type: "application/octet-stream".into(),
        content_disposition: Some(format!(r#"attachment; filename="{name}""#)),
        etag: Some("v1".into()),
        supports_range: true,
        throttle,
    }
}

fn capture(url: String, filename: Option<&str>) -> HostMessage {
    HostMessage::Capture(CaptureRequest {
        url,
        filename: filename.map(String::from),
        referrer: None,
        cookies: None,
        user_agent: None,
        quality: Default::default(),
        verify: false,
        expect_size: None,
    })
}

/// Open a host on `data`, downloading into `out`, with its IPC endpoint up.
fn open(data: &Path, out: &Path) -> (Arc<Host>, IpcInfo) {
    let host = Host::open(data, out.to_path_buf(), true).unwrap();
    host.serve_ipc().unwrap();
    let info = ipc::read_info(&ipc::ipc_path(data)).unwrap();
    (host, info)
}

/// The IPC client is blocking; keep it off the async test thread.
async fn send(info: &IpcInfo, msg: HostMessage) -> HostReply {
    let info = info.clone();
    tokio::task::spawn_blocking(move || ipc::send(&info, &msg).unwrap())
        .await
        .unwrap()
}

async fn wait_for(host: &Host, id: u64, status: DownloadStatus) -> DownloadEntry {
    for _ in 0..400 {
        match host.manager.get(id) {
            Some(e) if e.status == status => return e,
            _ => tokio::time::sleep(Duration::from_millis(15)).await,
        }
    }
    panic!("#{id} never reached {status:?}: {:?}", host.manager.get(id));
}

#[tokio::test(flavor = "multi_thread")]
async fn ipc_capture_downloads_and_shutdown_stops_the_host() {
    let body = make_body(20_000);
    let served = body.clone();
    let server = start(move |_| Some(route(served.clone(), "payload.bin", None)));
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, info) = open(data.path(), out.path());

    assert_eq!(
        send(&info, HostMessage::Ping { browser: None }).await,
        HostReply::Pong
    );
    assert!(ipc::is_alive(&ipc::ipc_path(data.path())));

    // Trust boundary: a non-fetchable URL is refused, and a hostile filename cannot leave the
    // download directory.
    let refused = send(&info, capture("file:///etc/passwd".into(), None)).await;
    assert!(matches!(refused, HostReply::Error { .. }), "{refused:?}");
    let url = format!("{}/payload.bin", server.base_url());
    let queued = send(&info, capture(url, Some("../../escaped.bin"))).await;
    assert_eq!(queued, HostReply::ok("queued #1"));
    let done = wait_for(&host, 1, DownloadStatus::Completed).await;
    assert_eq!(
        done.path.as_deref(),
        Some(out.path().join("escaped.bin").as_path())
    );
    assert_eq!(std::fs::read(out.path().join("escaped.bin")).unwrap(), body);

    let listed = send(&info, HostMessage::List).await;
    assert!(matches!(listed, HostReply::Downloads { downloads } if downloads.len() == 1));

    assert_eq!(
        send(&info, HostMessage::Shutdown).await,
        HostReply::ok("shutting down")
    );
    assert_eq!(host.stopped().await, Stop::Shutdown);
    host.close().await;
    assert!(
        !ipc::ipc_path(data.path()).exists(),
        "rendezvous withdrawn on close"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn disguised_executable_is_quarantined_until_accepted() {
    // A Windows executable served as "invoice.pdf".
    let mut body = vec![0u8; 0x44];
    body[..2].copy_from_slice(b"MZ");
    body[0x3c] = 0x40; // offset of the PE signature
    body[0x40..].copy_from_slice(b"PE\0\0");
    body.extend(make_body(5_000));
    let served = body.clone();
    let server = start(move |_| Some(route(served.clone(), "invoice.pdf", None)));
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, info) = open(data.path(), out.path());

    send(
        &info,
        capture(format!("{}/invoice.pdf", server.base_url()), None),
    )
    .await;
    let held = wait_for(&host, 1, DownloadStatus::Quarantined).await;
    let report = held.safety.expect("a quarantined entry carries its report");
    assert_eq!(report.verdict, Verdict::Suspicious);
    assert!(
        report.reasons[0].contains("Windows executable"),
        "{:?}",
        report.reasons
    );

    // Held under the quarantine name only — never visible as invoice.pdf.
    let dest = out.path().join("invoice.pdf");
    assert_eq!(
        held.path.as_deref(),
        Some(out.path().join("invoice.pdf.quarantined").as_path())
    );
    assert!(held.path.unwrap().exists() && !dest.exists());

    // It survives a save/load as quarantined (not resumed, not completed).
    host.save();
    let reloaded = mid_core::store::Store::load(&mid_core::store::store_path(data.path())).unwrap();
    assert_eq!(reloaded.downloads[0].status, DownloadStatus::Quarantined);
    assert!(reloaded.interrupted.is_empty());

    // The user accepts: the file gets its real name and the entry completes.
    let reply = send(
        &info,
        HostMessage::Accept {
            id: 1,
            force: false,
        },
    )
    .await;
    assert!(matches!(reply, HostReply::Ok { .. }), "{reply:?}");
    assert_eq!(
        host.manager.get(1).unwrap().status,
        DownloadStatus::Completed
    );
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    assert!(!out.path().join("invoice.pdf.quarantined").exists());

    // Accepting twice is an error, not a second rename.
    let again = send(
        &info,
        HostMessage::Accept {
            id: 1,
            force: false,
        },
    )
    .await;
    assert!(matches!(again, HostReply::Error { .. }));
    host.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn in_flight_download_resumes_in_the_next_host() {
    let body = make_body(400_000);
    let served = body.clone();
    // 8 KiB every 10 ms (a file this small uses one connection): the transfer takes about
    // half a second, so closing the host 150 ms in always catches it mid-flight.
    let server = start(move |_| Some(route(served.clone(), "big.bin", Some((8192, 10)))));
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());

    let (first, info) = open(data.path(), out.path());
    send(
        &info,
        capture(format!("{}/big.bin", server.base_url()), None),
    )
    .await;
    wait_for(&first, 1, DownloadStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    first.close().await;
    assert!(
        !out.path().join("big.bin").exists(),
        "must still be partial"
    );
    assert!(out.path().join("big.bin.part").exists());

    // A new host on the same data dir picks the download up without being asked.
    let (second, _) = open(data.path(), out.path());
    wait_for(&second, 1, DownloadStatus::Completed).await;
    assert_eq!(std::fs::read(out.path().join("big.bin")).unwrap(), body);
    second.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_daemon_yields_to_the_desktop_app() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let app = Host::open(data.path(), out.path().to_path_buf(), false).unwrap();
    assert!(matches!(
        app.handle(HostMessage::Yield),
        HostReply::Error { .. }
    ));
    app.close().await; // one host per data directory

    let daemon = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    assert_eq!(daemon.handle(HostMessage::Yield), HostReply::ok("yielding"));
    assert_eq!(daemon.stopped().await, Stop::Yield);
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_app_takes_over_from_a_daemon_but_not_from_another_app() {
    let take_over = |dir: std::path::PathBuf| async move {
        tokio::task::spawn_blocking(move || Host::take_over(&dir))
            .await
            .unwrap()
    };
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert!(
        take_over(data.path().into()).await,
        "nothing running: go ahead"
    );

    // A daemon is serving: the app asks it to yield, and it does.
    let (daemon, _) = open(data.path(), out.path());
    let closer = {
        let daemon = daemon.clone();
        tokio::spawn(async move {
            assert_eq!(daemon.stopped().await, Stop::Yield);
            daemon.close().await;
        })
    };
    assert!(take_over(data.path().into()).await);
    closer.await.unwrap();
    assert!(!ipc::is_alive(&ipc::ipc_path(data.path())));

    // Another desktop app (never yields) is serving: the newcomer must back off.
    let app = Host::open(data.path(), out.path().to_path_buf(), false).unwrap();
    app.serve_ipc().unwrap();
    assert!(!take_over(data.path().into()).await);
    app.close().await;
}

/// Handing a browser download over to mid is only accepted when mid reaches the same file.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_download_is_taken_over_only_if_mid_can_fetch_the_same_file() {
    let body = make_body(50_000);
    let served = body.clone();
    let server = start(move |path| match path {
        "/file.zip" => Some(route(served.clone(), "file.zip", None)),
        // What a site answers when the request lacks the browser's login cookies.
        "/account/export.zip" => Some(Route {
            content_type: "text/html".into(),
            content_disposition: None,
            ..route(b"<html>please sign in</html>".to_vec(), "x", None)
        }),
        _ => None,
    });
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, info) = open(data.path(), out.path());
    let offer = |path: &str, expect_size: Option<u64>| {
        HostMessage::Capture(CaptureRequest {
            url: format!("{}{path}", server.base_url()),
            filename: None,
            referrer: None,
            cookies: None,
            user_agent: None,
            quality: Default::default(),
            verify: true,
            expect_size,
        })
    };

    // Same file, same size: accepted and downloaded.
    assert_eq!(
        send(&info, offer("/file.zip", Some(50_000))).await,
        HostReply::ok("queued #1")
    );
    wait_for(&host, 1, DownloadStatus::Completed).await;

    // Refused — and nothing is queued — when mid would get something else.
    for (path, size, why) in [
        ("/account/export.zip", Some(9_000_000), "web page"), // a login page
        ("/file.zip", Some(777), "different file"),           // not the bytes the browser has
        ("/missing.zip", None, "could not reach"),            // an error
    ] {
        match send(&info, offer(path, size)).await {
            HostReply::Error { message } => {
                assert!(
                    message.contains(why) && message.ends_with("left to the browser"),
                    "{message}"
                )
            }
            other => panic!("{path}: expected a refusal, got {other:?}"),
        }
    }
    assert_eq!(
        host.manager.list().len(),
        1,
        "refused offers leave no entry behind"
    );
    host.close().await;
}

/// A file server that, like many media CDNs and logged-in sites, only serves a request that
/// looks like it came from the browser session that found the link.
fn gated_server(body: &'static [u8]) -> String {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            while reader.read_line(&mut head).is_ok_and(|n| n > 2) {}
            let head = head.to_ascii_lowercase();
            let allowed = head.contains("referer: https://site.example/watch")
                && head.contains("cookie: session=abc123")
                && head.contains("user-agent: testbrowser/9");
            let mut stream = stream;
            let _ = if allowed {
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                    .and_then(|_| stream.write_all(body))
            } else {
                stream.write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
            };
        }
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capture_is_fetched_the_way_the_browser_would_fetch_it() {
    let base = gated_server(b"the clip only a logged-in browser may fetch");
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, info) = open(data.path(), out.path());
    let offer = |name: &str, with_context: bool| {
        let context = |v: &str| with_context.then(|| v.to_string());
        HostMessage::Capture(CaptureRequest {
            url: format!("{base}/{name}"),
            filename: None,
            referrer: context("https://site.example/watch"),
            cookies: context("session=abc123"),
            user_agent: context("TestBrowser/9"),
            quality: Default::default(),
            verify: false,
            expect_size: None,
        })
    };

    // Without the browser's context the server refuses, as it refuses any outsider.
    send(&info, offer("bare.mp4", false)).await;
    let refused = wait_for(&host, 1, DownloadStatus::Failed).await;
    assert!(refused.error.unwrap_or_default().contains("403"));

    // With it, mid gets the file.
    send(&info, offer("clip.mp4", true)).await;
    wait_for(&host, 2, DownloadStatus::Completed).await;
    assert_eq!(
        std::fs::read(out.path().join("clip.mp4")).unwrap(),
        b"the clip only a logged-in browser may fetch"
    );

    // Cookies are credentials: they are used, never written to disk.
    host.save();
    let stored = std::fs::read_to_string(mid_core::store::store_path(data.path())).unwrap();
    assert!(
        stored.contains("site.example/watch"),
        "the page address is kept for resuming"
    );
    assert!(!stored.contains("abc123"), "cookies must not be persisted");
    host.close().await;
}

/// A stand-in for yt-dlp: describes one video (a page title meant to trick output templates for
/// addresses containing "hostile"), "fetches" it in two tracks, and records how it
/// was called. Addresses containing "slow" hang while fetching; "broken" ones fail.
#[cfg(unix)]
fn fake_video_tool(data: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let dir = data.join("mid/bin");
    std::fs::create_dir_all(&dir).unwrap();
    let script = r#"#!/bin/sh
echo "$@" >> "$(dirname "$0")/calls"
for last; do :; done
case "$*" in
  *" -J "*)
    case "$last" in *broken*) echo "ERROR: [site] x: Video unavailable" >&2; exit 1;; esac
    title='A film: part 1/2'
    case "$last" in *hostile*) title='50%(id)s off $HOME ~';; esac
    printf '{"title":"%s","ext":"mp4","filesize":30,"webpage_url":"%s"}\n' "$title" "$last" ;;
  *)
    echo "MID 10"; echo "MID 20"; echo "MID 4"; echo "MID 10"
    # The address is not on the fetch command line; it is in the description yt-dlp is handed.
    if grep -q slow info.json; then echo partial > media.mp4.part; sleep 60; fi
    printf 'joined picture and sound bytes' > media.mp4 ;;
esac
"#;
    let path = dir.join("yt-dlp");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_video_page_is_downloaded_through_the_video_tool() {
    let page = |html: &str| Route {
        content_type: "text/html".into(),
        content_disposition: None,
        supports_range: false,
        ..route(html.as_bytes().to_vec(), "x", None)
    };
    let server = start(move |_| Some(page("<html>a player, and no file to link to</html>")));
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fake_video_tool(data.path());
    let (host, info) = open(data.path(), out.path());
    let base = server.base_url();

    // YouTube goes straight to the tool; an ordinary page gets there once it yields no file.
    for (id, url, name) in [
        (
            1,
            "https://www.youtube.com/watch?v=abc".to_string(),
            "A film part 1-2.mp4",
        ),
        (2, format!("{base}/watch"), "A film part 1-2 (1).mp4"),
    ] {
        send(&info, capture(url, None)).await;
        let done = wait_for(&host, id, DownloadStatus::Completed).await;
        assert_eq!(done.filename, name);
        assert_eq!(
            std::fs::read(out.path().join(name)).unwrap(),
            b"joined picture and sound bytes"
        );
        assert_eq!(
            (done.size, done.downloaded),
            (Some(30), 30),
            "both tracks are counted"
        );
        assert!(
            !out.path().join(format!("{name}.part")).exists(),
            "working directory removed"
        );
    }
    // The address is passed after `--`, so it can never be read as an option.
    let calls = std::fs::read_to_string(data.path().join("mid/bin/calls")).unwrap();
    assert!(
        calls.contains("-- https://www.youtube.com/watch?v=abc"),
        "{calls}"
    );

    // A page chooses its own title: template and shell-like characters stay plain text.
    send(&info, capture("https://youtu.be/hostile".into(), None)).await;
    let done = wait_for(&host, 3, DownloadStatus::Completed).await;
    assert_eq!(done.filename, "50%(id)s off $HOME ~.mp4");
    assert!(out.path().join("50%(id)s off $HOME ~.mp4").exists());

    // Its own words on failure; a page with neither file nor video keeps the plain message.
    send(&info, capture("https://youtu.be/broken".into(), None)).await;
    let failed = wait_for(&host, 4, DownloadStatus::Failed)
        .await
        .error
        .unwrap();
    assert!(failed.contains("Video unavailable"), "{failed}");
    send(&info, capture(format!("{base}/broken"), None)).await;
    let failed = wait_for(&host, 5, DownloadStatus::Failed)
        .await
        .error
        .unwrap();
    assert!(failed.contains("links to no downloadable file"), "{failed}");

    // Pausing stops the tool and everything it started, and keeps what it had; deleting
    // removes that too.
    send(&info, capture("https://youtu.be/slow".into(), Some("slow"))).await;
    let work = out.path().join("slow.mp4.part");
    for _ in 0..200 {
        if work.join("media.mp4.part").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(host.manager.pause(6));
    let marker = out.path().to_str().unwrap().to_string();
    let running = || {
        let ps = std::process::Command::new("ps")
            .args(["-axo", "command"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&ps.stdout)
            .lines()
            .any(|l| l.contains("yt-dlp") && l.contains(&marker))
    };
    for _ in 0..200 {
        if !running() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!running(), "the tool must not keep running after a pause");
    assert!(
        work.join("media.mp4.part").exists(),
        "partial data is kept for resuming"
    );
    assert_eq!(host.manager.get(6).unwrap().status, DownloadStatus::Paused);
    assert!(host.manager.remove(6, true));
    assert!(!work.exists());
    host.close().await;
}

/// Video downloads go through the same proxy as everything else.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn video_downloads_use_the_configured_proxy() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fake_video_tool(data.path());
    let mut store = mid_core::store::Store::default();
    store.settings.client.proxy = Some("http://127.0.0.1:9".into());
    store
        .save(&mid_core::store::store_path(data.path()))
        .unwrap();
    let (host, info) = open(data.path(), out.path());
    send(
        &info,
        capture("https://www.youtube.com/watch?v=abc".into(), None),
    )
    .await;
    wait_for(&host, 1, DownloadStatus::Completed).await;
    let calls = std::fs::read_to_string(data.path().join("mid/bin/calls")).unwrap();
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(
        calls
            .lines()
            .all(|l| l.contains("--proxy http://127.0.0.1:9")),
        "{calls}"
    );
    host.close().await;
}

// ---- which browsers' extensions checked in (drives the app's "Connect your browser" card) ----

fn ping(browser: Option<&str>) -> HostMessage {
    HostMessage::Ping {
        browser: browser.map(String::from),
    }
}

fn browser_capture() -> HostMessage {
    let HostMessage::Capture(mut req) = capture("file:///not-fetchable".into(), None) else {
        unreachable!()
    };
    req.user_agent = Some("Mozilla/5.0 Chrome/131".into());
    HostMessage::Capture(req)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ping_with_a_browser_is_remembered_across_restarts() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let host = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    assert_eq!(host.handle(ping(Some("edge"))), HostReply::Pong);
    assert_eq!(host.extensions_seen(), ["edge"]);
    drop(host);
    let again = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    assert_eq!(again.extensions_seen(), ["edge"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_browser_names_are_not_stored_verbatim() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let host = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    host.handle(ping(Some(&"x".repeat(500))));
    assert_eq!(host.extensions_seen(), ["browser"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_capture_counts_as_checked_in() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let host = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    host.handle(ping(None)); // the CLI's liveness check
    host.handle(capture("file:///not-fetchable".into(), None)); // the CLI: no user agent
    assert!(host.extensions_seen().is_empty());
    host.handle(browser_capture()); // an extension from before pings existed
    assert_eq!(host.extensions_seen(), ["browser"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_generic_entry_gives_way_to_a_named_browser() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let host = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    host.handle(browser_capture());
    host.handle(ping(Some("brave")));
    assert_eq!(host.extensions_seen(), ["brave"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_host_on_the_same_data_is_refused_until_the_first_closes() {
    // Two downloads captured while mid is closed each start mid: only one may serve.
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = Host::open(data.path(), out.path().to_path_buf(), false).unwrap();
    let second = Host::open(data.path(), out.path().to_path_buf(), false);
    assert!(
        matches!(second, Err(mid_core::Error::AlreadyRunning)),
        "a second host opened on live data"
    );
    first.close().await;
    Host::open(data.path(), out.path().to_path_buf(), false).expect("free once the first closed");
}

/// A lock let go a moment after mid looks (a child process another thread was starting still
/// held a copy of it) is waited for, not taken for a running mid.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_lock_held_for_a_moment_is_waited_for() {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir_all(data.path().join("mid")).unwrap();
    let held = std::fs::File::create(data.path().join("mid/host.lock")).unwrap();
    // SAFETY: a valid descriptor, owned by `held` for the whole call.
    assert_eq!(unsafe { flock(held.as_raw_fd(), 2 | 4) }, 0); // LOCK_EX | LOCK_NB
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(held);
    });
    let host = Host::open(data.path(), out.path().to_path_buf(), false).expect("waited for it");
    host.close().await;
}

/// The extension's popup teaches mid a file type; it joins the user's rules, on disk, where the
/// browser bridge reads them.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_type_added_from_the_browser_is_kept() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (host, info) = open(data.path(), out.path());
    let take = |ext: &str| HostMessage::TakeType { ext: ext.into() };
    assert!(matches!(
        send(&info, take(".PSD")).await,
        HostReply::Ok { .. }
    ));
    assert!(matches!(
        send(&info, take("../evil")).await,
        HostReply::Error { .. }
    ));
    assert_eq!(host.settings.lock().unwrap().capture.types, ["psd"]);
    let stored = mid_core::store::Store::load(&mid_core::store::store_path(data.path())).unwrap();
    assert_eq!(stored.settings.capture.types, ["psd"]);
    host.close().await;
}

/// A second launch of the app asks the running one to show itself; a daemon has no window.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_launch_shows_the_running_app() {
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let app = Host::open(data.path(), out.path().to_path_buf(), false).unwrap();
    app.serve_ipc().unwrap();
    let info = ipc::read_info(&ipc::ipc_path(data.path())).unwrap();
    // The request may arrive before anyone waits for it; it must not be lost.
    assert!(matches!(
        send(&info, HostMessage::Show).await,
        HostReply::Ok { .. }
    ));
    tokio::time::timeout(Duration::from_secs(2), app.show_requested())
        .await
        .expect("the app was asked to show its window");
    app.close().await;

    let (daemon, info) = open(data.path(), out.path());
    assert!(matches!(
        send(&info, HostMessage::Show).await,
        HostReply::Error { .. }
    ));
    daemon.close().await;
}
