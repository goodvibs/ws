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
#   --rex           also symlink the Rex Lua plugin (opt-in)
#   --skills        also symlink the agent skills (opt-in; the Rex
#                   skill is added only with --skills --rex)
#
# Plugin registration stays explicit: this script prints the
# command, it does not run it or edit your Nushell configuration.
# --rex only symlinks the plugin module; it never edits your Rex
# entry file. The plugin binary is protocol-locked to
# Nushell 0.117.0 (see crates/ws-nu/Cargo.toml).
# shellcheck disable=SC2016 # $nu.* inside single quotes is Nushell syntax, not shell expansion
set -eu

usage() {
    printf '%s\n' \
        "usage: ./install.sh [--no-nu] [--no-cli] [--no-autoload] [--skip-build] [--rex] [--skills]" \
        "  (default installs the CLI and the Nushell plugin/module; --rex also links the Rex plugin; --skills also links the agent skills, plus the Rex skill with --rex)"
}

want_cli=1
want_nu=1
want_autoload=1
want_rex=0
want_skills=0
skip_build=0
for arg in "$@"; do
    case "$arg" in
        --no-nu) want_nu=0 ;;
        --no-cli) want_cli=0 ;;
        --no-autoload) want_autoload=0 ;;
        --skip-build) skip_build=1 ;;
        --rex) want_rex=1 ;;
        --skills) want_skills=1 ;;
        -h | --help) usage; exit 0 ;;
        *) printf 'install.sh: unknown argument: %s\n' "$arg" >&2; usage >&2; exit 2 ;;
    esac
done
if [ "$want_cli" = 0 ] && [ "$want_nu" = 0 ] && [ "$want_rex" = 0 ] && [ "$want_skills" = 0 ]; then
    printf 'install.sh: nothing to install (--no-cli and --no-nu, without --rex or --skills)\n' >&2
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

