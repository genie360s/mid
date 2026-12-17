//! Regression test: removing an unfinished download must not delete a file the user already had.

mod common;
use common::{make_body, start, Route};
use mid_core::download::{DownloadOptions, Downloader};
use mid_core::manager::{DownloadStatus, Manager};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn g1_remove_of_unfinished_entry_keeps_preexisting_file() {
    let body = Arc::new(make_body(300_000));
    let b = body.clone();
    let srv = start(move |p| match p {
        "/report.pdf" => Some(Route {
            body: b.clone(),
            content_type: "application/pdf".into(),
            content_disposition: None,
            etag: None,
            supports_range: true,
            throttle: Some((1024, 20)), // slow: still in flight when we delete the entry
        }),
        _ => None,
    });
    let dir = tempfile::tempdir().unwrap();
    let mine = dir.path().join("report.pdf");
    std::fs::write(&mine, b"the user's own, unrelated report").unwrap();

    let mgr = Manager::new(Downloader::new().unwrap(), 2);
    // Same options the desktop app builds in add_download / IPC capture (overwrite: true).
    let id = mgr.add(
        format!("{}/report.pdf", srv.base_url()),
        DownloadOptions {
            connections: 4,
            output_dir: dir.path().to_path_buf(),
            filename: None,
            overwrite: true,
            ..Default::default()
        },
    );
    for _ in 0..100 {
        if mgr
            .get(id)
            .is_some_and(|e| e.status == DownloadStatus::Downloading)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let e = mgr.get(id).unwrap();
    println!(
        "entry before delete: status={:?} downloaded={} path={:?}",
        e.status, e.downloaded, e.path
    );
    // What the UI's Delete button sends for any non-completed row: remove(id, delete_files = true).
    mgr.remove(id, true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("pre-existing report.pdf still there: {}", mine.exists());
    assert!(
        mine.exists(),
        "cancelling an unfinished download deleted a file it never wrote"
    );
}
