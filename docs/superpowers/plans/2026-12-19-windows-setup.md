# Windows Setup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Windows user runs the mid installer and gets the app, `mid` on PATH and the extension folder; the app guides the one manual browser step with a card that turns green on its own.

**Architecture:** Engine (`mid-core`) learns which browsers' extensions checked in, can find installed browsers and open their extensions page, and its native-messaging bridge starts the app when needed. The CLI gains `mid path install|uninstall`. The extension pings on install/startup. The Tauri app shows the card. A Windows-only Tauri config bundles `extension/` and `bin/mid.exe` into an NSIS installer whose hooks run `mid browser|path install|uninstall`.

**Tech Stack:** Rust (mid-core, mid-cli, Tauri 2.13 app), vanilla JS UI + MV3 extension, NSIS via tauri-bundler 2.8.

**Spec:** `docs/superpowers/specs/2026-12-19-windows-setup-design.md`

## Global Constraints

- Follow `AGENTS.md`: logic in `mid-core`; pure functions first, I/O at the edges; no new dependency; every behaviour change has a test that fails without it; tests set `MID_DATA_DIR` to a temp dir; never edit a version by hand.
- macOS and Linux behaviour must not change (spec anti-goal). Windows-only code is `#[cfg(windows)]`; the card is not shown off Windows.
- Untrusted input: IPC messages and anything rendered in the UI (`esc()` in `ui/src/main.js`).
- Every Windows child process mid spawns gets `CREATE_NO_WINDOW` (`0x0800_0000`).
- Gate: `powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Check` passes (same checks as `install.sh --check`; `src-tauri` is its own workspace: `--manifest-path src-tauri/Cargo.toml`).
- Commits: plain messages, no AI attribution, no em dashes.

## Review Focus

1. **App closed, user clicks "Download with mid"**: the bridge starts the app and the capture goes through within ~10 s; if the app cannot be reached the reply is an error, so the browser keeps its download. (Task 3 test: `bridge_reply_when_host_never_comes_up`.)
2. **App closed, browser starts and the extension pings**: nothing is launched. (Task 3 test: `ping_never_launches`.)
3. **A ping with a junk `browser` value** (long, odd characters): recorded as the generic `"browser"`, never stored verbatim. (Task 1 test: `unknown_browser_names_are_not_stored_verbatim`.)
4. **User PATH with `%VAR%` entries, trailing `;`, a case-different or trailing-slash duplicate of mid's folder**: `path_with` adds once and keeps every other entry byte-identical; `path_without` removes only mid's entry. (Task 4 tests.)
5. **Extension loaded before this change (never pings)**: its first capture marks a browser connected. (Task 1 test: `a_browser_capture_counts_as_checked_in`.)

---

### Task 1: The engine remembers which extensions checked in

**Files:**
- Modify: `crates/mid-core/src/nmh.rs` (`HostMessage::Ping`)
- Modify: `crates/mid-core/src/store.rs` (`Store`)
- Modify: `crates/mid-core/src/host.rs` (`Host`, `open`, `save`, `handle`)
- Modify: every `HostMessage::Ping` use (`grep -rn "HostMessage::Ping" crates src-tauri tests`)
- Test: `crates/mid-core/tests/host_tests.rs`, unit test in `nmh.rs`

**Interfaces:**
- Produces: `HostMessage::Ping { browser: Option<String> }` (`#[serde(default, skip_serializing_if = "Option::is_none")]`); `Store.extensions: BTreeMap<String, u64>` (`#[serde(default)]`, unix seconds); `Host::extensions_seen(&self) -> Vec<String>` (sorted ids); `pub fn browser_id(raw: &str) -> &'static str` in `host.rs` mapping `edge|chrome|brave|chromium` to itself and anything else to `"browser"`.

