# ws

`ws` manages workspace directories, Git repositories, linked worktrees, and explicitly registered child workspaces. It is implemented in Rust: a standalone CLI (`ws`), a native Nushell plugin, and an optional Rex session adapter share one core (`crates/ws-core`).

## Install

Requires Rust (to build) and Git. The CLI alone needs neither Nushell nor Rex.

```sh
nu install.nu            # full install (CLI + Nushell module/plugin)
nu install.nu --no-nu    # standalone CLI only
nu install.nu --no-autoload  # skip the Nushell autoload shim
```

The installer builds release binaries with Cargo and installs into `~/.local/bin` (`ws`) and `~/.local/share/ws` (plugin binary). The Rex Lua module is not copied by the installer — `ws rex setup` renders it from the template embedded in the `ws` binary. It never seeds a config file. Two steps stay explicit:

- Nushell plugin registration (once): `plugin add ~/.local/share/ws/nu_plugin_ws`
- Rex linking: `ws rex setup` (see below)

Homebrew installs the base CLI only (no Nushell dependency):

```sh
brew install goodvibs/tap/ws
```

Re-running the installer upgrades in place; your config and manifests are untouched.

## Configure workspaces

Create `~/.config/ws/config.toml` (or set `WS_CONFIG` / `XDG_CONFIG_HOME`):

```toml
pins = [
  "~/notes",
]

[groups]
work = "~/Developer/Work"
personal = "~/Developer/Personal"

[worktree]
separator = "--"
include_file = ".worktreeinclude"
```

## Usage

Use the standalone CLI (`--json` on data-returning commands) or `use ws` inside Nushell for structured tables:

```sh
ws list
ws list --group personal --json
ws create notes --group personal
ws path personal/notes
ws worktree add feat/search --repo work/backend
ws child add work/shared --parent work/backend
ws rm personal/notes
```

Inside Nushell (`use ws`):

```nu
ws list --group personal
ws cd personal/notes
ws status work/backend | where role == 'self' | ws exec --children {|w| $w.name }
```

`group/name` selects one direct entry in a configured group. Use an explicit path for nested directories. `ws path` prints the canonical directory; `ws info` and `ws list` retain the selected alias name. In Nushell, `ws exec` passes the workspace record as both `$in` and the closure argument. Piped status rows marked `missing` are skipped. `cd` and `exec` are module-only commands.

A new worktree branch starts from the selected checkout's local HEAD unless `--base` is given (an existing local branch is reused; an existing same-name remote branch is the alternative source). There is no implicit fetch.

## Children and safe removal

`ws child add ... --owned` is for directories physically inside the parent. Omit `--owned` to reference an external workspace. An external entry registered with `owned = true` is invalid ownership: it still appears in `ws info` and can be detached with `ws child rm CHILD --parent PARENT` **without `--delete`** (also under `--force`), but physical deletion is refused until it is re-registered correctly. Reads never rewrite manifests. `ws doctor` reports invalid manifests; fix them before changing registrations or removing that workspace.

Removal is planned, checked, then executed once per invocation (`ws rm --dry-run` prints the same plan without touching anything). Owned descendants are removed first. External non-owned references are left on disk. An unregistered clone inside a removed directory is ordinary content and is consumed with it (the preview says so via `consumes_contents`). `--force` permits deleting a repo or dirty worktree, not a protected path. A repo cannot be removed while it still has linked worktrees outside the plan.

If removal stops after a filesystem or Git error, already-deleted data is not rolled back. The `partial` diagnostic lists `completed`, `pending`, and `uncertain` effects. Fix the cause and retry the same command: retry replans from current disk state (there are no receipts or journals). A replacement recreated at a still-registered owned path may be removed on retry if it passes the fresh checks; a wholly missing target is `not_found`.

Leave a workspace before removing it and name it explicitly. `ws` refuses to physically delete your current directory or its ancestors, your home directory, the filesystem root, or configured group roots (including by deleting a containing directory). `ws rm` of a final symlink unlinks only that alias. For `ws worktree rm`, pass the real linked worktree directory; its branch is kept.

`ws doctor` returns check records even when the config is invalid or Git is unavailable, and follows child registrations to report nested problems. A Git failure in `ws status` produces an `error` and `dirty: null`, not a clean status.

## Worktree setup

Use `.worktreeinclude` in the source repo to copy local files such as ignored dotfiles into a new worktree. Safe leaf symlinks are copied as links; symlinks escaping the checkout are skipped. A copy or parent-registration error fails the add; `ws` cleans up the worktree and unchanged branch it created, or reports what still needs attention.

