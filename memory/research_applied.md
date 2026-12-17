# research_applied.md — using the IDM research to build mid

How the static reverse-engineering in `../research/` (docs + evidence + `_work/` catalogs)
is applied to **mid**. Goal: match IDM's capabilities while being **more powerful, faster,
and more resource-efficient**. This is the traceability map (per `docs.md`): every
engine decision cites the research that motivated it.

## How to use the research
- `research/docs/NN-*.md` — the analysis (narrative + evidence refs Dn/Mn). Start here.
- `research/evidence/*.md` — raw evidence (strings, RTTI class names, request templates).
- `research/_work/exports/` — Ghidra fact TSVs; query with `research/tools/ghidra` + `facts.py`.
- `research/_work/decomp/` — decompiled functions (e.g. the WFP IOCTL dispatch).
- Clean-room rule: mid ships **none** of IDM's code/assets; we reimplement behaviours.

## Engine mechanics (doc 03 — download engine)
| IDM mechanic (evidence) | mid status | Notes / where mid differs |
|---|---|---|
| Multi-connection ranged fetch, 64-bit offsets (D2–D4) | **done** `segment.rs`/`download.rs` | u64 offsets; `Range: bytes=a-b` |
| Adaptive chunk size (`Change chunk size`) + **new connection takes half the largest remaining segment** (features2) | **planned S17** work-stealing | mid uses static `plan_segments` today → upgrade to dynamic re-segmentation to kill stragglers (faster) |
| **Alternative connection** on stall/fail (`Add alternative connection…`, D4) | **planned S16** per-segment failover | today a single segment error aborts the whole download; add reconnect+retry per segment (more robust/powerful) |
| Validated range resume, `If-Range`/`Content-Range`, "checking old files" (D3) | **done** `resume.rs` (size+validator `matches`) | mid refuses to resume on validator/size change (no corruption) |
| Merge pieces then rename (`Assembling… into one file`) | **done, better** | mid writes ONE pre-sized `.part` with per-segment seeks → no separate-piece merge pass = less disk I/O (more resource-efficient) |
| `Accept-Encoding: gzip, deflate`, inflate (D-§4) | **done** | reqwest gzip+brotli enabled |
| Auth Basic/Digest; SOCKS; HTTPS `CONNECT` (D5) | **partial** `config.rs` | Basic/Bearer + HTTP/SOCKS proxy done; Digest/NTLM/Kerberos out of scope (not in reqwest) |
| FTP / MMS / RTMP connection classes (D1,D6,D7) | **FTP done S14** (`ftp.rs`); MMS/RTMP **out of scope** | legacy streaming protocols; HLS/DASH cover modern media |
| Per-site stored logins (`CWebAuthorization`) | **folded into** options (S9) | mid: per-download `ClientConfig` + optional saved profiles |
| Persistent `.dat` state: `projects2.dat` (list), `defextmap.dat` (ext→category), exclusions (D8) | **mid uses JSON** (S7 store) | `defextmap.dat` → `category.rs`; `projects2.dat` → manager/queue JSON |

## Media grabber (doc 05)
- `CM3UParser`/`MediaSegment`, `#ANVATO-SEGMENT-INFO`, HLS (D9) → mid `media.rs` HLS parse +
  assemble (**done S5**). DASH minimal (SegmentList). RTMP/MMS legacy grabbing out of scope.

## Browser integration (doc 04) → mid S10
- IDM: `idmcchandler7.dll` click-catcher + per-browser extension + (advanced) kernel capture
  from any app via TDI/WFP drivers (docs 01/02/10, decompiled IOCTL over `\\.\IDMWFP`).
- mid: **MV3 Chrome/Edge extension + native-messaging host** (cross-platform, user-space).
  The kernel "catch from any application" path is **out of scope** (per-OS drivers); the
  extension covers browser capture. Documented in `build_plan.md` coverage map.

## Shell / install (docs 06, 07) → mid S9/packaging
- Context-menu "Download with IDM", DnD → mid: OS integration via Tauri + extension context
  menu; packaging via Tauri bundler. Clipboard/URL-sniffing as options.

## Efficiency principles mid takes from the research
1. **Single pre-sized file + seeks** instead of N temp pieces + merge → less disk churn.
2. **Work-stealing segmentation** (S17) → connections never idle while a straggler finishes.
3. **Per-segment failover** (S16) → one flaky mirror/socket doesn't kill the whole transfer.
4. **Streaming, bounded buffers** (already) → memory is O(connections × chunk), not file size.
5. **Rust + rustls + tokio** → lower CPU/memory footprint than the MFC/C++ original; no drivers.

## Open research follow-ups relevant to mid
- Exact segment scheduler/rebalance algorithm (doc 03 open item) — **applied in S17**:
  work-stealing splits the largest in-flight tail (`segment::steal_point`, MIN 256 KiB); exact
  IDM thresholds unknown, mid's are tunable constants.
- `projects2.dat` format (doc 03 open item) — **n/a**: mid defines its own JSON schema (`store.rs`).
- FTP command sequence (doc 03 open item) — **applied in S14**: USER/PASS, `TYPE I`, `SIZE`,
  `PASV`, `REST`, `RETR` (`ftp.rs`).

## Final status (S12)
All planned stages S0–S17 are implemented and tested (108 mid-core tests). The research
catalog/docs/evidence have been fully mapped into mid; everything above is either done, folded
into another feature, or explicitly out of scope (kernel drivers, MMS/RTMP). mid ships no IDM
code or assets — clean-room, MIT.
