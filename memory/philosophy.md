# philosophy.md

Engineering principles that guide every change in **mid**.

## 1. Correctness before features
A downloader that corrupts a byte is worthless. Byte-exactness and safe resume are
non-negotiable and are proven by tests, not asserted in prose.

## 2. The laziest solution that actually works
Prefer stdlib, then a native platform feature, then an already-present crate, then the
minimum new code. No speculative abstractions, no interface with one implementation, no
config for a value that never changes. Delete before you add.

## 3. UI-agnostic core
All download intelligence lives in `mid-core`. The CLI and the Tauri app are thin
clients. If a feature can't be expressed and tested in the core, it doesn't belong in a
UI.

## 4. Clean, modular architecture
Small modules with one job: `detect`, `segment`, `resume`, `download`, `mime`. Pure logic
(segment planning, classification, filename resolution) is separated from I/O so it can
be unit-tested without a network.

## 5. Native performance, modest footprint
Async I/O (tokio), concurrent segments, streaming writes — no loading whole files into
memory. Keep the dependency tree and the memory budget small; profile before optimizing.

## 6. Robustness over cleverness
Handle the ugly real world: servers that ignore `Range`, missing `Content-Length`,
redirects, changed resources mid-resume (validator check), path-traversal filenames.
Boring, legible code beats clever code someone has to decode at 3am.

## 7. Zero hallucination
No fabricated behavior, no "it should work". A capability exists only when a test
exercises it and passes. Claims cite a file, a test, or a command.

## 8. Security and privacy by default
No telemetry. Never send user data to third parties. Sanitize server-supplied filenames.
Generic User-Agent. Treat every downloaded byte as untrusted.

## 9. Developer experience
One command to build, one to test. Formatting and lints enforced in CI. Documentation
lives beside the code and is updated in the same change.

## 10. Long-term extensibility
New protocols (FTP, HLS/DASH assembly) and new UIs should slot into the existing module
boundaries without rewrites. Keep seams clean; keep the public API small.
