//! Integration tests for the download manager (lifecycle, pause/resume, concurrency cap).

mod common;

use common::{make_body, start, Route};
use mid_core::download::{DownloadOptions, Downloader};
use mid_core::manager::{DownloadStatus, Manager};
use std::sync::Arc;
use std::time::Duration;

const LEN: usize = 10_000;

fn file_route(body: Arc<Vec<u8>>, throttle: Option<(usize, u64)>) -> Route {
    Route {
        body,
        content_type: "application/octet-stream".into(),
        content_disposition: Some(r#"attachment; filename="payload.bin""#.into()),
        etag: Some("v1".into()),
        supports_range: true,
        throttle,
    }
}

fn opts(dir: &std::path::Path) -> DownloadOptions {
    DownloadOptions {
        connections: 4,
        output_dir: dir.to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    }
}

/// Poll `get(id).status` until it equals one of `targets` or we time out.
async fn wait_status(
    mgr: &Manager,
    id: u64,
    targets: &[DownloadStatus],
    ms: u64,
) -> DownloadStatus {
    let deadline = std::time::Instant::now() + Duration::from_millis(ms);
    loop {
        if let Some(e) = mgr.get(id) {
            if targets.contains(&e.status) {
                return e.status;
            }
        }
        if std::time::Instant::now() > deadline {
            return mgr
                .get(id)
                .map(|e| e.status)
                .unwrap_or(DownloadStatus::Failed);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn add_download_completes_byte_exact() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| (p == "/file").then(|| file_route(b.clone(), None)));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);

    let id = mgr.add(format!("{}/file", srv.base_url()), opts(dir.path()));
    let st = wait_status(
        &mgr,
        id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
        5000,
    )
    .await;
    assert_eq!(st, DownloadStatus::Completed, "entry: {:?}", mgr.get(id));

    let e = mgr.get(id).unwrap();
    assert_eq!(e.filename, "payload.bin");
    assert_eq!(e.size, Some(LEN as u64));
    assert_eq!(e.downloaded, LEN as u64);
    let got = std::fs::read(e.path.unwrap()).unwrap();
    assert_eq!(got, *body);
}

#[tokio::test]
async fn pause_then_resume_completes() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    // Throttled so we can catch it mid-download.
    let srv = start(move |p| (p == "/file").then(|| file_route(b.clone(), Some((256, 20)))));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    let id = mgr.add(format!("{}/file", srv.base_url()), opts(dir.path()));

    // Wait until it's actually downloading, then pause.
    let st = wait_status(&mgr, id, &[DownloadStatus::Downloading], 3000).await;
    assert_eq!(st, DownloadStatus::Downloading);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(mgr.pause(id));
    let st = wait_status(&mgr, id, &[DownloadStatus::Paused], 3000).await;
    assert_eq!(st, DownloadStatus::Paused);
    let paused = mgr.get(id).unwrap();
    assert!(
        paused.downloaded < LEN as u64,
        "paused mid-way: {}",
        paused.downloaded
    );

    // Resume → completes byte-exact.
    assert!(mgr.start(id));
    let st = wait_status(
        &mgr,
        id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
        5000,
    )
    .await;
    assert_eq!(st, DownloadStatus::Completed);
    let got = std::fs::read(mgr.get(id).unwrap().path.unwrap()).unwrap();
    assert_eq!(got, *body);
}

#[tokio::test]
async fn concurrency_cap_queues_extra() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| (p == "/file").then(|| file_route(b.clone(), Some((256, 20)))));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 1); // only ONE at a time

    let id1 = mgr.add(format!("{}/file", srv.base_url()), opts(dir.path()));
    let mut o2 = opts(dir.path());
    o2.filename = Some("second.bin".into());
    let id2 = mgr.add(format!("{}/file", srv.base_url()), o2);

    // First should be running; second must be waiting (Queued) for the single slot.
    wait_status(&mgr, id1, &[DownloadStatus::Downloading], 3000).await;
    let s2 = mgr.get(id2).unwrap().status;
    assert!(
        matches!(s2, DownloadStatus::Queued | DownloadStatus::Probing),
        "second should be queued while first runs, got {s2:?}"
    );

    // Eventually both complete.
    let f1 = wait_status(&mgr, id1, &[DownloadStatus::Completed], 6000).await;
    let f2 = wait_status(&mgr, id2, &[DownloadStatus::Completed], 6000).await;
    assert_eq!(f1, DownloadStatus::Completed);
    assert_eq!(f2, DownloadStatus::Completed);
}

