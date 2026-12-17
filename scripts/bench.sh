#!/bin/sh
# Run mid's performance checks (optimized build): engine throughput over loopback at 1/4/8/16
# connections, SHA-256 speed, and the cost of the safety screen. See
# crates/mid-core/tests/perf_tests.rs. Add MID_PERF_LARGE=1 for the >4 GiB download check.
set -eu
cd "$(dirname "$0")/.."
cargo test --release --locked -p mid-core --test perf_tests -- --ignored --nocapture --test-threads=1 |
  grep -o 'perf: .*\|test result.*'
