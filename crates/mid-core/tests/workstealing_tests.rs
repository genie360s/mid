//! S17: work-stealing dynamic segmentation. A mock server serves one byte-zone slowly and the
//! rest instantly. The fast worker finishes its segment, then steals half of the slow worker's
//! remaining tail instead of idling. We assert the file is byte-exact AND that a steal fired.

use mid_core::detect::{ResourceInfo, ResourceKind};
use mid_core::download::{DownloadOptions, Downloader};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SIZE: usize = 2 * 1024 * 1024; // 2 MiB → 2 segments of 1 MiB with connections=2
const SLOW_FROM: u64 = 1024 * 1024; // bytes at/after this offset are served slowly

/// A `MakeWriter` collecting tracing output into a shared buffer.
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

fn start_server(body: Arc<Vec<u8>>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let body = body.clone();
            std::thread::spawn(move || handle(stream, &body));
        }
    });
    addr
}

fn handle(mut stream: TcpStream, body: &[u8]) {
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
    if start >= SLOW_FROM {
        // Slow zone: dribble in 128 KiB chunks with a delay, so this worker lags behind.
        for part in slice.chunks(128 * 1024) {
            if stream.write_all(part).is_err() {
                return;
            }
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(15));
        }
    } else {
        let _ = stream.write_all(slice);
        let _ = stream.flush();
    }
    let mut sink = [0u8; 64];
    let _ = reader.get_mut().read(&mut sink);
}

#[tokio::test(flavor = "current_thread")]
async fn idle_worker_steals_straggler_tail_byte_exact() {
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(BufWriter(buf.clone()))
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let body = Arc::new(make_body(SIZE));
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
        connections: 2, // exactly 2 initial segments; the fast one must steal the slow one's tail
        output_dir: dir.path().to_path_buf(),
        filename: None,
        overwrite: true,
        ..Default::default()
    };

    let dl = Downloader::new().unwrap();
    let dest = dl
        .download_info_controlled(&info, &opts, None, None)
        .await
        .expect("download completes");

    assert_eq!(
        std::fs::read(&dest).unwrap(),
        *body,
        "file must be byte-exact after work-stealing"
    );

    let log = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("work-steal: split largest segment"),
        "expected an idle worker to steal the straggler's tail; log was:\n{log}"
    );
}
