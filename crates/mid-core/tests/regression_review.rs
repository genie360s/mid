//! Regression tests for defects found in the pre-release review of the manager, host, media
//! grabber and safety screen. Each asserts the correct behaviour and failed before its fix.

mod common;

use common::{make_body, start, Route};
use mid_core::download::{DownloadOptions, Downloader};
use mid_core::host::Host;
use mid_core::manager::{DownloadEntry, DownloadStatus, Manager};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn route(body: Vec<u8>, throttle: Option<(usize, u64)>) -> Route {
    Route {
        body: Arc::new(body),
        content_type: "application/octet-stream".into(),
        content_disposition: None,
        etag: Some("v1".into()),
        supports_range: true,
        throttle,
    }
}

fn opts(dir: &Path) -> DownloadOptions {
    DownloadOptions {
        connections: 2,
        output_dir: dir.to_path_buf(),
        overwrite: true,
        ..Default::default()
    }
}

async fn wait_for(mgr: &Manager, id: u64, status: DownloadStatus) -> DownloadEntry {
    for _ in 0..600 {
        match mgr.get(id) {
            Some(e) if e.status == status => return e,
            _ => tokio::time::sleep(Duration::from_millis(15)).await,
        }
    }
    panic!("#{id} never reached {status:?}: {:?}", mgr.get(id));
}

/// Deleting an entry that never claimed a file must not touch a same-named download's files.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_failed_entry_leaves_its_namesake_alone() {
    let body = make_body(300_000);
    let served = body.clone();
    let server =
        start(move |p| (p == "/a/big.bin").then(|| route(served.clone(), Some((4096, 10)))));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);

    let running = mgr.add(format!("{}/a/big.bin", server.base_url()), opts(dir.path()));
    wait_for(&mgr, running, DownloadStatus::Downloading).await;
    // Same file name, dead link: fails at the probe, before it ever had a file of its own.
    let dead = mgr.add(format!("{}/b/big.bin", server.base_url()), opts(dir.path()));
    let failed = wait_for(&mgr, dead, DownloadStatus::Failed).await;
    assert!(!failed.named);

    assert!(mgr.remove(dead, true));
    assert!(
        dir.path().join("big.bin.part").exists(),
        "the running download's partial file survives"
    );
    wait_for(&mgr, running, DownloadStatus::Completed).await;
    assert_eq!(std::fs::read(dir.path().join("big.bin")).unwrap(), body);
}

