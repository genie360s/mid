# architecture.md

System architecture of **mid**. Kept in step with the code; the `//!` header of each module
is the detailed reference.

## Overview
One engine, four front ends. Everything that downloads goes through `mid-core`.

```
 browser extension ──native messaging──▶ mid (bridge) ─┐
 mid CLI: add / list / pause / accept / shutdown ──────┤ loopback IPC (127.0.0.1 + token)
                                                       ▼
        ┌──────────────── Host (mid-core::host) ────────────────┐
        │ Manager · settings · queues · store.json · IPC server │
        └───────▲──────────────────────────────▲────────────────┘
   desktop app (src-tauri ⇄ ui/)        mid daemon (no window)
        — exactly one of the two serves a data directory at a time —

 mid CLI: get / probe / grab / spider / verify / scan ──▶ mid-core directly (no host needed)
```

## mid-core modules
| Module | Responsibility | Purity |
|---|---|---|
| `detect`, `mime`, `category` | probe a URL; classify, name and size it | I/O + pure helpers |
| `segment` | plan byte ranges; `steal_point` for work-stealing | pure |
| `resume` | `.mid` sidecar: atomic save, `matches` (remote) + `is_consistent` (self) | I/O + pure |
| `download` | `Downloader`: segmented engine, single-stream fallback, `deliver` | I/O |
| `control`, `ratelimit` | cancellation; token-bucket speed limit (debt-carrying) | pure-ish |
| `safety` | post-download screen, OS origin mark, quarantine/release | pure `inspect`/`judge` + I/O |
| `ftp`, `media`, `spider` | FTP client; HLS/DASH grabber; page link extraction | I/O + pure parsers |
| `site` | video pages: finds/installs yt-dlp, probes and fetches with it (optional, never bundled) | pure parsing + I/O |
| `checksum` | streaming SHA-256 | pure |
| `manager` | many downloads: status, pause/resume/stop/remove/release, events | I/O |
| `store`, `queue`, `config` | persisted state; queues/schedules (data model); client config | pure + I/O |
| `nmh`, `ipc` | framing + typed messages; token-guarded loopback transport | pure + I/O |
| `capture` | which browser downloads mid takes: `Rules { mode, types }` | pure |
| `notify` | when a download is worth telling about (`Watcher`), overall progress | pure |
| `autostart` | start the app at login: Run key, launch agent, XDG autostart | I/O |
| `update` | latest version on GitHub, compared with this one | pure `newer` + I/O |
| `host` | what the app and the daemon both run; yield/take-over; resume on start | I/O |

## A download, end to end
1. **Probe** — ranged GET `bytes=0-0`: size, filename, `ETag`/`Last-Modified`, range support.
2. **Name** (managed downloads) — a free name is chosen once (`report (1).pdf`) and pinned, so
   nothing overwrites an existing file or shares a `.part`.
3. **Transfer** — range-capable + known size ⇒ a pool of workers over a shared slot registry,
   each streaming its range into a pre-sized `.part`; an idle worker steals half of the
   largest tail. Otherwise one stream. Every 500 ms the slots are saved to `.mid`.
   - A dropped or silent connection (20 s connect / 45 s read timeout) is retried from its
     cursor with backoff. Bytes are counted only after the write is flushed.
   - Resume requires the sidecar to match the server, tile `[0,size)`, and sit beside a
     full-length `.part`; anything else starts fresh.
4. **Deliver** — stamp the OS origin mark, run the safety screen. Clean ⇒ rename to the final
   name. Otherwise ⇒ rename to `<name>.quarantined` and return `Error::Quarantined`.
5. **Accept** — `Manager::release` / `safety::release` renames the held file to its real name.

## Safety screen (`safety.rs`)
`screen = judge(inspect(name, head), run_scanners(...))`
- `inspect` (pure): executable content under a non-program name; double extension; padding;
  bidi controls.
- scanners: user-configured command, Microsoft Defender, ClamAV (`clamdscan`, then `clamscan`
  for risky files), Gatekeeper `spctl` for `.dmg`/`.pkg`. A detection ⇒ `Malicious`.
- "not sure" rule: a risky type (by extension or content) that nothing vouches for ⇒
  `Suspicious`. A scanner's all-clear vouches for it; so does its source — HTTPS from a domain
  in `Policy::trusted_hosts`.
- `MID_OS_SCANNERS=0` skips machine scanners (tests); it can only make the verdict stricter.

## Host, daemon and app
- `Host::open` loads `store.json`, builds the manager, and restarts downloads that were active
  when the previous host closed. `Host::close` saves first, then stops workers, so those
  downloads stay "active" on disk.
- `serve_ipc` binds `127.0.0.1:0`, writes `{port, token}` to `<data>/mid/ipc.json` (0600).
  Requests carry the token; a silent client times out after 2 s.
- The app calls `Host::take_over` before opening: a daemon answers `Yield` and stands by until
  the app is gone; another app refuses, and the newcomer exits.
- `mid` launched by a browser (first argument `chrome-extension://…`) is the native-messaging
  bridge; it forwards only `Capture`, `Ping` and `TakeType`. An `Offer` (a download the browser
  started, nobody asked mid for it) is judged in the bridge by `capture::Rules` read from
  `store.json`, so a small file never starts mid. It is its own message, not a flag, so a mid
  that does not know the rules refuses it instead of taking everything.
- The app outside its window is `src-tauri/src/desktop.rs`: tray, close-to-tray, notifications,
  taskbar, update check. A second launch sends `Show` to the running app. If the tray cannot be
  created, closing quits, so a hidden window can never strand the app.

## Trust boundaries
| Input | Guard |
|---|---|
| Server headers/bodies | `sanitize_filename`; capped manifest/page reads; timeouts; UI `esc()` + CSP |
| `.mid` sidecar | `matches` + `is_consistent` + `.part` length |
| IPC / browser captures | token; URL scheme allow-list; filename sanitized; bridge forwards captures only |
| FTP server | data connection only to the control peer; CR/LF rejected in URL parts |
| Finished file | safety screen + quarantine |

## Build topology
Root workspace: `mid-core`, `mid-cli`. `src-tauri` is a separate workspace so `cargo test`
never builds the WebView stack. `.cargo/config.toml` sets `MID_OS_SCANNERS=0` for cargo runs.
