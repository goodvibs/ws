#!/usr/bin/env nu
# Disposable Rex server smoke test for the stateless Lua plugin.
#   cargo build -p ws-cli
#   nu --no-config-file tests/rust_rex_smoke.nu
# Spins up a throwaway Rex server (temp HOME/XDG/socket), symlinks
# the pure-Lua plugin beside a sandbox init.lua (the exercise PATH
# deliberately excludes the build dir; the plugin finds ws via
# $WS_BIN), exercises always-create opens (duplicates accepted),
# unknown session_id option rejection, a CLI worktree create
# opened through the plugin, and plain `ws rm` leaving sessions
# alone; restarts the server and
# verifies opens are still stateless. No registry is ever created.
use std/assert

def --wrapped checked [bin: string, ...args: string] {
    let result = (^$bin ...$args | complete)
    if $result.exit_code != 0 {
        error make {msg: $"($bin) ($args | str join ' ') failed [($result.exit_code)]: ($result.stderr)($result.stdout)"}
    }
    $result.stdout
}

def --wrapped rx [...args: string] {
    checked $env.REX_BIN --autostart=false -S $env.REX_SERVER --timeout 15s ...$args
}

def rx_result [...args: string] {
    ^$env.REX_BIN --autostart=false -S $env.REX_SERVER --timeout 15s ...$args | complete
}

def action [name: string, ...args: string] {
    rx do $name ...$args --json | from json
}

def ids [] {
    rx ls --quiet --short=false | lines | sort
}

def wait_ready [] {
    for _ in 1..60 {
        let res = (^$env.REX_BIN --autostart=false -S $env.REX_SERVER --timeout 5s ls --quiet | complete)
        if $res.exit_code == 0 { return }
        sleep 100ms
    }
    error make {msg: "rex server did not become ready"}
}

def exercise [--restored] {
    wait_ready
    let work = ($env.WS_SANDBOX | path join work)
    let proj = ($work | path join proj)
    let proj2 = ($work | path join proj2)
    if not $restored {
        let first = (action session_in_existing_workspace $"path=work:proj")
        let s1 = $first.session_id
        assert equal (ids) [$s1]
        # Stateless: a second open of the same workspace creates a
        # second (duplicate) session instead of resuming the first.
        let again = (action session_in_existing_workspace $"path=work:proj")
        assert not ($again.session_id == $s1)
        let other = (action session_in_existing_workspace $"path=work:proj2")
        assert not ($other.session_id == $s1)
        assert not ($other.session_id == $again.session_id)
        assert equal (ids) ([$s1 $again.session_id $other.session_id] | sort)
        $other.session_id | save --force ($env.WS_SANDBOX | path join proj2.session)
        # An undeclared session_id option is rejected, creating nothing.
        let before = (ids)
        let rej = (rx_result do session_in_existing_workspace $"path=work:proj2" $"session_id=($other.session_id)" -- --json)
        assert ($rej.exit_code != 0)
        assert (($rej.stderr | str contains "session_id") or ($rej.stdout | str contains "session_id"))
        assert equal (ids) $before
        # Registered surface: production actions present.
        let listing = (rx actions)
        assert ($listing | str contains "session_in_existing_workspace")
        assert ($listing | str contains "session_in_picked_workspace")
        assert ($listing | str contains "session_in_new_workspace")
        assert not ($listing | str contains "worktree_session_create")
        assert not ($listing | str contains "worktree_session_new")
        assert not ($listing | str contains "workspace_move")
        assert not ($listing | str contains "workspace_session_open")
        assert not ($listing | str contains "workspace_session_picker")
        assert not ($listing | str contains "workspace_session_create")
        # No registry anywhere: the plugin persists nothing.
        assert not (($env.XDG_STATE_HOME | path join workspace-sessions registry.sqlite3) | path exists)
        # Plain `ws rm` removes the directory and never touches
        # sessions: all three terminals stay open.
        checked $env.WS_CLI rm --force work:proj | ignore
        assert not ($proj | path exists)
        assert equal (ids) $before
        # CLI worktree create, then open it through the plugin:
        # exercises the real `ws add-worktree` flag spellings (the
        # mocked harness only pins argv shape; list/create flag
        # drift is accepted risk on stable spellings).
        let wt_rec = (checked $env.WS_CLI add-worktree feat/smoke --repo work:repo --json | from json)
        let wt = (action session_in_existing_workspace $"path=work:($wt_rec.name)")
        assert ($wt.session_id in (ids))
        assert (($wt.path | path exists))
        assert equal (ids) (($before ++ [$wt.session_id]) | sort)
    } else {
        # After a server restart opens are still stateless: opening
        # proj2 creates a fresh session rather than resuming the
        # pre-restart one.
        let s2 = (open --raw ($env.WS_SANDBOX | path join proj2.session) | str trim)
        let reopened = (action session_in_existing_workspace $"path=work:proj2")
        assert not ($reopened.session_id == $s2)
        assert ($reopened.session_id in (ids))
        assert ($s2 in (ids))
        assert not (($env.XDG_STATE_HOME | path join workspace-sessions registry.sqlite3) | path exists)
    }
}