- [ ] **Step 1: Failing tests**
  - `nmh.rs`: `ping_parses_with_and_without_browser`: `{"type":"ping"}` → `Ping { browser: None }`; `{"type":"ping","browser":"edge"}` → `Some("edge")`; `Ping { browser: None }` serializes to exactly `{"type":"ping"}`.
  - `host_tests.rs` (temp data dir, `#[tokio::test]`):
    - `a_ping_with_a_browser_is_remembered_across_restarts`: handle `Ping{browser:Some("edge")}` → reply `Pong`; `extensions_seen() == ["edge"]`; drop host, `Host::open` same dir → still `["edge"]`.
    - `unknown_browser_names_are_not_stored_verbatim`: browser `"x".repeat(500)` → `extensions_seen() == ["browser"]`.
    - `a_browser_capture_counts_as_checked_in`: a `Capture` with `user_agent: Some(..)` (URL may fail; only the record matters) → `["browser"]`; a `Capture` with `user_agent: None` (the CLI) → `[]`; a bare `Ping{browser:None}` → `[]`.
    - `the_generic_entry_gives_way_to_a_named_browser`: capture then `Ping{Some("brave")}` → `["brave"]`.
- [ ] **Step 2:** `cargo test -p mid-core ping_parses` and `cargo test -p mid-core --test host_tests` → FAIL (variant/field/method missing).
- [ ] **Step 3: Implement.** Field `extensions: Mutex<BTreeMap<String,u64>>` on `Host`, loaded in `open`, written in `save`. In `handle`: `Ping{browser:Some(b)}` records `browser_id(b)` and removes `"browser"`; `Capture(req)` with `req.user_agent.is_some()` records `"browser"` only when the map is empty. Save only when the map changed. Update all `HostMessage::Ping` call sites to `Ping { browser: None }` / `Ping { .. }`.
- [ ] **Step 4:** both test commands → PASS; `cargo test --workspace` → PASS.
- [ ] **Step 5: Commit** `git commit -m "Remember which browsers' extensions checked in"`

### Task 2: Find browsers, open their extensions page, quiet and clean registration

**Files:**
- Modify: `crates/mid-core/src/browser.rs` (`Browser`, `BROWSERS`, `reg`, `unregister`, new fns)
- Modify: `crates/mid-core/src/site.rs` (the `taskkill` spawn)
- Modify: `crates/mid-cli/src/setup.rs` (`uninstall_browser` passes `data_dir`)
- Test: unit tests in `browser.rs`

**Interfaces:**
- Produces: `Browser` gains `id: &'static str` (`chrome|edge|chromium|brave`), `exe: &'static str` (`chrome.exe|msedge.exe|chromium.exe|brave.exe`), `page: &'static str` (`chrome://extensions|edge://extensions|chrome://extensions|brave://extensions`); `pub struct InstalledBrowser { pub id: &'static str, pub name: &'static str, pub exe: PathBuf }` (`Serialize`); `pub fn installed_browsers() -> Vec<InstalledBrowser>` (Windows: `App Paths\<exe>` default value under HKCU then HKLM, kept only if the file exists; other OS: empty); `fn parse_reg_default(output: &str) -> Option<PathBuf>`; `pub fn open_extensions_page(id: &str) -> Result<()>` (Windows: spawn `exe page`, `CREATE_NO_WINDOW`); `pub fn unregister(config_dir: &Path, data_dir: &Path) -> Vec<&'static str>` (Windows also deletes `data_dir/mid/ai.bsa.mid.json`).

- [ ] **Step 1: Failing tests** (`browser.rs`, run on every OS since they are pure):
  - `reads_the_default_value_from_reg_query_output`: input
    `"\r\nHKEY_CURRENT_USER\\...\\App Paths\\msedge.exe\r\n    (Default)    REG_SZ    C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe\r\n\r\n"` → that path; missing `(Default)` line → `None`; `REG_EXPAND_SZ` line also parsed.
  - `every_browser_has_an_id_an_exe_and_an_extensions_page`: ids unique; `page` ends with `://extensions`.
  - `#[cfg(windows)] unregister_removes_the_manifest_file`: write the manifest in a temp `data_dir`, call `unregister`, file gone. (Registry deletes of absent keys are fine.)
