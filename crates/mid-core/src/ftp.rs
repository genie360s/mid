//! Minimal FTP download client (clean-room, hand-rolled — no FTP crate).
//!
//! Supports the subset mid needs: anonymous or user/pass login, binary mode, `SIZE`, passive
//! mode (`PASV`), and resumed retrieval (`REST` + `RETR`). Resume is size-based (append to the
//! `.part` from its current length), matching how IDM resumes FTP transfers (research doc 03;
//! FTP is the one legacy protocol in scope — MMS/RTMP are not). The reply/URL/PASV parsing is
//! pure and unit-tested; the transfer is driven over tokio sockets.

use crate::control::Control;
use crate::download::{Progress, ProgressCallback};
use crate::error::{Error, Result};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use url::Url;

/// A parsed `ftp://` target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtpTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
    pub path: String,
}

/// Parse an `ftp://[user[:pass]@]host[:port]/path` URL. Defaults to anonymous login and port 21.
pub fn parse_ftp_url(url: &str) -> Result<FtpTarget> {
    let u = Url::parse(url)?;
    if u.scheme() != "ftp" {
        return Err(Error::other("not an ftp:// URL"));
    }
    let host = u
        .host_str()
        .ok_or_else(|| Error::other("ftp URL has no host"))?
        .to_string();
    // URL components arrive percent-encoded; FTP commands take the literal text. A decoded
    // CR/LF would smuggle a second command onto the control connection, so refuse it.
    let literal = |s: &str| {
        let decoded = crate::detect::percent_decode(s);
        if decoded.contains(['\r', '\n']) {
            return Err(Error::other("ftp URL contains a line break"));
        }
        Ok(decoded)
    };
    let user = if u.username().is_empty() {
        "anonymous".to_string()
    } else {
        literal(u.username())?
    };
    let pass = literal(u.password().unwrap_or("anonymous@mid"))?;
    let path = if u.path().is_empty() {
        "/".to_string()
    } else {
        literal(u.path())?
    };
    Ok(FtpTarget {
        host,
        port: u.port().unwrap_or(21),
        user,
        pass,
        path,
    })
}

/// Parse a `227 Entering Passive Mode (h1,h2,h3,h4,p1,p2)` reply into a socket address.
pub fn parse_pasv(reply: &str) -> Option<SocketAddr> {
    let open = reply.find('(')?;
    let close = reply[open..].find(')')? + open;
    let nums: Vec<u8> = reply[open + 1..close]
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if nums.len() != 6 {
        return None;
    }
    let ip = Ipv4Addr::new(nums[0], nums[1], nums[2], nums[3]);
    let port = ((nums[4] as u16) << 8) | nums[5] as u16;
    Some(SocketAddr::new(ip.into(), port))
}

/// Parse the size out of a `213 <size>` reply.
pub fn parse_size(reply: &str) -> Option<u64> {
    reply.split_whitespace().nth(1)?.trim().parse().ok()
}

/// The 3-digit status code at the start of a reply line.
pub fn parse_code(line: &str) -> Option<u16> {
    line.get(0..3)?.parse().ok()
}

/// A connected FTP control channel.
pub struct FtpClient {
    ctrl: BufReader<TcpStream>,
}

impl FtpClient {
    /// Connect and read the server greeting (expects `220`).
    pub async fn connect(addr: impl tokio::net::ToSocketAddrs) -> Result<Self> {
        let stream = timed(TcpStream::connect(addr)).await?;
        let mut c = FtpClient {
            ctrl: BufReader::new(stream),
        };
        let (code, line) = c.read_reply().await?;
        if code != 220 {
            return Err(Error::other(format!(
                "unexpected FTP greeting: {}",
                line.trim()
            )));
        }
        Ok(c)
    }

    /// Read a (possibly multi-line) reply, returning its status code and full text.
    async fn read_reply(&mut self) -> Result<(u16, String)> {
        let mut line = String::new();
        if timed(self.ctrl.read_line(&mut line)).await? == 0 {
            return Err(Error::other("FTP control connection closed"));
        }
        let code = parse_code(&line)
            .ok_or_else(|| Error::other(format!("malformed FTP reply: {line:?}")))?;
        // Multi-line replies start "NNN-" and end with a line "NNN ".
        if line.as_bytes().get(3) == Some(&b'-') {
            loop {
                let mut l = String::new();
                if timed(self.ctrl.read_line(&mut l)).await? == 0 {
                    break;
                }
                let done = parse_code(&l) == Some(code) && l.as_bytes().get(3) == Some(&b' ');
                line.push_str(&l);
                if done {
                    break;
                }
            }
        }
        tracing::trace!(target: "mid_core::ftp", code, "ftp reply");
        Ok((code, line))
    }

