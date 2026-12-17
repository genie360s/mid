//! Commands that talk to the running host (desktop app or `mid daemon`) over loopback IPC,
//! plus the native-messaging bridge browsers launch.

use anyhow::{anyhow, Result};
use mid_core::ipc::{self, IpcInfo};
use mid_core::manager::DownloadEntry;
use mid_core::nmh::{HostMessage, HostReply};

/// The running host's IPC rendezvous, or a friendly error if nothing is running.
pub fn connect() -> Result<IpcInfo> {
    let path = ipc::ipc_path(&crate::data_dir());
    if !ipc::is_alive(&path) {
        return Err(anyhow!(
            "mid is not running — open the desktop app or run `mid daemon --detach`"
        ));
    }
    Ok(ipc::read_info(&path)?)
}

/// Send one request and print the reply (exit non-zero on an error reply).
pub fn control(msg: HostMessage) -> Result<()> {
    match ipc::send(&connect()?, &msg)? {
        HostReply::Ok { message } => println!("{message}"),
        HostReply::Downloads { downloads } => print_downloads(&downloads),
        HostReply::Pong => println!("mid is running"),
        HostReply::Error { message } => {
            eprintln!("error: {message}");
            std::process::exit(1);
        }
    }
    Ok(())
}

fn print_downloads(downloads: &[DownloadEntry]) {
    if downloads.is_empty() {
        println!("(no downloads)");
        return;
    }
    println!("{:>4}  {:<12} {:>6}  NAME", "ID", "STATUS", "PROG");
    for e in downloads {
        let pct = match e.size {
            Some(s) if s > 0 => format!("{}%", (e.downloaded * 100 / s).min(100)),
            _ => "—".to_string(),
        };
        let status = format!("{:?}", e.status).to_lowercase();
        println!("{:>4}  {:<12} {:>6}  {}", e.id, status, pct, e.filename);
        for reason in e.safety.iter().flat_map(|r| &r.reasons) {
            println!("{:>4}  {:<12} {:>6}    ! {reason}", "", "", "");
        }
    }
}

/// The native-messaging host: read framed messages from the browser on stdin, forward each to
/// the running host, and write the reply to stdout. Blocking — a short-lived process the
/// browser launches per message.
pub fn nmh() -> Result<()> {
    let info = ipc::read_info(&ipc::ipc_path(&crate::data_dir())).ok();
    let (stdin, stdout) = (std::io::stdin(), std::io::stdout());
    mid_core::nmh::serve(stdin.lock(), stdout.lock(), |msg| match (&info, msg) {
        // Only what a browser legitimately needs crosses this bridge.
        (Some(i), msg @ (HostMessage::Capture(_) | HostMessage::Ping)) => {
            ipc::send(i, &msg).unwrap_or_else(|_| HostReply::error("mid is not running"))
        }
        (None, _) => HostReply::error("mid is not running"),
        (Some(_), _) => HostReply::error("not available to browser extensions"),
    })?;
    Ok(())
}
