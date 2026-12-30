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

/// Serves `body` by byte range, at most `limit` transfers at a time ("429 Too Many Requests"
/// beyond that, counted in the returned counter), each sent slowly in small pieces so transfers
/// overlap. A range starting at byte 0 is cut off before any data the first `drops` times.
fn start_strict_server(
    body: Arc<Vec<u8>>,
    limit: usize,
    drops: usize,
) -> (std::net::SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::AtomicUsize;
    let refusals = Arc::new(AtomicUsize::new(0));
    let counter = refusals.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (active, dropped) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (body, active, dropped) = (body.clone(), active.clone(), dropped.clone());
            let refusals = refusals.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut range = (0u64, body.len() as u64 - 1);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some(spec) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (s, e) = spec.trim().split_once('-').unwrap();
                        range = (s.parse().unwrap(), e.parse().unwrap());
                    }
                    line.clear();
                }
                if range.0 == 0 && dropped.fetch_add(1, Ordering::SeqCst) < drops {
                    return; // the connection drops before any data
                }
                if active.fetch_add(1, Ordering::SeqCst) >= limit {
                    active.fetch_sub(1, Ordering::SeqCst);
                    refusals.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let (start, end) = range;
                let slice = &body[start as usize..=end as usize];
                let _ = write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len(), slice.len());
                for piece in slice.chunks(64 * 1024) {
                    std::thread::sleep(std::time::Duration::from_millis(120)); // ~0.5 MB/s
                    if stream.write_all(piece).is_err() {
                        break;
                    }
                }
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    (addr, counter)
}

async fn fetch_from(
    addr: std::net::SocketAddr,
    body: &[u8],
    connections: u32,
) -> mid_core::Result<Vec<u8>> {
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
        connections,
        output_dir: dir.path().to_path_buf(),
        overwrite: true,
        ..Default::default()
    };
    let dest = Downloader::new()?
        .download_info_controlled(&info, &opts, None, None)
        .await?;
    Ok(std::fs::read(dest).unwrap())
}

/// Issue #6: a server that allows 4 connections, asked for 8, used to fail at 99% (the refused
/// connections' last pieces were stranded). Now the extra connections step aside at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_allowing_fewer_connections_still_completes_in_one_go() {
    let body = Arc::new(make_body(8 * 1024 * 1024));
    let (addr, refusals) = start_strict_server(body.clone(), 4, 0);
    let got = fetch_from(addr, &body, 8)
        .await
        .expect("completes in one run");
    assert!(got == *body, "byte-exact");
    // The four extra connections are refused about once each; before, they kept asking (and
    // being refused) for as long as the others were busy, then stranded their last pieces.
    let refused = refusals.load(Ordering::SeqCst);
    assert!(refused < 8, "refused {refused} times");
}

/// A connection that keeps dropping until it runs out of retries hands its range to the others.
#[tokio::test(flavor = "multi_thread")]
async fn a_range_whose_connection_gives_up_is_finished_by_the_others() {
    let body = Arc::new(make_body(4 * 1024 * 1024));
    let (addr, _) = start_strict_server(body.clone(), usize::MAX, 5); // one more than its 4 retries
    let got = fetch_from(addr, &body, 4)
        .await
        .expect("completes in one run");
    assert!(got == *body, "byte-exact");
}

/// A server that refuses every range still fails, and in bounded time.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_refusing_everything_still_fails() {
    let body = Arc::new(make_body(4 * 1024 * 1024));
    let (addr, _) = start_strict_server(body.clone(), 0, 0);
    let started = std::time::Instant::now();
    let err = fetch_from(addr, &body, 4).await.unwrap_err();
    assert!(err.to_string().contains("429"), "{err}");
    // Not at once: the last connection waits and asks again before mid gives up.
    let took = started.elapsed();
    assert!(took.as_secs() >= 1 && took.as_secs() < 40, "{took:?}");
}
