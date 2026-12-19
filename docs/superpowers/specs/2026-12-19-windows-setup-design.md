# Windows setup: install once, then just use mid

Date: 2026-12-19. Status: design, awaiting approval.

## Why

mid was built and tested on macOS. On Windows, the first real install (0.1.1 `-setup.exe`) left
the user with a desktop app and nothing else: no `mid` CLI, no browser extension on disk, and
README steps ("Load unpacked … select the `extension/` folder") that only work from a source
checkout. The goal is that a person who runs the installer is set up end to end, and that the one
step the browser forbids us from automating is prompted, guided and confirmed from inside the app,
never from GitHub or the README.

Publishing to the Chrome Web Store / Edge Add-ons is **not possible** for this project (owner
decision). That rules out true silent extension install: on Windows, Chrome only installs
extensions automatically from its store (since M33), and Chrome 137 removed `--load-extension`
from branded builds. Loading the unpacked folder by hand, once, is the floor.

## Observed current state (Windows 11, this PC, repo HEAD 9de1c25 / 0.1.2)

- Installer ships only `mid-app.exe` + `uninstall.exe` (`tauri.conf.json` has no `resources`, no
  `externalBin`; `release.yml` uploads the CLI as a loose `mid-v*-windows-x86_64.exe`).
- On first start the app registers its native-messaging host for Chrome, Edge, Brave and Chromium
  (`register_if_missing`, `src-tauri/src/main.rs:270`); the four HKCU keys exist on this PC.
- The extension only talks to the host when handing over a download; it never announces itself,
  so the app cannot know whether the extension is installed.
- If the app is not running, the bridge answers "mid is not running" (`browser.rs:211`) and the
  extension's capture fails.
- `reg.exe` is spawned without `CREATE_NO_WINDOW` (`browser.rs:94`): console windows flash on first
  start. Same for `taskkill` in `site.rs`.
- Uninstall leaves the HKCU keys and `%APPDATA%\mid\ai.bsa.mid.json` behind.

## Goals

