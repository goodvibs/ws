# Rex adapter: stateless sessions, always create

Part of the [Rust rewrite handoff](rust-rewrite.md). Optional integration, no Nu runtime. The Lua adapter is **stateless**: it persists nothing, tracks no workspace→session associations, and every open creates a new session. Duplicates are accepted by design — opening the same workspace twice yields two sessions, and Rex's own UI owns switching between them.

## Entrypoints and responsibilities

The palette (and `rex do`) dispatches registered Rex actions with structured arguments. Setup, status and unlink run locally even when Rex isn't running or the module hasn't been loaded. Lua owns native pickers, layout callbacks and live Rex RPCs, and calls ordinary `ws` operations for workspace data/mutations. There is no helper binary, registry, or coordinator; neither side re-enters the other. No shell interpolation of paths/prompts. For relative paths from a shell, resolve selector semantics against the originating CLI context; never substitute the Rex server cwd.

The Rust surface is exactly three commands: `ws rex setup|status|unlink` (the installer, in `crates/ws-rex`). Everything session-shaped (`open`, worktree create, picker) is a Lua action invoked via `rex do`, not a CLI command.

| Action | Contract |
|---|---|
| `workspace_session_open` (`path`, optional `new`, `agent_model/mode/prompt`) | Resolve the canonical workspace path via `ws path`, build the layout payload, issue exactly one `session.create`, select the new session when interactive. Always creates; `new` is accepted for compatibility and only informs the layout callback (`ctx.new`). The former `session_id` opt is **rejected** with an error (before any `ws` call or RPC) — sessions are not tracked by workspace, so selecting by ID through this adapter would be a lie. Use Rex's native session UI to switch. |
| `workspace_session_picker` | List workspaces via `ws list`, pick one (item IDs are entry paths, never labels), then open — which creates a new session. Picker cancellation creates nothing. Detail text is group/kind/children only; there is no "already open" indicator. |
| `workspace_session_create` / `worktree_session_create` / `worktree_session_new` | Run core create/worktree-add once, then open the returned canonical path. Disk state is kept on session failure (see Failure guidance). |

Deleted with the helper: `workspace_session_close`, `workspace_session_associate`, and `workspace_session_remove` (plus `bindings.remove`). Closing sessions is Rex-native (`rex kill`, session UI); removal is CLI-only (`ws rm` never touches Rex sessions, and there is no combined remove+close shortcut).

Launch options for open/create/worktree: `agent_model`, `agent_mode` (`plan`|`ask`), `agent_prompt` action arguments; each value is one string even with whitespace or newlines. Validate before any disk mutation or RPC; reject agent launch args when the default single-shell layout cannot consume them (a custom layout via `setup({ layout = ... })` receives `{path,name,new,agent,helpers}` and may return native split/window layouts, optionally with a `label`).

## Creation and failure guidance