/// A first probe that fails and is retried must still get a free name, and a server-chosen
/// name must not land on mid's working files for another download.
#[tokio::test(flavor = "multi_thread")]
async fn names_stay_safe_after_a_probe_retry_and_for_reserved_suffixes() {
    let body = make_body(20_000);
    let (served, first) = (body.clone(), Arc::new(AtomicBool::new(true)));
    let server = start(move |p| match p {
        // Refuse the very first request, then behave.
        "/report.pdf" if first.swap(false, Ordering::SeqCst) => None,
        _ => Some(route(served.clone(), None)),
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("report.pdf"), b"mine").unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    mgr.set_retries(2);

    let id = mgr.add(
        format!("{}/report.pdf", server.base_url()),
        opts(dir.path()),
    );
    let done = wait_for(&mgr, id, DownloadStatus::Completed).await;
    assert_eq!(done.filename, "report (1).pdf");
    assert_eq!(
        std::fs::read(dir.path().join("report.pdf")).unwrap(),
        b"mine"
    );

    for reserved in ["setup.sh.quarantined", "movie.mp4.part", "data.zip.MID"] {
        let id = mgr.add(
            format!("{}/{reserved}", server.base_url()),
            opts(dir.path()),
        );
        let done = wait_for(&mgr, id, DownloadStatus::Completed).await;
        assert_eq!(
            done.filename,
            format!("{reserved}_"),
            "reserved suffix must be defused"
        );
    }
}

/// The claimed name is on disk before a crash can make the next host pick the original name
/// (and overwrite the user's file).
#[tokio::test(flavor = "multi_thread")]
async fn claimed_name_is_persisted_as_soon_as_it_is_chosen() {
    let body = make_body(400_000);
    let served = body.clone();
    let server = start(move |_| Some(route(served.clone(), Some((2048, 20)))));
    let (data, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(out.path().join("a.bin"), b"mine").unwrap();

    let host = Host::open(data.path(), out.path().to_path_buf(), true).unwrap();
    let id = host.add(
        format!("{}/a.bin", server.base_url()),
        None,
        None,
        None,
        Default::default(),
    );
    wait_for(&host.manager, id, DownloadStatus::Downloading).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // What a host started after a crash would read — no clean shutdown has happened.
    let store = mid_core::store::Store::load(&mid_core::store::store_path(data.path())).unwrap();
    let saved = &store.downloads[0];
    assert!(saved.named && saved.filename == "a (1).bin", "{saved:?}");
    assert_eq!(saved.filename_override.as_deref(), Some("a (1).bin"));
    host.close().await;
    assert_eq!(std::fs::read(out.path().join("a.bin")).unwrap(), b"mine");
}

/// Grabbing two streams with the same manifest name must not destroy the first.
#[tokio::test(flavor = "multi_thread")]
async fn media_grab_refuses_to_replace_an_existing_file() {
    let server = start(|p| {
        let text = match p {
            "/one/index.m3u8" | "/two/index.m3u8" => {
                "#EXTM3U\n#EXTINF:1,\nseg.ts\n#EXT-X-ENDLIST\n"
            }
            "/one/seg.ts" => "EPISODE-ONE",
            "/two/seg.ts" => "EPISODE-TWO",
            _ => return None,
        };
        Some(Route {
            supports_range: false,
            ..route(text.as_bytes().to_vec(), None)
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("index.m3u8");
    let dl = Downloader::new().unwrap();
    let grab = |show: &str| {
        let url = format!("{}/{show}/index.m3u8", server.base_url());
        let (dl, dest) = (dl.clone(), dest.clone());
        async move { dl.grab_media(&url, &dest, &Default::default(), None).await }
    };
    grab("one").await.unwrap();
    assert!(
        grab("two").await.is_err(),
        "the second grab must not overwrite the first"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"EPISODE-ONE");
}

/// A server that accepts a connection and then says nothing must not hold a download slot
/// once the user pauses that download.
#[tokio::test(flavor = "multi_thread")]
async fn pausing_a_download_stuck_on_a_silent_server_frees_its_slot() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    // Accept and hold connections open without ever replying.
    std::thread::spawn(move || {
        let held: Vec<_> = silent.incoming().take(4).collect();
        std::thread::sleep(Duration::from_secs(30));
        drop(held);
    });
    let body = make_body(10_000);
    let served = body.clone();
    let server = start(move |_| Some(route(served.clone(), None)));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 1); // a single slot

    let stuck = mgr.add(format!("ftp://127.0.0.1:{port}/file.bin"), opts(dir.path()));
    wait_for(&mgr, stuck, DownloadStatus::Probing).await;
    let healthy = mgr.add(format!("{}/ok.bin", server.base_url()), opts(dir.path()));
    assert!(mgr.pause(stuck));
    wait_for(&mgr, healthy, DownloadStatus::Completed).await;
    assert_eq!(mgr.get(stuck).unwrap().status, DownloadStatus::Paused);
}

/// The resume sidecar must outlive the scan: if the process dies while a scanner is running,
/// the finished transfer is not fetched again.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn sidecar_is_kept_until_the_scan_has_finished() {
    let body = make_body(100_000);
    let served = body.clone();
    let server = start(move |_| Some(route(served.clone(), None)));
    let dir = tempfile::tempdir().unwrap();
    let mut options = opts(dir.path());
    options.safety.scanner = Some(mid_core::safety::ScannerCommand {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "sleep 1".into()],
    });
    let url = format!("{}/slow-scan.bin", server.base_url());
    let download = tokio::spawn(async move {
        Downloader::new()
            .unwrap()
            .download(&url, &options, None)
            .await
    });

    let (part, sidecar) = (
        dir.path().join("slow-scan.bin.part"),
        dir.path().join("slow-scan.bin.mid"),
    );
    tokio::time::sleep(Duration::from_millis(500)).await; // transfer done, scanner still running
    assert!(
        part.exists(),
        "mid-scan: the transferred file is still under its working name"
    );
    let state = mid_core::resume::DownloadState::load(&sidecar).expect("mid-scan: sidecar present");
    assert!(
        state.is_complete(),
        "the sidecar must record the transfer as complete: {state:?}"
    );

    let path = download.await.unwrap().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert!(
        !part.exists() && !sidecar.exists(),
        "cleaned up after delivery"
    );
}

/// Pasting a download *page* downloads the file the page is for, not the page.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_page_resolves_to_the_file_it_offers() {
    let file = make_body(60_000);
    let served = file.clone();
    let page = |html: &str| Route {
        content_type: "text/html; charset=utf-8".into(),
        supports_range: false,
        etag: None,
        ..route(html.as_bytes().to_vec(), None)
    };
    let page_asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asks = page_asks.clone();
    let server = start(move |path| match path {
        "/files/pack.zip" | "/files/other.7z" => Some(route(served.clone(), None)),
        // Like a "thank you for downloading" page: site furniture plus one real file.
        "/download/thank-you" => Some(page({
            asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            r#"<html><link href="/style.css"><img src="/logo.png"><a href="/about">About</a>
               <a href="/files/pack.zip">download now</a></html>"#
        })),
        // A static page whose server honours the probe's byte range.
        "/download/static" => Some(Route {
            supports_range: true,
            ..page(r#"<a href="/files/other.7z">get it</a>"#)
        }),
        "/download/redirecting" => Some(page(
            r#"<html><meta http-equiv="refresh" content="2; url=/files/pack.zip"><a href="/files/other.7z">x</a></html>"#,
        )),
        "/download/all" => Some(page(
            r#"<a href="/files/pack.zip">a</a> <a href="/files/other.7z">b</a>"#,
        )),
        "/about" => Some(page("<html>nothing to download here</html>")),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    let add = |path: &str| mgr.add(format!("{}{path}", server.base_url()), opts(dir.path()));

    for (path, name) in [
        ("/download/thank-you", "pack.zip"),
        ("/download/redirecting", "pack (1).zip"),
        ("/download/static", "other.7z"),
    ] {
        let done = wait_for(&mgr, add(path), DownloadStatus::Completed).await;
        assert_eq!(done.filename, name, "{path}");
        assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), file);
    }
    let asked = page_asks.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        asked, 1,
        "the probe's answer is the page; it is not fetched again"
    );
    // Ambiguous or empty pages fail with a message that says what was found — never by
    // saving the HTML as if it were the download.
    for (path, why) in [
        ("/download/all", "2 downloadable files"),
        ("/about", "no downloadable file"),
    ] {
        let failed = wait_for(&mgr, add(path), DownloadStatus::Failed).await;
        assert!(
            failed.error.as_deref().unwrap_or("").contains(why),
            "{path}: {:?}",
            failed.error
        );
    }
    assert!(!dir.path().join("thank-you").exists() && !dir.path().join("about").exists());
}

/// A server that says it supports ranges when probed (`bytes=0-0` → 206) but answers real
/// ranged requests with the whole file (200) — seen on a large social network's media
/// servers. The download must still complete, byte-exact, as one stream.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_ignores_ranges_after_all_still_downloads() {
    use std::io::{BufRead, BufReader, Write};
    let body: &'static [u8] = Box::leak(make_body(3 * 1024 * 1024).into_boxed_slice());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while reader.read_line(&mut head).is_ok_and(|n| n > 2) {}
                let mut stream = stream;
                let probe = head.to_ascii_lowercase().contains("range: bytes=0-0");
                let _ = if probe {
                    write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/{}\r\nContent-Length: 1\r\nConnection: close\r\n\r\n", body.len())
                        .and_then(|_| stream.write_all(&body[..1]))
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .and_then(|_| stream.write_all(body))
                };
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let path = Downloader::new()
        .unwrap()
        .download(&format!("http://{addr}/clip.mp4"), &opts(dir.path()), None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), body);
    assert!(
        !dir.path().join("clip.mp4.mid").exists() && !dir.path().join("clip.mp4.part").exists()
    );
}
