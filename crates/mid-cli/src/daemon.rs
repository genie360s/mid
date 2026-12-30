//! `mid daemon` — run the host with no window, so the browser extension and the CLI work
//! while the desktop app is closed.
//!
//! The daemon and the desktop app never serve at once. If the app is running (or starts
//! later and asks the daemon to yield), the daemon stands by and takes over again when the
//! app is gone. Downloads in flight at a handover are resumed by whichever host comes next.

use anyhow::{bail, Context, Result};
use mid_core::host::{Host, Stop};
use mid_core::ipc;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Start `mid daemon` as a detached background process and return once it is serving.
pub fn detach() -> Result<()> {
    let data = crate::data_dir();
    let rendezvous = ipc::ipc_path(&data);
    if ipc::is_alive(&rendezvous) {
        println!("mid is already running");
        return Ok(());
    }
    let log_path = data.join("mid").join("daemon.log");
    std::fs::create_dir_all(data.join("mid"))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;

    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0); // survive the terminal closing
    #[cfg(windows)]
    {
        release_inherited_stdio();
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        std::os::windows::process::CommandExt::creation_flags(
            &mut cmd,
            CREATE_NEW_PROCESS_GROUP | mid_core::browser::CREATE_NO_WINDOW,
        );
    }
    let child = cmd.spawn().context("could not start the daemon")?;

    for _ in 0..50 {
        if ipc::is_alive(&rendezvous) {
            println!(
                "mid daemon running in the background (pid {}, log: {})",
                child.id(),
                log_path.display()
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the daemon did not come up; see {}", log_path.display())
}

/// On Windows a child inherits every inheritable handle of its parent, and this process's own
/// stdout/stderr are inheritable (that is how it received them). Left alone, the detached
/// daemon would keep the launcher's output pipe open, and whoever captures the output of
/// `mid daemon --detach` (a script, a test, an installer) would wait for the daemon to exit.
#[cfg(windows)]
fn release_inherited_stdio() {
    use std::os::windows::io::AsRawHandle;
    extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: plain kernel32 call on this process's own standard handles; a null or
        // invalid handle makes it fail harmlessly, and the result is not needed.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Resolves when the process is asked to terminate (Ctrl-C, or SIGTERM from a service manager).
async fn terminated() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Run the host in the foreground until told to shut down.
pub async fn run() -> Result<()> {
    mid_core::logging::init(false);
    let data = crate::data_dir();
    let rendezvous = ipc::ipc_path(&data);
    let downloads = dirs::download_dir().unwrap_or_else(|| ".".into());
    // Cleared once it serves: from then on it stands by for handovers like any daemon.
    let mut on_demand = std::env::var_os(mid_core::browser::DAEMON_ON_DEMAND).is_some();

    // Watch for termination once, for the whole run: a signal that arrives between two waits
    // (say, during a handover to the desktop app) must still be seen by the next one.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        terminated().await;
        let _ = stop_tx.send(true);
    });
    let asked_to_stop = || {
        let mut rx = stop_rx.clone();
        async move {
            let _ = rx.wait_for(|stop| *stop).await;
        }
    };

    loop {
        // Stand by while another host (the desktop app) is serving.
        if ipc::is_alive(&rendezvous) {
            if on_demand {
                break; // started for a download someone else is already taking
            }
            tracing::info!(target: "mid", "another mid host is serving; standing by");
            while ipc::is_alive(&rendezvous) {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    _ = asked_to_stop() => return Ok(()),
                }
            }
        }

        let host = match Host::open(&data, downloads.clone(), true) {
            Ok(host) => host,
            // Another host won a start-up race and is about to serve: stand by again.
            Err(mid_core::Error::AlreadyRunning) => {
                // Leave only for a host that serves, not one that is still shutting down.
                if on_demand && ipc::is_alive(&rendezvous) {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                    _ = asked_to_stop() => return Ok(()),
                }
            }
            Err(e) => return Err(e.into()),
        };
        host.serve_ipc()?;
        on_demand = false;
        tracing::info!(target: "mid", data = %data.display(), "daemon serving");
        let stop = tokio::select! {
            stop = host.stopped() => stop,
            _ = asked_to_stop() => Stop::Shutdown,
        };
        host.close().await;
        if stop == Stop::Shutdown {
            tracing::info!(target: "mid", "daemon stopped");
            return Ok(());
        }
        // Yielded: give the desktop app a moment to start serving before watching for it to leave.
        tracing::info!(target: "mid", "yielding to the desktop app");
        for _ in 0..30 {
            if ipc::is_alive(&rendezvous) {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = asked_to_stop() => return Ok(()),
            }
        }
    }
    // Two downloads that arrive while mid is closed start two daemons. The one that lost has
    // nothing to do, and standing by would make mid unstoppable: it would take over after
    // every `mid shutdown`.
    tracing::info!(target: "mid", "another mid host is already serving; leaving");
    Ok(())
}
