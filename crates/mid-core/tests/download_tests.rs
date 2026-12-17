//! Integration tests: detection, segmented download, resume, and non-range fallback,
//! all against a real local HTTP server (`tests/common`).

mod common;

use common::{make_body, start, Route};
use mid_core::detect::{MediaKindSer, ResourceInfo, ResourceKind};
use mid_core::download::{DownloadOptions, Downloader};
use mid_core::segment;
use std::io::{Seek, SeekFrom, Write};
use std::sync::Arc;

const LEN: usize = 10_000;

fn file_route(body: Arc<Vec<u8>>) -> Route {
    Route {
        body,
        content_type: "application/octet-stream".into(),
        content_disposition: Some(r#"attachment; filename="payload.bin""#.into()),
        etag: Some("v1".into()),
        supports_range: true,
        throttle: None,
    }
}

#[tokio::test]
async fn probe_detects_file_metadata() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/file" => Some(file_route(b.clone())),
        _ => None,
    });
    let dl = Downloader::new().unwrap();
    let info = dl.probe(&format!("{}/file", srv.base_url())).await.unwrap();

    assert_eq!(
        info.filename, "payload.bin",
        "filename from Content-Disposition"
    );
    assert_eq!(info.size, Some(LEN as u64), "size from Content-Range total");
    assert!(info.resumable, "206 + Accept-Ranges => resumable");
    assert_eq!(info.kind, ResourceKind::File);
    assert_eq!(info.validator.as_deref(), Some("\"v1\""));
    assert!(info.is_downloadable());
}

#[tokio::test]
async fn probe_detects_hls_manifest() {
    let body = Arc::new(b"#EXTM3U\n".to_vec());
    let b = body.clone();
    let srv = start(move |p| match p {
        "/live.m3u8" => Some(Route {
            body: b.clone(),
            content_type: "application/vnd.apple.mpegurl".into(),
            content_disposition: None,
            etag: None,
            supports_range: false,
            throttle: None,
        }),
        _ => None,
    });
    let dl = Downloader::new().unwrap();
    let info = dl
        .probe(&format!("{}/live.m3u8", srv.base_url()))
        .await
        .unwrap();
    assert_eq!(info.kind, ResourceKind::Media(MediaKindSer::Hls));
    assert!(info.is_downloadable());
}

#[tokio::test]
async fn segmented_download_matches_source() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/file" => Some(file_route(b.clone())),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new().unwrap();
    let opts = DownloadOptions {
        connections: 4,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    };
    let path = dl
        .download(&format!("{}/file", srv.base_url()), &opts, None)
        .await
        .unwrap();

    assert_eq!(path, dir.path().join("payload.bin"));
    let got = std::fs::read(&path).unwrap();
    assert_eq!(got, *body, "downloaded bytes must match source exactly");
    assert!(!path.with_extension("bin.mid").exists());
    // sidecars cleaned up
    assert!(!dir.path().join("payload.bin.mid").exists());
    assert!(!dir.path().join("payload.bin.part").exists());
}

#[tokio::test]
async fn single_stream_fallback_when_no_range() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/norange" => Some(Route {
            body: b.clone(),
            content_type: "application/octet-stream".into(),
            content_disposition: Some(r#"attachment; filename="plain.bin""#.into()),
            etag: None,
            supports_range: false, // ignores Range, no Accept-Ranges
            throttle: None,
        }),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new().unwrap();

    let info = dl
        .probe(&format!("{}/norange", srv.base_url()))
        .await
        .unwrap();
    assert!(
        !info.resumable,
        "server without ranges must probe as non-resumable"
    );

    let opts = DownloadOptions {
        connections: 8, // ignored: non-resumable falls back to single stream
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    };
    let path = dl.download_info(&info, &opts, None).await.unwrap();
    let got = std::fs::read(&path).unwrap();
    assert_eq!(got, *body, "single-stream download must match source");
}

#[tokio::test]
async fn resume_completes_a_partial_download() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/file" => Some(file_route(b.clone())),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("payload.bin");
    let part = dir.path().join("payload.bin.part");
    let state_path = dir.path().join("payload.bin.mid");

    // Build a resource matching what probe would return.
    let info = ResourceInfo {
        final_url: format!("{}/file", srv.base_url()),
        filename: "payload.bin".into(),
        content_type: Some("application/octet-stream".into()),
        size: Some(LEN as u64),
        resumable: true,
        kind: ResourceKind::File,
        validator: Some("\"v1\"".into()),
    };

    // Pre-size the part file and write the first half of every segment, then record that
    // progress in a matching sidecar — simulating an interrupted download.
    let mut segs = segment::plan_segments(LEN as u64, 4);
    {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part)
            .unwrap();
        f.set_len(LEN as u64).unwrap();
    }
    let mut f = std::fs::OpenOptions::new().write(true).open(&part).unwrap();
    for seg in &mut segs {
        let half = seg.len() / 2;
        let start = seg.start as usize;
        f.seek(SeekFrom::Start(seg.start)).unwrap();
        f.write_all(&body[start..start + half as usize]).unwrap();
        seg.downloaded = half;
    }
    drop(f);
    let state = mid_core::resume::DownloadState::new(&info, LEN as u64, segs);
    assert!(
        state.downloaded() > 0 && !state.is_complete(),
        "test setup must be partial"
    );
    state.save(&state_path).unwrap();

    // Resume.
    let dl = Downloader::new().unwrap();
    let opts = DownloadOptions {
        connections: 4,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    };
    let path = dl.download_info(&info, &opts, None).await.unwrap();

    let got = std::fs::read(&path).unwrap();
    assert_eq!(got, *body, "resumed file must match source exactly");
    assert!(!state_path.exists(), "sidecar removed on completion");
    assert_eq!(path, dest);
}

