# ws

`ws` manages workspace directories, Git repositories, linked worktrees, and explicitly registered child workspaces.

## Quickstart

### Install via Homebrew (macOS)

```sh
brew install goodvibs/tap/ws
```

Homebrew installs `ws`, the `workspace` CLI alias, and the Nushell module at `$(brew --prefix ws)/share/ws/ws` (with `nushell` as a dependency).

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

This installs wrappers into `~/.local/bin/{ws,workspace}`, symlinks the `ws` module into your Nushell scripts directory, and writes an autoload shim (`--no-autoload` skips the autoload shim). It does not seed personal directories or touch any multiplexer config.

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
ws worktree add feat/search --repo work/backend
ws child add work/shared --parent work/backend
ws rm personal/notes
```

Inside Nushell (`use ws`):

```nu
ws list --group personal
ws cd personal/notes
```

`ws rm` only affects the filesystem; it leaves running terminals alone. For a Rex workspace picker, keybindings, and terminal layouts, install [`ws-rex`](https://github.com/goodvibs/ws-rex).

## Verification

All core tests run without Rex installed or configured:

```sh
nu --no-config-file tests/test_ws.nu
nu --no-config-file tests/test_install.nu
```

## Tested baseline

- Nushell `0.117.0`
- macOS (Homebrew packaging tested locally via `homebrew-tap`)

## License

MIT — see [LICENSE](LICENSE).