Each create carries a fresh, per-invocation `idempotency_key` (never derived from the workspace path) and is issued **exactly once — never replayed**. (Rex's dedup promise for a repeated key was verified on 0.1.0-preview.27 / api 31, but with unique keys and no retries it is inert insurance.) Outcomes are classified so wrappers can tailor guidance:

- **pre-RPC failure** (path resolution, layout validation): nothing reached Rex. Retry is safe to recommend: `rex do workspace_session_open path=<quoted path>`.
- **definite rejection** (structured `bad_request`/`not_found`/`conflict`): no session exists; surface the server error.
- **uncertain acknowledgement** (thrown RPC, transport error, malformed or ID-less response): a session may have been created. The error says so, names the workspace, and points at `rex ls --short=false`. Never auto-retry.
- **selection failure** (created, but queueing `session.select` failed): the error reports the created session ID; do not blindly re-create.

If worktree/workspace creation succeeded before a session-open failure, the created path is reported with the outcome-appropriate guidance above. No rollback spanning Git and Rex.

## Installer: `ws rex setup|status|unlink`

Select the Rex entry file by `--config`, then `REX_CONFIG`, then `$XDG_CONFIG_HOME/rex/init.lua`, then `$HOME/.config/rex/init.lua`. Setup links the shipped Lua module as `ws_rex.lua` **beside** that entry file and prints `require("ws_rex").setup()`; it never edits the entry file. Repeated setup is a no-op on its own link. Replacing a foreign file/link requires explicit setup `--force`; never replace a directory. `status` is a report command: when inspection succeeds it prints the report (including a broken `ws` binding) to stdout and exits 0 — check `ws_ok` in `--json` rather than the exit code; only failed inspections (not linked, unreadable module) exit nonzero with empty stdout. Setup `--json` additionally reports `already_linked` and `updated`; unlink `--json` reports `entry_file` alongside `removed`. Default bindings are Ctrl+Shift+P (picker) and Ctrl+Shift+W (new worktree); both are configurable.

The installed module is rendered, not copied raw: setup takes the template embedded in the `ws` binary (no filesystem template search; `WS_REX_LUA` remains an explicit developer override), removes the template's single placeholder line, and prepends a banner plus the absolute `ws` binding as a quoted Lua literal. A legacy override template still carrying the former `PACKAGED_STORE_BIN` placeholder is rejected with an actionable error. There is no integrity digest and no artifact classification: `status` parses the binding back out of the installed module (quoted-literal or legacy `[[...]]` form) and reports `ws_bin`/`ws_ok`, and setup rewrites the installed module whenever the freshly rendered bytes differ, publishing via a sibling temp file + rename — hand edits to a recognizable module included, so back them up if you care. The one recognition gate: a pre-existing module without the banner+binding preamble (legacy, raw template, older formats) is refused without a one-time `--force`. The only overwrite protections are at the link path: setup refuses a foreign file/link without `--force` (before writing anything) and never replaces a directory, even with `--force`; unlink removes only its own symlink. `--force` is setup-only and rejected structurally for the other actions.

Open success returns `{path, session_id, existing: false}` (`existing` is retained for shape compatibility; it is always false). Picker items display readable names; their identifiers are entry paths, never labels.

## Migration from the helper era (≤ v2 artifacts)

The former `ws-rex-helper` binary, SQLite registry (`$XDG_STATE_HOME/workspace-sessions/registry.sqlite3`), and coordinator are gone. Upgrading:

1. Run `ws rex setup` — a current-format installation is upgraded in place. An older/legacy/raw module (no banner+binding preamble) is refused once and needs one `ws rex setup --force` (a foreign link at `ws_rex.lua` likewise). Back up any hand edits to the installed module first if you care about them.
2. Run `rex config check`, then `rex config reload` (a running Rex keeps the previously loaded Lua until reload).
3. Optionally delete the orphaned `ws-rex-helper` binary and registry directory by hand. `ws` never deletes them automatically. No association data is migrated — there are no associations anymore.

## Acceptance without a companion checkout

Use temporary HOME/XDG directories and a private Rex server/socket (`tests/rust_rex_smoke.nu` does exactly this). Verify returned records, live IDs via RPC, and directory contents; don't test only the CLI exit code. Baseline: Rex `0.1.0-preview.27`, API rev 31.

| Fixture | Expected observable state |
|---|---|
| Stop Rex; run setup twice with `--config` pointing outside the default config directory, then status and unlink | Only the link beside the selected entry is installed/removed. Entry file bytes stay unchanged; no RPC needed. An unrelated replacement link survives unlink. |
| Open the same workspace twice; open a second workspace | Three distinct session IDs; `existing` false every time; no registry file under the state home. |
| Pass `session_id` to open (direct Lua call and registered action) | Explicit rejection mentioning `session_id`; zero create RPCs. |
| Close/associate/remove actions invoked | Unknown-action failures; `bindings.remove` binds nothing. |
| Custom layout throws after a successful worktree add; creation ack lost in a separate test | First: worktree exists, session-only retry guidance, no session created. Second: exactly one create RPC, "may have been created" guidance pointing at `rex ls --short=false`. |
| Plain `ws rm` on a workspace with open sessions | Directory gone; every session still live. |
| Restart the server; open a previously opened workspace | A fresh session is created (stateless across restarts); pre-restart sessions still listed. |
| Locally edited current-format module on disk | Plain `ws rex setup` overwrites it (banner+binding still recognizable); status reports the parsed `ws` binding and `ws_ok` only (no artifact classification). |
| Raw-template or legacy long-string module on disk | Plain setup refuses (unrecognized, no banner+binding preamble); one `ws rex setup --force` overwrites it with the freshly rendered module. |

Run the end-to-end workflows with no Nu runtime on the product PATH (the GUI-PATH case the binding exists for). Test drivers may use Nu independently.
