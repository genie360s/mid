//! A tiny, dependency-free HTTP/1.1 test server with byte-range support.
//!
//! Shared by several integration test binaries; each uses a subset of the helpers, so allow
//! dead code here.
#![allow(dead_code)]

//!
//! Lives in `tests/` so integration tests can exercise the real networked engine
//! (detection, segmented download, resume, non-range fallback) against actual sockets
//! without pulling a web-framework dev-dependency.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

/// Deterministic test payload: byte i = (i % 251).
pub fn make_body(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// How a route behaves.
#[derive(Clone)]
pub struct Route {
    pub body: Arc<Vec<u8>>,
    pub content_type: String,
    pub content_disposition: Option<String>,
    pub etag: Option<String>,
    /// When false, the server ignores `Range` and always returns 200 (no Accept-Ranges).
    pub supports_range: bool,
    /// Optional `(chunk_bytes, delay_ms)`: write the body in chunks with a sleep between
    /// them, so a test can cancel a transfer mid-flight deterministically.
    pub throttle: Option<(usize, u64)>,
}

/// A running test server; `base_url()` gives its address. Dropping it stops accepting.
pub struct TestServer {
    pub addr: std::net::SocketAddr,
    _shutdown: Arc<std::sync::atomic::AtomicBool>,
}

impl TestServer {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

/// Start a server. `route` picks a [`Route`] for a path, returning `None` for 404.
pub fn start(route: impl Fn(&str) -> Option<Route> + Send + Sync + 'static) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();
    let route = Arc::new(route);
    let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    listener.set_nonblocking(false).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let route = route.clone();
                    thread::spawn(move || handle(s, &*route));
                }
                Err(_) => break,
            }
        }
    });
    TestServer {
        addr,
        _shutdown: shutdown,
    }
}

fn handle(mut stream: TcpStream, route: &(impl Fn(&str) -> Option<Route> + ?Sized)) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();

    // Read headers; capture Range.
    let mut range: Option<(u64, Option<u64>)> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some(v) = line
            .strip_prefix("Range:")
            .or_else(|| line.strip_prefix("range:"))
        {
            range = parse_range(v.trim());
        }
    }

    let route = match route(path.split(['?', '#']).next().unwrap_or(&path)) {
        Some(r) => r,
        None => {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return;
        }
    };

    let total = route.body.len() as u64;
    let mut headers = String::new();
    let (status, slice): (&str, &[u8]) = if route.supports_range {
        if let Some((start, end_opt)) = range {
            let end = end_opt.unwrap_or(total - 1).min(total - 1);
            if start > end || start >= total {
                let _ = stream.write_all(
                    format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
                );
                return;
            }
            headers.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
            (
                "206 Partial Content",
                &route.body[start as usize..=end as usize],
            )
        } else {
            ("200 OK", &route.body[..])
        }
    } else {
        // Ignore Range entirely.
        ("200 OK", &route.body[..])
    };

    let mut resp = format!("HTTP/1.1 {status}\r\n");
    resp.push_str(&format!("Content-Type: {}\r\n", route.content_type));
    resp.push_str(&format!("Content-Length: {}\r\n", slice.len()));
    if route.supports_range {
        resp.push_str("Accept-Ranges: bytes\r\n");
    }
    if let Some(cd) = &route.content_disposition {
        resp.push_str(&format!("Content-Disposition: {cd}\r\n"));
    }
    if let Some(etag) = &route.etag {
        resp.push_str(&format!("ETag: \"{etag}\"\r\n"));
    }
    resp.push_str(&headers);
    resp.push_str("Connection: close\r\n\r\n");

    if stream.write_all(resp.as_bytes()).is_err() {
        return;
    }
    match route.throttle {
        Some((chunk, delay_ms)) if chunk > 0 => {
            for part in slice.chunks(chunk) {
                if stream.write_all(part).is_err() {
                    return;
                }
                let _ = stream.flush();
                thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
        }
        _ => {
            // A failed write (the client went away, or the OS ran out of socket buffers under
            // heavy parallel load) must drop the connection: staying open would look to the
            // client like a server that went silent mid-body.
            if let Err(e) = stream.write_all(slice) {
                if std::env::var_os("MID_TEST_SERVER_DEBUG").is_some() {
                    eprintln!("test server: write failed: {e}");
                }
                return;
            }
            let _ = stream.flush();
        }
    }
    // Drain any pending request body quietly.
    let mut sink = [0u8; 256];
    let _ = reader.get_mut().read(&mut sink);
}

/// Parse `bytes=START-END` (END optional) → (start, Some(end)|None).
fn parse_range(v: &str) -> Option<(u64, Option<u64>)> {
    let spec = v.strip_prefix("bytes=")?;
    let (s, e) = spec.split_once('-')?;
    let start = s.trim().parse::<u64>().ok()?;
    let end = {
        let e = e.trim();
        if e.is_empty() {
            None
        } else {
            Some(e.parse::<u64>().ok()?)
        }
    };
    Some((start, end))
}