    async fn send(&mut self, cmd: &str) -> Result<(u16, String)> {
        let stream = self.ctrl.get_mut();
        stream.write_all(cmd.as_bytes()).await?;
        stream.write_all(b"\r\n").await?;
        stream.flush().await?;
        self.read_reply().await
    }

    pub async fn login(&mut self, user: &str, pass: &str) -> Result<()> {
        let (code, line) = self.send(&format!("USER {user}")).await?;
        match code {
            230 => Ok(()),
            331 | 332 => {
                let (c2, l2) = self.send(&format!("PASS {pass}")).await?;
                if c2 == 230 || c2 == 202 {
                    Ok(())
                } else {
                    Err(Error::other(format!("FTP login failed: {}", l2.trim())))
                }
            }
            _ => Err(Error::other(format!("FTP USER rejected: {}", line.trim()))),
        }
    }

    pub async fn type_binary(&mut self) -> Result<()> {
        let (code, line) = self.send("TYPE I").await?;
        if code == 200 {
            Ok(())
        } else {
            Err(Error::other(format!("FTP TYPE I failed: {}", line.trim())))
        }
    }

    pub async fn size(&mut self, path: &str) -> Result<Option<u64>> {
        let (code, reply) = self.send(&format!("SIZE {path}")).await?;
        Ok(if code == 213 {
            parse_size(&reply)
        } else {
            None
        })
    }

    pub async fn pasv(&mut self) -> Result<SocketAddr> {
        let (code, reply) = self.send("PASV").await?;
        if code != 227 {
            return Err(Error::other(format!("FTP PASV failed: {}", reply.trim())));
        }
        let advertised = parse_pasv(&reply)
            .ok_or_else(|| Error::other(format!("unparseable PASV reply: {reply:?}")))?;
        // Use only the port: the data connection goes back to the server we are talking to,
        // never to whatever address the reply names (that would let a server aim us at a
        // third host, and it is also wrong behind NAT).
        Ok(SocketAddr::new(
            self.ctrl.get_ref().peer_addr()?.ip(),
            advertised.port(),
        ))
    }

    pub async fn rest(&mut self, offset: u64) -> Result<()> {
        let (code, line) = self.send(&format!("REST {offset}")).await?;
        if code == 350 {
            Ok(())
        } else {
            Err(Error::other(format!("FTP REST failed: {}", line.trim())))
        }
    }
}

/// How long any single FTP network step may take. Without a bound, a server that accepts the
/// connection and then says nothing would hold a download slot forever.
const STEP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// Run one network step under [`STEP_TIMEOUT`].
async fn timed<T>(step: impl std::future::Future<Output = std::io::Result<T>>) -> Result<T> {
    match tokio::time::timeout(STEP_TIMEOUT, step).await {
        Ok(done) => Ok(done?),
        Err(_) => Err(Error::other("FTP server stopped responding")),
    }
}

