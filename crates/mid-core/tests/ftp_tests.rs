//! End-to-end FTP tests against a minimal in-test mock FTP server (control + passive data).

use mid_core::ftp;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// Serve exactly one FTP client: greet, accept login, answer SIZE, open a PASV data channel, and
/// stream `body[rest..]` on RETR (honoring a prior REST offset).
async fn serve_one(ctrl: TcpListener, body: Vec<u8>) {
    let (sock, _) = ctrl.accept().await.unwrap();
    let (r, mut w) = sock.into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"220 mock mid-ftp\r\n").await.unwrap();

    let mut rest: u64 = 0;
    let mut data_listener: Option<TcpListener> = None;

    while let Ok(Some(line)) = lines.next_line().await {
        let up = line.to_uppercase();
        if up.starts_with("USER") {
            w.write_all(b"331 need password\r\n").await.unwrap();
        } else if up.starts_with("PASS") {
            w.write_all(b"230 logged in\r\n").await.unwrap();
        } else if up.starts_with("TYPE") {
            w.write_all(b"200 type set\r\n").await.unwrap();
        } else if up.starts_with("SIZE") {
            w.write_all(format!("213 {}\r\n", body.len()).as_bytes())
                .await
                .unwrap();
        } else if up.starts_with("PASV") {
            let dl = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = dl.local_addr().unwrap().port();
            let (p1, p2) = (port >> 8, port & 0xff);
            w.write_all(format!("227 Entering Passive Mode (127,0,0,1,{p1},{p2})\r\n").as_bytes())
                .await
                .unwrap();
            data_listener = Some(dl);
        } else if up.starts_with("REST") {
            rest = line[4..].trim().parse().unwrap_or(0);
            w.write_all(b"350 restart ok\r\n").await.unwrap();
        } else if up.starts_with("RETR") {
            let dl = data_listener.take().expect("PASV before RETR");
            w.write_all(b"150 opening data\r\n").await.unwrap();
            let (mut dsock, _) = dl.accept().await.unwrap();
            dsock.write_all(&body[rest as usize..]).await.unwrap();
            drop(dsock); // EOF on the data channel
            w.write_all(b"226 transfer complete\r\n").await.unwrap();
        } else if up.starts_with("QUIT") {
            w.write_all(b"221 bye\r\n").await.unwrap();
            break;
        } else {
            w.write_all(b"200 ok\r\n").await.unwrap();
        }
    }
}

fn body(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

#[tokio::test]
async fn ftp_download_full_byte_exact() {
    let body = body(20_000);
    let ctrl = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = ctrl.local_addr().unwrap().port();
    let b2 = body.clone();
    tokio::spawn(async move { serve_one(ctrl, b2).await });

    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("file.bin.part");
    let url = format!("ftp://127.0.0.1:{port}/file.bin");
    let total = ftp::download_into(&url, &part, 0, None, None)
        .await
        .unwrap();

    assert_eq!(total, body.len() as u64);
    assert_eq!(std::fs::read(&part).unwrap(), body);
}

#[tokio::test]
async fn ftp_resume_via_rest_appends_remainder() {
    let body = body(20_000);
    let half = 8_000u64;
    let ctrl = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = ctrl.local_addr().unwrap().port();
    let b2 = body.clone();
    tokio::spawn(async move { serve_one(ctrl, b2).await });

    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("file.bin.part");
    std::fs::write(&part, &body[..half as usize]).unwrap(); // simulate a partial download

    let url = format!("ftp://127.0.0.1:{port}/file.bin");
    let total = ftp::download_into(&url, &part, half, None, None)
        .await
        .unwrap();

    assert_eq!(total, body.len() as u64);
    assert_eq!(
        std::fs::read(&part).unwrap(),
        body,
        "resume must reassemble byte-exact"
    );
}
