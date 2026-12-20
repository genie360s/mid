//! Regression tests for engine defects found in review: each asserts the correct behaviour
//! and failed before its fix (stale/invalid sidecars, cancel on a stalled connection, non-ASCII
//! URLs, concurrent store saves).

mod common;

use common::{make_body, start, Route};
use mid_core::control::Control;
use mid_core::download::{DownloadOptions, Downloader};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn route(body: Arc<Vec<u8>>, range: bool, throttle: Option<(usize, u64)>) -> Route {
    Route {
        body,
        content_type: "application/octet-stream".into(),
        content_disposition: None,
        etag: Some("v1".into()),
        supports_range: range,
        throttle,
    }
}

fn first_diff(a: &[u8], b: &[u8]) -> Option<usize> {
    if a.len() != b.len() {
        return Some(a.len().min(b.len()));
    }
    a.iter().zip(b).position(|(x, y)| x != y)
}

/// R1: segmented pause -> one attempt where the server answers without ranges (single-stream
/// path truncates the .part but leaves the .mid) -> segmented resume adopts the stale sidecar.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r1_stale_sidecar_after_single_stream_attempt() {
    let body = Arc::new(make_body(200_000));
    let ranges = Arc::new(AtomicBool::new(true));
    let (b, r) = (body.clone(), ranges.clone());
    let srv = start(move |p| match p {
        "/f.bin" => Some(route(b.clone(), r.load(Ordering::SeqCst), Some((256, 5)))),
        _ => None,
    });
    let url = format!("{}/f.bin", srv.base_url());
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions {
        connections: 4,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: false,
        ..Default::default()
    };
    let dl = Downloader::new().unwrap();

    // 1. segmented, paused part-way.
    let c = Control::new();
    let c2 = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        c2.cancel();
    });
    let e = dl
        .download_controlled(&url, &opts, None, Some(c))
        .await
        .unwrap_err();
    assert!(e.is_cancelled());
    let mid = dir.path().join("f.bin.mid");
    let part = dir.path().join("f.bin.part");
    println!(
        "after pause 1: part len={} sidecar={}",
        part.metadata().unwrap().len(),
        std::fs::read_to_string(&mid)
            .unwrap()
            .replace(['\n', ' '], "")
    );

    // 2. the server (e.g. another CDN node) answers without range support; user pauses again.
    ranges.store(false, Ordering::SeqCst);
    let c = Control::new();
    let c2 = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        c2.cancel();
    });
    let e = dl
        .download_controlled(&url, &opts, None, Some(c))
        .await
        .unwrap_err();
    assert!(e.is_cancelled());
    println!(
        "after pause 2: part len={} sidecar still exists={}",
        part.metadata().unwrap().len(),
        mid.exists()
    );

    // 3. ranges are back; resume to completion.
    ranges.store(true, Ordering::SeqCst);
    let path = dl.download(&url, &opts, None).await.unwrap();
    let got = std::fs::read(&path).unwrap();
    let d = first_diff(&got, &body);
    println!("download() returned Ok; first differing byte: {d:?}");
    assert_eq!(d, None, "completed file must be byte-exact");
}

/// R4: is_ftp slices at byte 6 without checking a char boundary.
#[test]
fn r4_is_ftp_non_ascii_does_not_panic() {
    assert!(!mid_core::ftp::is_ftp("abcde\u{e9}.zip"));
}

#[tokio::test]
async fn r4_probe_non_ascii_text_is_an_error_not_a_panic() {
    let dl = Downloader::new().unwrap();
    assert!(dl.probe("t\u{e9}l\u{e9}chargement").await.is_err());
}

/// R5: pause must take effect while a connection is stalled (and a stall must not hang forever).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5_pause_on_stalled_connection() {
    let body = Arc::new(make_body(100_000));
    let b = body.clone();
    // 1000 bytes, then a 30s silence between chunks.
    let srv = start(move |p| match p {
        "/s.bin" => Some(route(b.clone(), true, Some((1000, 30_000)))),
        _ => None,
    });
    let url = format!("{}/s.bin", srv.base_url());
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions {
        connections: 2,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: false,
        ..Default::default()
    };
    let dl = Downloader::new().unwrap();
    let c = Control::new();
    let c2 = c.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c2.cancel();
    });
    let t0 = Instant::now();
    let r = tokio::time::timeout(
        Duration::from_secs(8),
        dl.download_controlled(&url, &opts, None, Some(c)),
    )
    .await;
    println!(
        "cancel requested at 0.5s; engine returned after {:.1}s: {:?}",
        t0.elapsed().as_secs_f64(),
        r.as_ref()
            .map(|x| x.as_ref().map(|_| ()).map_err(|e| e.to_string()))
    );
    assert!(
        r.is_ok(),
        "download_controlled did not return within 8s of a cancel"
    );
}