#[tokio::test]
async fn remove_with_delete_cleans_files() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| (p == "/file").then(|| file_route(b.clone(), None)));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    let id = mgr.add(format!("{}/file", srv.base_url()), opts(dir.path()));
    wait_status(&mgr, id, &[DownloadStatus::Completed], 5000).await;

    assert!(dir.path().join("payload.bin").exists());
    assert!(mgr.remove(id, true));
    assert!(mgr.get(id).is_none());
    assert!(
        !dir.path().join("payload.bin").exists(),
        "file deleted with entry"
    );
}

#[tokio::test]
async fn transient_failure_is_retried() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // First request 404s (probe fails once); every later request succeeds. With retries>0
    // the manager should recover and complete.
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let srv = start(move |p| {
        if p != "/file" {
            return None;
        }
        let n = hits.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            None // 404 on the very first hit
        } else {
            Some(file_route(b.clone(), None))
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    mgr.set_retries(3);
    let id = mgr.add(format!("{}/file", srv.base_url()), opts(dir.path()));
    let st = wait_status(
        &mgr,
        id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
        6000,
    )
    .await;
    assert_eq!(
        st,
        DownloadStatus::Completed,
        "retry should recover: {:?}",
        mgr.get(id)
    );
    let got = std::fs::read(mgr.get(id).unwrap().path.unwrap()).unwrap();
    assert_eq!(got, *body);
}

#[tokio::test]
async fn no_retry_fails_fast() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let srv = start(move |p| {
        if p != "/file" {
            return None;
        }
        let n = hits.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            None
        } else {
            Some(file_route(b.clone(), None))
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 4); // retries default 0
    let id = mgr.add(format!("{}/file", srv.base_url()), opts(dir.path()));
    let st = wait_status(
        &mgr,
        id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
        4000,
    )
    .await;
    assert_eq!(
        st,
        DownloadStatus::Failed,
        "no retries ⇒ first failure is terminal"
    );
    assert!(mgr.get(id).unwrap().error.is_some());
}

#[tokio::test]
async fn queued_download_can_be_paused_and_resumed() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    // Slow enough that the first download holds the only slot while we act on the second.
    let server = start(move |_| Some(file_route(b.clone(), Some((500, 20)))));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 1);

    let first = mgr.add(format!("{}/a", server.base_url()), opts(dir.path()));
    let mut second_opts = opts(dir.path());
    second_opts.filename = Some("second.bin".into());
    let second = mgr.add(format!("{}/b", server.base_url()), second_opts);
    wait_status(&mgr, first, &[DownloadStatus::Downloading], 2000).await;
    assert_eq!(mgr.get(second).unwrap().status, DownloadStatus::Queued);

    // A queued download has no worker control yet; pausing must still work.
    assert!(mgr.pause(second), "a queued download can be paused");
    assert_eq!(mgr.get(second).unwrap().status, DownloadStatus::Paused);
    assert!(
        !mgr.start(first),
        "an active download cannot be started twice"
    );

    // Pause → immediate resume of the running one must not run two workers on one file.
    assert!(mgr.pause(first));
    assert!(mgr.start(first));
    assert!(mgr.start(second));
    for id in [first, second] {
        let st = wait_status(&mgr, id, &[DownloadStatus::Completed], 8000).await;
        assert_eq!(st, DownloadStatus::Completed, "{:?}", mgr.get(id));
    }
    assert_eq!(
        std::fs::read(dir.path().join("payload.bin")).unwrap(),
        *body
    );
    assert_eq!(std::fs::read(dir.path().join("second.bin")).unwrap(), *body);
}

