# Rex plugin: stateless sessions, always create

Optional integration, no Nu runtime. The Lua plugin is **stateless**:
it persists nothing, tracks no workspace→session associations, and
every open creates a new session. Duplicates are accepted by design —
opening the same workspace twice yields two sessions, and Rex's own
UI owns switching between them.

## Setup

The plugin is the single hand-written Lua file
`integrations/rex/ws.lua`. It execs an installed `ws` binary
(`--json`); Lua owns native pickers, layout callbacks, and live Rex
RPCs. There is no helper binary, registry, or coordinator, no shell
interpolation of paths, and targets are qualified `group:name`
spellings — never paths — so resolution never depends on cwd.

```sh
./install.sh --rex
```

This symlinks `ws.lua` as `ws_rex.lua` beside the entry file
(`$REX_CONFIG` dir, else `$XDG_CONFIG_HOME/rex/`, else
`~/.config/rex/`), prints the line below, never edits the entry
file, and refuses to replace a directory. Add:

```lua
require("ws_rex").setup({ ws_bin = "/absolute/path/to/ws" })
```

- `ws` is found via `setup({ ws_bin = ... })`, then `$WS_BIN`, then
  bare `ws` on `PATH`. Set an absolute `ws_bin` when Rex may launch
  without your shell `PATH` (e.g. from Finder on macOS, where
  `~/.local/bin` is typically absent) — that is the only
  configuration most installs need.
- No keybindings are bound by default. Bind the picker and/or the
  new-workspace wizard explicitly (`session_in_existing_workspace`
  has no binding option — invoke it with `rex do`):

  ```lua
  require("ws_rex").setup({
    ws_bin = "/absolute/path/to/ws",
    bindings = { picker = "ctrl+shift+[KeyP]", create = "ctrl+shift+[KeyW]" },
  })
  ```

Manually: symlink/copy `integrations/rex/ws.lua` to `ws_rex.lua`
beside `init.lua` (Homebrew: copy from this repo), add the line,
then `rex config check` + `rex config reload`. Uninstall = delete
the link/copy and the `require` line. Upgrade = `git pull` +
`rex config reload`; a symlink install needs the checkout to stay
put — copy the file instead if it cannot.

## Actions

Session actions run via `rex do` and drive ordinary `ws`
(`path`/`list`/`complete`/`create`). Only the wizard mutates disk;
worktree creation, moves, and removal stay CLI operations — run
`ws add-worktree`/`ws mv`, then open the result here.

Every action creates a *new* session; none selects or resumes an
existing one. "New" describes the session in the first two actions
and the workspace in the third:

| Action | Creates | How |
| --- | --- | --- |
| `session_in_existing_workspace` (`path`) | New session in an existing workspace | Resolve via `ws path`, build the layout payload, issue exactly one `session.create`, select the new session when interactive |
| `session_in_picked_workspace` | New session in a picked workspace | List via `ws list`, pick one, create. Picker cancellation creates nothing |
| `session_in_new_workspace` | New workspace + new session | Wizard: pick group, type name, pick plain directory vs. `git init` — then `ws create` once, then create the session |

Notes:

- Duplicates are allowed: sessions are not tracked by workspace, so
  there is no selecting by ID through this plugin — use Rex's native
  session UI to switch. Unknown action arguments are rejected before
  any `ws` call or RPC.
- Picker items show readable names with `group:name` identifiers;
  detail is group/kind/children only — no "already open" indicator.
  Switch natively instead of duplicating.
- There is no close/associate/remove action. Closing is Rex-native
  (`rex kill`, session UI); removal is CLI-only (`ws rm` never
  touches Rex sessions, and there is no combined remove+close
  shortcut).
- Custom layouts (`setup({ layout = ... })`) receive
  `{path, name, helpers}` (`terminal_block`, `shell_window`) and may
  return native layouts with an optional `label`. Windows run what
  the layout decides — the plugin launches no agent and takes no
  agent arguments.

## Failures

Each session create carries a fresh, per-invocation
`idempotency_key` (never derived from the workspace path) and is
issued **exactly once — never replayed**. Open success returns
`{path, session_id}`.

| Outcome | Session exists? | Guidance |
| --- | --- | --- |
| Pre-RPC failure (path resolution, layout validation) | No — nothing reached Rex | Retry is safe: `rex do session_in_existing_workspace path=<quoted qualified target>` (the argument is named `path` but carries a `group:name` target) |
| Definite rejection (`bad_request`/`not_found`/`conflict`) | No | Surface the server error |
| Uncertain acknowledgement (thrown RPC, transport error, malformed or ID-less response) | Maybe | The error names the workspace and points at `rex ls --short=false`. Never auto-retry |
| Selection failure (`session.select` queueing failed) | Yes | The error reports the created session ID; do not blindly re-create |

If the wizard's `ws create` succeeded before a session-open failure,
the created path is reported with the outcome-appropriate guidance
above. No rollback spanning `ws` and Rex.

## Verification

Use temporary HOME/XDG directories and a private Rex server/socket
(`tests/rust_rex_smoke.nu` does exactly this). Verify returned
records, live IDs via RPC, and directory contents; don't test only
the CLI exit code. Baseline: Rex `0.1.0-preview.27`, API rev 31.

Invariants the suites pin:

- Sandbox symlinks the module beside its entry file (the
  `install.sh --rex` path) under a `PATH` excluding the build dir;
  `ws` found via `$WS_BIN`.
- Same workspace twice + a second one = three distinct session IDs,
  no registry file; after a server restart, still a fresh session.
- Layout throwing after the wizard's `ws create`: session-only
  retry guidance, no session. Lost ack: exactly one create RPC,
  "may have been created" guidance.
- `ws rm` with open sessions removes the directory, sessions stay
  live.

End-to-end runs use no Nu runtime on the product PATH (the GUI-PATH
case `WS_BIN`/`ws_bin` exists for); test drivers may use Nu.
