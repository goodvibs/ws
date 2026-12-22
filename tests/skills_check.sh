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
release_dir="$root/target/release"
had_ws=""
had_nu=""
# The fake-cargo section below overwrites $release_dir artifacts with
# stubs; put back whatever was there (or remove the stubs) on any exit.
# had_* stay empty until that section backs up, so untouched artifacts
# are never removed.
restore_release_artifacts() {
    if [ "$had_ws" = 1 ]; then
        cp "$tmp/ws.bak" "$release_dir/ws" 2>/dev/null || true
    elif [ "$had_ws" = 0 ]; then
        rm -f "$release_dir/ws"
    fi
    if [ "$had_nu" = 1 ]; then
        cp "$tmp/nu_plugin_ws.bak" "$release_dir/nu_plugin_ws" 2>/dev/null || true
    elif [ "$had_nu" = 0 ]; then
        rm -f "$release_dir/nu_plugin_ws"
    fi
}
trap 'restore_release_artifacts; rm -rf "$tmp"' EXIT INT TERM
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

# --- install.sh build path: fake cargo, status gating, atomic copies. ---
# The fake cargo drops stub release artifacts so a full CLI+Nu install
# runs without a real build; pre-existing artifacts are restored by
# the trap above. PATH is restored after each fake-cargo run.
saved_path=$PATH
fakebin="$tmp/fakebin"
mkdir -p "$fakebin" "$release_dir"
had_ws=0
had_nu=0
if [ -f "$release_dir/ws" ]; then
    cp "$release_dir/ws" "$tmp/ws.bak"
    had_ws=1
fi
if [ -f "$release_dir/nu_plugin_ws" ]; then
    cp "$release_dir/nu_plugin_ws" "$tmp/nu_plugin_ws.bak"
    had_nu=1
fi
cat >"$fakebin/cargo" <<'EOF'
#!/bin/sh
if [ "${FAKE_CARGO_FAIL:-0}" = 1 ]; then
    printf 'fake cargo failure\n' >&2
    exit 3
fi
if [ "${FAKE_CARGO_SLEEP:-0}" = 1 ]; then
    sleep 30
fi
manifest=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --manifest-path)
            manifest=$2
            shift 2
            ;;
        *)
            shift
            ;;
    esac
done
release="$(dirname -- "$manifest")/target/release"
mkdir -p "$release"
printf '#!/bin/sh\necho ws-stub\n' >"$release/ws"
printf '#!/bin/sh\necho nu-plugin-stub\n' >"$release/nu_plugin_ws"
chmod +x "$release/ws" "$release/nu_plugin_ws"
EOF
chmod +x "$fakebin/cargo"

# Full install (non-TTY): succeeds, no status bytes, no temp litter.
# Clear the real-directory fixture above so --skills can link ws-rex.
rm -rf "$tmp/skills/ws-rex"
PATH="$fakebin:$PATH"
if ! run_install --rex --skills; then
    err "install.sh full install with fake cargo failed:"; cat "$tmp/out" >&2
fi
PATH=$saved_path
grep -q 'ws-stub' "$tmp/home/.local/bin/ws" 2>/dev/null || err "installed ws is not the fake-cargo stub"
[ -x "$tmp/home/.local/bin/ws" ] || err "installed ws is not executable"

# Shell completions link with the CLI by default, into the
# standard per-shell directories; --no-completions skips them.
[ -L "$tmp/home/.config/fish/completions/ws.fish" ] || err "install.sh did not link the fish completion"
[ -L "$tmp/home/.local/share/bash-completion/completions/ws" ] || err "install.sh did not link the bash completion"
[ -L "$tmp/home/.zsh/completions/_ws" ] || err "install.sh did not link the zsh completion"
rm -f "$tmp/home/.config/fish/completions/ws.fish" \
    "$tmp/home/.local/share/bash-completion/completions/ws" \
    "$tmp/home/.zsh/completions/_ws"
PATH="$fakebin:$PATH"
if ! run_install --no-completions; then
    err "install.sh --no-completions failed:"; cat "$tmp/out" >&2
fi
PATH=$saved_path
[ ! -e "$tmp/home/.config/fish/completions/ws.fish" ] || err "--no-completions linked the fish completion"
[ ! -e "$tmp/home/.local/share/bash-completion/completions/ws" ] || err "--no-completions linked the bash completion"
[ ! -e "$tmp/home/.zsh/completions/_ws" ] || err "--no-completions linked the zsh completion"
if grep -aq '7501' "$tmp/out"; then
    err "install.sh emitted program status to non-TTY output"
fi
if find "$tmp/home" -name '*.tmp.*' | grep -q .; then
    err "install.sh left temp files behind"
fi

# A real directory at the binary destination is refused, intact.
rm -f "$tmp/home/.local/bin/ws"
mkdir -p "$tmp/home/.local/bin/ws"
PATH="$fakebin:$PATH"
if run_install; then
    err "install.sh replaced a directory at the ws destination"
fi
PATH=$saved_path
[ -d "$tmp/home/.local/bin/ws" ] || err "install.sh clobbered the ws destination directory"
rmdir "$tmp/home/.local/bin/ws"

# Cargo failure propagates (and, on a TTY below, becomes state=error).
FAKE_CARGO_FAIL=1
export FAKE_CARGO_FAIL
PATH="$fakebin:$PATH"
if run_install; then
    err "install.sh succeeded despite failing cargo"
fi
PATH=$saved_path
unset FAKE_CARGO_FAIL
grep -q 'fake cargo failure' "$tmp/out" || err "install.sh cargo failure output missing"
if grep -aq '7501' "$tmp/out"; then
    err "install.sh emitted program status on non-TTY failure"
fi

# On a TTY (macOS script(1) allocates one), program status IS emitted:
# working during the build, done on success, error on cargo failure.
if [ "$(uname -s)" = Darwin ] && command -v script >/dev/null 2>&1; then
    script -q "$tmp/tty.out" env HOME="$tmp/home-tty" WS_SKILLS_DIR="$tmp/skills-tty" \
        REX_CONFIG="$tmp/rex-tty/init.lua" PATH="$fakebin:$PATH" \
        "$root/install.sh" >/dev/null 2>&1 || true
    grep -aq 'state=working:app=ws-install' "$tmp/tty.out" || err "install.sh emitted no working status on a TTY"
    grep -aq 'state=done:app=ws-install' "$tmp/tty.out" || err "install.sh emitted no done status on a TTY"
    script -q "$tmp/tty-fail.out" env HOME="$tmp/home-tty" WS_SKILLS_DIR="$tmp/skills-tty" \
        REX_CONFIG="$tmp/rex-tty/init.lua" FAKE_CARGO_FAIL=1 PATH="$fakebin:$PATH" \
        "$root/install.sh" >/dev/null 2>&1 || true
    grep -aq 'state=error:app=ws-install' "$tmp/tty-fail.out" || err "install.sh emitted no error status on failing TTY build"
fi

restore_release_artifacts

if [ "$fail" != 0 ]; then
    exit 1
fi
printf 'skills_check: ok\n'
