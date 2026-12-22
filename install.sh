#!/bin/sh
# Build and install ws from a checkout: the standalone CLI and/or the
# Nushell plugin + module. Needs no Nushell interpreter to run —
# pick components freely:
#
#   (default)       CLI + Nushell plugin/module
#   --no-nu         CLI only
#   --no-cli        Nushell plugin/module only
#   --no-autoload   skip the Nushell autoload shim
#   --no-completions skip the bash/zsh/fish completion links
#   --skip-build    reuse existing target/release binaries
#   --rex           also symlink the Rex Lua plugin (opt-in)
#   --skills        also symlink the agent skills (opt-in; the Rex
#                   skill is added only with --skills --rex)
#
# When stdout is a terminal, the Cargo build reports terminal program
# status (OSC 7501 working/done/error; see emit_status below) so Rex
# can show build state on unfocused tabs. Piped output is untouched.
#
# Plugin registration stays explicit: this script prints the
# command, it does not run it or edit your Nushell configuration.
# Shell completions (bash/zsh/fish) link automatically with the
# CLI unless --no-completions; startup-file hints are printed,
# never written.
# --rex only symlinks the plugin module; it never edits your Rex
# entry file. The plugin binary is protocol-locked to
# Nushell 0.117.0 (see crates/ws-nu/Cargo.toml).
# shellcheck disable=SC2016 # $nu.* inside single quotes is Nushell syntax, not shell expansion
set -eu

usage() {
    printf '%s\n' \
        "usage: ./install.sh [--no-nu] [--no-cli] [--no-autoload] [--no-completions] [--skip-build] [--rex] [--skills]" \
        "  (default installs the CLI and the Nushell plugin/module; --rex also links the Rex plugin; --skills also links the agent skills, plus the Rex skill with --rex; shell completions link with the CLI unless --no-completions)"
}

want_cli=1
want_nu=1
want_autoload=1
want_completions=1
want_rex=0
want_skills=0
skip_build=0
for arg in "$@"; do
    case "$arg" in
        --no-nu) want_nu=0 ;;
        --no-cli) want_cli=0 ;;
        --no-autoload) want_autoload=0 ;;
        --no-completions) want_completions=0 ;;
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

# --- Terminal program status (OSC 7501) and temp-file cleanup --------
# The build section arms status_active (TTY stdout only) and emits
# `working`; this exit trap then emits `done`/`error` (which survive
# the next shell prompt, unlike `working`), interrupt emits `idle`.
# Messages are fixed pre-base64-encoded literals, so no base64 tool is
# needed at runtime. Terminals that do not know OSC 7501 ignore it.
# The same trap removes a partial temp install file (see copy_exe).
install_tmp=""
status_active=0
status_final=0

emit_status() {
    # $1 = state, $2 = base64 message. Never fail the install on output.
    printf "\033]7501;state=%s:app=ws-install:msg=%s\033\\" "$1" "$2" || true
}

cleanup_on_exit() {
    rc=$?
    trap '' 0 INT TERM
    if [ "$status_active" = 1 ] && [ "$status_final" = 0 ]; then
        if [ "$rc" = 0 ]; then
            emit_status 'done' 'SW5zdGFsbGF0aW9uIGNvbXBsZXRl'
        else
            emit_status error 'SW5zdGFsbGF0aW9uIGZhaWxlZA=='
        fi
    fi
    if [ -n "$install_tmp" ]; then
        rm -f "$install_tmp"
    fi
    exit "$rc"
}

status_interrupted() {
    # $1 = exit code to propagate (130 for INT, 143 for TERM).
    if [ "$status_active" = 1 ]; then
        emit_status idle 'SW5zdGFsbGF0aW9uIGludGVycnVwdGVk'
        status_final=1
    fi
    exit "$1"
}
trap cleanup_on_exit 0
trap 'status_interrupted 130' INT
trap 'status_interrupted 143' TERM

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
        # A broken nu install must not abort the installer: fall back
        # to the platform default below.
        ncd=$(nu --no-config-file -c '$nu.default-config-dir' 2>/dev/null || true)
        if [ -n "$ncd" ]; then
            printf '%s\n' "$ncd"
            return
        fi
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

# Refuse to replace a real directory at a file/symlink destination.
# A symlink to a directory is fine: the link itself gets replaced.
refuse_if_real_dir() {
    if [ -d "$1" ] && [ ! -L "$1" ]; then
        printf 'install.sh: refusing to replace directory: %s\n' "$1" >&2
        exit 1
    fi
}

