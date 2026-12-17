# project_context.md

## Vision
**mid** is a fast, honest, segmented download manager — a modern, open, cross-platform
take on the ideas studied in this repository's IDM reverse-engineering research
(`../research/`). Brand: **mid**. License: **MIT**.

## Objectives
- A reusable Rust **core engine** (`mid-core`) that detects what a URL is and downloads
  it with multiple connections and reliable resume.
- A thin **CLI** (`mid`) for scripting and power users.
- A clean **desktop GUI** (Tauri + Tailwind + Lucide + DM Mono) for everyone else.
- **Zero-hallucination engineering**: every capability is backed by a passing test.

## Expected deliverables
1. `crates/mid-core` — engine library (detection, segmentation, resume, download).
2. `crates/mid-cli` — `mid get` / `mid probe`.
3. `src-tauri` + `ui/` — desktop app.
4. Full test suite (unit + integration) and GitHub Actions CI.
5. Living documentation in `memory/`.

## Success metrics
- Correctness: downloaded bytes are byte-identical to source (verified in tests).
- Resumability: an interrupted transfer continues without re-downloading or corruption.
- Resilience: servers without range support still work (single-stream fallback).
- Detection accuracy: files vs. web pages vs. HLS/DASH classified from headers/URL.
- CI green on Linux, macOS, Windows.

## Constraints
- Static/offline-friendly: no telemetry; no user data sent to third parties.
- Lean dependency footprint; prefer stdlib and already-present crates.
- Engine must stay UI-agnostic (CLI and GUI are both thin clients of `mid-core`).

## Target users
Developers, researchers, and desktop users who want a transparent, scriptable, and
auditable download manager.

## Evaluation criteria
A feature is "done" only when it compiles, passes `cargo fmt`/`clippy -D warnings`, has a
runnable test exercising its real behavior, and is reflected in `memory/`.

## Provenance
Design intelligence (MIME take-over lists, HLS/DASH handling, segmented+resume model) is
informed by the static analysis in `../research/docs/` (notably 02, 03, 05). mid is an
independent clean-room implementation; it ships none of IDM's code or assets.
