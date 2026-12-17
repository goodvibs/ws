# Rex adapter: stateless sessions, always create

Optional integration, no Nu runtime. The Lua adapter is **stateless**: it persists nothing, tracks no workspace→session associations, and every open creates a new session. Duplicates are accepted by design — opening the same workspace twice yields two sessions, and Rex's own UI owns switching between them.

## Entrypoints and responsibilities

The palette (and `rex do`) dispatches registered Rex actions with structured arguments. Setup, status and unlink run locally even when Rex isn't running or the module hasn't been loaded. Lua owns native pickers, layout callbacks and live Rex RPCs, and calls ordinary `ws` operations for workspace data/mutations. There is no helper binary, registry, or coordinator; neither side re-enters the other. No shell interpolation of paths/prompts. For relative paths from a shell, resolve selector semantics against the originating CLI context; never substitute the Rex server cwd.

The Rust surface is exactly three commands: `ws rex setup|status|unlink` (the installer, in `crates/ws-rex`). Everything session-shaped (`open`, worktree create, picker) is a Lua action invoked via `rex do`, not a CLI command.

- `workspace_session_open` (`path`, `agent_model/mode/prompt`): resolve the canonical workspace path via `ws path`, build the layout payload, issue exactly one `session.create`, select the new session when interactive. Always creates. Sessions are not tracked by workspace, so there is no selecting by ID through this adapter — use Rex's native session UI to switch. Unknown action arguments and unknown `M.open` options are rejected before any `ws` call or RPC.
- `workspace_session_picker`: list workspaces via `ws list`, pick one (item IDs are entry paths, never labels), then open — which creates a new session. Picker cancellation creates nothing. Detail text is group/kind/children only; there is no "already open" indicator.
- `workspace_session_create` / `worktree_session_create` / `worktree_session_new`: run core create/worktree-add once, then open the returned canonical path. Disk state is kept on session failure (see Failure guidance).

There is no close/associate/remove action. Closing sessions is Rex-native (`rex kill`, session UI); removal is CLI-only (`ws rm` never touches Rex sessions, and there is no combined remove+close shortcut).

Launch options for open/create/worktree: `agent_model`, `agent_mode` (`plan`|`ask`), `agent_prompt` action arguments; each value is one string even with whitespace or newlines. Validate before any disk mutation or RPC; reject agent launch args when the default single-shell layout cannot consume them (a custom layout via `setup({ layout = ... })` receives `{path,name,agent,helpers}` and may return native split/window layouts, optionally with a `label`).

## Creation and failure guidance

Each create carries a fresh, per-invocation `idempotency_key` (never derived from the workspace path) and is issued **exactly once — never replayed**. Outcomes are classified so wrappers can tailor guidance:

- **pre-RPC failure** (path resolution, layout validation): nothing reached Rex. Retry is safe to recommend: `rex do workspace_session_open path=<quoted path>`.
- **definite rejection** (structured `bad_request`/`not_found`/`conflict`): no session exists; surface the server error.
- **uncertain acknowledgement** (thrown RPC, transport error, malformed or ID-less response): a session may have been created. The error says so, names the workspace, and points at `rex ls --short=false`. Never auto-retry.
- **selection failure** (created, but queueing `session.select` failed): the error reports the created session ID; do not blindly re-create.

If worktree/workspace creation succeeded before a session-open failure, the created path is reported with the outcome-appropriate guidance above. No rollback spanning Git and Rex.

Open success returns `{path, session_id}`. Picker items display readable names; their identifiers are entry paths, never labels.

## Installer: `ws rex setup|status|unlink`

Select the Rex entry file by `--config`, then `REX_CONFIG`, then `$XDG_CONFIG_HOME/rex/init.lua`, then `$HOME/.config/rex/init.lua`. Setup links the shipped Lua module as `ws_rex.lua` **beside** that entry file and prints `require("ws_rex").setup()`; it never edits the entry file. Repeated setup is a no-op on its own link. Replacing a foreign file/link requires explicit setup `--force`; never replace a directory. `status` is a report command: when inspection succeeds it prints the report (including a broken `ws` binding) to stdout and exits 0 — check `ws_ok` in `--json` rather than the exit code; only failed inspections (not linked, unreadable module) exit nonzero with empty stdout. Setup `--json` additionally reports `already_linked` and `updated`; unlink `--json` reports `entry_file` alongside `removed`. Default bindings are Ctrl+Shift+P (picker) and Ctrl+Shift+W (new worktree); both are configurable.

The installed module is rendered, not copied raw: setup takes the template embedded in the `ws` binary (no filesystem template search; `WS_REX_LUA` remains an explicit developer override), removes the template's single placeholder line, and prepends a banner plus the absolute `ws` binding as a quoted Lua literal. A template still carrying the former `PACKAGED_STORE_BIN` placeholder is rejected with an actionable error. There is no integrity digest and no artifact classification: `status` parses the binding back out of the installed module (quoted-literal or legacy `[[...]]` form) and reports `ws_bin`/`ws_ok`, and setup rewrites the installed module whenever the freshly rendered bytes differ, publishing via a sibling temp file + rename — hand edits to a recognizable module included, so back them up if you care. The one recognition gate: a pre-existing module without the banner+binding preamble (raw template or older formats) is refused without a one-time `--force`. The only overwrite protections are at the link path: setup refuses a foreign file/link without `--force` (before writing anything) and never replaces a directory, even with `--force`; unlink removes only its own symlink. `--force` is setup-only and rejected structurally for the other actions.

Upgrading an older installation: run `ws rex setup` (a current-format installation is upgraded in place; an unrecognized module needs one `ws rex setup --force`), then `rex config check` and `rex config reload` (a running Rex keeps the previously loaded Lua until reload). Back up any hand edits to the installed module first if you care about them.

## Verification

Use temporary HOME/XDG directories and a private Rex server/socket (`tests/rust_rex_smoke.nu` does exactly this). Verify returned records, live IDs via RPC, and directory contents; don't test only the CLI exit code. Baseline: Rex `0.1.0-preview.27`, API rev 31.

Invariants the suites pin:

- Setup twice with `--config` outside the default directory, then status and unlink: only the link beside the selected entry is installed/removed; entry file bytes unchanged; an unrelated replacement link survives unlink.
- Opening the same workspace twice plus a second workspace yields three distinct session IDs and no registry file under the state home; after a server restart a previously opened workspace still gets a fresh session.
- Close/associate/remove actions are unknown; `bindings.remove` binds nothing.
- A custom layout throwing after a successful worktree add leaves the worktree with session-only retry guidance and no session; a lost creation ack issues exactly one create RPC with "may have been created" guidance pointing at `rex ls --short=false`.
- Plain `ws rm` on a workspace with open sessions removes the directory and leaves every session live.
- A locally edited current-format module is overwritten by plain setup; a raw-template or legacy long-string module is refused without `--force`.

Run the end-to-end workflows with no Nu runtime on the product PATH (the GUI-PATH case the binding exists for). Test drivers may use Nu independently.
