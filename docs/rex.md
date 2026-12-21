# Rex plugin: stateless sessions, always create

Optional integration, no Nu runtime. The Lua plugin is **stateless**: it persists nothing, tracks no workspace→session associations, and every open creates a new session. Duplicates are accepted by design — opening the same workspace twice yields two sessions, and Rex's own UI owns switching between them.

## Entrypoints and responsibilities

The palette (and `rex do`) dispatches registered Rex actions with structured arguments. The plugin is pure Lua with no Rust surface — there are no `ws rex` commands; it execs an installed `ws` binary (`--json`). Lua owns native pickers, layout callbacks and live Rex RPCs, and calls ordinary `ws` operations for workspace data/mutations. There is no helper binary, registry, or coordinator; neither side re-enters the other. No shell interpolation of paths/prompts. For relative paths from a shell, resolve selector semantics against the originating CLI context; never substitute the Rex server cwd.

Everything session-shaped (`open`, worktree create, picker) is a Lua action invoked via `rex do`, not a CLI command — indeed there is no rex-shaped CLI surface at all.

- `workspace_session_open` (`path`, `agent_model/mode/prompt`): resolve the canonical workspace path via `ws path`, build the layout payload, issue exactly one `session.create`, select the new session when interactive. Always creates. Sessions are not tracked by workspace, so there is no selecting by ID through this plugin — use Rex's native session UI to switch. Unknown action arguments and unknown `M.open` options are rejected before any `ws` call or RPC.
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

## Installation (pure Lua)

There is no installer in the `ws` binary and no `ws rex` command set. The plugin is the single hand-written Lua file `integrations/rex/ws.lua`; it finds `ws` via `setup({ ws_bin = ... })`, then `$WS_BIN`, then bare `ws` on `PATH`. Set an absolute `ws_bin` when Rex may launch without your shell `PATH` (e.g. from Finder on macOS, where `~/.local/bin` is typically absent) — that is the only configuration most installs need.

From a checkout, `./install.sh --rex` (opt-in) symlinks `ws.lua` as `ws_rex.lua` beside your Rex entry file — `$REX_CONFIG`'s directory if set, else `$XDG_CONFIG_HOME/rex/init.lua`'s directory, else `~/.config/rex` — and prints the line to add. It never edits the entry file, and it refuses to replace a directory at the link path:

```lua
require("ws_rex").setup({ ws_bin = "/absolute/path/to/ws" })
```

Manually, symlink (or copy) `integrations/rex/ws.lua` to `ws_rex.lua` in the same directory as `init.lua`, add the line above, then run `rex config check` and `rex config reload`. Homebrew users without a checkout: copy `ws.lua` from this repo the same way. Uninstall is deleting the `ws_rex.lua` link/copy and the `require` line. Upgrading a symlinked install is `git pull` + `rex config reload` (a running Rex keeps the previously loaded Lua until reload); the checkout must stay in place for a symlink install — copy the file instead if it cannot.

### Migrating from the old embedded installer

Older installs put a rendered `ws_rex.lua` symlink (pointing at `~/.local/share/ws/rex/ws.lua`, generated by the removed `ws rex setup`) beside `init.lua`, with a bare `require("ws_rex").setup()` that relied on the packaged absolute `ws` binding. Re-run `./install.sh --rex` to relink the pure-Lua module, and add an absolute `ws_bin` to your `setup()` call — without it, a GUI-launched Rex falls back to bare `ws` on `PATH` and will typically fail to find it. The orphaned rendered module under the data dir may be deleted. `ws rex setup|status|unlink` no longer exist.

## Verification

Use temporary HOME/XDG directories and a private Rex server/socket (`tests/rust_rex_smoke.nu` does exactly this). Verify returned records, live IDs via RPC, and directory contents; don't test only the CLI exit code. Baseline: Rex `0.1.0-preview.27`, API rev 31.

Invariants the suites pin:

- The smoke's sandbox setup symlinks the module beside its entry file and leaves the entry bytes unchanged; `install.sh --rex` refuses to replace a directory at the link path.
- Opening the same workspace twice plus a second workspace yields three distinct session IDs and no registry file under the state home; after a server restart a previously opened workspace still gets a fresh session.
- A custom layout throwing after a successful worktree add leaves the worktree with session-only retry guidance and no session; a lost creation ack issues exactly one create RPC with "may have been created" guidance pointing at `rex ls --short=false`.
- Plain `ws rm` on a workspace with open sessions removes the directory and leaves every session live.

Run the end-to-end workflows with no Nu runtime on the product PATH (the GUI-PATH case `WS_BIN`/`ws_bin` exists for). Test drivers may use Nu independently.
