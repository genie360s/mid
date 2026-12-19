//! Loopback IPC between short-lived clients (the native-messaging host `mid nmh`, and the CLI
//! control commands) and the running mid host (desktop app or `mid daemon`).
//!
//! The app binds a `127.0.0.1` TCP listener on an ephemeral port and writes `{port, token}` to
//! `<app-data>/mid/ipc.json`. A client reads that file, connects, and sends a token-guarded
//! [`HostMessage`] using the same length-prefixed JSON framing as [`crate::nmh`]. The token (and
//! loopback-only binding) keeps other local processes and web origins from driving the app.

use crate::error::{Error, Result};
use crate::nmh::{self, HostMessage, HostReply};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a server waits for a connected client to send its request. Bounded so a local
/// process that connects and stays silent cannot stall the (serial) accept loop.
pub const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a client waits to connect to, and hear back from, the running host.
const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_REPLY_TIMEOUT: Duration = Duration::from_secs(15);

/// Connection details the app publishes for clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcInfo {
    pub port: u16,
    pub token: String,
}

/// A token-guarded request envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRequest {
    pub token: String,
    pub msg: HostMessage,
}

/// Standard location of the IPC rendezvous file under a base dir: `<base>/mid/ipc.json`.
pub fn ipc_path(base_dir: &Path) -> PathBuf {
    base_dir.join("mid").join("ipc.json")
}

/// Write the rendezvous file atomically (temp + rename), creating parents as needed. The file
/// holds the IPC token, so on Unix it is created owner-only (`0600`).
pub fn write_info(path: &Path, info: &IpcInfo) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(&tmp)?.write_all(&serde_json::to_vec(info)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Remove the rendezvous file, but only if it still belongs to `token` (a newer host may have
/// replaced it).
pub fn remove_info(path: &Path, token: &str) {
    if read_info(path).is_ok_and(|i| i.token == token) {
        let _ = std::fs::remove_file(path);
    }
}

/// True if a host is answering on the rendezvous at `path` (stale files answer nothing).
pub fn is_alive(path: &Path) -> bool {
    read_info(path).is_ok_and(|i| {
        matches!(
            send(&i, &HostMessage::Ping { browser: None }),
            Ok(HostReply::Pong)
        )
    })
}

/// Read the rendezvous file (the app must be running and have written it).
pub fn read_info(path: &Path) -> Result<IpcInfo> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

/// A random 16-byte hex token from the OS CSPRNG. The token is what stops other local
/// processes from driving the app, so there is deliberately no weaker fallback.
pub fn gen_token() -> Result<String> {
    let mut buf = [0u8; 16];
    getrandom::getrandom(&mut buf).map_err(|e| Error::other(format!("OS randomness: {e}")))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Client: connect, send a token-guarded message, and return the reply.
pub fn send(info: &IpcInfo, msg: &HostMessage) -> Result<HostReply> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, info.port));
    let mut stream = TcpStream::connect_timeout(&addr, CLIENT_CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(CLIENT_REPLY_TIMEOUT))?;
    let req = IpcRequest {
        token: info.token.clone(),
        msg: msg.clone(),
    };
    nmh::write_message(&mut stream, &req)?;
    // Replies come from the host we just authenticated to; a long download list is legitimate.
    nmh::read_message_max::<_, HostReply>(&mut stream, 256 * 1024 * 1024)?
        .ok_or_else(|| Error::other("mid app closed the IPC connection without replying"))
}

/// Server: read one request from `stream` and verify its token, returning the inner message.
/// A bad token is an error; the caller should reply with [`HostReply::error`].
pub fn recv(stream: &mut TcpStream, token: &str) -> Result<HostMessage> {
    stream.set_read_timeout(Some(SERVER_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(SERVER_IO_TIMEOUT))?;
    // The socket timeout bounds each read; this bounds the whole request, so a client cannot
    // keep the connection alive by trickling one byte at a time.
    let mut bounded = Deadline {
        inner: &mut *stream,
        until: std::time::Instant::now() + SERVER_IO_TIMEOUT,
    };
    let req: IpcRequest = nmh::read_message(&mut bounded)?
        .ok_or_else(|| Error::other("IPC client disconnected before sending a request"))?;
    if req.token != token {
        return Err(Error::other("rejected IPC request: bad token"));
    }
    Ok(req.msg)
}

/// A reader that fails once its deadline has passed.
struct Deadline<R> {
    inner: R,
    until: std::time::Instant,
}

impl<R: std::io::Read> std::io::Read for Deadline<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if std::time::Instant::now() > self.until {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.inner.read(buf)
    }
}

