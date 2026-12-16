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
  - C3 Rex installation: initially deepened into `ws-core`, then moved
    back to the CLI binary (`crates/ws-cli/src/rex_install.rs`,
    9adb016); the Rex spec remains derive-generated and
    executable/template locations arrive as an explicit install-paths
    value threaded from the CLI binary. Do not move installation back
    into core on the basis of the original C3 wording.
  - C7 Lua client: full client section (structured results;
    `parse_ws_error` deleted). Missing-path resolution moves to a
    core lenient-resolve operation; Lua delegates. A stubbed-`rex`
    Lua test harness is built as part of this work.
  - Sequencing: C1 → C2 → C5 → C4 → C6 → C3 → C7, each behind the
    full verification gate, re-prioritizable at the C2 boundary.
- 2026-12-15 (architecture review, round 2):
  - R2.1 manifest read: `Snapshot::take` is the sole parsed-read path;
    `ManifestData`/`read_manifest`/`manifest_children` are retired.
    `Snapshot::children` derives Child records live on every call
    (bytes stay frozen for currency checks), `Snapshot::disposable`
    owns disposable classification, and symlink nodes are
    `Snapshot::uninspected`. Bytes-vs-live-resolution is pinned by
    the retargeted-reference revalidation test in `removal.rs`.
  - R2.3 git seam: `classify_checkout` is the sole removal
    classification (detect + effective kind); record surfaces keep
    `detect_kind`. `WorktreeRegistration` carries typed facts
    (head/branch_ref/detached/locked/prunable) with
    `same_registrations` comparison; `tracked_files` and
    `porcelain_status` own index/status parsing for the cleanliness
    gate. Worktree removal names its directory role:
    `remove_registered_worktree` (from the common dir, verified
    removal) vs `remove_created_worktree` (from the main checkout,
    add cleanup). `resolve_main_repo` (add-source) and
    `inspect_checkout` (verified removal) stay distinct questions.
    Tracking snapshot/restore pairing in worktree cleanup remains a
    separate follow-up slice. `FakeGitRunner` records dir/argv/locks.
  - R2.2 stopped at spike gate (2026-12-15 audit): `SelectedTarget
    {entry, canonical}` already is the distinct selected-vs-resolved
    pair `docs/rust-rewrite.md` asks for, constructed in the one
    `discovery::selection` site. The repeated
    `normalize_lexical → check_ancestors → identity_of` sequences in
    removal are per-pass revalidation observations (C6 freshness),
    not selection-time sequencing a wrapper type can absorb, and
    `removal_key`'s canonical-parent-plus-final-name algorithm is
    deliberately not a resolved directory for symlink entries.
    Wrapping `entry`/`canonical` in further newtypes would add
    `.as_path()` noise at ~15 consumer sites without deleting any
    sequencing or observed confusion. The five implementations
    (lexical `child_entry_path`, alias-resolving `selection`,
    no-follow `identity_of`, canonical reservation `dir_id`,
    follow-metadata `same_file`) remain permanently separate.
    Revisit only with a concrete confusion bug or a caller
    sequence that is genuinely selection-time.
  - R2.4 deferred: routing-walk unification only; `COMMANDS`/
    `SIGMETAS`/`DISPATCH` stay generated projections, and the
    unfiltered `parse_spec` stays as the test-corpus surface.
  - R2.5 Rex replay resolved (Branch B, doc amend + harden):
    evidence — Rex 0.1.0-preview.27 / api 31 `session.create`
    schema promises an `idempotency_key` repeat of an earlier
    successful call (same method/principal, a short time later)
    creates nothing and returns the earlier response; a
    disposable-server probe confirmed same-key repeats at 0s and
    5s returned the same session while a new key created a new
    one. `finish_create` therefore keeps exactly one same-action,
    same-payload replay, hardened to transport-uncertain attempts
    only (threw or returned error; malformed responses go to
    recovery) and bounded to <2s wall time. `docs/rust-rex.md`
    amended to distinguish this from cross-call speculative
    creates. Open/claim/replay behavior is pinned by behavioral
    cases in `integrations/rex/tests/ws_client_test.lua`; the
    source-grep contract test shrank to producer-side vocabulary.
    The claim-decision move itself stays deferred until a
    follow-up shows the Lua-side loop (live-ID collection, bounded
    retries, picker revalidation) can move without loss.
  - R2.6 stopped: the Workspace display table (`WORKSPACE_FIELDS`,
    5c5cc92) is retained; revisit only if serializer churn continues.
  - Sequencing: R2.1 → gate → checkpoint → R2.3 → gate. Success is
    deleted caller knowledge, not line savings (see 1d38201).