# Install via a temp file in the destination directory + rename, so an
# interrupted copy never leaves a partial file at $dest (the exit trap
# removes the temp). The rm immediately before mv ensures a symlink
# destination itself is replaced instead of the temp being moved into
# a symlinked directory.
copy_exe() {
    src=$1
    dest=$2
    refuse_if_real_dir "$dest"
    mkdir -p "$(dirname -- "$dest")"
    install_tmp="$dest.tmp.$$"
    cp "$src" "$install_tmp"
    chmod +x "$install_tmp"
    rm -f "$dest"
    mv "$install_tmp" "$dest"
    install_tmp=""
    printf 'Installed %s\n' "$dest"
}

link_force() {
    src=$1
    dest=$2
    refuse_if_real_dir "$dest"
    mkdir -p "$(dirname -- "$dest")"
    install_tmp="$dest.tmp.$$"
    ln -s "$src" "$install_tmp"
    rm -f "$dest"
    mv "$install_tmp" "$dest"
    install_tmp=""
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
    if ! command -v cargo >/dev/null 2>&1; then
        printf 'install.sh: cargo not found on PATH; install Rust first (https://rustup.rs)\n' >&2
        exit 1
    fi
    printf 'Building release binaries (cargo)...\n'
    # Arm program status for the build and the install steps that
    # follow (the exit trap emits done/error; interrupts emit idle).
    # TTY-only and build-path-only: link-only and --skip-build runs
    # finish too fast to be worth a status record.
    if [ -t 1 ]; then
        status_active=1
        emit_status working 'QnVpbGRpbmcgcmVsZWFzZSBiaW5hcmllcyAoY2FyZ28pLi4u'
    fi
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

# Shell completions for bash/zsh/fish (with the CLI; they call the
# installed `ws` for live candidates, and Nushell needs none).
# Symlinked from this checkout like the Nushell module, so a
# `git pull` + re-run refreshes them; uninstall is deleting the
# three links. fish and bash-completion pick their directories up
# automatically; zsh needs the directory on fpath, which the
# installer only reports (it never edits shell startup files).
if [ "$want_cli" = 1 ] && [ "$want_completions" = 1 ]; then
    if [ -n "${XDG_CONFIG_HOME:-}" ]; then
        fish_comp_dir=$XDG_CONFIG_HOME/fish/completions
    else
        fish_comp_dir=$home/.config/fish/completions
    fi
    if [ -n "${XDG_DATA_HOME:-}" ]; then
        bash_comp_dir=$XDG_DATA_HOME/bash-completion/completions
    else
        bash_comp_dir=$home/.local/share/bash-completion/completions
    fi
    zsh_comp_dir=$home/.zsh/completions
    # bash-completion autoloads files named by command (`ws`),
    # so the linked name drops the source file's `.bash` suffix.
    link_force "$repo_root/completions/ws.fish" "$fish_comp_dir/ws.fish"
    link_force "$repo_root/completions/ws.bash" "$bash_comp_dir/ws"
    link_force "$repo_root/completions/_ws" "$zsh_comp_dir/_ws"
    printf 'Note: bash completions auto-load only when bash-completion is enabled;\n'
    printf '  otherwise add `source %s/ws` to your bash startup file.\n' "$bash_comp_dir"
    # No zsh probe: asking an interactive zsh for $fpath would
    # source the user's ~/.zshrc (prompts, tmux auto-attach, slow
    # frameworks) — the installer never runs interactive shells.
    printf 'Note: zsh completions need %s on fpath. If it is not there yet,\n' "$zsh_comp_dir"
    printf '  add once to ~/.zshrc:\n  fpath=(%s $fpath)\n  autoload -Uz compinit && compinit\n' "$zsh_comp_dir"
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
    refuse_if_real_dir "$rex_link"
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

# 7. Smoke-check the installed CLI, so a broken copy (bad permissions,
# missing loader libraries) fails here instead of at first use. The
# Nushell plugin binary is not run: it speaks the plugin protocol on
# stdin and is verified by registration, which stays explicit above.
if [ "$want_cli" = 1 ]; then
    if ! "$local_bin/ws" --version >/dev/null 2>&1; then
        printf 'install.sh: installed ws at %s failed to run (--version)\n' "$local_bin/ws" >&2
        exit 1
    fi
fi