/// Server: write a reply back to `stream`.
pub fn reply(stream: &mut TcpStream, reply: &HostReply) -> Result<()> {
    nmh::write_message(stream, reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nmh::CaptureRequest;
    use std::net::TcpListener;

    #[test]
    fn info_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = ipc_path(dir.path());
        let info = IpcInfo {
            port: 51234,
            token: "abc123".into(),
        };
        write_info(&p, &info).unwrap();
        assert_eq!(read_info(&p).unwrap(), info);
    }

    #[test]
    fn token_is_16_byte_hex() {
        let t = gen_token().unwrap();
        assert_eq!(t.len(), 32);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(
            gen_token().unwrap(),
            t,
            "tokens should differ between calls"
        );
    }

    #[cfg(unix)]
    #[test]
    fn info_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = ipc_path(dir.path());
        let info = IpcInfo {
            port: 1,
            token: "t".into(),
        };
        write_info(&p, &info).unwrap();
        write_info(&p, &info).unwrap(); // rewriting an existing file keeps working
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "the token file must not be readable by other users"
        );
    }

    #[test]
    fn silent_client_cannot_stall_the_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let _silent = TcpStream::connect(("127.0.0.1", port)).unwrap(); // connects, sends nothing
        let (mut stream, _) = listener.accept().unwrap();
        let started = std::time::Instant::now();
        assert!(recv(&mut stream, "t").is_err());
        assert!(
            started.elapsed() < SERVER_IO_TIMEOUT * 3,
            "recv must time out"
        );
    }

    #[test]
    fn trickling_client_cannot_hold_a_request_open() {
        use std::io::Write;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Announces a large message, then sends a byte every 300 ms — each read succeeds.
        std::thread::spawn(move || {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = c.write_all(&500_000u32.to_le_bytes());
            while c.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let (mut stream, _) = listener.accept().unwrap();
        let started = std::time::Instant::now();
        assert!(recv(&mut stream, "t").is_err());
        assert!(
            started.elapsed() < SERVER_IO_TIMEOUT * 3,
            "the request must be bounded"
        );
    }

    #[test]
    fn stale_rendezvous_is_not_alive_and_only_owner_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let p = ipc_path(dir.path());
        assert!(!is_alive(&p), "no file");
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let info = IpcInfo {
            port, // listener already dropped: nothing answers here
            token: "mine".into(),
        };
        write_info(&p, &info).unwrap();
        assert!(!is_alive(&p), "stale file");
        remove_info(&p, "someone-else");
        assert!(p.exists(), "a different host's file is left alone");
        remove_info(&p, "mine");
        assert!(!p.exists());
    }

    #[test]
    fn loopback_capture_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = "secret-token".to_string();

        // Server: accept one connection, verify token, reply Ok.
        let srv_token = token.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let msg = recv(&mut stream, &srv_token).unwrap();
            assert!(matches!(msg, HostMessage::Capture(_)));
            reply(&mut stream, &HostReply::ok("queued")).unwrap();
        });

        let info = IpcInfo { port, token };
        let r = send(
            &info,
            &HostMessage::Capture(CaptureRequest {
                url: "https://host/file.bin".into(),
                filename: None,
                referrer: None,
                cookies: None,
                user_agent: None,
                quality: Default::default(),
                verify: false,
                expect_size: None,
            }),
        )
        .unwrap();
        assert_eq!(r, HostReply::ok("queued"));
        server.join().unwrap();
    }

    #[test]
    fn bad_token_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let got = recv(&mut stream, "the-real-token");
            assert!(got.is_err(), "wrong token must be rejected");
            let _ = reply(&mut stream, &HostReply::error("bad token"));
        });

        let info = IpcInfo {
            port,
            token: "wrong-token".into(),
        };
        let r = send(&info, &HostMessage::Ping { browser: None }).unwrap();
        assert_eq!(r, HostReply::error("bad token"));
        server.join().unwrap();
    }
}