1. The installer delivers the app, the `mid` CLI (on the user's PATH) and the extension folder.
2. The app shows a **Connect your browser** card until a browser's extension has checked in. The
   card turns green on its own when it does, then gets out of the way.
3. The extension works whenever the browser is open, even if the app was closed.
4. Uninstall removes what install added (browser registration, PATH entry).
5. No console windows flash.
6. README tells a Windows user to download the installer, and says the app will guide the rest.

## Non-goals (this push)

- Store publishing, auto-update, Firefox, code signing.
- Video helpers on Windows (ffmpeg/deno lookup, winget docs) and registering only installed
  browsers: second push.
- Start-at-login toggle in the app (goal 3 makes it unnecessary for the extension).

## Anti-goals (would be a failure even if it "works")

- Writing into browser profiles (`Preferences`, `Secure Preferences`) to force-install the
  extension. It is tampering, Chrome resets it, and it is what malware does.
- Anything that changes or breaks the macOS flow the owner uses today.
- Logic in the UI or CLI that belongs in `mid-core` (AGENTS.md rule).

## Approaches considered

- **A. In-app setup card that turns green by itself (chosen by the user).** Installer ships the
  extension folder; the app guides the two clicks and confirms via an extension ping.
- B. Ship a packed `.crx` to drag in: rejected, Windows Chrome disables off-store CRX installs.
- C. A help link to README steps: rejected, keeps the user bouncing between docs and the app,
  which is the complaint.

## Design

### 1. Installer contents (Windows only, `src-tauri/tauri.windows.conf.json`)
A Windows-specific config, merged by Tauri on Windows, so macOS/Linux bundles are untouched:
- `bundle.resources`: `../extension/` → `extension/`, and the release CLI `mid.exe` → `bin/mid.exe`.
- `build.beforeBuildCommand`: the UI build plus `cargo build --release --locked -p mid-cli`, so a
  local `npm run tauri build` produces the CLI before bundling (CI already builds it first).
- `bundle.windows.nsis.installerHooks`: `src-tauri/windows/hooks.nsh` with
  - `NSIS_HOOK_POSTINSTALL`: add `$INSTDIR\bin` to the **user** PATH (idempotent; broadcast the
    environment change so new terminals see it).
  - `NSIS_HOOK_PREUNINSTALL`: run `"$INSTDIR\bin\mid.exe" browser uninstall`, remove the PATH entry.
- The extension folder is **inside the install dir** on purpose: each mid update overwrites it, and
  Chrome reloads an unpacked extension from disk on the next browser start, so updates need no
  reinstall. (Assumption to verify on this PC during implementation.)
- Note: `scripts/install.ps1` also uses `%LOCALAPPDATA%\mid\bin`; same folder, same binary name, so
  the two install routes agree rather than fight. install.ps1 should add `bin` to PATH too
  (it only warns today).

### 2. The extension announces itself
- `extension/background.js`: on `chrome.runtime.onInstalled` and `onStartup`, send
  `{type: "ping", browser: "<edge|chrome|brave|chromium>"}` (from `navigator.userAgentData.brands`;
  Brave via `navigator.brave`). Failures are silent (app may not be installed).
- `HostMessage::Ping` gains an optional `browser` field (`#[serde(default)]`), so an old extension's
  bare `{"type":"ping"}` and the CLI's ping still parse.

### 3. The engine remembers who checked in (`mid-core`)
- `Host` records `browser → last seen time` when a ping carries a browser, persisted with the
  other settings in `store.json`, and emits an event so the app can update live.
- A pure function decides the card state from (browsers present on the machine, browsers seen):
  `NotConnected` / `Connected(list)`. Unit-tested without I/O.
- Browser presence on Windows: the per-browser "App Paths" registry entries (`msedge.exe`,
  `chrome.exe`, `brave.exe`); this also gives the exe path used to open the extensions page.

### 4. The bridge starts the app when it is not running
- `browser::bridge`: if no live IPC endpoint, start the app executable (itself, without the
  browser's arguments, detached, no window flash), wait a bounded time (~10 s) for `ipc.json` to
  answer, then forward the message. If it still fails, reply with the existing error.
- The daemon path (`mid daemon`) is unchanged.

### 5. The card (`index.html`, `ui/src/main.js`, Tauri commands in `src-tauri/src/main.rs`)
Shown at the top of the main window while no browser is connected; always reachable from
Options → "Browser extension".
```
 Connect your browser                                  ○ waiting for the extension
 1. Open your browser's extensions page   [Edge] [Chrome] [Brave]   → turn on Developer mode
 2. [Show extension folder]   → drag the "extension" folder onto that page
 ✓ Connected to Edge                    (live; card collapses after a moment)
```
- Buttons appear only for browsers present on the machine.
- `[Edge]` etc. start that browser with its extensions page (`edge://extensions`,
  `chrome://extensions`, `brave://extensions`). If the browser refuses a `chrome://` URL from the
  command line (to verify), fall back to opening the browser and copying the address to the
  clipboard, with the card saying "paste this in the address bar".
- `[Show extension folder]` opens Explorer with the folder selected (dragging from Explorer onto
  the extensions page installs it; this is the "Load unpacked" equivalent).
- Running from source (no bundled folder): the card points at the repo's `extension/` folder.
- Strings rendered from IPC go through `esc()` (AGENTS.md trust rule).

### 6. Small fixes in the same push
- `CREATE_NO_WINDOW` on the `reg.exe` and `taskkill` spawns.
- `browser::unregister` also deletes the manifest file.
- README: a "Windows: download `mid_x.y.z_x64-setup.exe`" install section ahead of the
  from-source route; the extension section says "the app walks you through it".

## Verification

- `./scripts/install.sh --check` green (fmt, clippy -D warnings, all tests, extension tests, UI build).
- New tests: ping parsing with and without `browser`; host records the browser; card-state
  function; extension sends the ping on install/startup (mocked `chrome`); bridge-starts-app logic
  behind a seam that can be unit-tested; `unregister` removes the manifest.
- On this PC, end to end: build the NSIS installer, install it, confirm `mid --version` in a new
  terminal, load the extension via the card into Edge, see the card turn green, close the app,
  click **Download with mid** in Edge and see the app start and take the download. Then uninstall
  and confirm the PATH entry and HKCU keys are gone.
- Known risk to check first: the app is a GUI-subsystem exe acting as the native host; confirm its
  stdin/stdout pipes work when a browser launches it on Windows (spike before building on it).

## Decisions from the builder check (author's calls, flagged for the owner)

1. **Only real work starts the app.** The bridge starts the app for a capture (and other actions),
   never for a `ping`: otherwise every browser start would pop the mid window. A ping when the app
   is closed fails silently; the card is only visible while the app is open, so the ping that
   matters (on extension install) lands while it is running. When the bridge starts the app, its
   window shows normally: the app has no tray, and seeing mid open is the feedback that the
   download was taken.
2. **Which program the bridge starts.** If the registered host is the app, it starts itself. If it
   is the CLI (`mid browser install`, install.ps1, or `bin\mid.exe`), it starts `..\mid-app.exe`
   when that exists next to `bin\`, else falls back to `mid daemon` detached. The GUI-exe-as-host
   risk is retired (spike, 2026-12-19: the installed 0.1.1 `mid-app.exe`, launched with the
   extension origin and a framed `{"type":"ping"}` over pipes, replied `{"type":"pong"}`), so the
   app keeps registering itself.
3. **Card scope: Windows this push.** Browser detection and extensions-page buttons are Windows
   only; on other platforms the card is not shown (macOS flow unchanged, per anti-goal). An
   extension loaded before this change never pings, so **any** message arriving through the bridge
   also counts as "an extension is connected" (browser name unknown → "Connected").
4. **Windows bundle is NSIS only.** `tauri.windows.conf.json` sets the Windows targets to `nsis`,
   so the release stops shipping an `.msi` that would lack the PATH entry and uninstall cleanup.
   MSI support (WiX fragments) can come back later if anyone needs managed deployment.
5. **Upgrades keep the browser registration: every install re-registers.** Tauri's template
   (tauri-bundler 2.8.1 `installer.nsi`) passes `/UPDATE` to the old uninstaller only for
   updater-driven installs; a person running a newer `-setup.exe` and choosing "uninstall first"
   runs a plain uninstall. So instead of skipping cleanup on update, `NSIS_HOOK_POSTINSTALL`
   always runs `mid browser install` and `mid path install`, and `NSIS_HOOK_PREUNINSTALL` always
   runs `mid browser uninstall` and `mid path uninstall`. Any order of uninstall/install ends
   registered. The CLI becomes the registered host after install (decision 2 covers it: it starts
   `..\mid-app.exe`). Verification includes installing a newer build over an older one.
6. **PATH is edited by `mid path install|uninstall`** (Rust, in `crates/mid-cli/src/setup.rs`),
   not PowerShell in NSIS: PowerShell's `[Environment]::SetEnvironmentVariable` rewrites the user
   PATH as `REG_SZ` with variables expanded, destroying `%VAR%` entries. The Rust path reads and
   writes the raw `REG_EXPAND_SZ` value and broadcasts `WM_SETTINGCHANGE`. `install.ps1` uses the
   same command, closing its "not on your PATH" warning.

## Left to the builder

Exact NSIS PATH code, event names, the card's styling (match existing `modal`/`tb` classes), the
wait/poll interval in the bridge, how the "last seen" map is shaped in `store.json`.
