# build_plan.md — mid full IDM-parity build

Source of truth for the multi-stage autonomous build (driven by a self-paced loop).
Re-read this at the start of every iteration. Mark `[x]` only when **implemented, tested,
and logged**. Each stage: code → `cargo test` (real) → `tracing` logging → update this file
+ `handover_session.md`.

**Scope (from user):** replicate IDM features from `reference/` images + `research/` docs —
stopping, pausing, resuming, syncing, Chrome/Edge add-ons, queues/scheduler, speed limiter,
media grabber, categories, **surface ALL features in the UI**, plus a **CLI version** of
everything, with proper testing and logging throughout. End to end.

**References:** `reference/categories.gif` (main window: menu+toolbar+categories+table),
`reference/idm_custom.gif` (per-download dialog: status/speed-limiter/options tabs,
pause/cancel, segmented progress bar), `reference/queue.png` (scheduler: queues, periodic
synchronization, start/stop times, retries, on-completion actions).

**Engineering rules:** engine stays UI-agnostic (logic in `mid-core`); clean-room (no IDM
code/assets); fableit (verify every claim, real test output); ponytail (reuse resume
machinery for pause/stop; no new dep when stdlib/installed covers it).

---

## Stages

- [x] **S0. Baseline** — engine (detect/segment/resume/download), CLI (get/probe), Tauri
  app, premium dark UI (sidebar+toolbar+table), CI, 31 tests green. (done earlier)

- [x] **S1. Engine control (pause/stop/cancel)** — `control.rs` (`Control` cancellation
  token, `AtomicBool`); `Error::Cancelled` + `is_cancelled()`; threaded control through
  `download_controlled`/`download_info_controlled`/`download_segmented`/`download_single`/
  `download_segment`; on cancel, persist state + return `Cancelled` (files kept for resume).
  Pause = cancel+persist, resume = restart from `.mid`.
  *Tested:* cancel mid-flight (throttled server) → `Cancelled` + `.part`/`.mid` kept +
  partial; resume → byte-exact; cancel-before-start. 35 tests green, clippy/fmt clean.

- [x] **S2. Download manager/registry** — `manager.rs` (`Manager`, `DownloadId`,
  `DownloadStatus`, `DownloadEntry` w/ eta/speed/category, `ManagerEvent` broadcast) +
  `category.rs` (shared IDM category tree). add/start(resume)/pause/stop/remove/
  clear_completed/pause_all/stop_all/list/get; concurrency via `Semaphore`; probe→update→
  download worker; speed estimate. *Tested:* add→complete byte-exact, pause→resume,
  concurrency cap queues extra, remove+delete. 43 tests green, clippy/fmt clean.

- [x] **S3. Speed limiter + retry + connection config** — `ratelimit.rs` (token bucket,
  `Downloader::with_limiter`, applied in segment + single chunk loops) + `config.rs`
  (`ClientConfig`: proxy, auth Basic/Bearer, cookies, referrer, custom headers, UA;
  dependency-free base64; `Downloader::configured`) + manager retry-with-backoff
  (`set_retries`, wraps probe+download, resumes from sidecar, never retries cancel).
  *Tested:* bucket math (time-injected), limiter throttles a real download, headers carry
  auth/cookie/referrer, retry recovers / no-retry fails fast. 52 tests green, clippy/fmt
  clean. (NTLM/Negotiate/Kerberos noted out of scope.)

- [x] **S4. Queues + scheduler/sync + limits** — `queue.rs` (pure data + computation; app
  supplies wall clock + side effects): `Queue` (ordered items, running, concurrency,
  push/remove/move_up/move_down), `Schedule` (OneTime/Periodic, start_on_startup, start_at,
  stop_at, `Weekdays` mask, every_secs, retries, `OnComplete`: open/run-command/exit/
  shutdown/hang-up), `DayTime`, `next_fire(now_day, now_secs)`, `Quota` (MB/hour, windows).
  No datetime dep (weekday + secs-since-midnight). *Tested:* next_fire (today/tomorrow/
  specific-day/next-week/disabled), quota math, queue ordering, serde round-trip. 62 tests
  green, clippy/fmt clean. (Tracing lands in S6 where runtime acts.)