- [ ] **Step 2:** `cargo test -p mid-core browser::` → FAIL.
- [ ] **Step 3: Implement** the interfaces above; add `creation_flags(0x0800_0000)` to `reg()` and to the `taskkill` command in `site.rs`.
- [ ] **Step 4:** `cargo test -p mid-core` → PASS. Manual check on this PC: a scratch `cargo test -- --ignored` or a one-off `dbg!(installed_browsers())` shows Edge (and Brave) with real paths. Remove the scratch.
- [ ] **Step 5: Commit** `git commit -m "Find installed browsers, open their extensions page; no console flashes; uninstall removes the manifest"`

### Task 3: The bridge starts mid when it is not running

**Files:**
- Modify: `crates/mid-core/src/browser.rs` (`bridge`, new fns)
- Test: unit tests in `browser.rs`

**Interfaces:**
- Consumes: `HostMessage::Ping { .. }` (Task 1).
- Produces: `pub enum Launch { App(PathBuf), Daemon(PathBuf) }`; `pub fn launch_plan(exe: &Path) -> Launch`: file stem `mid-app` → `App(exe)`; otherwise if `exe.parent()/../mid-app(.exe)` exists → `App(that)`; else `Daemon(exe)` (run as `exe daemon --detach`). `fn needs_host(msg: &HostMessage) -> bool` (true for `Capture`, false for `Ping`). `fn reply_via(info: Option<IpcInfo>, msg, start: impl FnOnce() -> Option<IpcInfo>) -> HostReply`: if no live host and `needs_host(&msg)`, call `start`, then send; any failure → `HostReply::error("mid is not running")`.
- [ ] **Step 1: Failing tests:**
  - `launch_plan_prefers_the_app`: temp dir with `mid-app.exe` and `bin/mid.exe` → `launch_plan(bin/mid.exe) == App(dir/mid-app.exe)`; `launch_plan(dir/mid-app.exe) == App(same)`; without the app file → `Daemon(bin/mid.exe)`.
  - `ping_never_launches`: `reply_via(None, Ping{browser:Some("edge")}, || panic!())` → error reply, closure not called.
  - `bridge_reply_when_host_never_comes_up`: `reply_via(None, Capture(..), || None)` → `HostReply::error("mid is not running")`.
- [ ] **Step 2:** `cargo test -p mid-core browser::` → FAIL.
- [ ] **Step 3: Implement.** `bridge` uses `reply_via` with a `start` that spawns per `launch_plan` (Windows flags `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB (0x0100_0000)`; on spawn error retry once without breakaway), stdio null, then polls `ipc::is_alive` every 100 ms up to 10 s and returns `ipc::read_info(..).ok()`. `// ponytail:` comment naming the 10 s ceiling.
- [ ] **Step 4:** `cargo test --workspace` → PASS.
- [ ] **Step 5: Commit** `git commit -m "Native-messaging bridge starts mid for a download when it is not running"`

### Task 4: `mid path install|uninstall`

**Files:**
- Modify: `crates/mid-cli/src/main.rs` (`Command::Path { action: SetupAction }`, doc comment "Put this `mid` on your PATH (Windows) or remove it")
- Modify: `crates/mid-cli/src/setup.rs` (pure fns + Windows I/O)
- Modify: `scripts/install.ps1` (replace the PATH warning with `Run $mid path install`)
- Test: unit tests in `setup.rs`

