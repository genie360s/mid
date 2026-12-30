<div align="center">

<img src="./src-tauri/app-icon.svg" width="112" alt="mid's logo: Sankofa, an Adinkra symbol, in gold on deep brown">

# mid

**A fast, honest, segmented download manager.**

Rust engine · desktop app · CLI + background daemon · Chrome & Edge extension · malware quarantine

[![CI](https://github.com/genie360s/mid/actions/workflows/ci.yml/badge.svg)](https://github.com/genie360s/mid/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-black.svg)](./LICENSE)

<a href="./docs/reel.mp4"><img src="./docs/reel.gif" alt="mid on macOS downloading four files over many connections, the whole app changing colour from Macheo orange to Jacaranda violet, Waridi rose and Cyan, the new switch for the menu bar icon, finished files with an Open button, and a disguised executable held in quarantine" width="800"></a>

<sub>Four colours to choose from: Macheo, Jacaranda, Waridi, Cyan · 33-second reel of the real app (0.1.7, macOS) · <a href="./docs/reel.mp4">full-quality MP4 (400 KB)</a></sub>

</div>

---

**mid** downloads files the way a download manager should: it works out what a URL really
is, splits the transfer across several connections when the server allows it, resumes safely
after an interruption, and **does not hand you a file it cannot vouch for** until you say so.
One Rust engine (`mid-core`) powers a desktop app, a scriptable CLI, a headless background
daemon, and a Chrome/Edge extension.

## Install

**Windows:** download `mid_<version>_x64-setup.exe` from
[Releases](https://github.com/genie360s/mid/releases) and run it. That is the whole setup: it
installs the desktop app, puts the `mid` command on your PATH (open a new terminal) and
registers mid with Chrome, Edge and Brave. The first time the app opens, a **Connect your
browser** card walks you through the one step browsers do not let an installer do (loading
the extension) and turns green when it is done. Uninstalling removes all of it again.

**From source** (any platform; this is also how to run the checks):

```bash
git clone https://github.com/genie360s/mid && cd mid
./scripts/install.sh                                                # macOS / Linux
powershell -ExecutionPolicy Bypass -File scripts\install.ps1        # Windows
```

The installer detects your platform, **runs every check** (format, lint, 190+ tests, extension
tests, UI build), builds an optimized `mid`, installs it (`~/.local/bin`, or
`%LOCALAPPDATA%\mid\bin`), and registers it with the browsers it finds.

| Flag (`.sh` / `.ps1`) | Effect |
|---|---|
| `--check` / `-Check` | run every check and stop — this is what CI runs |
| `--service` / `-Service` | also start `mid daemon` at every login |
| `--app` / `-App` | also build the desktop app bundle (`.dmg`, `-setup.exe`, `.deb`, `.AppImage`) |
| `--skip-tests`, `--no-browser`, `--prefix DIR` | faster / narrower installs |

Requires Rust (stable) and, for the UI and extension tests, Node 20+.

## Features

- **Smart detection** — probes a URL and classifies it (file, HLS/DASH stream, web page),
  resolving the real filename, size, resumability and validator. Paste the address of a
  *download page* and mid downloads the file that page is for (or tells you how many it found).
- **Segmented downloads** — up to 16 concurrent range requests into one pre-sized file.
- **Work-stealing** — an idle connection takes half of the largest unfinished segment, so one
  slow link never strands the finish.
- **Failover and timeouts** — a dropped or silent connection is retried from its exact offset.
- **Validated resume** — progress lives in a `.mid` sidecar that is checked against the server
  (size, `ETag`/`Last-Modified`) *and* for internal consistency before it is trusted.
- **Malware screening + quarantine** — see [Safety](#safety-quarantine-until-you-accept).
- **Pause / resume / stop**, a global **speed limit**, automatic **retries**, **SHA-256
  verification**, **FTP** (PASV, `REST` resume), an **HLS/DASH grabber**, and a page
  **spider** ("download all links").
- **Never overwrites your files** — a second `report.pdf` becomes `report (1).pdf`.
- **You know where a file is** — each download shows the folder it is going to; when it is done,
  *Open* and *Show in folder* are on its row. Change the folder for all downloads at the top of
  the list, or for one in *Add URL*.
- **Tells you when it is done, your way** — any mix of a desktop notification (with *Open file*
  and *Show in folder* on Windows), one of four sounds, a flashing taskbar button (a Dock bounce
  on macOS), or the window coming to the front, plus progress on the taskbar button. Set it in
  *Options* and press *Try it*.
- **Always there** — closing the window leaves mid by the clock, and on Windows it starts when
  you log in. Both are switches in *Options*; see [the defaults per system](#on-windows-macos-and-linux).
- **Says what is new** — mid tells you when a newer version is out and what is in it
  ([CHANGELOG](./CHANGELOG.md)); you decide when to download it.
- **Background mode** — `mid daemon` serves the browser extension and CLI with no window.
- **Your colour** — Macheo (sunrise, the default), Jacaranda, Waridi or Cyan, in *Options → Colour*.
- **No telemetry.** mid talks to the servers you download from and, once a day, asks GitHub for
  the number of the latest version. That request says nothing about you; *Options* switches it off.

## Safety: quarantine until you accept

Every finished transfer is screened **before** it gets its final name. If mid cannot vouch for
it, the file is kept as `name.quarantined` and the download ends as *Quarantined* until you
accept or delete it — the model browsers use for "dangerous download" warnings.

| Layer | What it catches | Verdict |
|---|---|---|
| Static inspection | an executable behind a harmless name (`invoice.pdf` that is really a Windows/ELF/Mach-O binary), double extensions (`invoice.pdf.exe`), hidden-extension padding, text-direction tricks | suspicious |
| Scanners already on the machine | **Microsoft Defender** (Windows), **ClamAV** (any OS where it is installed), **Gatekeeper** signature/notarization for macOS `.dmg`/`.pkg`, plus any scanner you configure in Options | malicious on a detection |
| The "not sure" rule | a program, installer, script or macro document that **nothing vouches for**: no scanner cleared it *and* it did not come over HTTPS from a trusted publisher (Microsoft, Apple, Mozilla and a few more by default; edit the list in Options) | suspicious |

Independently of the verdict, every download is stamped the way browsers stamp theirs (macOS
`com.apple.quarantine`, Windows `Zone.Identifier`), so the operating system's own protection
(Gatekeeper/XProtect, SmartScreen, Office Protected View) still runs when you open it.

```text
$ mid get https://example.com/invoice.pdf.exe
quarantined: invoice.pdf.exe.quarantined
  ! double extension hides the real file type
to keep it:   mid accept "invoice.pdf.exe.quarantined"
to discard:   delete that file
```

In the app, held files appear under **Quarantined** with the reasons and a **Keep file**
button; a file a scanner identified as malware needs a second, explicit confirmation
(`mid accept --force`). `mid scan <file>` runs the same screen on any file.

mid is not an antivirus: "clean" means nothing objected, not a guarantee. It does not unpack
archives and does not send file hashes to any reputation service.

## CLI

```text
mid get <URL> [-c N] [-d DIR] [-o NAME] [--overwrite] [--checksum sha256:HEX] [--no-screen]
              [-q 360|720|1080|4k|mp3|wav|flac]      format, for video pages
mid probe <URL>                         detect only
mid grab <URL> [-d DIR] [-o NAME]       assemble an HLS/DASH stream into one file
mid spider <URL> [--same-host] [--ext mp4,zip] [--download]
mid verify <FILE> <sha256:HEX>          check a file's SHA-256
mid scan <FILE>                         screen a file for malware (exit 2 if it would be held)
mid accept <ID | FILE.quarantined> [--force]

mid daemon [--detach]                   run mid in the background, no window
mid add <URL> | list | pause <ID> | resume <ID> | stop <ID> | shutdown
mid video install|uninstall             support for YouTube and other video sites
mid browser install|uninstall           register mid with Chrome / Edge / Chromium / Brave
mid service install|uninstall           start the daemon at login (launchd / systemd / Run key)
```

`get`, `probe`, `grab`, `spider`, `verify` and `scan` work standalone. `add`, `list`, `pause`,
`resume`, `stop`, `accept <ID>` and `shutdown` talk to the running host (the desktop app or
the daemon) over a token-guarded loopback channel. Ctrl-C during `mid get` pauses; rerun to
resume.

## Background mode

```bash
mid daemon --detach      # start now
mid service install      # …and at every login
mid list                 # it answers the CLI and the browser extension
mid shutdown
```

The daemon and the desktop app share one download list and never run at once: opening the app
makes the daemon step aside, and it takes over again when the app quits. Downloads that were
in flight at a handover — or at a reboot — resume by themselves.

### On Windows, macOS and Linux

mid follows what people expect on each system. Everything here can be changed in *Options*.

| | Windows | macOS | Linux |
|---|---|---|---|
| Starts when you log in | on | off | off |
| Closing the window keeps mid running | on, icon by the clock | on, icon in the menu bar | off: some desktops show no tray icons |
| mid's icon by the clock / in the menu bar | on | on; off leaves it in the Dock only | on |
| Attention when a file is done | taskbar button flashes | Dock icon bounces | taskbar entry flashes, where supported |
| Notification buttons | *Open file*, *Show in folder* | none | none |

## Browser extension (Chrome, Edge, Chromium, Brave)

1. Nothing to do if you use the desktop app: it registers itself with your browsers every time
   it starts. Without the app, run `mid browser install` (the install script does this).
2. Load the extension. **On Windows the app shows a Connect your browser card that does this
   with you**: a button opens your browser's extensions page (turn on **Developer mode**
   there; Edge opens a blank tab instead, so the address is copied for you to paste), another
   shows the extension folder, which you drag onto that page. Under the steps, each browser
   says where it stands: not loaded yet, turned off, loaded but not reaching mid (keep mid
   open and click Reload, the ↻ arrow, on the extension), or connected. The card turns green when the
   extension checks in. Elsewhere: open `chrome://extensions` or
   `edge://extensions`, enable **Developer mode**, choose **Load unpacked** and select the
   `extension/` folder. Browsers only install extensions on their own from their stores, so
   this one step is by hand.
3. Browse. When a page loads a video, audio file or an HLS/DASH stream, the toolbar icon shows
   a count; click it for the list — it also lists the large pictures the page is showing. Or
   hover a player or a large picture and press **Download with mid**. Right-click →
   **Download with mid** works on any link.
4. **Downloads the browser starts** go to mid when they are worth a download manager: 2 MB or
   more, archives, installers, disk images, video, audio. The browser holds each download while
   mid decides, so it does not ask where to save a file mid is taking. Small files stay in the
   browser, and so does anything mid cannot fetch itself (a file behind your login).
   - **Choose what mid takes** in the app, *Options → Browser downloads*: this Smart choice, every
     download, or only the file types you list.
   - **mid missed one?** Click the toolbar icon and press **Always take .xyz** next to it.
     **Move to mid** hands over a download the browser is already running.
   - If mid is closed, handing it a download starts it.

To notice media the extension has to see the responses of every page you visit, so it asks
for access to all sites; it looks at headers only. When you download something it tells mid —
on your own machine, nowhere else — the address, the page it came from, the browser's identity
and your cookies for that site, because media and file servers routinely refuse a request
that does not look like it comes from the browser session that found the file. A browser download is only
cancelled *after* mid has accepted it, so nothing is lost if mid is not running.

**YouTube and other video sites** work once you turn on video support — see
[Video sites](#video-sites). DRM-protected streams cannot be downloaded. Details: [`extension/README.md`](./extension/README.md).

## Video sites

YouTube and similar sites have no video file to download: they send picture and sound as
separate tracks, behind addresses unlocked by a script the site keeps changing. Download
websites handle this by running the open-source [yt-dlp](https://github.com/yt-dlp/yt-dlp)
and joining the tracks with ffmpeg; mid does the same, on your own computer.

1. **Turn it on:** *Options → Video sites → Turn on*, or `mid video install`. This downloads
   the current official yt-dlp and checks it against its published checksum. It is not part of
   mid, and nothing is downloaded until you ask.
2. **Install the helpers** if mid says they are missing: ffmpeg (for anything above 360p and
   for sound-only files) and Deno or Node.js 22+ (for YouTube's script). On macOS:
   `brew install ffmpeg deno`.
3. **Download:** hover the video or open the toolbar popup and pick a format, use *Add URL* in
   the app, or `mid get <page address> -q 720`.

| Format | What you get |
|---|---|
| MP4 360p, 720p, 1080p | H.264 + AAC, plays everywhere; the nearest smaller size if the video has no such size |
| MP4 4K | usually AV1, which needs a recent player (VLC, Chrome; QuickTime only on newer Macs) |
| MP3, WAV, FLAC | sound only. WAV and FLAC are bigger, not better: the site's sound is already compressed |

Pages on other sites that contain a video but no downloadable file are tried the same way.

- If YouTube refuses a track part-way through, mid asks the page again and carries on from
  where it stopped.
- If a site stops working, press **Update** (or run `mid video install` again).
- After many downloads YouTube may ask your connection to prove it is not a robot; mid retries,
  then tells you to wait. Your cookies are never given to yt-dlp, so private and
  members-only videos are not available.
- Save only what you have the right to. YouTube's terms forbid downloading except where
  YouTube or the rights holders allow it, and the law on it differs between countries.

## Testing

```bash
./scripts/install.sh --check      # everything below except the real-browser run
cargo test --workspace            # engine unit + integration tests, real-binary CLI tests
node --test tests/extension/unit.test.mjs
node tests/extension/e2e.mjs      # the extension in a real Chrome/Edge against a real daemon
./scripts/bench.sh                # performance checks
```

- **Engine** — in-process HTTP and FTP servers prove byte-exact segmented downloads,
  work-stealing on uneven links, failover on dropped and stalled connections, validated
  resume, quarantine/accept, and daemon handover.
- **CLI** — the real `mid` binary: `get`, `scan`, `accept`, the daemon's whole lifecycle and
  the native-messaging bridge.
- **Extension** — unit tests against a mocked `chrome` API (detection rules, per-tab lists,
  every capture path), plus an end-to-end run that drives a real browser over the DevTools
  protocol: a page with a video is detected, the on-page button appears, and the file arrives.
- **CI** — all of the above on Linux, macOS and Windows; the extension end-to-end in both
  Chrome and Edge; the desktop app compiled and linted on all three.

Measured on an Apple-silicon laptop over loopback: 2–3 GiB/s through the engine at 1–8
connections, a 1 GiB file through the `mid` binary in about a second using 8–20 MB of memory
(independent of file size), and under 2 ms of screening overhead for an ordinary file.

## Project layout

```text
crates/mid-core   engine library — detection, segments, resume, safety, manager, host, IPC
crates/mid-cli    the `mid` binary — commands, daemon, machine setup
src-tauri         desktop app (Tauri v2), a thin shell over the same host the daemon runs
ui/, index.html   frontend (Vite + Tailwind)
extension/        Chrome/Edge MV3 extension
tests/extension   extension unit + real-browser tests
scripts/          install.sh, install.ps1, bench.sh, version.mjs
VERSION           the one place the version number is written
CHANGELOG.md      what is new in each version; the app and the releases show it
memory/           living documentation — start with memory/session_start.md
```

Contributors and coding agents: read [`AGENTS.md`](./AGENTS.md) first.

## Versioning and releases

`VERSION` is the single source of truth. `scripts/version.mjs` copies it into the Cargo
manifests and lockfiles, `package.json`, and the extension manifest; the desktop app and the UI
label pick it up at build time. The install scripts and CI fail if any file disagrees.

Write what is new for users in `CHANGELOG.md` first: the check fails without a section for the
version, the release uses it as its notes, and the app shows it under *What's new*.

```bash
node scripts/version.mjs 0.2.0     # set the new version everywhere
git commit -am "mid 0.2.0" && git tag v0.2.0 && git push --follow-tags
```

Pushing the tag builds the CLI and the desktop installers for Linux, macOS and Windows and
attaches them to a draft GitHub release. Publishing the draft is what makes running copies of mid
(0.1.5 and later) tell people about it. The installers are not code-signed yet, so macOS and
Windows will warn on first launch.

## Provenance

mid's detection and transfer design is informed by static reverse-engineering research into
Internet Download Manager, kept outside this repository. mid is an independent, clean-room
implementation and ships none of IDM's code or assets.

## The logo

mid's mark is **Sankofa**, an Adinkra symbol of the Akan people of Ghana. It means "go back and
fetch it", which is what mid does when a download is interrupted. The master is
`src-tauri/app-icon.svg`; `npx tauri icon src-tauri/app-icon.svg` regenerates every app icon from it.

## License

[MIT](./LICENSE) © mid contributors