#[tokio::test]
async fn cancel_then_resume_completes_byte_exact() {
    // Throttled server: 256 bytes every 20ms per connection, so the transfer is slow
    // enough to cancel deterministically mid-flight.
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/file" => Some(Route {
            body: b.clone(),
            content_type: "application/octet-stream".into(),
            content_disposition: Some(r#"attachment; filename="payload.bin""#.into()),
            etag: Some("v1".into()),
            supports_range: true,
            throttle: Some((256, 20)),
        }),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new().unwrap();
    let opts = DownloadOptions {
        connections: 4,
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    };
    let url = format!("{}/file", srv.base_url());

    // Start a controlled download; cancel it shortly after it begins.
    let control = mid_core::control::Control::new();
    let c2 = control.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        c2.cancel();
    });
    let err = dl
        .download_controlled(&url, &opts, None, Some(control))
        .await
        .unwrap_err();
    assert!(err.is_cancelled(), "expected Cancelled, got {err:?}");

    // Sidecars kept; not finalized; partial (0 < done < size).
    let part = dir.path().join("payload.bin.part");
    let mid = dir.path().join("payload.bin.mid");
    assert!(part.exists(), ".part kept for resume");
    assert!(mid.exists(), ".mid state kept for resume");
    assert!(
        !dir.path().join("payload.bin").exists(),
        "must not finalize a cancelled download"
    );
    let st = mid_core::resume::DownloadState::load(&mid).unwrap();
    let done = st.downloaded();
    assert!(done > 0, "should have downloaded something before cancel");
    assert!(
        done < LEN as u64,
        "should have stopped before completing ({done}/{LEN})"
    );

    // Resume (no control) → byte-exact completion, sidecar removed.
    let path = dl.download(&url, &opts, None).await.unwrap();
    let got = std::fs::read(&path).unwrap();
    assert_eq!(got, *body, "resumed download must be byte-exact");
    assert!(!mid.exists(), "sidecar removed on completion");
}

#[tokio::test]
async fn cancel_before_start_returns_cancelled() {
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/file" => Some(Route {
            body: b.clone(),
            content_type: "application/octet-stream".into(),
            content_disposition: None,
            etag: Some("v1".into()),
            supports_range: true,
            throttle: None,
        }),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new().unwrap();
    let opts = DownloadOptions {
        connections: 4,
        output_dir: dir.path().to_path_buf(),
        filename: Some("x.bin".into()),
        overwrite: true,
        ..Default::default()
    };
    let control = mid_core::control::Control::new();
    control.cancel(); // already cancelled before we start
    let err = dl
        .download_controlled(
            &format!("{}/file", srv.base_url()),
            &opts,
            None,
            Some(control),
        )
        .await
        .unwrap_err();
    assert!(err.is_cancelled());
}

#[tokio::test]
async fn speed_limiter_throttles_real_download() {
    // Bucket starts with a 1s burst (= rate). Pick rate < LEN so the burst can't cover the
    // whole file and the limiter must actually wait for the remainder.
    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| {
        (p == "/file").then(|| Route {
            body: b.clone(),
            content_type: "application/octet-stream".into(),
            content_disposition: None,
            etag: Some("v1".into()),
            supports_range: true,
            throttle: None,
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let limiter = mid_core::ratelimit::RateLimiter::new(6000); // 6 KB/s vs 10 KB file
    let dl = Downloader::new().unwrap().with_limiter(limiter);
    let opts = DownloadOptions {
        connections: 4,
        output_dir: dir.path().to_path_buf(),
        filename: Some("x.bin".into()),
        overwrite: true,
        ..Default::default()
    };
    let t = std::time::Instant::now();
    let path = dl
        .download(&format!("{}/file", srv.base_url()), &opts, None)
        .await
        .unwrap();
    let elapsed = t.elapsed();
    // ~ (10000-6000)/6000 ≈ 0.67s; assert a conservative floor to avoid flakiness.
    assert!(
        elapsed >= std::time::Duration::from_millis(400),
        "speed limiter should slow the download, took {elapsed:?}"
    );
    assert_eq!(
        std::fs::read(path).unwrap(),
        *body,
        "still byte-exact under throttle"
    );
}