**Interfaces:**
- Produces: `pub fn path_with(path: &str, dir: &str) -> Option<String>` (None when already present); `pub fn path_without(path: &str, dir: &str) -> Option<String>` (None when absent). Entry match: case-insensitive, ignoring one trailing `\`. `pub fn install_path()` / `uninstall_path()` acting on the folder of `current_exe()`: Windows reads `reg query HKCU\Environment /v Path` (raw, type kept), writes `reg add HKCU\Environment /v Path /t REG_EXPAND_SZ /d <new> /f` (`CREATE_NO_WINDOW`), then broadcasts `WM_SETTINGCHANGE` "Environment" via `SendMessageTimeoutW(HWND_BROADCAST, 0x001A, 0, "Environment", SMTO_ABORTIFHUNG, 5000, null)` (`#[link(name = "user32")] extern "system"`, same style as `daemon.rs`). Non-Windows: print "add <dir> to PATH in your shell profile" and succeed.
- [ ] **Step 1: Failing tests:**
  - `path_with_appends_once`: `path_with("C:\\a;%USERPROFILE%\\b", "C:\\mid\\bin") == Some("C:\\a;%USERPROFILE%\\b;C:\\mid\\bin")`; `path_with("C:\\a;", ..)` → `"C:\\a;C:\\mid\\bin"`; `path_with("", ..)` → `"C:\\mid\\bin"`; `path_with("c:\\MID\\bin\\;C:\\a", "C:\\mid\\bin") == None`.
  - `path_without_removes_only_mid`: `path_without("C:\\a;C:\\mid\\bin\\;%X%", "C:\\mid\\bin") == Some("C:\\a;%X%")`; absent → `None`.
- [ ] **Step 2:** `cargo test -p mid-cli path_` → FAIL.
- [ ] **Step 3: Implement** as specified.
- [ ] **Step 4:** tests PASS. Manual on this PC: `target\debug\mid.exe path install` then a **new** PowerShell shows the folder in `[Environment]::GetEnvironmentVariable('Path','User')` and `reg query HKCU\Environment /v Path` still has `REG_EXPAND_SZ` with any `%VAR%` intact; `path uninstall` restores the original string exactly (save it first and compare).
- [ ] **Step 5: Commit** `git commit -m "mid path install|uninstall; install.ps1 puts mid on PATH"`

### Task 5: The extension announces itself

**Files:**
- Modify: `extension/background.js`
- Test: `tests/extension/unit.test.mjs` (add `onStartup: event()` to the mock `runtime`)

**Interfaces:**
- Consumes: wire shape `{type:"ping", browser}` (Task 1).
- Produces: `function browserId()` returning `"edge"` if `navigator.userAgentData?.brands` has `"Microsoft Edge"`, `"brave"` if `navigator.brave` exists or brands has `"Brave"`, `"chrome"` if brands has `"Google Chrome"`, else `"chromium"`; `function announce()` sending the ping via `chrome.runtime.sendNativeMessage(HOST, …, () => void chrome.runtime.lastError)` (silent on failure).
- [ ] **Step 1: Failing tests:**
  - `installing or starting the browser tells mid which browser this is`: with mock `navigator.userAgentData.brands = [{brand:"Microsoft Edge"}]`, firing `onInstalled` and then `onStartup` each produce a native message `{type:"ping", browser:"edge"}`.
  - `a missing host is not an error`: host `{lastError:"not found"}`, fire `onInstalled` → no throw.
- [ ] **Step 2:** `node --test tests/extension/unit.test.mjs` → the two FAIL.
- [ ] **Step 3: Implement**; call `announce()` inside the existing `onInstalled` listener and in a new `onStartup` listener.
- [ ] **Step 4:** `node --test tests/extension/unit.test.mjs` → all PASS.
- [ ] **Step 5: Commit** `git commit -m "Extension tells mid it is installed, and in which browser"`

### Task 6: The Connect your browser card

**Files:**
- Modify: `src-tauri/src/main.rs` (three commands, registered in `invoke_handler`)
- Modify: `index.html` (card markup above the table; "Browser extension" row in `tpl-options`)
- Modify: `ui/src/main.js`

