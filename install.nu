#!/usr/bin/env nu

# Install the `ws` CLI entrypoint and Nushell module.
use ws/config.nu [config-path]

def link-force [source: path, dest: path] {
    let parent = ($dest | path dirname)
    if not ($parent | path exists) {
        mkdir $parent
    }
    if ($dest | path exists) or (($dest | path type) == 'symlink') {
        rm --force $dest
    }
    ^ln -s $source $dest
    if $env.LAST_EXIT_CODE != 0 {
        error make { msg: $"failed to symlink ($dest) -> ($source)" }
    }
    print $"Linked ($dest) -> ($source)"
}

def shell-quote [value: string] {
    "'" + ($value | str replace --all "'" "'\\''") + "'"
}

def write-bin-wrapper [target_bin: path, dest: path] {
    let parent = ($dest | path dirname)
    if not ($parent | path exists) {
        mkdir $parent
    }
    if ($dest | path exists) or (($dest | path type) == 'symlink') {
        rm --force $dest
    }
    $"#!/bin/sh\nexec nu --no-config-file (shell-quote $target_bin) \"$@\"\n" | save --force $dest
    ^chmod +x $dest
    print $"Installed wrapper ($dest) -> ($target_bin)"
}

def main [
    --no-autoload  # Do not create Nushell autoload/ws.nu
] {
    let repo_root = ($env.FILE_PWD | path expand)
    let home = ($env.HOME | path expand)
    let local_bin = ($home | path join '.local' 'bin')

    # 1. Install the CLI wrapper.
    let bin_ws = ($repo_root | path join 'bin' 'ws')
    write-bin-wrapper $bin_ws ($local_bin | path join 'ws')

    # 2. Link Nushell module into `$nu.default-config-dir/scripts/ws`
    let nu_scripts = ($nu.default-config-dir | path join 'scripts')
    link-force ($repo_root | path join 'ws') ($nu_scripts | path join 'ws')

    # 3. Optionally drop autoload shim so `ws` commands are ready in every Nushell session
    if not $no_autoload {
        let autoload_dir = ($nu.default-config-dir | path join 'autoload')
        if not ($autoload_dir | path exists) {
            mkdir $autoload_dir
        }
        let autoload_file = ($autoload_dir | path join 'ws.nu')
        "use ws\n" | save --force $autoload_file
        print $"Wrote ($autoload_file)"
    }

    let cfg_path = (config-path)
    if not ($cfg_path | path exists) {
        print $"No config at ($cfg_path) yet. Create it with [groups] or pins when ready."
    } else {
        print $"Keeping existing config at ($cfg_path)"
    }
}
