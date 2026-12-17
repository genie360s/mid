# test.md

Testing philosophy and verification methodology for **mid**. Goal: zero-hallucination
correctness — every feature, fix, and refactor is proven, not asserted.

## Mandate
A change is **incomplete** until the relevant tests pass and performance stays within
thresholds. No fabricated implementations, no unsupported assumptions.

## Test types (apply where relevant)
| Type | Where | What it proves |
|------|-------|----------------|
| **Unit** | `#[cfg(test)]` in each module | pure logic: segment planning, MIME classify, filename resolution, resume `matches`, content-range parse |
| **Integration** | `crates/mid-core/tests/` | real engine over a local HTTP server: detection, segmented download byte-exactness, resume, non-range fallback |
| **Regression** | add a test per fixed bug | the bug cannot return |
| **Smoke** | `mid --help`, `mid probe` | the binary runs and parses args |
| **End-to-end** | `mid get <url>` against a local server fixture | full CLI path |
| **Performance** | `cargo test --release`, optional `criterion` bench | throughput/overhead vs. baseline |

## Current suite (observed 2026-12-17)
Run everything with `./scripts/install.sh --check`.

| Where | What |
|---|---|
| `crates/mid-core/src/*` (`#[cfg(test)]`) | 96 unit tests: pure logic incl. `safety` verdict rules, rate-limiter debt, IPC token-file perms and timeouts |
| `tests/download_tests.rs`, `workstealing_tests.rs`, `failover_tests.rs` | byte-exact segmented/single downloads, resume, work-stealing, dropped-connection failover |
| `tests/manager_tests.rs` | lifecycle, pause of queued, pause→resume race, unique names, delete leaves nothing |
| `tests/host_tests.rs` | IPC control, capture trust boundary, quarantine→accept, resume across hosts, app⇄daemon takeover |
| `tests/regression_*.rs` | one test per defect found in review (sidecars, stalled link, FTP, store race, parsers) |
| `tests/ftp_tests.rs`, `media_tests.rs`, `logging_tests.rs` | FTP + REST, HLS/DASH assembly, tracing |
| `tests/perf_tests.rs` (ignored) | throughput, SHA-256, screen cost, >4 GiB (`scripts/bench.sh`) |
| `crates/mid-cli/tests/cli_tests.rs` | the real binary: get/scan/accept, daemon lifecycle, native-messaging bridge |
| `tests/extension/unit.test.mjs` | worker + options against a mocked `chrome` (10 tests) |
| `tests/extension/e2e.mjs` | real Chrome/Edge over CDP against a real daemon |

Tests never touch real user state (`MID_DATA_DIR` → temp) and skip machine scanners
(`MID_OS_SCANNERS=0` via `.cargo/config.toml`).

## What every download test must assert
- **Byte-exactness:** `fs::read(dest) == source_bytes`.
- **Cleanup:** no leftover `.part` / `.mid` on success.
- **Resume safety:** a size/validator change invalidates stale state (no silent corruption).

## Incremental validation
Run after every change:
```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
All three must be green before a change is considered done. CI enforces the same on
Linux/macOS/Windows (`.github/workflows/ci.yml`).

## Resource profiling & budgets
- Stream to disk; never buffer a whole file in memory. Peak memory per download should be
  O(connections × chunk), not O(file size).
- Cap concurrency (`MAX_CONNECTIONS`) to bound sockets/threads.
- Profile CPU/memory with `/usr/bin/time -l` (macOS) or `heaptrack`/`valgrind massif`
  (Linux) when changing the hot path; compare against the previous baseline and record
  regressions in `handover_session.md`.
- Keep the dependency tree lean (lazy features, `default-features = false` where possible)
  to hold the build/runtime footprint down.

## Edge cases to keep covered
Missing `Content-Length`; server ignoring `Range` mid-download (rejected per-segment);
redirects; changed resource on resume (validator mismatch); path-traversal filenames;
zero-length and single-byte files; connections > size (clamped).

## Not-yet-tested (tracked in todo.md)
Real antivirus detections (EICAR with ClamAV/Defender); proxy/auth; interactive Windows/Linux
behaviour of `mid browser/service install` (compiled and unit-tested, not watched running).
