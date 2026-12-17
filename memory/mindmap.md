# mindmap.md

High-level map of **mid**. Update when relationships change.

```
mid
├── engine: crates/mid-core
│   ├── detect ─► mime, category          what is this URL
│   ├── download ─► segment, resume, control, ratelimit, safety
│   │     ├── segmented (work-stealing slots)   ├── single stream   └── deliver ─► safety
│   ├── ftp · media · spider              other sources
│   ├── manager ─► download, safety       the list: status, pause/resume, naming, release
│   ├── host ─► manager, store, ipc, nmh  what app + daemon run
│   └── checksum · queue · config · store · logging
├── cli: crates/mid-cli ─► mid-core
│   ├── main    standalone commands (get, probe, grab, spider, verify, scan, accept <file>)
│   ├── remote  IPC client commands + native-messaging bridge
│   ├── daemon  `mid daemon [--detach]`, standby/yield loop
│   └── setup   `mid browser|service install|uninstall`
├── gui: src-tauri ─► mid-core::host   +  ui/ (Vite, Tailwind, Lucide, DM Mono)
├── extension/  MV3 worker ─► native messaging ─► mid
├── tests/extension  unit (mock chrome) + e2e (real browser over CDP)
└── scripts/  install.sh · install.ps1 · bench.sh        .github/workflows/  ci · release
```

## Data flow
`URL → probe → ResourceInfo → .part (+ .mid) → screen → file | file.quarantined → accept → file`

## Where to extend
- New content kind: `detect::classify`. New transfer mode: the strategy switch in `download`.
- New scanner: a `scan_*` fn + one line in `safety::run_scanners`.
- New host request: a `HostMessage` variant + an arm in `Host::handle` (+ a CLI subcommand).
- New desktop command: `src-tauri/src/main.rs` + `ui/src/main.js`.

## Not built (see todo.md)
Per-download cookies/headers from the browser; schedule firing loop; DASH `SegmentTemplate`
and audio+video muxing; tray icon; hash-reputation lookups; archive inspection.
