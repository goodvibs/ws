# ws

`ws` manages workspace directories, Git repositories, linked worktrees, and explicitly registered child workspaces. It is implemented in Rust: a standalone CLI (`ws`), a native Nushell plugin, and an optional Rex session adapter share one core (`crates/ws-core`).

## Install

Requires Rust (to build) and Git. The CLI alone needs neither Nushell nor Rex.

```sh
nu install.nu            # full install (CLI + Nushell module/plugin + Rex template)
nu install.nu --no-nu    # standalone CLI only
nu install.nu --no-rex   # skip the Rex template
nu install.nu --no-autoload  # skip the Nushell autoload shim
```

The installer builds release binaries with Cargo and installs into `~/.local/bin` (`ws`, `ws-rex-helper`) and `~/.local/share/ws` (plugin binary, Rex Lua template). It never seeds a config file. Two steps stay explicit:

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

`ws child add ... --owned` is for directories physically inside the parent. Omit `--owned` to reference an external workspace. Older `.ws.toml` files with external `owned = true` entries still appear in `ws info`; they can be detached with `ws child rm CHILD --parent PARENT` **without `--delete`**, but physical deletion is refused until re-registered correctly. Reads never rewrite manifests. `ws doctor` reports invalid manifests; fix them before changing registrations or removing that workspace.

Removal is planned, checked, then executed once per invocation (`ws rm --dry-run` prints the same plan without touching anything). Owned descendants are removed first. External non-owned references are left on disk. An unregistered clone inside a removed directory is ordinary content and is consumed with it (the preview says so via `consumes_contents`). `--force` permits deleting a repo or dirty worktree, not a protected path. A repo cannot be removed while it still has linked worktrees outside the plan.

If removal stops after a filesystem or Git error, already-deleted data is not rolled back. The `partial` diagnostic lists `completed`, `pending`, and `uncertain` effects. Fix the cause and retry the same command: retry replans from current disk state (there are no receipts or journals). A replacement recreated at a still-registered owned path may be removed on retry if it passes the fresh checks; a wholly missing target is `not_found`.

Leave a workspace before removing it and name it explicitly. `ws` refuses to physically delete your current directory or its ancestors, your home directory, the filesystem root, or configured group roots (including by deleting a containing directory). `ws rm` of a final symlink unlinks only that alias. For `ws worktree rm`, pass the real linked worktree directory; its branch is kept.

`ws doctor` returns check records even when the config is invalid or Git is unavailable, and follows child registrations to report nested problems. A Git failure in `ws status` produces an `error` and `dirty: null`, not a clean status.

## Worktree setup

Use `.worktreeinclude` in the source repo to copy local files such as ignored dotfiles into a new worktree. Safe leaf symlinks are copied as links; symlinks escaping the checkout are skipped. A copy or parent-registration error fails the add; `ws` cleans up the worktree and unchanged branch it created, or reports what still needs attention.

## Rex integration (optional)

With Rex installed, `ws rex setup` links the adapter module beside your Rex entry file (it never edits the entry file itself; add `require("ws_rex").setup()` there). `ws rex status` and `ws rex unlink` manage the link. Sessions are keyed by workspace address: picking a workspace focuses its existing session exactly as left; first open starts one shell at the workspace root (custom layouts run only at creation). Removing a workspace through Rex keeps its terminals open and forgets only the associations for confirmed deletions; closing sessions is always explicit by exact ID. Plain `ws rm` never touches Rex state.

## Upgrading from the Nushell implementation

Older `.ws-removal-*.nuon` retry receipts are ignored by this implementation — they are never deletion authority and are not imported. Verify the workspace state by hand, then delete stale receipts manually. Manifests (`.ws.toml`) are read as-is; reads never rewrite them.

## Architecture

`ws-core` owns the domain; three front doors consume it: the standalone CLI (`ws-cli`), the native Nushell plugin (`ws-nu`), and the Rex session-store helper (`ws-rex`). Each command's arguments are declared once on a typed args struct in `ws-core/src/args.rs` (canonical slug `name`, positionals, flags); the `NuArgs` derive in `nu-bridge-derive` generates the inventory row, the Nushell signature metadata, and the single parser both front doors share (via `nu-bridge`'s `ArgSource`, implemented by the CLI tokenizer and by the plugin's reduced call values). The plugin is one generic command instantiation (`nu_bridge::cmd`) fed by `ws-nu` hooks (context, error mapping, outcome rendering, completions). Handler wiring lives in `args.rs` (`ws_handlers!`); `ws`-specific policies (plugin-name prefix, `--json` coverage, shell-owned `path`) are assembly overlays in `command_spec.rs`.

The mechanical regions of `nu/ws/mod.nu` and `integrations/rex/ws.lua` are generated from the same registry — regenerate with `cargo run -p ws-gen -- mod-nu` / `-- rex-lua` (freshness is pinned by tests in `ws-core/src/codegen.rs`).

## Verification

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
nu --no-config-file --plugins target/debug/nu_plugin_ws tests/rust_interfaces.nu
nu --no-config-file tests/rust_rex_smoke.nu   # disposable Rex server; needs `rex` on PATH
```

## Tested baseline

- Nushell plugin against Nushell `0.117.0`
- macOS (Apple Silicon); the Rust test suite is platform-independent

## License

MIT — see [LICENSE](LICENSE).
