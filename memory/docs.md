# docs.md

Documentation-first practice for **mid**. Documentation is written and updated in the same
change as the code, not after.

## Where documentation lives
| Audience | Location |
|----------|----------|
| End users / contributors (quickstart) | `README.md` |
| Engine API | Rustdoc (`///` on public items; `cargo doc --open`) |
| Design system / UX | `memory/design.md` |
| Architecture & flows | `memory/architecture.md`, `memory/mindmap.md` |
| How to work on the repo | `memory/instruction.md`, `memory/session_start.md` |
| Roadmap & status | `memory/todo.md`, `memory/handover_session.md` |
| Research provenance | `../research/docs/`, `../research/evidence/` |

## Rules
1. **Same-change docs.** A behavior change updates its doc in the same commit. A function's
   contract change updates its `///`. A UI component change updates `design.md`.
2. **Observed, not aspirational.** Docs describe what the code does now. Planned work goes
   in `todo.md`, clearly marked as not-yet-built.
3. **Rustdoc is the API contract.** Every public item in `mid-core` has a doc comment
   stating purpose, parameters, errors, and (where non-obvious) an example.
4. **Traceability.** Link decisions to their reason: cite the research doc, the test, or
   the handover entry that motivated them.
5. **No duplication.** One fact lives in one place; other docs link to it.

## Generating API docs
```
cargo doc --workspace --no-deps --open
```

## Observability (runtime "documentation")
- The engine uses the `tracing` crate for structured logs (spans per download/segment).
- The CLI surfaces progress via `indicatif`; the GUI via emitted `progress:<id>` events.
- Errors are typed (`mid_core::Error`) so callers can document and handle each variant.

## Keeping docs honest
At session end (`session_start.md` §6): reconcile every `memory/` doc against live state,
delete stale claims, and record what changed in `handover_session.md`.
