# mid browser extension

A Manifest V3 extension for Chrome, Edge, Chromium and Brave.

- **Detects media.** Videos, audio files and HLS/DASH streams a page loads are counted on the
  toolbar icon and listed in its popup, each with a Download button.
- **On-page button.** Hover a video or audio player and press **Download with mid**.
- **Right-click → Download with mid** on any link, image, video or audio.
- **Takes over downloads** (switch in the popup, on by default). Each download the browser starts
  is held before the browser asks where to save it, and offered to mid, which answers by the
  user's rules (*Options → Browser downloads* in the app). Refused, or no mid: the browser carries
  on. **Always take .xyz** in the popup adds a file type to those rules, **Move to mid** hands over
  a running download, and the options page has "Move every download from this browser".

| File | Role |
|---|---|
| `background.js` | service worker: detection (`classify`, per-tab lists), context menu, interception, the bridge to mid |
| `content.js` | the on-page button (closed shadow root; only real user clicks count) |
| `popup.html/js` | the toolbar popup |
| `options.html/js` | this browser's switches: let mid take downloads, move every download |

## How a download reaches mid

```text
extension ── chrome.runtime.sendNativeMessage("ai.bsa.mid") ──▶ browser launches `mid`
          ──▶ loopback IPC (127.0.0.1 + token from <data-dir>/mid/ipc.json)
          ──▶ the running host: the desktop app or `mid daemon`
```

The native-messaging host is the `mid` binary itself (browsers start it with the extension's
origin as the first argument, which `mid` recognises). Only "download this", "would you
take this", "always take this type" and "are you there" cross that bridge — an extension cannot list, pause or stop downloads.

## Install

1. `mid browser install` — writes the host manifest for each installed browser (a file under
   the browser's `NativeMessagingHosts` folder on macOS/Linux, a per-user registry key on
   Windows). `mid browser uninstall` removes it.
2. Load this folder as an unpacked extension (`chrome://extensions` → Developer mode → Load
   unpacked). Its ID is fixed by the `key` in `manifest.json`:
   `dfkmcdjbegohbdlnanbcppohdhhcmmpe` — the only origin the host manifest allows.
3. Start mid (`mid daemon --detach`, or open the desktop app).

**macOS:** keep the `mid` binary out of `~/Documents`, `~/Desktop` and `~/Downloads`. Browsers
may not read those folders, and a host launched from one hangs behind a permission prompt.

## Behaviour worth knowing

- **"Service worker (Inactive)"** on the extensions page is normal: the browser stops the
  worker when idle and restarts it on the next event. What it found is kept in session storage.
- **Site access:** detection needs `<all_urls>`, `webRequest` and `cookies`. Response *headers* are
  inspected to recognise media; nothing is read from pages and nothing is sent anywhere except
  the address you choose, to mid on this machine.
- **Video pages:** some players (YouTube) have no file behind them, only signed, split
  audio/video chunks. The extension then offers the page itself, with a choice of format, and
  mid downloads it with its optional video support (see the main README). DRM-protected
  streams are not downloadable. Tiny clips (under 300 KB) and stream segments are ignored.
- A captured **stream** (`.m3u8` / `.mpd`) is assembled by mid into one file (`.ts` / `.mp4`).
  Separate audio and video tracks are not joined; encrypted streams are refused.
- mid fetches the file itself, so the extension tells it what the browser would send: the
  page address, the browser's User-Agent and your cookies for that site (`cookies`
  permission). They go only to mid on this machine; mid uses the cookies for that download
  and never writes them to disk.
- **Pictures** are listed from what the page displays (200×200 or larger), biggest first, and
  the hover button works on them too.
- Only `http`, `https` and `ftp` addresses are offered to mid.
- A download moves **only after** mid has verified it can fetch the same file (it probes the
  address itself: an error, a login page, or a different size means "no") and has accepted
  it. If mid is closed, it is started first. Otherwise (mid not installed or unable to start,
  or a file behind your login) the browser just carries on. A small file the browser finished in the meantime is removed, so there is
  never a second copy.

## Tests

- `node --test tests/extension/unit.test.mjs` — the worker and options page against a mocked
  `chrome` API (manifest validity, ID/host/version agreement with the binary, the detection
  rules, per-tab lists and badge, every capture path, and that a download is never cancelled
  unless mid accepted it).
- `node tests/extension/e2e.mjs` — a real Chrome or Edge, the real `mid` binary and a real
  daemon: capture, interception, a page with a video (detected, button shown, downloaded), and
  the fallback when mid is stopped.
