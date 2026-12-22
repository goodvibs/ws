---
name: ws-rex
description: Open Rex sessions in ws workspaces through the stateless ws_rex plugin, standalone or composed with worktree creation. Use when the user mentions Rex alongside a workspace, worktree, or repo session (opening a session, editor, or agent in an existing or newly created worktree, optionally seeded with a model, mode, or prompt). Composes with the ws skill for creating worktrees; never creates worktrees itself.
---

# Rex sessions in ws workspaces

The `ws_rex` Lua plugin (`integrations/rex/ws.lua`) is stateless:
it persists nothing, tracks no workspace-to-session associations,
and every open creates a **new** session — opening the same
workspace twice yields two sessions, and Rex's own UI owns
switching between them. There is no close/associate/remove
action; `ws rm` never touches Rex sessions, and closing sessions
is Rex-native. Worktree creation is a `ws` CLI operation — this
skill only opens sessions, before or after creation.

Prerequisite: the plugin is linked and set up
(`./install.sh --rex`, plus `./install.sh --skills --rex` for
this skill, then
`require("ws_rex").setup({ ws_bin = "/absolute/path/to/ws" })` in
the Rex entry file — see `docs/rex.md`). If
`rex do session_in_existing_workspace` reports an unknown action,
the plugin is not loaded: say so and point at that setup instead
of improvising a different session-creation path.

## Target derivation

The action argument is named `path` but carries a **qualified
target**, never a filesystem path:

- Sibling worktree / top-level workspace: `<group>:<name>` (from
  `ws list --json`, or the `group`/`name` fields of an
  `ws add-worktree --json` result).
- Contained child worktree: an `ws add-worktree --json` result
  with `--parent` has `group: null`. Derive the target as
  `<parent-target>/<name>`. For a multi-repo container workspace,
  `<parent-target>` alone opens one session over the container,
  while `<parent-target>/<name>` opens one inside a single repo
  child.

## Standalone mode: open a session in an existing workspace

```sh
rex do session_in_existing_workspace path="<group>:<name>"
```

Add launch arguments only when seeding is requested (below):

```sh
rex do session_in_existing_workspace path="<group>:<name>" agent_model="<model>" agent_mode="<plan|ask>" agent_prompt="<prompt>"
```

Only `session_in_existing_workspace` takes agent launch
arguments. The picker and new-workspace wizard actions are
interactive UI flows; an agent driving Rex programmatically
should use the target form above. Duplicates are accepted by
design — if the workspace may already have a session, check
`rex ls --short=false` and switch natively instead of opening
another, unless the user explicitly wants a fresh session.

### Agent seeding rules

- **Opt-in by default.** Omit all `agent_*` arguments unless the
  user asks to seed/kick off an agent.
- Agent arguments require a **custom layout** in
  `ws_rex.setup({ layout = ... })`. The default layout is a
  single shell and rejects them before any RPC. Pass `agent_*`
  only when requested *and* a custom layout is in use (on a
  custom layout, a lone `agent_model` starts an idle agent on
  that model; on the default layout, any `agent_*` is rejected
  pre-RPC). If unsure which applies, omit them or ask once.
- When seeding: default `agent_mode="plan"` unless the user asks
  for `ask` or normal mode (omit `agent_mode` for normal). Omit
  `agent_model` unless the user specified a model. Do not pass
  any `agent_*` argument — including a lone `agent_model` — on
  the default layout, where it is rejected pre-RPC.
- Write `agent_prompt` as one concise, self-contained string:
  item IDs/URLs, summary, and topology/base context (e.g.
  *"Review PROJ-123 (<url>): <summary>. Inspect the relevant code
  and propose a concrete implementation plan."*). Each argument
  is one string even with whitespace or newlines — quote it.

## Composed mode: new worktrees, then sessions

When the request is "create worktree(s) **and** open Rex
session(s)", do not run two confirmation flows:

1. Read and follow the `ws` skill for its Steps 1–4, appending a
   `Rex / Agent` column (open session? seed agent, model/mode) to
   its Step 4 plan table, so the user confirms **once**.
2. Run the `ws` skill's Step 5 (`ws add-worktree ... --json`, and
   `ws create ... --json` first for a container placement).
3. For each **succeeded** workspace, return here and open its
   session with `rex do session_in_existing_workspace`, deriving
   the target per the rules above. Skip failed items; report them.

Never ask a second confirmation just for the session opens
covered by the Step 4 table.

## Failure classes — never roll back across tools

The plugin issues exactly one session create per open and never
replays it. Classify failures by the error guidance:

- **Pre-RPC failure** (target resolution, layout validation):
  nothing reached Rex. Safe to fix and retry the session open with
  `rex do session_in_existing_workspace path="<target>"`.
- **Definite rejection** (`bad_request`/`not_found`/`conflict`):
  no session exists. Surface the server error; adjust the target
  or arguments before any retry.
- **Uncertain acknowledgement** (thrown RPC, transport error,
  malformed or ID-less response): a session may have been
  created. **Never auto-retry** — inspect `rex ls --short=false`
  and report what exists.
- **Selection failure**: the session was created but selecting it
  failed; the error reports the session ID. Do not re-create —
  switch to that session natively.

A created worktree stays created when a session open fails:
report the qualified target and `path` with the retry guidance
above, and never delete the worktree to retry a session. There
is no rollback spanning `ws` and Rex.

## Report

For each workspace: qualified target, canonical `path`, Rex
session label/ID when created, and any failure with its class.
