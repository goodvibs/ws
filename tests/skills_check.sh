#!/bin/sh
# Drift check for skills/*/SKILL.md plus an install.sh --skills
# exercise in a temporary HOME. Fails when a skill names a ws
# subcommand that is not in the clap tree, a rex action that is
# not registered by the Lua plugin, or frontmatter that does not
# match its directory. The core skill must stay Rex-free.
set -eu

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
fail=0
err() {
    printf 'skills_check: %s\n' "$*" >&2
    fail=1
}

# --- Frontmatter: name == directory, description non-empty. ---
for skill in "$root"/skills/*/SKILL.md; do
    dir=$(basename -- "$(dirname -- "$skill")")
    name=$(awk '
        NR == 1 && $0 == "---" { fm = 1; next }
        fm && $0 == "---" { exit }
        fm && /^name:/ { sub(/^name:[[:space:]]*/, ""); print; exit }
    ' "$skill")
    desc=$(awk '
        NR == 1 && $0 == "---" { fm = 1; next }
        fm && $0 == "---" { exit }
        fm && /^description:/ { sub(/^description:[[:space:]]*/, ""); print; exit }
    ' "$skill")
    [ "$name" = "$dir" ] || err "$skill: frontmatter name '$name' != directory '$dir'"
    [ -n "$desc" ] || err "$skill: frontmatter description is empty"
done

# --- Every referenced ws subcommand exists in the clap tree. ---
# Real names come from crates/ws-commands/src/cli.rs
# (#[command(name = "...")]); the root parser's name = "ws" is
# dropped. "help" has no enum variant but is a real invocation.
real_cmds=$(grep -oE 'name = "[a-z][a-z-]*"' "$root/crates/ws-commands/src/cli.rs" \
    | sed 's/^name = "//; s/"$//' | grep -vx 'ws' | sort -u)
real_cmds="$real_cmds
help"
# Words that follow "ws" in prose ("the ws skill", "ws binary")
# are not subcommand references; backticked `ws` alone never
# matches the extraction below, so this list stays short.
prose_words=" skill skills binary command commands subcommand subcommands workspace workspaces tool cli root checkout repo repos plugin module version "

# The boundary before `ws` matters: without it, any prose word
# ending in "ws" ("follows the", "shows all") would yield a bogus
# subcommand ("the", "all").
referenced_cmds=$(grep -hoE '(^|[^[:alnum:]_-])ws [a-z][a-z-]*' "$root"/skills/*/SKILL.md \
    | awk '{ print $NF }' | sort -u)
for cmd in $referenced_cmds; do
    case "$prose_words" in
        *" $cmd "*) continue ;;
    esac
    if ! printf '%s\n' "$real_cmds" | grep -qx "$cmd"; then
        err "skills reference unknown ws subcommand: $cmd"
    fi
done

# --- Every referenced rex action is registered by the plugin. ---
real_actions=$(grep -oE 'name = "[a-z_]+"' "$root/integrations/rex/ws.lua" \
    | sed 's/^name = "//; s/"$//' | sort -u)
referenced_actions=$(grep -hoE '(^|[^[:alnum:]_-])rex do [a-z][a-z_]*' "$root/skills/ws-rex/SKILL.md" \
    | awk '{ print $NF }' | sort -u)
for action in $referenced_actions; do
    if ! printf '%s\n' "$real_actions" | grep -qx "$action"; then
        err "ws-rex skill references unregistered rex action: $action"
    fi
done
if grep -q 'rex do' "$root/skills/ws/SKILL.md"; then
    err "core ws skill must stay Rex-free (found 'rex do')"
fi

# --- install.sh --skills in a temporary HOME. ---
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
run_install() {
    HOME="$tmp/home" WS_SKILLS_DIR="$tmp/skills" REX_CONFIG="$tmp/rex/init.lua" \
        "$root/install.sh" "$@" >"$tmp/out" 2>&1
}

# Core skill only; the Rex skill stays unlinked without --rex.
if ! run_install --no-cli --no-nu --skills; then
    err "install.sh --no-cli --no-nu --skills failed:"; cat "$tmp/out" >&2
fi
[ -L "$tmp/skills/ws" ] || err "--skills did not link skills/ws"
[ ! -e "$tmp/skills/ws-rex" ] || err "--skills without --rex linked ws-rex"

# Idempotent re-run (regression: directory-symlink guard).
if ! run_install --no-cli --no-nu --skills; then
    err "install.sh --skills re-run failed:"; cat "$tmp/out" >&2
fi

# --skills --rex adds the Rex skill (and the Lua plugin link).
if ! run_install --no-cli --no-nu --skills --rex; then
    err "install.sh --no-cli --no-nu --skills --rex failed:"; cat "$tmp/out" >&2
fi
[ -L "$tmp/skills/ws-rex" ] || err "--skills --rex did not link skills/ws-rex"
[ -L "$tmp/rex/ws_rex.lua" ] || err "--rex did not link ws_rex.lua"

# A real directory at the link path is refused, never replaced.
rm -f "$tmp/skills/ws-rex"
mkdir -p "$tmp/skills/ws-rex"
printf 'keep me\n' >"$tmp/skills/ws-rex/keep.txt"
if run_install --no-cli --no-nu --skills --rex; then
    err "install.sh replaced a real directory at the ws-rex link path"
fi
[ -f "$tmp/skills/ws-rex/keep.txt" ] || err "install.sh clobbered a real directory"

# The nothing-to-install guard still fires without --rex/--skills.
if run_install --no-cli --no-nu; then
    err "install.sh --no-cli --no-nu unexpectedly succeeded"
fi

if [ "$fail" != 0 ]; then
    exit 1
fi
printf 'skills_check: ok\n'