**Interfaces:**
- Consumes: `Host::extensions_seen`, `browser::installed_browsers`, `browser::open_extensions_page` (Tasks 1-2).
- Produces Tauri commands: `browser_setup() -> { supported: bool, browsers: [{id,name}], connected: [String], extension_dir: String }` (`supported = cfg!(windows)`; `extension_dir` = `resource_dir()/extension`, falling back in debug builds to `CARGO_MANIFEST_DIR/../extension`); `open_extensions_page(id: String)`; `show_extension_folder()` (spawns `explorer /select,"<extension_dir>"`).
- [ ] **Step 1:** Card copy (exact): title "Connect your browser"; step 1 "Open your browser's extensions page and turn on Developer mode"; step 2 "Drag the extension folder onto that page"; button "Show extension folder"; waiting badge "waiting for the extension"; done "Connected to {Name}" (or "Connected" for the generic entry). Browser buttons: one per `browsers` entry, labelled with `name`.
- [ ] **Step 2: Implement.** On load, call `browser_setup`; show the card when `supported && connected.length === 0`; while shown, poll every 2 s (`// ponytail: polling while the card is open; an event if it ever matters`); on first non-empty `connected`, show the done state for 3 s then hide. Options "Browser extension" row: status text plus "Set up again" that re-shows the card. All names go through `esc()`.
- [ ] **Step 3: Verify:** `npm run build` passes; `cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings` passes; `npm run tauri dev` on this PC shows the card with Edge/Brave buttons; "Show extension folder" selects the repo `extension` folder in Explorer; the Edge button opens `edge://extensions` (if Edge refuses the URL from the command line, fall back to opening Edge and copying the address to the clipboard, with the card saying "paste this in the address bar", and note it in the handover).
- [ ] **Step 4: Commit** `git commit -m "Connect your browser card: guides the extension install and turns green when it checks in"`

### Task 7: The installer ships everything and cleans up

**Files:**
- Create: `src-tauri/tauri.windows.conf.json`
- Create: `src-tauri/windows/hooks.nsh`
- Modify: `.github/workflows/release.yml` only if the Windows bundle step needs it (CLI is already built first)
- Modify: `README.md` (Install: a "Windows: download `mid_<version>_x64-setup.exe` from Releases; the app walks you through the browser extension" section before the from-source route; Browser extension section: "the app shows a Connect your browser card"; video helpers unchanged)
- Modify: `memory/handover_session.md`, `memory/todo.md`

**Interfaces:**
- Consumes: `mid browser install|uninstall`, `mid path install|uninstall` (Task 4), app commands (Task 6).
- `tauri.windows.conf.json`: `bundle.targets: ["nsis"]`; `bundle.resources: { "../extension/": "extension/", "../target/release/mid.exe": "bin/mid.exe" }`; `bundle.windows.nsis.installerHooks: "windows/hooks.nsh"`; `build.beforeBuildCommand: "npm run build && cargo build --release --locked -p mid-cli"`.
- `hooks.nsh`: `!macro NSIS_HOOK_POSTINSTALL` runs `nsExec::Exec '"$INSTDIR\bin\mid.exe" path install'` and `nsExec::Exec '"$INSTDIR\bin\mid.exe" browser install'`; `!macro NSIS_HOOK_PREUNINSTALL` runs `browser uninstall` then `path uninstall` the same way.
- [ ] **Step 1:** Memory check (`Get-CimInstance Win32_OperatingSystem | % { $_.FreeVirtualMemory/1MB; $_.FreePhysicalMemory/1MB }`), need free commit > 8 GB after the build; then `npm ci` and `npm run tauri build`. Expected: `src-tauri/target/release/bundle/nsis/mid_0.1.2_x64-setup.exe`, no `.msi`.
- [ ] **Step 2: End-to-end on this PC** (close the installed 0.1.1 mid first, with the user's OK):
  1. Run the new installer. New terminal: `mid --version` → `mid 0.1.2`.
  2. App opens with the card. Edge button → extensions page; drag the folder; card turns "Connected to Microsoft Edge".
  3. Quit the app. In Edge, "Download with mid" on a test file → the app starts and the download appears.
  4. Re-run the installer choosing "uninstall first" → still connected, `mid` still on PATH.
  5. Uninstall → `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\ai.bsa.mid` gone, `%APPDATA%\mid\ai.bsa.mid.json` gone, user PATH equals the saved original.
- [ ] **Step 3:** Gate: `powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Check` → green. Update `handover_session.md` (timestamped) and `todo.md`.
- [ ] **Step 4: Commit** `git commit -m "Windows installer ships the CLI and extension, puts mid on PATH, cleans up on uninstall"`