# Rex entry file, by precedence:
# $REX_CONFIG, else $XDG_CONFIG_HOME/rex/init.lua, else
# ~/.config/rex/init.lua. Whitespace-only values fall through;
# ~/ expands; relative paths resolve against $PWD.
rex_entry_file() {
    rex_entry=""
    if [ -n "${REX_CONFIG:-}" ] && [ -n "$(printf '%s' "$REX_CONFIG" | tr -d '[:space:]')" ]; then
        rex_entry=$REX_CONFIG
    elif [ -n "${XDG_CONFIG_HOME:-}" ] && [ -n "$(printf '%s' "$XDG_CONFIG_HOME" | tr -d '[:space:]')" ]; then
        rex_entry=$XDG_CONFIG_HOME/rex/init.lua
    else
        rex_entry=$home/.config/rex/init.lua
    fi
    case "$rex_entry" in
        '~') rex_entry=$home ;;
        \~/*) rex_entry=$home/${rex_entry#\~/} ;;
    esac
    case "$rex_entry" in
        /*) ;;
        *) rex_entry=$PWD/$rex_entry ;;
    esac
    printf '%s\n' "$rex_entry"
}

# Agent skills directory: $WS_SKILLS_DIR, else ~/.agents/skills.
# Same expansion rules as the Rex entry file above.
skills_dir() {
    sdir=""
    if [ -n "${WS_SKILLS_DIR:-}" ] && [ -n "$(printf '%s' "$WS_SKILLS_DIR" | tr -d '[:space:]')" ]; then
        sdir=$WS_SKILLS_DIR
    else
        sdir=$home/.agents/skills
    fi
    case "$sdir" in
        '~') sdir=$home ;;
        \~/*) sdir=$home/${sdir#\~/} ;;
    esac
    case "$sdir" in
        /*) ;;
        *) sdir=$PWD/$sdir ;;
    esac
    printf '%s\n' "$sdir"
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

# Directory link for a skill: refuse to replace a real file or
# directory. [ -d "$dest" ] cannot guard this — it follows
# symlinks, so an existing link to a directory would always look
# like a directory to replace and break idempotent re-runs.
link_skill() {
    src=$1
    dest=$2
    if [ ! -L "$dest" ] && [ -e "$dest" ]; then
        printf 'install.sh: refusing to replace existing non-symlink: %s\n' "$dest" >&2
        exit 1
    fi
    link_force "$src" "$dest"
}

# 1. Build the selected release binaries.
packages=""
[ "$want_cli" = 1 ] && packages="$packages -p ws-cli"
[ "$want_nu" = 1 ] && packages="$packages -p ws-nu"
if [ "$skip_build" = 0 ] && [ -n "$packages" ]; then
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

# 4. Rex plugin (opt-in: --rex). Symlink only; the Rex entry file
# itself is never edited.
if [ "$want_rex" = 1 ]; then
    rex_entry=$(rex_entry_file)
    rex_dir=$(dirname -- "$rex_entry")
    rex_link=$rex_dir/ws_rex.lua
    if [ -d "$rex_link" ]; then
        printf 'install.sh: refusing to replace directory: %s\n' "$rex_link" >&2
        exit 1
    fi
    link_force "$repo_root/integrations/rex/ws.lua" "$rex_link"
    if [ "$want_cli" = 1 ]; then
        ws_hint_path=$local_bin/ws
    elif command -v ws >/dev/null 2>&1; then
        ws_hint_path=$(command -v ws)
    elif [ -x "$local_bin/ws" ]; then
        ws_hint_path=$local_bin/ws
    else
        printf 'Warning: ws not found on PATH or at %s; the Rex plugin needs an installed ws binary.\n' "$local_bin/ws"
        ws_hint_path=$local_bin/ws
    fi
    printf '\nRex plugin linked. Next steps:\n'
    printf '  1. Add to %s (not modified by ws):\n' "$rex_entry"
    printf '       require("ws_rex").setup({ ws_bin = "%s" })\n' "$ws_hint_path"
    printf '     (ws_bin is required when Rex launches without your shell PATH, e.g.\n'
    printf '      from Finder; $WS_BIN or bare `ws` on PATH are the fallbacks.)\n'
    printf '  2. Check and reload Rex: rex config check && rex config reload\n'
    printf '  Note: the link targets this checkout - keep it in place, or copy\n'
    printf '  ws.lua beside %s instead. Uninstall: rm %s\n' "$(basename "$rex_entry")" "$rex_link"
fi

# 5. Agent skills (opt-in: --skills). Symlink this checkout's
# skills/ into the skills directory ($WS_SKILLS_DIR, else
# ~/.agents/skills). The ws skill always comes with --skills;
# the ws-rex skill is added only with --skills --rex, so it is
# never installed without the core skill beside it.
if [ "$want_skills" = 1 ]; then
    sdir=$(skills_dir)
    link_skill "$repo_root/skills/ws" "$sdir/ws"
    if [ "$want_rex" = 1 ]; then
        link_skill "$repo_root/skills/ws-rex" "$sdir/ws-rex"
    else
        printf 'Note: Rex skill (ws-rex) not linked; re-run with --skills --rex to include it.\n'
    fi
    printf '  Note: skill links target this checkout - keep it in place, or copy\n'
    if [ "$want_rex" = 1 ]; then
        printf '  the skill directories instead. Uninstall: rm %s/ws %s/ws-rex\n' "$sdir" "$sdir"
    else
        printf '  the skill directories instead. Uninstall: rm %s/ws\n' "$sdir"
    fi
fi
if [ "$want_skills" = 0 ] && [ "$want_rex" = 1 ]; then
    printf 'Note: Rex skill (ws-rex) not linked; re-run with --skills --rex to include it.\n'
fi

# 6. Existing config is kept untouched and never seeded. Same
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
    printf 'No config at %s yet. Create it with a [groups] scan root when ready.\n' "$cfg_path"
fi
