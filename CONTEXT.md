# ws — domain context

Glossary and crystallized decisions from architecture reviews. Decision
records live in `docs/rust-rewrite.md`, `docs/rust-mutations.md`, and
`docs/rust-rex.md`; this file holds only terms and choices those do not.

## Terms

- **Define-once derivation** — each command's arguments are declared once
  as a typed args struct in `ws-core`; the `WsArgs` derive generates the
  inventory row, both front-door parsers, signature metadata, and the
  generated `mod.nu`/Lua surfaces from that declaration.
- **Registry** — the single `command_types!` callback list in `ws-core`
  from which the inventory, CLI dispatch table, and Nu metadata are all
  built. The `rex` row is the one handwritten inventory entry.
- **Outcome** — the erased handler result both front doors render
  (CLI text/JSON, Nushell values).

## Decisions

- 2026-12-15 (architecture review, round 1):
  - C1 git seam: absorb **all** `run_git_raw` call sites in one pass
    behind a runner trait injected via `Context` (single constructor
    keeps the real runner as default; tests override). gix-as-engine
    assessed and not recommended (hook/parity semantics, dependency
    weight); deepen over the git CLI instead.
  - C2 parsers: one shared generated validation path in core for both
    front doors (given/missing/invalid decided once).
  - C2 parsers: invest in direct unit tests inside `ws-derive`
    (classification, attribute parsing, error quality), not only
    black-box corpus tests in `ws-core`.
  - C4 manifest snapshot: opaque snapshot token owns
    snapshot→fingerprint→compare; removal authorizers anchor to it.
    The `detach_registration` swallowed-parse-error fix folds in.
  - C6 removal gate: one gate function, but each phase keeps its
    current ordering (build: revalidate→check; execution:
    check→revalidate). Inspection is fresh per gate pass (one inspect
    per node per pass), not cached from plan build.
  - C5 discovery: a per-call snapshot type owns
    enumerate→canonicalize→filter→record; doctor folds its enumeration
    into the snapshot and keeps only check policy.
  - C3 Rex installation: deepened as a `ws-core` module (REX_SPEC
    becomes derive-generated); executable/template locations arrive as
    an explicit install-paths value threaded from the CLI binary.
  - C7 Lua client: full client section (structured results;
    `parse_ws_error` deleted). Missing-path resolution moves to a
    core lenient-resolve operation; Lua delegates. A stubbed-`rex`
    Lua test harness is built as part of this work.
  - Sequencing: C1 → C2 → C5 → C4 → C6 → C3 → C7, each behind the
    full verification gate, re-prioritizable at the C2 boundary.
