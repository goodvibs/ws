#!/usr/bin/env nu
# Verify `ws` installation in a fresh HOME without seeding personal config.
use std/assert
use fixture.nu isolated

def main [] {
    let root = ($env.FILE_PWD | path dirname | path expand)
    isolated 'installer' {
        let home = $env.HOME
        let installer = ($root | path join install.nu)
        let config = (^$nu.current-exe -n -c '$nu.default-config-dir' | str trim | path expand)
        assert ($config | str starts-with $"($home)/") 'test Nu config must be isolated'

        let install = (^$nu.current-exe -n $installer --no-autoload | complete)
        assert equal $install.exit_code 0 $install.stderr
        assert equal ($env.WS_CONFIG | path exists) false 'ws installer must not seed personal config'
        assert equal ($config | path join autoload ws.nu | path exists) false
        assert equal ($config | path join scripts ws | path expand) ($root | path join ws)

        let bin = ($home | path join .local bin)
        let cli = ($bin | path join ws)
        assert equal (ls --short-names $bin | get name) [ws]
        assert (open --raw $cli | str contains 'exec nu --no-config-file ')
        assert equal (^$cli info $home --json | from json | get path) $home
        assert equal ($env.XDG_STATE_HOME | path exists) false

        # Verify `use ws` through the installed scripts link from outside the checkout.
        let nu_res = (^$nu.current-exe -n -I ($config | path join scripts) -c 'use ws; ws info $env.HOME | to json -r' | from json)
        assert equal $nu_res.path $home

        # Reinstall with autoload; unrelated executables must be left alone.
        let unrelated = ($bin | path join other-tool)
        'unrelated' | save $unrelated
        let reinstall = (^$nu.current-exe -n $installer | complete)
        assert equal $reinstall.exit_code 0 $reinstall.stderr
        assert equal (open --raw $unrelated) 'unrelated'
        assert equal (open --raw ($config | path join autoload ws.nu) | str trim) 'use ws'
        assert equal ($env.XDG_STATE_HOME | path exists) false
    }
    print 'Isolated installer tests passed'
}
