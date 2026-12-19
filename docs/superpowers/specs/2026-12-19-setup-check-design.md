# Setup check and one-click copy: design

Follow-up to `2026-12-19-windows-setup-design.md`, from the first real Windows install.

## Why

Two moments in the "Connect your browser" card left the user guessing:

1. **Edge never opens its extensions page from outside.** All four ways to ask failed: the
   URL, `about:extensions`, `--new-window` and the `microsoft-edge:` scheme. The app copies the
   address, but the hint was faint, and it sat in mid's window while the user looked at Edge.
   The user asked for the address to be copyable with one click.
2. **The user loaded the extension and nothing happened.** In their Edge profile the extension
   was loaded and enabled, but its check-in never reached mid. The user asked for a way to test
   whether the extension is installed correctly, and to be told.

## Goals

- **One click copies the browser's extensions address.** The card says, in plain text that is
  easy to see, what to do when the browser opens a blank tab instead.
- **Each installed browser gets a verdict in plain words, with the next action:**
  - **Not loaded yet:** do steps 1 and 2.
  - **Turned off:** switch mid on in `<page>`.
  - **Loaded, but not reaching mid:** open `<page>` and click Reload on mid.
  - **Connected ✓**
- **The verdict updates live while the card is open.** Dragging the folder in shows "loaded"
  at once, and the card turns green on check-in.

## Non-goals

- Changing browser profiles, or loading the extension for the user. Browsers allow neither.
- macOS and Linux. The card is Windows-only today.

## Approaches

1. **Read each browser's own profile settings (chosen).** Chromium records unpacked extensions
   in `<User Data>\<profile>\Secure Preferences` (or `Preferences`) under
   `extensions.settings.<id>`, with `disable_reasons` (an array, or an older bitmask) and
   `state`. Reading them is read-only, needs no browser cooperation, and was verified by hand on
   this machine for Edge.
2. **Ask the extension.** This is impossible before it is loaded, which is the very case to
   diagnose.
3. **Drive the browser over DevTools.** This would need the user's browser started with a debug
   port.

## Design

- **mid-core `browser.rs`**, all pure and tested:
  - `extension_in_prefs(json) -> Option<ExtensionState>` where
    `ExtensionState = NotLoaded | TurnedOff | Loaded`.
  - `extension_state(user_data_dir) -> ExtensionState` scans `Default` and `Profile *`. The best
    state wins: Loaded > TurnedOff > NotLoaded.
  - `verdict(state, checked_in) -> Verdict`: profile files decide loaded or off; the check-in
    decides connected or not reaching mid.
  - `check_setup(seen) -> Vec<BrowserCheck { id, name, page, verdict }>` covers the installed
    browsers. Each profile root is `%LOCALAPPDATA%\<registry folder minus "Software\">\User Data`.
- **App:**
  - `check_setup` is an async command, so it runs off the UI thread.
  - `copy_extensions_page(id)` copies the address again without opening the browser.
- **Card:**
  - A live verdict list, polled every 2 s; this replaces the plain connected poll.
  - Addresses are clickable chips that show "Copied ✓".
  - The hint is plain, high-contrast text.

## Left to the builder

Exact wording and styling, within the copy rules in AGENTS.md: plain language, no em dashes.
