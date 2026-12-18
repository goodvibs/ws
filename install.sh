#!/bin/sh
# Build and install ws from a checkout: the standalone CLI and/or the
# Nushell plugin + module. Needs no Nushell interpreter to run —
# pick components freely:
#
#   (default)       CLI + Nushell plugin/module
#   --no-nu         CLI only
#   --no-cli        Nushell plugin/module only
#   --no-autoload   skip the Nushell autoload shim
#   --skip-build    reuse existing target/release binaries
#
# Plugin registration and Rex linking stay explicit: this script
# prints the commands, it does not run them or edit your shell/Rex
# configuration. The plugin binary is protocol-locked to
# Nushell 0.117.0 (see crates/ws-nu/Cargo.toml).
# shellcheck disable=SC2016 # $nu.* inside single quotes is Nushell syntax, not shell expansion
set -eu

usage() {
    printf '%s\n' \
        "usage: ./install.sh [--no-nu] [--no-cli] [--no-autoload] [--skip-build]" \
        "  (default installs the CLI and the Nushell plugin/module)"
}

want_cli=1
want_nu=1
want_autoload=1
skip_build=0
for arg in "$@"; do
    case "$arg" in
        --no-nu) want_nu=0 ;;
        --no-cli) want_cli=0 ;;
        --no-autoload) want_autoload=0 ;;
        --skip-build) skip_build=1 ;;
        -h | --help) usage; exit 0 ;;
        *) printf 'install.sh: unknown argument: %s\n' "$arg" >&2; usage >&2; exit 2 ;;
    esac
done
if [ "$want_cli" = 0 ] && [ "$want_nu" = 0 ]; then
    printf 'install.sh: nothing to install (--no-cli and --no-nu)\n' >&2
    exit 2
fi

repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
home=${HOME:?install.sh needs HOME}
local_bin=$home/.local/bin
share=$home/.local/share/ws
release=$repo_root/target/release

# Nushell's config dir without requiring a Nushell interpreter:
# ask nu when present, else mirror its platform default
# ($XDG_CONFIG_HOME/nushell, else <config_dir>/nushell).
nu_config_dir() {
    if command -v nu >/dev/null 2>&1; then
        nu --no-config-file -c '$nu.default-config-dir'
        return
    fi
    if [ -n "${XDG_CONFIG_HOME:-}" ]; then
        printf '%s/nushell\n' "$XDG_CONFIG_HOME"
        return
    fi
    case "$(uname -s)" in
        Darwin) printf '%s/Library/Application Support/nushell\n' "$home" ;;
        *) printf '%s/.config/nushell\n' "$home" ;;
    esac
}

copy_exe() {
    src=$1
    dest=$2
    mkdir -p "$(dirname -- "$dest")"
    rm -f "$dest"
    cp "$src" "$dest"
    chmod +x "$dest"
    printf 'Installed %s\n' "$dest"
}

link_force() {
    src=$1
    dest=$2
    mkdir -p "$(dirname -- "$dest")"
    rm -f "$dest"
    ln -s "$src" "$dest"
    printf 'Linked %s -> %s\n' "$dest" "$src"
}

# 1. Build the selected release binaries.
packages=""
[ "$want_cli" = 1 ] && packages="$packages -p ws-cli"
[ "$want_nu" = 1 ] && packages="$packages -p ws-nu"
if [ "$skip_build" = 0 ]; then
    printf 'Building release binaries (cargo)...\n'
    # Intentional word splitting: $packages is a flag list.
    # shellcheck disable=SC2086
    cargo build --release --locked --manifest-path "$repo_root/Cargo.toml" $packages
fi
if [ "$want_cli" = 1 ] && [ ! -x "$release/ws" ]; then
    printf 'install.sh: missing build artifact %s; run without --skip-build\n' "$release/ws" >&2
    exit 1
fi
if [ "$want_nu" = 1 ] && [ ! -x "$release/nu_plugin_ws" ]; then
    printf 'install.sh: missing build artifact %s; run without --skip-build\n' "$release/nu_plugin_ws" >&2
    exit 1
fi

# 2. Standalone CLI.
if [ "$want_cli" = 1 ]; then
    copy_exe "$release/ws" "$local_bin/ws"
    # The Rex Lua module is rendered from the template embedded in
    # the ws binary by `ws rex setup`; there is nothing to copy.
    printf 'Rex integration: run `ws rex setup` to link the Rex plugin\n'
fi

# 3. Nushell module + plugin binary.
if [ "$want_nu" = 1 ]; then
    copy_exe "$release/nu_plugin_ws" "$share/nu_plugin_ws"
    nu_dir=$(nu_config_dir)
    link_force "$repo_root/nu/ws" "$nu_dir/scripts/ws"
    if [ "$want_autoload" = 1 ]; then
        mkdir -p "$nu_dir/autoload"
        printf 'use ws\n' > "$nu_dir/autoload/ws.nu"
        printf 'Wrote %s\n' "$nu_dir/autoload/ws.nu"
    fi
    printf '\nRegister the native plugin explicitly (once):\n'
    printf '  plugin add %s\n' "$share/nu_plugin_ws"
    if ! command -v nu >/dev/null 2>&1; then
        printf 'Note: nu was not found on PATH; the plugin needs Nushell 0.117.0 at runtime.\n'
    else
        nu_version=$(nu --no-config-file -c '$nu.version' 2>/dev/null || true)
        if [ -n "$nu_version" ] && [ "$nu_version" != "0.117.0" ]; then
            printf 'Warning: found Nushell %s, but the plugin is built for 0.117.0; registration may fail.\n' "$nu_version"
        fi
    fi
fi

# 4. Existing config is kept untouched and never seeded. Same
# selection as ws-core, used only for the hint below.
if [ -n "${WS_CONFIG:-}" ]; then
    cfg_path=$WS_CONFIG
    case "$cfg_path" in
        /*) ;;
        *) cfg_path=$repo_root/$cfg_path ;;
    esac
elif [ -n "${XDG_CONFIG_HOME:-}" ]; then
    cfg_path=$XDG_CONFIG_HOME/ws/config.toml
else
    cfg_path=$home/.config/ws/config.toml
fi
if [ -f "$cfg_path" ]; then
    printf 'Keeping existing config at %s\n' "$cfg_path"
else
    printf 'No config at %s yet. Create it with [groups] or pins when ready.\n' "$cfg_path"
fi
