#!/usr/bin/env nu
# Verify core-only `ws` installation in a fresh HOME (never touches Rex or seeds personal paths).
use std/assert

def main [] {
    let root = ($env.FILE_PWD | path dirname | path expand)
    let home = (mktemp -d | path expand)
    try {
        with-env {
            HOME: $home
            XDG_CONFIG_HOME: ($home | path join .config)
            XDG_STATE_HOME: ($home | path join state)
            WS_CONFIG: ($home | path join .config ws config.toml)
        } {
            # Even if a Rex config directory exists, installing `ws` must leave it untouched.
            let rexdir = ($env.XDG_CONFIG_HOME | path join rex)
            mkdir $rexdir
            let installer = ($root | path join install.nu)
            let config = (^$nu.current-exe -n -c '$nu.default-config-dir' | str trim | path expand)
            assert ($config | str starts-with $"($home)/") 'test Nu config must be isolated'

            ^$nu.current-exe -n $installer --no-autoload | ignore
            assert equal (ls $rexdir | length) 0 'ws installer must never touch Rex config'
            assert equal ($env.WS_CONFIG | path exists) false 'ws installer must not seed personal config'
            assert equal ($config | path join autoload ws.nu | path exists) false
            assert equal ($config | path join scripts ws | path expand) ($root | path join ws)

            let bin = ($home | path join .local bin)
            let cli = ($bin | path join ws)
            let alias_cli = ($bin | path join workspace)
            assert equal (ls --short-names $bin | get name | sort) [workspace ws]
            assert equal (^$cli info $home --json | from json | get path) $home
            assert equal (^$alias_cli info $home --json | from json | get path) $home
            assert equal ($env.XDG_STATE_HOME | path exists) false

            # Verify `use ws` works via the linked Nushell scripts directory.
            let nu_res = (^$nu.current-exe --no-config-file -I ($config | path join scripts) -c $"use ws; ws info '($home)' | to json -r" | from json)
            assert equal $nu_res.path $home

            # Reinstall with autoload; unrelated executables must be left alone.
            let unrelated = ($bin | path join other-tool)
            'unrelated' | save $unrelated
            ^$nu.current-exe -n $installer | ignore
            assert equal (open --raw $unrelated) 'unrelated'
            assert equal (open --raw ($config | path join autoload ws.nu) | str trim) 'use ws'
            assert equal (ls $rexdir | length) 0
            assert equal ($env.XDG_STATE_HOME | path exists) false
        }
    } catch {|err|
        rm --recursive --force $home
        error make {msg: $err.msg}
    }
    rm --recursive --force $home
    print 'Isolated installer tests passed'
}