/// R6: a sidecar whose segments do not tile [0,size) is accepted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r6_sidecar_segments_not_validated() {
    let body = Arc::new(make_body(100_000));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/t.bin" => Some(route(b.clone(), true, None)),
        _ => None,
    });
    let url = format!("{}/t.bin", srv.base_url());
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions {
        connections: 2,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: false,
        ..Default::default()
    };
    // .part is 10 bytes long (not `size`); sidecar lists the first half twice and never the second.
    std::fs::write(dir.path().join("t.bin.part"), b"0123456789").unwrap();
    std::fs::write(
        dir.path().join("t.bin.mid"),
        r#"{"version":1,"url":"http://other.example/x","size":100000,"validator":"\"v1\"","filename":"x",
            "segments":[{"index":0,"start":0,"end":49999,"downloaded":0},{"index":1,"start":0,"end":49999,"downloaded":0}]}"#,
    )
    .unwrap();
    let dl = Downloader::new().unwrap();
    let r = dl.download(&url, &opts, None).await;
    println!("result: {r:?}");
    if let Ok(p) = &r {
        let got = std::fs::read(p).unwrap();
        println!("len={} first diff={:?}", got.len(), first_diff(&got, &body));
        assert_eq!(first_diff(&got, &body), None, "Ok must mean byte-exact");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r6_sidecar_inverted_segment() {
    let body = Arc::new(make_body(100_000));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/u.bin" => Some(route(b.clone(), true, None)),
        _ => None,
    });
    let url = format!("{}/u.bin", srv.base_url());
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions {
        connections: 2,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: false,
        ..Default::default()
    };
    std::fs::write(dir.path().join("u.bin.part"), vec![0u8; 100_000]).unwrap();
    std::fs::write(
        dir.path().join("u.bin.mid"),
        r#"{"version":1,"url":"x","size":100000,"validator":null,"filename":"x",
            "segments":[{"index":0,"start":500,"end":100,"downloaded":0}]}"#,
    )
    .unwrap();
    let r = Downloader::new().unwrap().download(&url, &opts, None).await;
    println!("result: {r:?}");
    let got = r.ok().and_then(|p| std::fs::read(p).ok());
    assert_eq!(
        got.as_deref(),
        Some(&body[..]),
        "a bad sidecar should be discarded and the file re-fetched"
    );
}

/// R7: Store::save from several threads (Tauri command thread + event forwarder both call it).
#[test]
fn r7_store_save_is_not_safe_concurrently() {
    use mid_core::queue::Queue;
    use mid_core::store::Store;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("store.json");
    Store::default().save(&p).unwrap();
    let errs = Arc::new(AtomicU64::new(0));
    let torn = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (p, torn, stop) = (p.clone(), torn.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if Store::load(&p).is_err() {
                    torn.fetch_add(1, Ordering::Relaxed);
                }
            }
        })
    };
    let mut hs = Vec::new();
    for t in 0..4u64 {
        let (p, errs) = (p.clone(), errs.clone());
        hs.push(std::thread::spawn(move || {
            for i in 0..500u64 {
                // different sizes per writer, like a list that grows/shrinks
                let s = Store {
                    queues: (0..(t * 40 + i % 7))
                        .map(|k| Queue::new(k, "queue-name"))
                        .collect(),
                    ..Default::default()
                };
                if s.save(&p).is_err() {
                    errs.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    let final_ok = Store::load(&p).is_ok();
    println!(
        "2000 saves from 4 threads: save() errors={}, reads that saw an unparseable store.json={}, final file parses={}",
        errs.load(Ordering::Relaxed),
        torn.load(Ordering::Relaxed),
        final_ok
    );
    assert_eq!(errs.load(Ordering::Relaxed), 0);
    assert_eq!(torn.load(Ordering::Relaxed), 0);
    assert!(final_ok);
}

/// R8: YouTube refused a video part-way through (HTTP 403) and the download failed. Asked
/// again, it signs new addresses that work, so mid must retry with yt-dlp reading the page
/// afresh rather than replaying the refused addresses from the saved description.
/// The stand-in yt-dlp is a shell script, so this runs on Unix (as CI does).
#[cfg(unix)]
#[tokio::test]
async fn r8_video_refused_part_way_is_fetched_again() {
    use mid_core::site::{Quality, Tool};
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let bin = data.path().join("mid").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("yt-dlp");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
case "$*" in
  *" -J "*) echo '{"title":"clip","ext":"mp4"}' ;;
  *--load-info-json*) echo "ERROR: unable to download video data: HTTP Error 403: Forbidden" >&2; exit 1 ;;
  *" -- https://www.youtube.com/watch?v=x") echo picture > media.mp4 ;;
  *) echo "ERROR: unexpected: $*" >&2; exit 1 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let tool = Tool::find(data.path(), None).expect("the stand-in yt-dlp");
    let video = tool
        .probe("https://www.youtube.com/watch?v=x", Quality::P360)
        .await
        .unwrap();
    let work = data.path().join("work");
    let media = video.fetch(&work, 0, None, None).await.unwrap();
    assert_eq!(std::fs::read_to_string(media).unwrap(), "picture\n");
}
