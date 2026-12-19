# Setup check and one-click copy: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Tell the user, per browser, whether mid's extension is loaded, off, not reaching mid
or connected, and make the extensions address copyable with one click.

**Architecture:** Pure state readers in mid-core (`browser.rs`), two Tauri commands, and the
card UI in `ui/src/main.js`.

**Tech Stack:** Rust (serde_json), Tauri 2, vanilla JS.

**Spec:** `docs/superpowers/specs/2026-12-19-setup-check-design.md`

## Global Constraints
- Logic in mid-core, with tests written first. No new dependencies. Tests never touch real
  browser profiles: use temp dirs.
- Copy: plain words, no em dashes.

## Review Focus
1. **Profile files that are huge, missing, unreadable or invalid JSON:** these read as not
   loaded, never as a crash.
2. **An extension loaded in `Profile 3` but not `Default`:** it counts as loaded.
3. **Older Chromium with `disable_reasons` as an integer bitmask, or `state: 0`:** both mean
   turned off.
4. **A check-in from a browser whose profile says not loaded** (the extension was removed
   after): not loaded.
5. **The poll running every 2 s:** it must not block the UI thread (async command).

---

### Task 1: State readers and verdict (mid-core)
**Files:** `crates/mid-core/src/browser.rs` (+ tests in the same file)
- Tests (written first, watched failing):
  - `extension_state_in_one_prefs_file`: enabled `[]` → Loaded; `[1]` → TurnedOff; bitmask
    `2` → TurnedOff; `state: 0` → TurnedOff; absent, other id only, or invalid JSON → None.
  - `the_best_profile_wins`: `Default` turned off plus `Profile 2` loaded → Loaded.
    `Crashpad` is ignored. A missing dir gives NotLoaded.
  - `verdict_combines_profile_state_and_check_in`.
- Implement `ExtensionState`, `Verdict` (serde snake_case), `extension_in_prefs`,
  `extension_state`, `verdict`, `BrowserCheck`, and `check_setup(seen: &[String])`.
- Commit.

### Task 2: App commands and card
**Files:** `src-tauri/src/main.rs`, `ui/src/main.js`
- `async fn check_setup(host) -> Result<Vec<BrowserCheck>, String>`.
- `fn copy_extensions_page(id) -> Result<String, String>`.
- Card:
  - A verdict list (`#setup-check`) renders on open and on every 2 s poll. A newly connected
    browser turns the header green and hides the card after 3 s.
  - The hint shows a clickable address chip; clicking it copies again and shows "Copied ✓"
    for 1.5 s.
- Verify:
  - Build and lint both workspaces.
  - Run the dev app with `MID_DATA_DIR` and `WEBVIEW2_USER_DATA_FOLDER` in scratch. Check that
    the verdicts match the real profiles: Edge loaded, Brave and Chrome not loaded.
  - Restore the HKCU native-messaging keys after.
- Commit.

### Task 3: Release 0.1.3
- Run `node scripts/version.mjs 0.1.3`, then the full gate, PR, CI and merge.
- Tag `v0.1.3`. The release workflow builds a draft; write the notes, then publish it.
