# Everyday use (0.1.5): design and plan

**Goal:** mid tells you when a download is done, shows where it went, stays out of the browser's
way (and the browser out of its), and is always there without a window.

**Asked for by the owner 2026-12-22**, with the go-ahead to implement and report; the push waits
for his approval. Native execution, on branch `everyday-use` (clean tree, so no worktree).

## Decisions

| Need | Choice | Why, and what was set aside |
|---|---|---|
| Browser fights for the download | Hold it: `onDeterminingFilename` returns `true`; `suggest()` only if mid says no | Measured in real Brave and Chrome: held = no Save dialog, no bubble, no icon; Brave's default is to ask where to save. Never answered = the browser carries on by itself in ~15 s. `downloads.setUiOptions` set aside: it hides the UI of downloads mid does *not* take |
| What mid takes | Rules live in the engine (`capture.rs`), one place for all browsers; modes Smart / Every download / Only my types, plus a list of types | They were a regex inside each browser's extension. The extension now offers every download and the **bridge** answers from the rules on disk, so an unwanted file never starts mid |
| "You should take this too" | Popup button *Always take .xyz* beside the browser's recent downloads | That is where you notice it was missed |
| Notifications | Five independent ways: desktop, sound, flash, taskbar progress, bring to front; plus "tell me when mid takes a download" | Each reaches you somewhere different. When is decided in `mid-core::notify` (pure); how in the app |
| Sound | Synthesised in the WebView (Web Audio): Kalimba, Marimba, Ngoma, Bell | No audio files, no dependency, same on every OS |
| Desktop notification | `tauri-winrt-notification` on Windows, `notify-rust` elsewhere | The Tauri plugin cannot do buttons on desktop, and *Open file* is the point |
| Open / show in folder / browse | `tauri-plugin-opener`, `tauri-plugin-dialog`, called from Rust by download id | Three platforms' worth of shell calls; the page never passes a path to open |
| Start at login | `mid-core::autostart`, on by default, re-applied at each start; `--hidden` | HKCU Run key through the registry module that exists |
| Close | Hides to the tray (setting); a second launch shows the running window (`HostMessage::Show`) | Without `Show`, clicking the icon while mid is in the tray would do nothing |

## Constraints

- MSRV 1.77 (app) / 1.75 (engine); no new engine dependency.
- Old stores must load (new settings are `serde(default)`, enums lenient); an unreadable store loses the list.
- Never write the Run key from a debug build or with `MID_DATA_DIR` set.
- Everything server-named is untrusted: `esc()` in the page, XML-escaped in notifications.

## Review focus

1. No tray available (some Linux desktops): closing must quit, not strand an invisible app.
2. A download that finishes in a blink: one notification, not "started" and "done".
3. Keeping a quarantined file must not announce "download complete".
4. The file was moved or deleted before *Open*: say so.
5. A type added in the popup while Options is open must not be wiped by Save.

## Tasks

- [ ] 1. `capture.rs`: `Rules { mode, types }`, `wants(name, size)`, `add_type(raw)`; settings; `CaptureRequest.offer`; bridge answers from the store; `HostMessage::TakeType`. Tests in-module + `browser.rs` + `host_tests.rs`
- [ ] 2. Extension holds, offers everything, popup *Always take*. Unit tests
- [ ] 3. `notify.rs`: `Prefs`, `Watcher::notice(&entry) -> Option<Notice>`, `overall(&[entry])`. Tests in-module
- [ ] 4. `autostart.rs`: `set(on, exe)`; uninstall hook. Tests on a throwaway key
- [ ] 5. `HostMessage::Show`, `Host::show_requested()`. Host tests
- [ ] 6. App: `desktop.rs` (tray, close, notices), commands, plugins
- [ ] 7. UI: destination line and buttons, "Saves to", Options sections, sounds
- [ ] 8. Verify in the real app and a real browser; gate; version 0.1.5; reel with the three colours; docs, memory
