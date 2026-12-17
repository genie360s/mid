//! Verifies the engine and manager emit the expected tracing events during a download.
//!
//! We install a `tracing-subscriber` fmt subscriber that writes into a shared buffer and run
//! on a current-thread runtime, so events from spawned worker/segment tasks (which run on the
//! same thread) are captured too. Then we assert the buffer contains the lifecycle messages.

mod common;

use common::{make_body, start, Route};
use mid_core::download::{DownloadOptions, Downloader};
use mid_core::manager::{DownloadStatus, Manager};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LEN: usize = 8_000;

/// A `MakeWriter` that appends everything to a shared byte buffer.
#[derive(Clone)]
struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufWriter {
    type Writer = BufWriter;
    fn make_writer(&'a self) -> BufWriter {
        self.clone()
    }
}

async fn wait_completed(mgr: &Manager, id: u64, ms: u64) -> DownloadStatus {
    let deadline = std::time::Instant::now() + Duration::from_millis(ms);
    loop {
        if let Some(e) = mgr.get(id) {
            if e.status == DownloadStatus::Completed || e.status == DownloadStatus::Failed {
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

#[tokio::test(flavor = "current_thread")]
async fn download_emits_lifecycle_events() {
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufWriter(buf.clone()))
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let body = Arc::new(make_body(LEN));
    let b = body.clone();
    let srv = start(move |p| {
        (p == "/file").then(|| Route {
            body: b.clone(),
            content_type: "application/octet-stream".into(),
            content_disposition: Some(r#"attachment; filename="f.bin""#.into()),
            etag: Some("v1".into()),
            supports_range: true,
            throttle: None,
        })
    });
    let dir = tempfile::tempdir().unwrap();

    // Manager-driven download (worker + segments run on this same current-thread runtime).
    let mgr = Manager::new(Downloader::new().unwrap(), 4);
    let id = mgr.add(
        format!("{}/file", srv.base_url()),
        DownloadOptions {
            connections: 4,
            output_dir: dir.path().to_path_buf(),
            filename: None,
            overwrite: true,
            ..Default::default()
        },
    );
    assert_eq!(
        wait_completed(&mgr, id, 5000).await,
        DownloadStatus::Completed
    );

    let logs = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("download start"),
        "missing engine start event in:\n{logs}"
    );
    assert!(
        logs.contains("download complete"),
        "missing engine complete event in:\n{logs}"
    );
    assert!(
        logs.contains("download completed"),
        "missing manager complete event in:\n{logs}"
    );
    assert!(logs.contains("mid_core::download"), "missing engine target");
    assert!(
        logs.contains("segment done"),
        "missing per-segment debug event"
    );
}
