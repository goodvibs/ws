#!/usr/bin/env nu

# Build and install the Rust `ws`: the standalone CLI, and (unless skipped)
# the Nushell module, the native plugin binary, and the Rex Lua template.
# Plugin registration and Rex linking stay explicit: this script prints the
# commands, it does not run them or edit your shell/Rex configuration.

def config-path []: nothing -> path {
    # Same selection as ws-core, used only for the hint below.
    let selected = $env.WS_CONFIG? | default ''
    if ($selected | str trim) != '' {
        return ($selected | path expand)
    }
    let xdg = $env.XDG_CONFIG_HOME? | default ''
    if ($xdg | str trim) != '' {
        return ($xdg | path join 'ws' 'config.toml' | path expand)
    }
    $env.HOME | path join '.config' 'ws' 'config.toml'
}

def ensure-parent [file: path] {
    let parent = $file | path dirname
    if not ($parent | path exists) {
        mkdir $parent
    }
}

def link-force [source: path, dest: path] {
    ensure-parent $dest
    if ($dest | path exists) or (($dest | path type) == 'symlink') {
        rm --force $dest
    }
    ^ln -s $source $dest
    if $env.LAST_EXIT_CODE != 0 {
        error make {msg: $"failed to symlink ($dest) -> ($source)"}
    }
    print $"Linked ($dest) -> ($source)"
}

def copy-exe [source: path, dest: path] {
    ensure-parent $dest
    if ($dest | path exists) or (($dest | path type) == 'symlink') {
        rm --force $dest
    }
    cp $source $dest
    ^chmod +x $dest
    if $env.LAST_EXIT_CODE != 0 {
        error make {msg: $"failed to install ($dest)"}
    }
    print $"Installed ($dest)"
}

def main [
    --no-autoload   # Do not create the Nushell autoload/ws.nu shim
    --no-nu         # Install only the standalone CLI (no module/plugin files)
    --no-rex        # Accepted for compatibility; the Rex module is rendered by `ws rex setup`
    --skip-build    # Reuse existing target/release binaries
] {
    let repo_root = $env.FILE_PWD | path expand
    let home = $env.HOME | path expand
    let local_bin = $home | path join '.local' 'bin'
    let share = $home | path join '.local' 'share' 'ws'

    # 1. Build the release binaries.
    if not $skip_build {
        print "Building release binaries (cargo)…"
        ^cargo build --release --locked --manifest-path ($repo_root | path join 'Cargo.toml') -p ws-cli -p ws-nu -p ws-rex
        if $env.LAST_EXIT_CODE != 0 {
            error make {msg: "cargo build failed"}
        }
    }
    let release = $repo_root | path join 'target' 'release'
    let ws_bin = $release | path join 'ws'
    let plugin_bin = $release | path join 'nu_plugin_ws'
    let helper_bin = $release | path join 'ws-rex-helper'
    for needed in [$ws_bin $helper_bin] {
        if not ($needed | path exists) {
            error make {msg: $"missing build artifact ($needed); run without --skip-build"}
        }
    }
    if not $no_nu and not ($plugin_bin | path exists) {
        error make {msg: $"missing build artifact ($plugin_bin); run without --skip-build"}
    }

    # 2. Standalone CLI (+ Rex store helper beside it).
    copy-exe $ws_bin ($local_bin | path join 'ws')
    copy-exe $helper_bin ($local_bin | path join 'ws-rex-helper')

    # 3. Rex module: `ws rex setup` renders the template embedded in the ws
    # binary and links it beside your Rex entry file. There is nothing to
    # copy here; copying the raw (unbound) template over the managed module
    # path would clobber a working installation. (--no-rex is a no-op.)
    print "Rex integration: run `ws rex setup` to link the session adapter"

    # 4. Nushell module + plugin binary.
    if not $no_nu {
        copy-exe $plugin_bin ($share | path join 'nu_plugin_ws')
        let nu_scripts = $nu.default-config-dir | path join 'scripts'
        link-force ($repo_root | path join 'nu' 'ws') ($nu_scripts | path join 'ws')

        if not $no_autoload {
            let autoload_dir = $nu.default-config-dir | path join 'autoload'
            if not ($autoload_dir | path exists) {
                mkdir $autoload_dir
            }
            let autoload_file = $autoload_dir | path join 'ws.nu'
            "use ws\n" | save --force $autoload_file
            print $"Wrote ($autoload_file)"
        }

        print ""
        print "Register the native plugin explicitly (once):"
        print $"  plugin add ($share | path join 'nu_plugin_ws')"
    }

    # 5. Existing config is kept untouched and never seeded.
    let cfg_path = (config-path)
    if not ($cfg_path | path exists) {
        print $"No config at ($cfg_path) yet. Create it with [groups] or pins when ready."
    } else {
        print $"Keeping existing config at ($cfg_path)"
    }
}
