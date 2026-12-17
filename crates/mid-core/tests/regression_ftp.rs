//! Regression tests for FTP client defects found in review (percent-encoded paths, PASV
//! replies naming a foreign address).

use mid_core::ftp;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Cfg {
    /// Address to advertise in the 227 reply (None = the real data listener on 127.0.0.1).
    pasv_ip: Option<[u8; 4]>,
}

async fn serve_one(ctrl: TcpListener, body: Vec<u8>, cfg: Cfg, log: Arc<Mutex<Vec<String>>>) {
    let (sock, _) = ctrl.accept().await.unwrap();
    let (r, mut w) = sock.into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"220 mock\r\n").await.unwrap();
    let mut data: Option<TcpListener> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        log.lock().unwrap().push(line.clone());
        let up = line.to_uppercase();
        if up.starts_with("USER") {
            w.write_all(b"331 pw\r\n").await.unwrap();
        } else if up.starts_with("PASS") {
            w.write_all(b"230 ok\r\n").await.unwrap();
        } else if up.starts_with("TYPE") {
            w.write_all(b"200 ok\r\n").await.unwrap();
        } else if up.starts_with("SIZE") {
            w.write_all(format!("213 {}\r\n", body.len()).as_bytes())
                .await
                .unwrap();
        } else if up.starts_with("PASV") {
            let dl = TcpListener::bind("0.0.0.0:0").await.unwrap();
            let port = dl.local_addr().unwrap().port();
            let ip = cfg.pasv_ip.unwrap_or([127, 0, 0, 1]);
            w.write_all(
                format!(
                    "227 Entering Passive Mode ({},{},{},{},{},{})\r\n",
                    ip[0],
                    ip[1],
                    ip[2],
                    ip[3],
                    port >> 8,
                    port & 0xff
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            data = Some(dl);
        } else if up.starts_with("RETR") {
            let dl = data.take().unwrap();
            w.write_all(b"150 go\r\n").await.unwrap();
            let (mut d, peer) = dl.accept().await.unwrap();
            log.lock().unwrap().push(format!(
                "DATA-PEER-LOCAL {} <- {}",
                d.local_addr().unwrap().ip(),
                peer.ip()
            ));
            d.write_all(&body).await.unwrap();
            drop(d);
            w.write_all(b"226 done\r\n").await.unwrap();
        } else {
            w.write_all(b"200 ok\r\n").await.unwrap();
        }
    }
}

async fn run(url_path: &str, cfg: Cfg) -> (mid_core::Result<u64>, Vec<String>) {
    let ctrl = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = ctrl.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let l2 = log.clone();
    tokio::spawn(serve_one(ctrl, vec![7u8; 5000], cfg, l2));
    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("f.part");
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ftp::download_into(
            &format!("ftp://127.0.0.1:{port}{url_path}"),
            &part,
            0,
            None,
            None,
        ),
    )
    .await
    .unwrap_or_else(|_| Err(mid_core::Error::other("timed out")));
    let l = log.lock().unwrap().clone();
    (r, l)
}

/// F1: the URL path (and user name) are sent percent-ENCODED on the control channel.
#[tokio::test]
async fn f1_path_is_percent_decoded_before_retr() {
    let (r, log) = run("/pub/my file (1).bin", Cfg { pasv_ip: None }).await;
    let retr = log
        .iter()
        .find(|l| l.starts_with("RETR"))
        .cloned()
        .unwrap_or_default();
    println!("result={r:?}\nserver saw: {retr:?}");
    assert_eq!(retr, "RETR /pub/my file (1).bin");
}

/// F2: the data connection must go to the control peer, whatever IP the 227 reply names.
#[tokio::test]
async fn f2_pasv_foreign_address_is_not_followed() {
    // A non-loopback address of this machine stands in for "some other host".
    let lan = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .ok()
        .and_then(|a| match a.ip() {
            std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => {
                Some(v4.octets())
            }
            _ => None,
        });
    let Some(ip) = lan else {
        println!("SKIP: no non-loopback IPv4 address on this machine");
        return;
    };
    let (r, log) = run("/f.bin", Cfg { pasv_ip: Some(ip) }).await;
    let peer = log
        .iter()
        .find(|l| l.starts_with("DATA-PEER-LOCAL"))
        .cloned();
    println!(
        "control peer: 127.0.0.1; 227 advertised {ip:?}; result={r:?}; data connection: {peer:?}"
    );
    // The server advertised its LAN address; the client must ignore it and connect the data
    // channel to the address it is already talking to.
    assert_eq!(
        peer.as_deref(),
        Some("DATA-PEER-LOCAL 127.0.0.1 <- 127.0.0.1"),
        "the data connection must go to the control peer, not the advertised address"
    );
    assert_eq!(r.ok(), Some(5000));
}