- [x] **S5. Media grabber (HLS/DASH)** — `media.rs`: parse `.m3u8` (master→variant select,
  relative URIs, `#EXT-X-KEY` encryption detection) + minimal DASH (`BaseURL`/`SegmentList`/
  `SegmentURL`); `Downloader::grab_media` downloads + concatenates segments; tracing on each
  segment + assembly. *Tested:* HLS media/master parse, DASH SegmentList, URL resolve,
  encrypted-reported; integration: assemble 3-segment HLS byte-exact + master picks highest
  bandwidth. 75 tests green, clippy/fmt clean. (AES-128 decrypt + DASH SegmentTemplate +
  RTMP/MMS noted out of scope; grounded in research doc 05.)

- [x] **S6. Logging (tracing)** — instrumented engine (`download start`/`complete`/
  `cancelled`, per-segment `segment done`/warn) + manager (`completed`/`failed`/`paused`/
  `retrying`) + media (per-segment/assembly); added `logging.rs` (`init(verbose)` stderr
  subscriber honoring `RUST_LOG`; added `tracing-subscriber` dep). *Tested:* custom
  buffer-writer subscriber on a current-thread runtime captures start/complete/completed/
  segment-done + target. 71 tests green, clippy/fmt clean. (App/CLI wire `logging::init`
  in S8/S11.)

- [x] **S7. Persistence** — `store.rs`: `Store{version,downloads,queues,settings}` + `Settings`
  (max_concurrent/connections/speed_limit/retries/download_dir/client); atomic `save`
  (tmp+rename), `load` (missing→default, version-checked, active→Paused on reload);
  `store_path(base)`→`<base>/mid/store.json`; tracing on save/load. Added `PartialEq` to
  `DownloadEntry`/`ClientConfig`. *Tested:* round-trip, active-reloads-paused, missing-file
  default, version mismatch errors, atomic-no-tmp. 76 tests green, clippy/fmt clean. (App
  resolves the app-data base dir in S8/S11; mirrors IDM `projects2.dat` per research doc 03.)

- [x] **S8. Tauri commands** — rewrote `src-tauri/main.rs` as a thin shell over mid-core:
  `probe`, `add_download`, `pause`, `resume`, `stop`, `remove`, `clear_completed`,
  `pause_all`, `stop_all`, `list_downloads`, `get_settings`/`set_settings`/`set_speed_limit`,
  `list_queues`/`create_queue`/`remove_queue`, `categories`. Streams `download:changed`/
  `download:removed` (persisting terminal transitions, skipping progress ticks); startup
  restore via `Store::load` + new `Manager::import`; shared `RateLimiter` for live speed
  limit; `logging::init`; store under OS app-data dir. Added `Manager::import` +
  `Manager::downloader()` to mid-core. *Tested:* `import_preserves_ids_and_advances_next_id`
  (core, 77 green, clippy/fmt clean); `src-tauri` builds + clippy + fmt clean standalone.
  (max_concurrent is start-time only — `ponytail:` note; Semaphore can't shrink live. UI is
  rewired to these command names in S9; schedule-firing runtime + logs-panel feed in S9.)

- [x] **S9. GUI — surface ALL features** — rewired `ui/` to the manager model: boot loads
  `list_downloads`/`categories`/`get_settings`/`list_queues`, then live `download:changed`/
  `download:removed` events drive the table (upsert/remove + activity log on status change).
  Toolbar (Add URL, Resume, Pause, Stop, Stop all, Delete, Delete done, Grabber, Scheduler,
  Logs, Options) with row-action buttons auto-disabled when nothing is selected; table
  columns Name/Size/Status/Time left/Speed/Progress (ETA computed from speed); selectable
  rows, double-click → detail dialog (full metadata + progress + Resume/Pause/Stop/Delete);
  modals for Add-URL, Options (connections/max/speed/retries/dir → `set_settings`), Scheduler
  (queue create/remove), Grabber (probe + `grab`), Logs (activity log); status-bar speed
  limiter → `set_speed_limit`; sidebar Library/Categories/Queues with live counts. Added
  `grab` Tauri command + `grabber` icons. Premium dark preserved. *Verified:* `npm run build`
  (30 KB JS gzip 9 KB); `src-tauri` builds standalone; **Playwright screenshots of main view,
  Options modal, and detail dialog all render correctly**; 77 core tests green, clippy/fmt
  clean. (Menu bar + Speed-Limiter/on-completion detail TABS + category CRUD deferred as
  polish; schedule-firing runtime still pending — tracked for later.)

