//! Performance checks — ignored by default so `cargo test` stays fast. Run them optimized:
//!
//! ```text
//! cargo test --release -p mid-core --test perf_tests -- --ignored --nocapture --test-threads=1
//! ```
//!
//! They print throughput and assert only generous floors (to catch an order-of-magnitude
//! regression, not to benchmark a machine). `scripts/bench.sh` wraps this and adds peak memory.

mod common;

use common::{start, Route};
use mid_core::download::{DownloadOptions, Downloader};
use mid_core::safety::Policy;
use std::sync::Arc;
use std::time::Instant;

const MIB: usize = 1024 * 1024;

/// Download a `size`-byte body over loopback with `connections`, returning MiB/s.
async fn throughput(size: usize, connections: u32) -> f64 {
    let body = Arc::new(vec![0xA5u8; size]);
    let served = body.clone();
    let server = start(move |_| {
        Some(Route {
            body: served.clone(),
            content_type: "application/octet-stream".into(),
            content_disposition: None,
            etag: Some("perf".into()),
            supports_range: true,
            throttle: None,
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions {
        connections,
        output_dir: dir.path().to_path_buf(),
        filename: Some("perf.bin".into()),
        overwrite: true,
        // Measure the transfer engine; the safety screen is measured on its own below.
        safety: Policy {
            enabled: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let started = Instant::now();
    let path = Downloader::new()
        .unwrap()
        .download(&format!("{}/perf.bin", server.base_url()), &opts, None)
        .await
        .unwrap();
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(std::fs::metadata(path).unwrap().len(), size as u64);
    size as f64 / MIB as f64 / secs
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "performance check; run with --release --ignored"]
async fn engine_throughput_over_loopback() {
    for connections in [1, 4, 8, 16] {
        let rate = throughput(512 * MIB, connections).await;
        println!("perf: download 512 MiB, {connections:>2} connection(s): {rate:>8.0} MiB/s");
        assert!(rate > 100.0, "{connections} connections: {rate:.0} MiB/s");
    }
}

/// The size-gated large-file check: past 4 GiB, where 32-bit offsets would wrap. Opt in with
/// `MID_PERF_LARGE=1` (needs ~5 GiB of free disk).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs MID_PERF_LARGE=1 and ~5 GiB of disk"]
async fn file_larger_than_4_gib_downloads_whole() {
    if std::env::var_os("MID_PERF_LARGE").is_none() {
        println!("perf: skipped (set MID_PERF_LARGE=1)");
        return;
    }
    // The test server serves from memory, so this also needs that much RAM.
    let rate = throughput(4 * 1024 * MIB + 123_457, 8).await;
    println!("perf: download 4 GiB + 123457 B, 8 connections: {rate:.0} MiB/s");
}

#[test]
#[ignore = "performance check; run with --release --ignored"]
fn sha256_throughput() {
    let data = vec![0x5Au8; 256 * MIB];
    let started = Instant::now();
    let digest = mid_core::checksum::sha256_hex(&data);
    let rate = 256.0 / started.elapsed().as_secs_f64();
    println!(
        "perf: sha256 of 256 MiB: {rate:.0} MiB/s ({})",
        &digest[..12]
    );
    assert!(rate > 50.0, "{rate:.0} MiB/s");
}

#[test]
#[ignore = "performance check; run with --release --ignored"]
fn safety_screen_cost() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("big.zip");
    std::fs::write(&file, vec![0u8; 64 * MIB]).unwrap();
    let started = Instant::now();
    let report = mid_core::safety::screen(&file, "big.zip", None, &Policy::default());
    println!(
        "perf: safety screen of a 64 MiB inert file: {:.1} ms ({:?}, cleared by {:?})",
        started.elapsed().as_secs_f64() * 1000.0,
        report.verdict,
        report.cleared_by
    );
}