# Supervisor: start server, exercise, restart server, exercise --restored.
def supervised [] {
    let script = r#'
set -eu
start() {
  "$REX_BIN" server run --listen "$REX_SERVER" --state-dir "$XDG_STATE_HOME/rex-server" \
    --config "$REX_CONFIG" --restore=true --log-level warn >>"$WS_SANDBOX/server.log" 2>&1 &
  pid=$!
}
stop() {
  if [ -n "${pid:-}" ]; then
    kill "$pid" 2>/dev/null || :
    wait "$pid" || :
    pid=
  fi
}
trap stop EXIT
trap 'exit 130' INT TERM HUP
start
"$1" --no-config-file "$2" exercise
stop
start
"$1" --no-config-file "$2" exercise --restored
'#
    let root = ($env.FILE_PWD | path dirname | path expand)
    let ws_bin = ($root | path join target debug ws)
    if not ($ws_bin | path exists) { error make {msg: $"missing ($ws_bin); run cargo build -p ws-cli first"} }
    let tmp = (mktemp -d -p /tmp ws-rex-smoke.XXXXXX | path expand)
    let result = try {
        mkdir ($tmp | path join home)
        mkdir ($tmp | path join cfg rex)
        mkdir ($tmp | path join state)
        mkdir ($tmp | path join cache)
        mkdir ($tmp | path join run)
        mkdir ($tmp | path join work proj)
        mkdir ($tmp | path join work proj2)
        open --raw ($root | path join tests fixtures rex-smoke-init.lua)
            | save --force ($tmp | path join cfg rex init.lua)
        (([
            '[groups]'
            $"work = \"($tmp | path join work)\""
        ] | str join (char nl)) + (char nl))
            | save --force ($tmp | path join cfg ws.toml)
        # Git repo fixture for the CLI worktree create
        # exercised below.
        let smoke_repo = ($tmp | path join work repo)
        mkdir $smoke_repo
        # Isolate git config (signing/hooks) from the developer
        # environment, mirroring tests/fixture.nu.
        with-env {
            GIT_CONFIG_NOSYSTEM: "1"
            GIT_CONFIG_GLOBAL: "/dev/null"
            GIT_TERMINAL_PROMPT: "0"
        } {
            hide-env ...($env | columns | where $it =~ '^GIT_')
            checked "git" "-C" $smoke_repo "init" "-b" "main" | ignore
            checked "git" "-C" $smoke_repo "config" "user.email" "smoke@example.com" | ignore
            checked "git" "-C" $smoke_repo "config" "user.name" "Smoke" | ignore
            "seed" | save --force ($smoke_repo | path join file.txt)
            checked "git" "-C" $smoke_repo "add" "." | ignore
            checked "git" "-C" $smoke_repo "commit" "-m" "smoke seed" | ignore
        }
        # Pure-Lua install path: symlink the shipped module beside
        # the sandbox entry file (what `./install.sh --rex` does).
        # The exercise finds ws via $WS_BIN below; its PATH
        # deliberately excludes the build dir.
        ^ln -s ($root | path join integrations rex ws.lua) ($tmp | path join cfg rex ws_rex.lua)
        assert (($tmp | path join cfg rex ws_rex.lua) | path exists)
        let rex_bin = (which rex | where type == external | first | get path)
        let envs = [
            $"HOME=($tmp | path join home)" 'PATH=/usr/bin:/bin:/usr/sbin:/sbin' 'SHELL=/bin/sh' 'TERM=xterm-256color'
            $"XDG_CONFIG_HOME=($tmp | path join cfg)"
            $"XDG_CACHE_HOME=($tmp | path join cache)" $"XDG_STATE_HOME=($tmp | path join state)"
            $"REX_RUNTIME_DIR=($tmp | path join run)" 'REX_AUTOSTART=false'
            $"REX_SERVER=unix://($tmp | path join run server.sock)" $"REX_CONFIG=($tmp | path join cfg rex init.lua)"
            $"WS_CONFIG=($tmp | path join cfg ws.toml)" $"WS_SANDBOX=($tmp)" $"REX_BIN=($rex_bin)" $"WS_CLI=($ws_bin)" $"WS_BIN=($ws_bin)"
            'GIT_CONFIG_NOSYSTEM=1' 'GIT_CONFIG_GLOBAL=/dev/null' 'GIT_TERMINAL_PROMPT=0'
        ]
        let proc = (^/usr/bin/env -i ...$envs /bin/sh -c $script smoke $nu.current-exe ($env.FILE_PWD | path join rust_rex_smoke.nu) | complete)
        if $proc.exit_code != 0 {
            let log = if ($tmp | path join server.log | path exists) { open --raw ($tmp | path join server.log) } else { '' }
            error make {msg: $"disposable Rex smoke failed \(($proc.exit_code)\):\n($proc.stderr)\n($proc.stdout)\n($log)"}
        }
        null
    } catch {|err| $err }
    rm --recursive --force $tmp
    if $result != null { error make {msg: $result.msg} }
    print "rust rex smoke: ok"
}

def main [
    mode?: string  # exercise | (default supervisor)
    --restored
] {
    match $mode {
        "exercise" => { exercise --restored=$restored }
        _ => { supervised }
    }
}
