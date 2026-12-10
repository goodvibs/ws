# ws

`ws` manages workspace directories, Git repositories, linked worktrees, and explicitly registered child workspaces.

## Quickstart

### Install via Homebrew (macOS)

```sh
brew install goodvibs/tap/ws
```

Homebrew installs `ws` and the Nushell module at `$(brew --prefix ws)/share/ws/ws` (with `nushell` as a dependency).

To try the packaged module in a fresh Nushell session:

```sh
nu -I "$(brew --prefix ws)/share/ws" -c 'use ws; ws list'
```

For persistent `use ws`, `brew info goodvibs/tap/ws` shows the module link for your Nushell scripts directory.

### Install from a local checkout

Requires Nushell 0.117.0+:

```sh
nu install.nu
```

This installs a `ws` wrapper into `~/.local/bin/ws`, symlinks the `ws` module into your Nushell scripts directory, and writes an autoload shim (`--no-autoload` skips the autoload shim). It does not seed personal directories or create a default config file.

### Configure workspaces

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

### Usage

Use the standalone CLI (`--json` on data-returning commands) or `use ws` inside Nushell for structured tables:

```sh
ws list
ws list --group personal --json
ws create notes --group personal
ws path personal/notes
ws path --pick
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

## Children and safe removal

`ws child add ... --owned` is for directories physically inside the parent. Omit `--owned` to reference an external workspace. Older `.ws.toml` files with external `owned = true` entries still appear in `ws info`. To migrate one, detach it with `ws child rm CHILD --parent PARENT` **without `--delete`**, then re-add it without `--owned`. Reads never rewrite manifests. `ws doctor` reports invalid manifests; fix them before changing registrations or removing that workspace.

`ws rm --recursive` checks the whole removal plan before deleting anything. Owned descendants are removed first. External non-owned references are left on disk. A present non-owned directory inside the removal footprint blocks removal: move it outside first if you want to keep it. `--force` permits deleting a repo or dirty worktree, not a protected path. A repo cannot be removed while it still has linked worktrees outside the plan.

If removal stops after a filesystem or Git error, already-deleted data is not rolled back. The diagnostic lists completed and pending paths. Leave any `.ws-removal-*.nuon` retry file in place: it lets `ws` check directory identities before continuing. Correct the reported failure and retry the command. If the child was deleted but detaching failed, fix the manifest write error and retry; do not recreate the child to make the detach work.

Leave a workspace before removing it and name it explicitly. `ws` refuses to physically delete your current directory or its ancestors, your home directory, the filesystem root, or configured group roots (including by deleting a containing directory). `ws rm` of a final symlink unlinks only that alias. For `ws worktree rm`, pass the real linked worktree directory; its branch is kept.

`ws doctor` returns check records even when the config is invalid or Git is unavailable, and follows child registrations to report nested problems. A Git failure in `ws status` produces an `error` and `dirty: null`, not a clean status.

## Worktree setup

Use `.worktreeinclude` in the source repo to copy local files such as ignored dotfiles into a new worktree. Safe leaf symlinks are copied as links. Unsafe entries such as parent traversal, Git metadata, or paths that would write through a symlink are skipped with a warning. A copy or parent-registration error fails the add; `ws` cleans up the worktree and unchanged branch it created, or reports what still needs attention.

## Verification

```sh
nu --no-config-file tests/test_ws.nu
nu --no-config-file tests/test_install.nu
```

## Tested baseline

- Nushell `0.117.0`
- macOS (Homebrew packaging tested locally via `homebrew-tap`)

## License

MIT — see [LICENSE](LICENSE).