## Rex integration (optional)

With Rex installed, `ws rex setup` links the adapter module beside your Rex entry file (it never edits the entry file itself; add `require("ws_rex").setup()` there). `ws rex status` and `ws rex unlink` manage the link. `ws rex status` always prints its report and exits 0 when inspection succeeds, even if the bound `ws` binary is missing — check health in the payload (`ws rex status --json | jq -e '.ws_ok'`), not the exit code. The adapter is stateless: picking a workspace starts one shell at the workspace root (custom layouts run at creation), and opening the same workspace again creates another session — use Rex's own UI to switch between sessions. There is no close/associate/remove action; plain `ws rm` never touches Rex sessions.

## Architecture

Dependency direction is adapters → transport → domain, enforced by tests (`crates/ws-cli/tests/boundaries.rs`):

```text
ws-core      domain truth: typed requests/results, WsError, config/discovery,
             manifest, removal & worktree-add ledgers, Git execution.
             Strictly transport-free: no `nu-bridge` dependency (strict
             `FromStr` spellings in core; bridge `FromText` wrappers live
             in ws-commands).
ws-commands  transport: one structural descriptor per command binds typed
             args -> handler -> Nu return shape; argv parsing, the shared
             diagnostic projection ({code,message,details}), codegen sources.
front doors  ws-cli (standalone `ws`), ws-nu (`nu_plugin_ws`), ws-gen
             (regeneration tooling). Thin: parse, dispatch, render.
ws-rex       sibling installer library: renders the Rex Lua module
             deterministically from the embedded template (banner +
             quoted-literal binding preamble) and binds the absolute
             `ws` path. Depends on ws-core only; ws-commands reaches
             it through an optional edge that only ws-cli enables.
```

Each command's arguments are declared once on a typed args struct; the `NuArgs` derive in `nu-bridge-derive` generates the inventory row, the Nushell signature metadata, and the single parser both front doors share (via `nu-bridge`'s `ArgSource`, implemented by the CLI tokenizer and by the plugin's reduced call values). The plugin is one generic command instantiation (`nu_bridge::cmd`) fed by `ws-nu` hooks (context, error mapping, outcome rendering, completions). Context and settings are built once at each composition root from a captured environment; core never reads process env itself. The Lua Rex adapter is stateless — Rex RPCs, the picker, the validated layout callback, exactly one `session.create` per open — and persists nothing; there is no helper binary or registry.

The mechanical regions of `nu/ws/mod.nu` and `integrations/rex/ws.lua` are generated from the same descriptors — regenerate and verify with `cargo run -p ws-gen -- write` / `-- check`. `ws rex setup` renders the canonical template embedded in `ws-rex` deterministically (banner + quoted-literal `ws` path binding preamble), publishes it via a sibling temp file + rename, and links it beside the Rex entry file; it overwrites locally edited current-format modules freely (back them up by hand if you care), refuses a pre-existing module without the banner+binding preamble (raw or otherwise unrecognized) without a one-time `--force`, and refuses a foreign `ws_rex.lua` file/link — or any directory — at the link path without `--force`. `ws rex status` parses the bound `ws` path back out of the installed module and reports whether that binary is executable.

## Verification

Requires Rust via cargo/rustup (including the `rustfmt` and `Clippy` components), Git, Lua (`lua`; LuaJIT optional), Nushell 0.117.0, and `brew install just stylua selene`. Rex is only needed for `just smoke`.

```sh
just check   # static: fmt checks (cargo fmt + StyLua), clippy + Selene, ws-gen freshness
just test    # cargo test, Lua harness, Nushell interface test
just smoke   # disposable Rex server smoke test (needs `rex` on PATH)
just fmt     # apply all formatters and regenerate the generated regions
```

The generated region in `integrations/rex/ws.lua` is byte-pinned by `ws-gen check`, so it is bracketed with `-- stylua: ignore start/end` (outside the `GENERATED` markers) and must not be hand-formatted — regenerate it with `just fmt` (or `cargo run -p ws-gen -- write`). Lua linting uses Selene with the checked-in `rex.yml` std (stock `lua51` plus the host-injected `rex` API), selected by `selene.toml`.

## Tested baseline

- Nushell plugin against Nushell `0.117.0`
- macOS (Apple Silicon); the Rust test suite is platform-independent

## License

MIT — see [LICENSE](LICENSE).
