# Rex plugin: stateless sessions, always create

Optional integration, no Nu runtime. The Lua plugin is **stateless**: it persists nothing, tracks no workspace→session associations, and every open creates a new session. Duplicates are accepted by design — opening the same workspace twice yields two sessions, and Rex's own UI owns switching between them.

## Entrypoints and responsibilities

The palette (and `rex do`) dispatches registered Rex actions with structured arguments. The plugin is pure Lua with no Rust surface; it execs an installed `ws` binary (`--json`). Lua owns native pickers, layout callbacks and live Rex RPCs, and calls ordinary `ws` operations for workspace data/mutations. There is no helper binary, registry, or coordinator; neither side re-enters the other. No shell interpolation of paths/prompts. Targets are qualified `group:name` spellings, never paths, so resolution never depends on the Rex server cwd (or any other cwd).

Everything session-shaped is a Lua action invoked via `rex do`; the CLI it drives is ordinary `ws` (`path`, `list`, `complete`, `create`). Only the wizard mutates disk (via `ws create`); worktree creation, moves, and removal are CLI operations — run `ws add-worktree` / `ws mv`, then open the result with `session_in_existing_workspace`.

Every action creates a *new* session; none of them selects or resumes an existing one — switching to an already-open session is Rex-native (session UI / palette). "New" describes the session in the first two actions and the workspace in the third:

- `session_in_existing_workspace` (`path`, `agent_model/mode/prompt`): resolve the canonical path of the existing workspace via `ws path`, build the layout payload, issue exactly one `session.create`, select the new session when interactive. Always creates (duplicates allowed). Sessions are not tracked by workspace, so there is no selecting by ID through this plugin — use Rex's native session UI to switch. Unknown action arguments and unknown `M.open` options are rejected before any `ws` call or RPC.
- `session_in_picked_workspace`: list workspaces via `ws list`, pick one (item IDs are qualified `group:name` targets), then create a new session in it. Picker cancellation creates nothing. Detail text is group/kind/children only; there is no "already open" indicator — if the workspace already has a session, switch to it natively instead of duplicating it here.
- `session_in_new_workspace`: interactive wizard — pick group, type name, pick plain directory vs. `git init` — then `ws create` once and create a new session in the new workspace. Disk state is kept on session failure (see Failure guidance).

There is no close/associate/remove action. Closing sessions is Rex-native (`rex kill`, session UI); removal is CLI-only (`ws rm` never touches Rex sessions, and there is no combined remove+close shortcut).

Launch options (`session_in_existing_workspace` only): `agent_model`, `agent_mode` (`plan`|`ask`), `agent_prompt` action arguments; each value is one string even with whitespace or newlines. Validate before any disk mutation or RPC; reject agent launch args when the default single-shell layout cannot consume them (a custom layout via `setup({ layout = ... })` receives `{path,name,agent,helpers}` and may return native split/window layouts, optionally with a `label`).

## Creation and failure guidance

Each session create carries a fresh, per-invocation `idempotency_key` (never derived from the workspace path) and is issued **exactly once — never replayed**. Outcomes are classified so wrappers can tailor guidance:

- **pre-RPC failure** (path resolution, layout validation): nothing reached Rex. Retry is safe to recommend: `rex do session_in_existing_workspace path=<quoted qualified target>` (the argument is named `path` but carries a `group:name` target).
- **definite rejection** (structured `bad_request`/`not_found`/`conflict`): no session exists; surface the server error.
- **uncertain acknowledgement** (thrown RPC, transport error, malformed or ID-less response): a session may have been created. The error says so, names the workspace, and points at `rex ls --short=false`. Never auto-retry.
- **selection failure** (created, but queueing `session.select` failed): the error reports the created session ID; do not blindly re-create.

If the wizard's `ws create` succeeded before a session-open failure, the created path is reported with the outcome-appropriate guidance above. No rollback spanning `ws` and Rex.

Open success returns `{path, session_id}`. Picker items display readable names; their identifiers are qualified `group:name` targets.

## Installation (pure Lua)

The plugin is the single hand-written Lua file `integrations/rex/ws.lua`; it finds `ws` via `setup({ ws_bin = ... })`, then `$WS_BIN`, then bare `ws` on `PATH`. Set an absolute `ws_bin` when Rex may launch without your shell `PATH` (e.g. from Finder on macOS, where `~/.local/bin` is typically absent) — that is the only configuration most installs need.

From a checkout, `./install.sh --rex` (opt-in) symlinks `ws.lua` as `ws_rex.lua` beside your Rex entry file — `$REX_CONFIG`'s directory if set, else `$XDG_CONFIG_HOME/rex/init.lua`'s directory, else `~/.config/rex` — and prints the line to add. It never edits the entry file, and it refuses to replace a directory at the link path:

```lua
require("ws_rex").setup({ ws_bin = "/absolute/path/to/ws" })
```

No keybindings are bound by default. Bind the picker and/or the new-workspace wizard explicitly via `bindings` in the setup options (`session_in_existing_workspace` has no binding option — invoke it with `rex do`):

```lua
require("ws_rex").setup({
  ws_bin = "/absolute/path/to/ws",
  bindings = { picker = "ctrl+shift+[KeyP]", create = "ctrl+shift+[KeyW]" },
})
```

Manually, symlink (or copy) `integrations/rex/ws.lua` to `ws_rex.lua` in the same directory as `init.lua`, add the line above, then run `rex config check` and `rex config reload`. Homebrew users without a checkout: copy `ws.lua` from this repo the same way. Uninstall is deleting the `ws_rex.lua` link/copy and the `require` line. Upgrading a symlinked install is `git pull` + `rex config reload` (a running Rex keeps the Lua it loaded at startup until reload); the checkout must stay in place for a symlink install — copy the file instead if it cannot.

## Verification

Use temporary HOME/XDG directories and a private Rex server/socket (`tests/rust_rex_smoke.nu` does exactly this). Verify returned records, live IDs via RPC, and directory contents; don't test only the CLI exit code. Baseline: Rex `0.1.0-preview.27`, API rev 31.

Invariants the suites pin:

- The smoke's sandbox setup symlinks the module beside its entry file (the `install.sh --rex` install path) under a `PATH` that excludes the build dir, finding `ws` via `$WS_BIN`.
- Opening the same workspace twice plus a second workspace yields three distinct session IDs and no registry file under the state home; after a server restart a previously opened workspace still gets a fresh session.
- A custom layout throwing after the wizard's `ws create` leaves the new workspace with session-only retry guidance and no session; a lost creation ack issues exactly one create RPC with "may have been created" guidance pointing at `rex ls --short=false`.
- Plain `ws rm` on a workspace with open sessions removes the directory and leaves every session live.

Run the end-to-end workflows with no Nu runtime on the product PATH (the GUI-PATH case `WS_BIN`/`ws_bin` exists for). Test drivers may use Nu independently.