#[tokio::test]
async fn removing_an_active_download_leaves_no_files_behind() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let server = start(move |_| Some(file_route(b.clone(), Some((500, 20)))));
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 1);

    let id = mgr.add(format!("{}/a", server.base_url()), opts(dir.path()));
    wait_status(&mgr, id, &[DownloadStatus::Downloading], 2000).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(mgr.remove(id, true));
    mgr.shutdown().await; // returns once the worker has fully exited
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "leftovers: {left:?}");
}

#[tokio::test]
async fn same_name_downloads_get_distinct_files_and_never_overwrite() {
    let (a, b) = (Arc::new(make_body(LEN)), Arc::new(vec![0xEEu8; LEN / 2]));
    let (sa, sb) = (a.clone(), b.clone());
    // Both URLs are served as "payload.bin".
    let server = start(move |path| {
        Some(file_route(
            if path.starts_with("/a/") {
                sa.clone()
            } else {
                sb.clone()
            },
            Some((2000, 5)),
        ))
    });
    let dir = tempfile::tempdir().unwrap();
    // A file the user already has under that name must survive untouched.
    std::fs::write(dir.path().join("payload.bin"), b"mine").unwrap();

    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    let first = mgr.add(
        format!("{}/a/payload.bin", server.base_url()),
        opts(dir.path()),
    );
    let second = mgr.add(
        format!("{}/b/payload.bin", server.base_url()),
        opts(dir.path()),
    );
    for id in [first, second] {
        let st = wait_status(&mgr, id, &[DownloadStatus::Completed], 8000).await;
        assert_eq!(st, DownloadStatus::Completed, "{:?}", mgr.get(id));
    }
    assert_eq!(
        std::fs::read(dir.path().join("payload.bin")).unwrap(),
        b"mine"
    );
    let mut got: Vec<Vec<u8>> = ["payload (1).bin", "payload (2).bin"]
        .iter()
        .map(|n| std::fs::read(dir.path().join(n)).unwrap())
        .collect();
    got.sort_by_key(|v| v.len());
    assert_eq!(
        got,
        vec![(*b).clone(), (*a).clone()],
        "each download kept its own bytes"
    );
}

/// A captured stream manifest is assembled into one media file, not saved as playlist text.
#[tokio::test]
async fn stream_manifest_is_assembled_into_a_media_file() {
    let server = start(|path| {
        let (body, content_type): (&[u8], &str) = match path {
            "/live/index.m3u8" => (
                b"#EXTM3U\n#EXTINF:2,\nseg1.ts\n#EXTINF:2,\nseg2.ts\n#EXT-X-ENDLIST\n",
                "application/vnd.apple.mpegurl",
            ),
            "/live/seg1.ts" => (b"FIRST-SEGMENT.", "video/mp2t"),
            "/live/seg2.ts" => (b"SECOND-SEGMENT", "video/mp2t"),
            _ => return None,
        };
        Some(Route {
            body: Arc::new(body.to_vec()),
            content_type: content_type.into(),
            content_disposition: None,
            etag: None,
            supports_range: true,
            throttle: None,
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let mgr = Manager::new(Downloader::new().unwrap(), 2);
    let id = mgr.add(
        format!("{}/live/index.m3u8", server.base_url()),
        opts(dir.path()),
    );
    let st = wait_status(
        &mgr,
        id,
        &[DownloadStatus::Completed, DownloadStatus::Failed],
        8000,
    )
    .await;
    assert_eq!(st, DownloadStatus::Completed, "{:?}", mgr.get(id));
    assert_eq!(mgr.get(id).unwrap().filename, "index.ts");
    assert_eq!(
        std::fs::read(dir.path().join("index.ts")).unwrap(),
        b"FIRST-SEGMENT.SECOND-SEGMENT"
    );
    assert!(!dir.path().join("index.m3u8").exists());
}
