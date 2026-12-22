# todo.md

Roadmap and status for **mid**. `[x]` done & verified, `[~]` in progress, `[ ]` not started.

## Milestone 1 — engine core (mid-core)
- [x] Workspace + crate scaffolding (`Cargo.toml`, modules)
- [x] `error` module (typed `Error`/`Result`)
- [x] `mime` — downloadable allow-list, MIME→ext, HLS/DASH manifest detection (unit-tested)
- [x] `segment` — byte-range planning (unit-tested)
- [x] `detect` — `probe()` + filename/size/range/classify (unit-tested)
- [x] `resume` — `.mid` sidecar, atomic save, validator `matches` (unit-tested)
- [x] `download` — segmented concurrent engine + single-stream fallback + finalize

## Milestone 2 — CLI (mid-cli)
- [x] `mid get` (connections, dir, output, overwrite) with indicatif progress
- [x] `mid probe` (detection report)
- [x] Smoke-tested `--help` / arg parsing

## Milestone 3 — tests & CI
- [x] 146 Rust tests + 10 extension unit tests + real-browser e2e (unit + integration) — segment/mime/detect/resume/download/ftp/
      checksum/spider/nmh/ipc/media/manager + work-stealing + failover + logging
- [x] Integration tests over local HTTP/FTP servers: detection, segmented byte-exact,
      resume, non-range fallback, HLS detection, FTP+REST, per-segment failover, work-stealing
- [x] `cargo fmt --check` clean, `cargo clippy -D warnings` clean
- [x] GitHub Actions CI — `ci.yml` (install script on Linux/macOS/Windows, extension e2e in
      Chrome + Edge, desktop app lint on all three, shellcheck + actionlint) and `release.yml`

## Milestone 4 — desktop app (Tauri + ui)
- [x] `src-tauri` crate (commands: `probe`, `download` with progress events)
- [x] Capabilities + window config + generated platform icons
- [x] Frontend: Vite + Tailwind + DM Mono + Lucide; builds clean
- [x] `cargo build` of src-tauri verified (Tauri + mid-core link)
- [x] **Premium sleek dark UI** — IDM-inspired IA (category sidebar + add-URL toolbar +
      downloads table), modernized; tree-shaken Lucide (601 KB→17 KB); verified via
      screenshot (empty + populated rows)
- [x] Real desktop app run and screenshotted (2026-12-17): hosting, IPC, CSP, layout fixes

## Milestone 5 — docs & memory
- [x] All 12 `memory/` docs
- [x] `LICENSE` (MIT), `.gitignore`
- [x] `README.md` (quickstart + architecture pointer)

## Backlog
- [x] HLS/DASH: parse manifest, download + assemble segments (S5 — `media.rs`)
- [x] FTP protocol support (S14 — `ftp.rs`, PASV/SIZE/REST resume)
- [x] Global rate limiting (token bucket — `ratelimit.rs`, speed-limit UI + CLI)
- [x] Persistent download queue across GUI restarts (S7 — JSON `store.rs`)
- [x] Browser-extension capture (S10 — MV3 extension + `nmh.rs`/`ipc.rs`)
- [x] Checksum verification (SHA-256) post-download (S15 — `checksum.rs`)
- [x] Work-stealing segmentation (S17) + per-segment failover (S16)
- [x] Site grabber / "Download All" (S13 — `spider.rs`)
- [x] CLI control of the running app + Ctrl-C pause (S11)
- [ ] Per-download cookies / referrer / user-agent from the browser extension (the capture
      message carries the fields; the host ignores them; needs the `cookies` permission)
- [x] Large-file (>4 GiB) check — opt-in: `MID_PERF_LARGE=1 scripts/bench.sh`
- [ ] Kernel "catch from any application" capture — **out of scope** (per-OS drivers; the
      browser extension covers capture)

## Hardening pass (2026-12-17) — done
- [x] Malware screen + quarantine-until-accepted (`safety.rs`), OS origin mark, `mid scan/accept`
- [x] Background daemon, service install, app ⇄ daemon handover, auto-resume (`host.rs`)
- [x] `mid browser install`, fixed extension ID, extension unit + real-browser tests
- [x] `scripts/` (install.sh, install.ps1, bench.sh), CI + release workflows, reel, AGENTS.md
- [x] 30+ review defects fixed with regression tests (see handover 2026-12-17 20:10)

## Windows setup (2026-12-19), branch windows-setup
- [x] One installer sets up everything: NSIS bundles `mid.exe` + `extension/`, hooks run
      `mid path install` + `mid browser install` (and the reverse on uninstall)
- [x] "Connect your browser" card: opens the browser's extensions page (copies the address,
      Edge ignores it on the command line), shows the extension folder, turns green on check-in
- [x] Extension pings mid with its browser on install/startup; mid remembers per browser
- [x] Bridge starts mid when a download arrives and mid is closed; no console flashes
- [x] End-to-end on a real machine: install over 0.1.1, PATH, real Brave/Edge reach mid, capture
      with the app closed starts it, reinstall keeps it connected, uninstall cleans keys/PATH
- [ ] Card: one-click copy of `edge://extensions`; "Check setup" verdict per browser
- [ ] Why a check-in from loading the extension into the user's own Edge was not recorded
- [ ] `register_if_missing` on Windows checks only the manifest file, not the registry keys
- [ ] Register only browsers that are installed; offer yt-dlp/ffmpeg via winget

## Follow-ups
- [ ] Decide: build the schedule firing loop, or delete the unused schedule model in `queue.rs`
- [ ] Decide: expose proxy/auth (`config.rs`) in Options and the CLI, or delete it
- [ ] Deduplicate test helpers into `tests/common` (Route default, log capture, status polling)
- [ ] Verify on real Windows/Linux machines: Defender output parsing, Zone.Identifier,
      registry + Run-key setup, systemd unit (CI compiles and tests them; nobody has watched
      them run interactively)
- [ ] EICAR end-to-end test where ClamAV is installed
- [ ] "Scanning" phase in `Progress`/UI for large files (the row says Downloading meanwhile)
- [x] Tray icon / close-to-background for the desktop app (0.1.5)
- [ ] Watch 0.1.5 on a real Mac and a real Ubuntu: tray, Dock bounce, notifications, login entry
      (CI compiles and lints them; nobody has seen them run). Alex has a Mac.
- [ ] Browser registration (`main.rs`, `register_if_missing`) saves `current_exe`, which inside an
      AppImage is a temporary mount. Use `autostart::lasting_exe` there too, and try an AppImage as
      the native-messaging host on a real Linux machine
- [ ] Buttons on macOS and Linux notifications (`ponytail:` note in `desktop.rs`)
- [ ] `--mid-faint` text is 2.9:1 on the background; WCAG AA wants 4.5:1. Used for column heads and hints
- [ ] Schedule firing loop (queues are a data model only)
- [ ] DASH `SegmentTemplate`; audio+video muxing; cancel for `grab`
- [ ] Code-sign + notarize release bundles (release.yml produces unsigned artifacts)

## Notes
- Engine stays UI-agnostic; new UI work must not move logic out of `mid-core`.
- Keep dependency footprint lean (see `test.md` memory budget).