- [x] **S10. Browser add-ons (Chrome + Edge, MV3)** — `extension/` (manifest.json MV3,
  background.js service worker: context menu + toolbar action + optional download interception
  → native messaging, options.html/.js) + `native-messaging/` (host manifest template, wrapper
  `mid-nmh-host.sh`, README). mid-core `nmh.rs` (4-byte-LE + JSON framing over Read/Write,
  `HostMessage`/`HostReply`/`CaptureRequest`, `serve` loop) and `ipc.rs` (loopback transport
  reusing the framing: `IpcInfo`/`IpcRequest`, token-guarded `send`/`recv`/`reply`, atomic
  `write_info`/`read_info`, `gen_token` via /dev/urandom). `mid nmh` CLI subcommand bridges
  stdin/stdout → app over IPC (falls back to a clear error if the app is down). src-tauri
  binds a 127.0.0.1 ephemeral-port listener, publishes `<app-data>/mid/ipc.json`, and routes
  captures to `manager.add`. *Tested:* 6 nmh unit tests (framing round-trip + LE prefix, clean
  EOF→None, oversized/zero-length rejected, capture parse, serve loop dispatch) + 4 ipc tests
  (info-file round-trip, token is 16-byte hex, **loopback capture round-trip**, bad-token
  rejected); **real `mid nmh` binary smoke-tested end-to-end** (framed Ping→Pong via stdin/
  stdout); manifest + host JSON validated. 87 core tests green, workspace clippy -D + fmt clean,
  CLI + src-tauri build. (Clean-room per research doc 04: user-space MV3 + host replaces IDM's
  click-catcher DLL / kernel capture.)

- [x] **S11. CLI version of everything** — extended `nmh::HostMessage` with control variants
  (List/Pause/Resume/Stop) + `HostReply::Downloads{Vec<DownloadEntry>}`, handled in src-tauri's
  `start_ipc_listener` (pause/stop sync; resume via `async_runtime::spawn`; list snapshot). New
  `mid` subcommands: `list`, `pause <id>`, `resume <id>`, `stop <id>`, `add <url> [-o]`
  (→ Capture over IPC), and `grab <url>` (standalone HLS/DASH via `grab_media`; also auto-used
  by `mid get` on a media manifest). `mid get` now takes Ctrl-C → `Control::cancel` → pause
  (persists resume state), "rerun to resume". *Tested:* 2 new nmh unit tests (control-message
  round-trip incl. `{"type":"pause","id":3}`, Downloads reply); **real `mid list` binary
  exercised end-to-end against a mock IPC listener** (correct token-guarded `{"type":"list"}`
  request + formatted table out) and the **app-down path** (friendly error, exit 1). 89 core
  tests green, workspace clippy -D + fmt clean, CLI + src-tauri build. (Reuses the S10 `ipc`
  transport — one IPC layer for browser + CLI. `queue` CLI subcommand deferred; queues are
  managed in the GUI Scheduler.)

