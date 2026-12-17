//! S16: per-segment failover. A mock HTTP server drops the first ranged request mid-flight
//! (sends a short body under its advertised Content-Length, then closes), forcing the segment
//! engine to reconnect and resume that segment from its cursor. The final file must be byte-exact.

use mid_core::detect::{ResourceInfo, ResourceKind};
use mid_core::download::{DownloadOptions, Downloader};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A `MakeWriter` that appends everything to a shared byte buffer (to capture tracing output).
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

fn make_body(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Serve `body` over HTTP/1.1 with byte-range support. The first ranged request is answered with
/// a truncated body (half the bytes) then an abrupt close, to simulate a dropped connection.
fn start_server(body: Arc<Vec<u8>>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let dropped_once = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let body = body.clone();
            let dropped_once = dropped_once.clone();
            std::thread::spawn(move || handle(stream, &body, &dropped_once));
        }
    });
    addr
}

fn handle(mut stream: TcpStream, body: &[u8], dropped_once: &AtomicBool) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let mut range: Option<(u64, u64)> = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:") {
            if let Some(spec) = v.trim().strip_prefix("bytes=") {
                if let Some((s, e)) = spec.trim().split_once('-') {
                    let start = s.trim().parse::<u64>().unwrap_or(0);
                    let end = e.trim().parse::<u64>().unwrap_or(body.len() as u64 - 1);
                    range = Some((start, end));
                }
            }
        }
    }

    let total = body.len() as u64;
    let (start, end) = range.unwrap_or((0, total - 1));
    let slice = &body[start as usize..=end as usize];

    let hdr = format!(
        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        slice.len()
    );
    if stream.write_all(hdr.as_bytes()).is_err() {
        return;
    }

    // First ranged request: deliver only half, then drop — reqwest sees an incomplete body.
    if range.is_some() && !dropped_once.swap(true, Ordering::SeqCst) {
        let half = (slice.len() / 2).max(1);
        let _ = stream.write_all(&slice[..half]);
        let _ = stream.flush();
        return; // close mid-transfer
    }

    let _ = stream.write_all(slice);
    let _ = stream.flush();
    let mut sink = [0u8; 64];
    let _ = reader.get_mut().read(&mut sink);
}

#[tokio::test(flavor = "current_thread")]
async fn segment_failover_reassembles_byte_exact() {
    // Capture tracing so we can prove the retry path actually ran (spawned segment tasks run on
    // this same thread under the current-thread runtime, so a thread-local subscriber sees them).
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufWriter(buf.clone()))
        .with_max_level(tracing::Level::WARN)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let body = Arc::new(make_body(40_000));
    let addr = start_server(body.clone());

    let info = ResourceInfo {
        final_url: format!("http://{addr}/file.bin"),
        filename: "file.bin".to_string(),
        content_type: None,
        size: Some(body.len() as u64),
        resumable: true,
        kind: ResourceKind::File,
        validator: None,
    };

    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions {
        connections: 4, // force segmented mode
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    };

    let dl = Downloader::new().unwrap();
    let dest = dl
        .download_info_controlled(&info, &opts, None, None)
        .await
        .expect("download should recover from the dropped segment");

    assert_eq!(
        std::fs::read(&dest).unwrap(),
        *body,
        "file must be byte-exact after per-segment failover"
    );

    let log = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("retrying from cursor"),
        "expected a per-segment failover retry to fire; log was: {log}"
    );
}
