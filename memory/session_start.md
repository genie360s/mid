# session_start.md

Mandatory startup procedure. Do this **before** writing any code.

## 1. Read, in order
1. `memory/project_context.md` — what mid is and what "done" means.
2. `memory/philosophy.md` + `memory/agent_profile.md` — how to work.
3. `memory/handover_session.md` — the most recent entries: where the last session stopped.
4. `memory/todo.md` — the current roadmap and open items.
5. `memory/architecture.md` + `memory/mindmap.md` — the system shape.

## 2. Reconcile memory against live state
Memory is point-in-time; the repository is truth. Verify before trusting:
```
cd mid
cargo build --workspace            # does it still compile?
cargo test --workspace             # do the stated tests still pass?
git log --oneline -10              # what actually landed?
```
If memory and reality disagree, fix memory and note it in `handover_session.md`.

## 3. Understand the task
State in one sentence each: what the code does now, what it should do, where the
difference lives. If you can't, keep reading before touching anything.

## 4. Operating mindset
- Zero hallucination: observed or labeled unverified. No guessing an API — check it.
- Laziest working solution (the ladder in `agent_profile.md` / `philosophy.md`).
- Token-efficient: batch independent tool calls; edit surgically; don't re-derive facts.
- Keep the engine UI-agnostic: logic in `mid-core`, not in the CLI or GUI.

## 5. Definition of done (per change)
- `./scripts/install.sh --check` green (format, clippy `-D warnings`, all Rust tests, extension
  tests, UI build), including a new test for new/changed behavior.
- `memory/` updated (`todo.md`, `handover_session.md`, and any affected doc).

## 6. Session end
Run the gates, update `handover_session.md` (timestamped), tick/strike `todo.md`, and
leave the tree green.