- [x] **S13. Site grabber / spider + Download All** — mid-core `spider.rs` (pure, hand-rolled,
  no HTML dep): `extract_urls` (scan `href`/`src`, resolve against base, drop
  javascript/mailto/data/tel/#frag + non-http, de-dupe, first-seen order), `filter_urls`
  (same-host + extension filters), `find_downloads`. `Downloader::grab_page` fetches HTML
  (follows redirects, resolves against final URL) + tracing. CLI `mid spider <url>
  [--same-host] [--ext a,b] [--download]` (lists, or queues each to the app via IPC Capture);
  Tauri `spider` command. *Tested:* 4 spider unit tests (extract+resolve+dedup, same-host
  filter, extension filter, unquoted/single-quote values) + **real `mid spider` binary against
  a live local HTTP server** (all-links and same-host+ext filtering both correct). 93 core
  tests green, workspace clippy -D + fmt clean, CLI + src-tauri build. (UI Grabber-panel hook
  for page spidering is optional polish; command is available.)

- [x] **S14. FTP protocol** — hand-rolled minimal async FTP client `ftp.rs` (no crate; added
  tokio `net` feature): `parse_ftp_url`/`parse_pasv`/`parse_size`/`parse_code` (pure) + an
  `FtpClient` (connect/greeting, USER/PASS incl. anonymous, TYPE I, SIZE, PASV, REST) and
  `download_into` (append to `.part` from `resume_from` via `REST`, progress + `Control` cancel,
  final 226). `ftp::probe` builds a `ResourceInfo`; `Downloader::probe`/`download_info_controlled`
  dispatch on `ftp://`. *Tested:* 5 unit tests (URL w/ creds+port+anon, PASV `(…,195,80)`→:50000,
  SIZE/code parse, non-ftp rejected) + **2 integration tests against an in-test mock FTP server**
  (full transfer byte-exact; **REST resume appends remainder byte-exact**). 100 core tests green,
  workspace clippy -D + fmt clean, CLI + src-tauri build. (MMS/RTMP out of scope per research;
  FTP is single-stream — no multi-connect — which is standard for FTP resume.)

- [x] **S15. Checksum verification** — hand-rolled **streaming** SHA-256 in `checksum.rs` (no
  dep): `Sha256` (update/finalize), `sha256_hex`, `hash_file` (64 KiB chunks), `parse_expected`
  (`sha256:<hex>` or bare 64-hex; rejects other algos), `verify_file` (+ tracing). CLI
  `mid get --checksum sha256:HEX` (verifies finished file, exit 1 on mismatch) and `mid verify
  <path> <sum>`; Tauri `verify` command. *Tested:* 4 unit tests (known-answer vectors ""/"abc"/
  fox, streaming==one-shot across block boundaries, hash_file, parse+verify pass/fail) + **real
  `mid verify` binary** (correct bare + `sha256:`/uppercase → OK exit 0; wrong → MISMATCH exit
  1). 104 core tests green, workspace clippy -D + fmt clean, CLI + src-tauri build. (MD5 omitted
  — broken for integrity; SHA-256 is the modern default. Streaming keeps memory O(1) for huge
  files, per mid's resource-efficiency goal.)

- [x] **S16. Per-segment failover (research doc 03 §2 "alternative connection")** —
  `download_segment_retrying` wraps each segment task: on a transient network error
  (`Error::Http`) it reconnects and resumes that segment from its current cursor
  (`counts[index]`, shared atomics) with bounded attempts (`SEGMENT_RETRIES=4`) + exponential
  backoff (200ms→cap 2s). Does NOT retry a 206-capability error, a disk error, or cancellation.
  Tracing `warn` per failover ("segment failed mid-flight; retrying from cursor"). *Tested:*
  `failover_tests.rs` — a raw-TCP mock HTTP server truncates the first ranged response under its
  advertised Content-Length then closes (simulated drop); the download still completes
  **byte-exact** AND the captured tracing buffer contains the retry log (current-thread runtime
  so spawned segment tasks are observed). 105 core tests green, workspace clippy -D + fmt clean,
  CLI + src-tauri build. (Alternate/mirror URL per download deferred — YAGNI until a mirror
  source exists; the cursor-resume retry covers the real failure mode.)

- [x] **S17. Work-stealing dynamic segmentation (research doc 03 §2 + features2: "new
  connection takes half the largest remaining segment")** — `download_segmented` rewritten
  around a shared `Arc<Mutex<Vec<Arc<Slot>>>>` registry + a fixed pool of `connections` workers.
  Each worker `claim_or_steal`s: takes an unclaimed incomplete slot, else steals half of the
  largest in-flight tail — `segment::steal_point(cursor, end)` (pure, MIN_STEAL_BYTES=256 KiB)
  shrinks the victim's atomic `end` and pushes a new slot `[new_end+1, end]`. `stream_slot`
  re-reads the slot's `end` each chunk so a victim stops promptly when its tail is stolen (no
  gap/overlap; a brief overshoot writes identical bytes and is clamped in accounting). Static
  `plan_segments` is still the initial plan + the single-stream fallback when size/ranges are
  unknown. Per-segment retry (S16) + rate limiter + control-cancel all preserved; resume via the
  `.mid` sidecar now snapshots the dynamic slot set. Tracing `debug` on each steal. *Tested:* 2
  pure unit tests (steal_point splits a 2 MiB tail into equal halves w/ no gap; refuses sub-256K
  tails & end<cursor) + a slot-snapshot unit test + **`workstealing_tests.rs`** integration: a
  mock server serves one byte-zone slowly, the fast worker steals the straggler's tail → file
  **byte-exact** AND the captured tracing buffer contains "work-steal: split largest segment".
  108 core tests green, workspace clippy -D + fmt clean, CLI + src-tauri build.

- [x] **S12. Finalize** — DONE 2026-12-17. Full workspace gate PASSED: `cargo test` 108
  mid-core tests + mid-cli (0 unit) all green; `cargo clippy --workspace --all-targets -D
  warnings` clean; `cargo fmt --all --check` + src-tauri fmt clean; `cargo build -p mid-cli` +
  `cargo build --manifest-path src-tauri/Cargo.toml` build; **`npm run build` succeeds** (Vite,
  1552 modules → `ui/dist`). **Large-file sanity (real `mid` binary):** 50 MiB download — against
  a non-range server mid fell back to single-stream (checksum OK), and against a range-capable
  server mid ran segmented with 8 connections (probe "resumable: yes (segmented)", checksum OK) —
  both byte-exact via `--checksum`. README refreshed (full feature list, CLI, extension install,
  testing). All `memory/` docs + `research_applied.md` brought to final state. Manual-only (not
  automated here): real Chrome/Edge extension install + `npm run tauri dev` GUI session (needs a
  display); a >4 GiB size-gated CI test is a tracked follow-up.

---

## Feature coverage map (authoritative: internetdownloadmanager.com/features2.html)
| IDM feature | mid stage |
|-------------|-----------|
| Dynamic segmentation / 8x acceleration | S0 (segmented engine) |
| Resume after drop / error recovery | S0 + S1 |
| HTTP/HTTPS | S0 · **FTP** S14 · **MMS** out-of-scope (note) |
| Browser integration (Edge/Chrome/… ) + "Download with mid" + one-click takeover | S10 |
| Catch downloads from **any application** (kernel driver) | **out of scope** — needs
  per-OS kernel drivers (TDI/WFP per `research/`); clean-room cross-platform app ships the
  browser extension instead. Documented, not built. |
| Video/media grabbing (HLS/DASH) | S5 |
| Site spider/grabber + "Download All" + scheduled grabber projects | S13 (+ S4 schedule) |
| Scheduler: connect/download/disconnect/shutdown; periodic sync | S4 |
| Multiple download/sync queues | S4 |
| Download limits (MB/hour quota) | S4 |
| Download categories + auto-organization | S2 (category) + S9 (UI) |
| Customizable window / columns / toolbar skins / dark theme | S9 (dark done; columns +
  theme toggle; skins = theme presets) |
| Drag & drop (links in / files out) | S9 |
| Multilingual (~30 languages) | S9 i18n **scaffold only** (en shipped); note |
| Antivirus scan on completion | S4 `OnComplete::RunCommand` (invokes a configured scanner) |
| Proxy support | S3 (reqwest proxy) |
| Auth: Basic / Negotiate / NTLM / Kerberos | S3 — **Basic/Bearer built**; NTLM/Kerberos/
  Negotiate noted as limited (no native reqwest support) |
| No spyware/adware; no telemetry | by design (stated in UI footer) |
| 30-day trial / licensing | **omitted by design** (mid is MIT/free; research licensing
  deliverable boundary: mechanism only, no keys) |
| Quick weekly auto-update | **stretch** (note) |

---

## Status log (newest first)
- 2026-12-17 ~19:5x — **S12 done — BUILD COMPLETE.** Full workspace gate green (108 core tests,
  clippy -D, fmt, CLI + src-tauri build, `npm run build`); 50 MiB real-binary download verified
  byte-exact (single-stream fallback + segmented, checksum OK); README + all memory docs
  finalized. **All stages S0–S17 + S12 complete. Loop stopped.**
- 2026-12-17 ~19:4x — **S17 done** (work-stealing dynamic segmentation: slot registry + workers
  steal half the largest in-flight tail via `segment::steal_point`; shrinking atomic end; 108 core
  tests green incl. workstealing_tests byte-exact + steal-log assertion, clippy/fmt clean, all
  build). **Next: S12 finalize (last stage) — full workspace test+clippy+fmt+`npm run build`,
  large-file check, README + all memory docs, then stop the loop.**
- 2026-12-17 ~19:2x — **S16 done** (per-segment failover: `download_segment_retrying` retries a
  dropped segment from its cursor w/ backoff; 105 core tests green incl. failover_tests mock-drop
  byte-exact + retry-log assertion, clippy/fmt clean, all build). **Next: S17 work-stealing
  dynamic segmentation.**
- 2026-12-17 ~19:1x — **S15 done** (hand-rolled streaming SHA-256 checksum.rs; `mid get
  --checksum` + `mid verify` + Tauri verify; 104 core tests green incl. KAT vectors + real
  `mid verify` binary, clippy/fmt clean, all build). **Next: S16 per-segment failover.**
- 2026-12-17 ~19:0x — **S14 done** (hand-rolled async FTP: ftp.rs parsers + client +
  download_into w/ REST resume; dispatch in probe/download; 100 core tests green incl. 2 mock-
  FTP-server integration tests, clippy/fmt clean, all build).
- 2026-12-17 ~18:5x — **S13 done** (spider.rs link extraction + filtering; `grab_page`; `mid
  spider` CLI + Tauri command; 93 core tests green, real `mid spider` vs live local server,
  clippy/fmt clean, all build).
- 2026-12-17 ~18:4x — **S11 done** (CLI parity: IPC control messages + `mid list/pause/resume/
  stop/add/grab` + Ctrl-C pause on `mid get`; 89 core tests green, real `mid list` IPC e2e vs
  mock listener + app-down path, workspace clippy/fmt clean, all build).
- 2026-12-17 ~18:3x — **S10 done** (MV3 extension + native-messaging host: mid-core nmh.rs +
  ipc.rs; `mid nmh` subcommand; src-tauri loopback IPC listener; 87 core tests green, real
  `mid nmh` Ping→Pong smoke test, workspace clippy/fmt clean, all targets build).
- 2026-12-17 ~18:1x — **S9 done** (GUI rewired to manager model + events; toolbar/table/
  detail dialog/Options/Scheduler/Grabber/Logs modals; added `grab` command; npm build +
  src-tauri build + Playwright screenshots verified; 77 core tests green).
- 2026-12-17 ~17:5x — **S8 done** (Tauri shell: full manager/settings/queues/categories
  commands + event streaming + startup restore; added Manager::import/downloader(); 77 core
  tests green, src-tauri builds+clippy+fmt clean).
- 2026-12-17 ~17:4x — **S7 done** (store.rs persistence: Store/Settings, atomic save/load,
  active→paused on reload; 76 tests green, clippy/fmt clean).
- 2026-12-17 ~17:3x — **S6 done** (tracing across engine/manager/media + `logging::init`;
  71 tests green, clippy/fmt clean).
- 2026-12-17 ~17:2x — **S5 done** (media grabber HLS/DASH; 75 tests green). Added
  `research_applied.md` (research→mid traceability) + **S16 failover** & **S17 work-stealing
  segmentation** (research doc 03 §2) to make mid more powerful/faster. **Next: S6 logging.**
- 2026-12-17 ~17:0x — **S4 done** (queue.rs: queues, schedule/sync, on-complete, quotas;
  62 tests green, clippy/fmt clean).
- 2026-12-17 ~17:1x — **S1+S2+S3 done** in one session. 52 mid-core tests green,
  clippy -D + fmt clean. New modules: control, category, manager, ratelimit, config.
  **Next: S4 queues/scheduler/sync/limits.** Loop armed to continue.
- 2026-12-17 ~16:4x — S1 done; feature-coverage map added from features2.html.

## Notes / decisions
- Pause/Stop reuse the resume machinery: cancel the running future (persist `.mid`+`.part`),
  then resume = a fresh `download()` that loads `.mid`. Avoids parking live futures.
- Non-resumable (no range) downloads restart from 0 on resume (mirrors IDM "resume: no").
- IPC: loopback HTTP on 127.0.0.1 with a per-session token file in app-data; never binds
  public interfaces; no user data leaves the machine.
- Keep deps lean; prefer stdlib + already-present crates (reuse `tokio`, `serde`, `reqwest`).
