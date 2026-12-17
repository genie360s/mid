# mid browser extension

A Manifest V3 extension for Chrome, Edge, Chromium and Brave. It adds **Download with mid**
to the context menu and a toolbar button, and can optionally hand every browser download to
mid.

## How a download reaches mid

```text
extension ── chrome.runtime.sendNativeMessage("ai.bsa.mid") ──▶ browser launches `mid`
          ──▶ loopback IPC (127.0.0.1 + token from <data-dir>/mid/ipc.json)
          ──▶ the running host: the desktop app or `mid daemon`
```

The native-messaging host is the `mid` binary itself (browsers start it with the extension's
origin as the first argument, which `mid` recognises). Only "download this" and "are you
there" cross that bridge — an extension cannot list, pause or stop downloads.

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

- **No site access** is requested: permissions are `activeTab` (the toolbar button reads the current
  tab's URL when clicked), `downloads`, `contextMenus`, `storage`, `nativeMessaging`. Consequently mid fetches with its own connection — a download that needs
  the page's login cookies will not work through mid yet.
- Only `http`, `https` and `ftp` URLs are offered to mid (`blob:` and `data:` URLs exist only
  inside the page).
- With interception on, the browser's own download is cancelled **only after** mid accepted
  it. If mid is not running, the browser just carries on.
- The toolbar badge shows `ok` or `!` for a few seconds; hover it for the error.

## Tests

- `node --test tests/extension/unit.test.mjs` — the worker and options page against a mocked
  `chrome` API (manifest validity, ID/host/version agreement with the binary, every capture
  path, and that a download is never cancelled unless mid accepted it).
- `node tests/extension/e2e.mjs` — a real Chrome or Edge, the real `mid` binary and a real
  daemon: capture, interception, and the fallback when mid is stopped.
