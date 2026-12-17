# instruction.md

Complete implementation guidance for **mid**.

## Directory structure
```
mid/
├─ Cargo.toml, .cargo/config.toml     # workspace (mid-core, mid-cli); test env for cargo runs
├─ crates/mid-core/{src,tests}        # engine library + integration/regression/perf tests
├─ crates/mid-cli/{src,tests}         # `mid` binary: main, remote, daemon, setup + CLI e2e tests
├─ src-tauri/                         # desktop app (own workspace): thin shell over mid-core::host
├─ index.html, ui/src/{main.js,styles.css}, vite/tailwind/postcss configs, package.json
├─ extension/                         # MV3 extension (manifest, background.js, options)
├─ tests/extension/                   # extension unit + real-browser e2e
├─ scripts/                           # install.sh, install.ps1, bench.sh
├─ .github/workflows/                 # ci.yml, release.yml
├─ docs/                              # reel.mp4, reel.gif
├─ AGENTS.md                          # entry point for contributors and agents
└─ memory/                            # this living documentation
```

## Coding standards
- Rust 2021; format with `rustfmt` (default config); lint with `clippy -D warnings`.
- Errors: `thiserror` in the library (`mid_core::Error`), `anyhow` at the CLI boundary.
- No `unwrap()`/`expect()` in library code paths that can fail at runtime; reserve them
  for truly-impossible cases and tests.
- Public items are documented with `///`; modules with `//!`.
- Keep pure logic (planning, parsing, classification) free of I/O so it is unit-testable.

## Module conventions (mid-core)
- `mime` — MIME/extension tables and classifiers (pure).
- `segment` — byte-range planning (pure).
- `detect` — probe + header/URL parsing → `ResourceInfo`.
- `resume` — `.mid` sidecar state (atomic save; validator-checked `matches`).
- `download` — concurrent engine (`Downloader`), single-stream fallback, finalization.

## Process flow (a download)
`probe` (1-byte ranged GET) → classify + size + resumable → plan segments (if resumable &
size known & >1 connection) → pre-size `.part` → N concurrent ranged GETs writing to their
offsets, persisting `.mid` every 500ms → verify total == size → remove `.mid` → rename
`.part` → final. Non-resumable: single streaming GET.

## Adding a feature (recipe)
1. Add/extend a pure function and unit-test it.
2. Wire it into the engine; add an integration test against `tests/common` server.
3. Expose via CLI flag and/or Tauri command as needed.
4. Run fmt + clippy + test. Update `memory/` (todo, handover, architecture/mindmap).

## Build & run
```
cargo build --workspace            # engine + CLI
cargo run -p mid-cli -- get <URL>  # CLI
npm install && npm run build       # frontend
npm run tauri dev                  # desktop app (dev)
npm run tauri build                # desktop bundle (needs per-OS WebView deps)
```

## Deployment / CI
`.github/workflows/ci.yml` runs `scripts/install.sh` / `install.ps1` (every check + build +
install + daemon smoke test) on Linux/macOS/Windows, the extension e2e in Chrome and Edge,
and lints the desktop app on all three. `release.yml` builds CLI binaries and app bundles on
a `v*` tag into a draft release.

## Optimization principles
Stream, don't buffer whole files. Cap connections (`MAX_CONNECTIONS`). Debounce state
saves. Measure before optimizing (see `test.md` performance section).