/// Download `url` into `part` (appending from `resume_from`), returning the total bytes now in
/// the file. Honors `control` for pause/stop (returns [`Error::Cancelled`], leaving `.part` for
/// a later resume). Resume uses `REST`.
pub async fn download_into(
    url: &str,
    part: &Path,
    resume_from: u64,
    progress: Option<&ProgressCallback>,
    control: Option<&Control>,
) -> Result<u64> {
    let t = parse_ftp_url(url)?;
    tracing::info!(target: "mid_core::ftp", host = %t.host, path = %t.path, resume_from, "ftp download start");
    let mut cli = FtpClient::connect((t.host.as_str(), t.port)).await?;
    cli.login(&t.user, &t.pass).await?;
    cli.type_binary().await?;
    let total = cli.size(&t.path).await.unwrap_or(None);

    // Passive data connection must be opened before RETR.
    let data_addr = cli.pasv().await?;
    if resume_from > 0 {
        cli.rest(resume_from).await?;
    }
    let mut data = timed(TcpStream::connect(data_addr)).await?;

    let (code, line) = cli.send(&format!("RETR {}", t.path)).await?;
    if code != 150 && code != 125 {
        return Err(Error::other(format!("FTP RETR failed: {}", line.trim())));
    }

    use tokio::fs::OpenOptions;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false) // keep already-downloaded bytes; we seek to resume_from
        .open(part)
        .await?;
    use tokio::io::AsyncSeekExt;
    file.seek(std::io::SeekFrom::Start(resume_from)).await?;

    let mut downloaded = resume_from;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if control.is_some_and(|c| c.is_cancelled()) {
            file.flush().await?;
            tracing::info!(target: "mid_core::ftp", downloaded, "ftp download cancelled");
            return Err(Error::Cancelled);
        }
        let n = tokio::select! {
            n = timed(data.read(&mut buf)) => n?,
            _ = crate::control::cancelled(control) => continue, // handled at the loop top
        };
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).await?;
        downloaded += n as u64;
        if let Some(cb) = progress {
            cb(Progress {
                downloaded,
                total,
                connections: 1,
            });
        }
    }
    file.flush().await?;
    drop(data);

    // Final transfer-complete reply (expects 226).
    let (code, line) = cli.read_reply().await?;
    if code != 226 && code != 250 {
        return Err(Error::other(format!(
            "FTP transfer incomplete: {}",
            line.trim()
        )));
    }
    if total.is_some_and(|t| t != downloaded) {
        return Err(Error::other(format!(
            "FTP transfer incomplete: {downloaded} of {} bytes",
            total.unwrap_or(0)
        )));
    }
    tracing::info!(target: "mid_core::ftp", downloaded, "ftp download complete");
    Ok(downloaded)
}

/// Probe an `ftp://` URL for size/filename (connect, login, `SIZE`), building a [`ResourceInfo`].
pub async fn probe(url: &str) -> Result<crate::detect::ResourceInfo> {
    use crate::detect::{ResourceInfo, ResourceKind};
    let t = parse_ftp_url(url)?;
    let mut cli = FtpClient::connect((t.host.as_str(), t.port)).await?;
    cli.login(&t.user, &t.pass).await?;
    cli.type_binary().await?;
    let size = cli.size(&t.path).await.unwrap_or(None);
    let filename = crate::detect::filename_from_url(url).unwrap_or_else(|| "download".to_string());
    Ok(ResourceInfo {
        final_url: url.to_string(),
        filename,
        content_type: None,
        size,
        // FTP supports REST-based resume; mid does single-stream FTP (no multi-connect).
        resumable: size.is_some(),
        kind: ResourceKind::File,
        validator: None,
    })
}

/// True when `url` is an FTP URL.
pub fn is_ftp(url: &str) -> bool {
    url.get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("ftp://"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_url_defaults_anonymous() {
        let t = parse_ftp_url("ftp://ftp.example.com/pub/file.zip").unwrap();
        assert_eq!(t.host, "ftp.example.com");
        assert_eq!(t.port, 21);
        assert_eq!(t.user, "anonymous");
        assert_eq!(t.path, "/pub/file.zip");
    }

    #[test]
    fn parse_url_with_credentials_and_port() {
        let t = parse_ftp_url("ftp://bob:secret@host.test:2121/dir/f.bin").unwrap();
        assert_eq!(t.user, "bob");
        assert_eq!(t.pass, "secret");
        assert_eq!(t.port, 2121);
        assert_eq!(t.path, "/dir/f.bin");
    }

    #[test]
    fn non_ftp_url_rejected() {
        assert!(parse_ftp_url("https://x/y").is_err());
        assert!(!is_ftp("https://x/y"));
        assert!(is_ftp("ftp://x/y"));
        assert!(is_ftp("FTP://x/y"));
    }

    #[test]
    fn pasv_reply_parsing() {
        let a = parse_pasv("227 Entering Passive Mode (127,0,0,1,195,80).").unwrap();
        assert_eq!(a.to_string(), "127.0.0.1:50000"); // 195*256 + 80
        assert!(parse_pasv("227 weird").is_none());
    }

    #[test]
    fn size_and_code_parsing() {
        assert_eq!(parse_size("213 1048576\r\n"), Some(1_048_576));
        assert_eq!(parse_size("550 no\r\n"), None); // "no" isn't a number
        assert_eq!(parse_code("220 ready"), Some(220));
        assert_eq!(parse_code("hi"), None);
    }
}
