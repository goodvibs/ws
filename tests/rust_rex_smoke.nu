#!/usr/bin/env nu
# Disposable Rex server smoke test for the Rust adapter.
#   cargo build -p ws-cli -p ws-rex
#   nu --no-config-file tests/rust_rex_smoke.nu
# Spins up a throwaway Rex server (temp HOME/XDG/socket), exercises
# open/resume/lineage-recovery/keep-terminals-remove/close-remove through
# the real Lua adapter + ws-rex-helper, then tears everything down.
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
        let first = (action smoke_open $"path=($proj)")
        assert equal $first.existing false
        let s1 = $first.session_id
        assert equal (ids) [$s1]
        # Resume focuses the existing session and launches nothing.
        let again = (action smoke_open $"path=($proj)")
        assert equal $again.existing true
        assert equal $again.session_id $s1
        let other = (action smoke_open $"path=($proj2)")
        assert equal $other.existing false
        assert not ($other.session_id == $s1)
        $other.session_id | save --force ($env.WS_SANDBOX | path join proj2.session)
        $s1 | save --force ($env.WS_SANDBOX | path join proj.session)
        # Registry lives beside the other state, keyed by address.
        assert (($env.XDG_STATE_HOME | path join workspace-sessions registry.sqlite3) | path exists)
        # Keep-terminals removal: directory goes, session + terminal stay.
        let removed = (action smoke_remove $"target=($proj)")
        assert equal $removed.removed true
        assert equal $removed.partial false
        assert equal $removed.session_destroyed false
        assert (($removed.sessions | where session_id == $s1 | first).detached == true)
        assert equal (ids) ([$s1 $other.session_id] | sort)
        assert not ($proj | path exists)
        # A new occupant of the same address gets a fresh session.
        mkdir $proj
        let fresh = (action smoke_open $"path=($proj)")
        assert equal $fresh.existing false
        assert not ($fresh.session_id == $s1)
    } else {
        let s2 = (open --raw ($env.WS_SANDBOX | path join proj2.session) | str trim)
        # Restart recovery by verified lineage + exact ID.
        let reopened = (action smoke_open $"path=($proj2)")
        assert equal $reopened.existing true
        assert equal $reopened.session_id $s2
        # Explicit close_sessions destroys by exact ID.
        let removed = (action smoke_remove $"target=($proj2)" "close_sessions=true")
        assert equal $removed.removed true
        assert equal $removed.session_destroyed true
        assert not ($s2 in (ids))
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
    let helper = ($root | path join target debug ws-rex-helper)
    for b in [$ws_bin $helper] {
        if not ($b | path exists) { error make {msg: $"missing ($b); run cargo build -p ws-cli -p ws-rex first"} }
    }
    let tmp = (mktemp -d -p /tmp ws-rex-smoke.XXXXXX | path expand)
    let result = try {
        mkdir ($tmp | path join home)
        mkdir ($tmp | path join cfg rex)
        mkdir ($tmp | path join state)
        mkdir ($tmp | path join data)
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
        # Real setup path: renders bindings + links the module beside init.lua.
        with-env {
            HOME: ($tmp | path join home)
            XDG_CONFIG_HOME: ($tmp | path join cfg)
            XDG_DATA_HOME: ($tmp | path join data)
            XDG_STATE_HOME: ($tmp | path join state)
            WS_REX_LUA: ($root | path join integrations rex ws.lua)
            WS_REX_HELPER: $helper
        } {
            checked $ws_bin rex setup --config ($tmp | path join cfg rex init.lua) | ignore
        }
        assert (($tmp | path join cfg rex ws_rex.lua) | path exists)
        let rex_bin = (which rex | where type == external | first | get path)
        let envs = [
            $"HOME=($tmp | path join home)" 'PATH=/usr/bin:/bin:/usr/sbin:/sbin' 'SHELL=/bin/sh' 'TERM=xterm-256color'
            $"XDG_CONFIG_HOME=($tmp | path join cfg)" $"XDG_DATA_HOME=($tmp | path join data)"
            $"XDG_CACHE_HOME=($tmp | path join cache)" $"XDG_STATE_HOME=($tmp | path join state)"
            $"REX_RUNTIME_DIR=($tmp | path join run)" 'REX_AUTOSTART=false'
            $"REX_SERVER=unix://($tmp | path join run server.sock)" $"REX_CONFIG=($tmp | path join cfg rex init.lua)"
            $"WS_CONFIG=($tmp | path join cfg ws.toml)" $"WS_SANDBOX=($tmp)" $"REX_BIN=($rex_bin)"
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
