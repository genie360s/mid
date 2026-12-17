//! Tracing/log initialization for mid's binaries (CLI, desktop app).
//!
//! The engine and manager emit `tracing` spans/events; this just installs a subscriber so
//! those become visible. Call once at startup. Honors `RUST_LOG` when set, otherwise uses a
//! sensible default (`info`, or `debug` with `verbose`).

use tracing_subscriber::{fmt, EnvFilter};

/// Install a stderr subscriber. Idempotent: a second call is a no-op (never panics).
pub fn init(verbose: bool) {
    let default = if verbose {
        "mid=debug,mid_core=debug"
    } else {
        "mid=info,mid_core=info"
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    let _ = fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_writer(std::io::stderr)
        .try_init();
}
