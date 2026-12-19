# AGENTS.md

Guidance for anyone — human or coding agent — changing this repository.

## Start here

1. `memory/session_start.md` — the start-of-session checklist and definition of done.
2. `memory/architecture.md` — how the pieces fit; `memory/handover_session.md` — what changed last.
3. The module docs (`//!` at the top of each file) are kept accurate; read the one you touch.

## The one command

```bash
./scripts/install.sh --check     # format, lint, all tests, extension tests, UI build
```

A change is done when this passes and the behaviour it adds or fixes has a test that fails
without it. CI runs the same script on Linux, macOS and Windows.

## Rules that keep this codebase maintainable

- **Logic lives in `mid-core`.** The CLI, the desktop app and the extension are thin clients;
  if two front ends need something, it belongs in the engine (see `host.rs`: the app and the
  daemon run the same `Host`).
- **Pure functions first.** Parsing, planning and judging (`segment`, `detect`, `safety::inspect`
  / `judge`, `setup::host_manifest`) take values and return values, so they are unit-tested
  without I/O. Keep I/O at the edges.
- **Trust boundaries are explicit:** server responses, sidecar files on disk, IPC requests and
  everything rendered in the UI are untrusted. Server-controlled strings go through `esc()` in
  `ui/src/main.js`; captured filenames go through `sanitize_filename`.
- **No new dependency for a few lines.** Check the standard library and what is already in
  `Cargo.lock` first.
- **A deliberate shortcut carries a `// ponytail:` comment** naming its ceiling and the upgrade
  path. `grep -rn "ponytail:"` lists them all.
- **Every fixed bug gets a regression test** (`crates/mid-core/tests/regression_*.rs`).

## Where things are

| Change | Look in |
|---|---|
| Transfer behaviour, resume, timeouts | `crates/mid-core/src/download.rs`, `resume.rs`, `segment.rs` |
| Malware screening, quarantine policy | `crates/mid-core/src/safety.rs` |
| Download list, pause/resume, naming | `crates/mid-core/src/manager.rs` |
| App/daemon shared behaviour, IPC requests | `crates/mid-core/src/host.rs`, `ipc.rs`, `nmh.rs` |
| A CLI command | `crates/mid-cli/src/main.rs` (+ `remote.rs`, `daemon.rs`, `setup.rs`) |
| A desktop-app command | `src-tauri/src/main.rs`, then `ui/src/main.js` |
| YouTube and other video pages, formats | `crates/mid-core/src/site.rs` (drives the user's yt-dlp) |
| The extension | `extension/background.js`, tests in `tests/extension/` |
| Install / CI / version | `scripts/`, `.github/workflows/`, `VERSION` |

## Things that are easy to get wrong

- `src-tauri` is its own Cargo workspace: build, lint and format it with
  `--manifest-path src-tauri/Cargo.toml`.
- On Windows the app bundles `target/release/mid.exe`, and Tauri's build script will not
  compile `src-tauri` until that file exists: run `cargo build --release -p mid-cli` first
  (`npm run tauri dev`/`build` and `install.ps1 -App` do it for you).
- Tests must never touch the user's real mid state: set `MID_DATA_DIR` to a temp directory.
- `.cargo/config.toml` sets `MID_OS_SCANNERS=0` for everything cargo launches, so `cargo test`
  and `cargo run` skip Defender/ClamAV/Gatekeeper. To try real scanners from source, run the
  built binary directly (`target/debug/mid scan <file>`).
- The version is written once, in `VERSION`. Never edit it in a manifest: run
  `node scripts/version.mjs <new>` (or with no argument to re-sync). `--check` runs in the
  install scripts and fails on any mismatch.
- The extension ID and the host name appear in more than one file; a unit test
  (`tests/extension/unit.test.mjs`) fails if they drift apart.
- `research/`, `reference/` and `idman643build20/` are local research material: git-ignored,
  never shipped, never copied from.
