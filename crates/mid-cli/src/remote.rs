//! Commands that talk to the running host (desktop app or `mid daemon`) over loopback IPC.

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
        for reason in e
            .error
            .iter()
            .chain(e.safety.iter().flat_map(|r| &r.reasons))
        {
            println!("{:>4}  {:<12} {:>6}    ! {reason}", "", "", "");
        }
    }
}
