# Workspace manager for Nushell: discovered groups and pins, `.ws.toml`
# children, git worktrees, and guarded removal — returned as structured
# values by the native plugin for Nushell itself to render.
#
# Register the plugin once (`plugin add nu_plugin_ws`); this module is
# then autoloaded. The standalone `ws` binary shares the same core for
# non-Nushell shells; the `rex` lifecycle commands below delegate to it.
#
# Shell-owned extras live here: `main`/`help` entry points, `cd`, scoped
# `exec`, the interactive picker behind `path --pick`, and the `rex-call`
# transport the generated `rex *` wrappers delegate through. Group
# commands (`child`, `worktree`, `rex`) and the `rex *` wrappers are
# generated from the command tree like every leaf.

use complete.nu [complete-targets complete-groups complete-kinds]

def pick-workspace []: nothing -> record {
    let items = (ws-core-list)
    if ($items | is-empty) {
        error make {msg: 'no workspaces discovered from configured groups or pins'}
    }
    let chosen = (
        $items | input list --fuzzy --display {|w|
            let grp = if ($w.group != null) { $"[($w.group)] " } else { '' }
            $"($grp)($w.name) \(($w.kind)\) — ($w.path)"
        } 'Select workspace'
    )
    if $chosen == null {
        error make {msg: 'selection cancelled'}
    }
    $chosen
}

def normalize-workspace [item]: nothing -> record {
    let t = ($item | describe)
    if ($t | str starts-with 'record') and ('path' in $item) {
        if ('kind' in $item) and ('name' in $item) and ('children' in $item) {
            $item
        } else {
            let rec = (ws-core-info $item.path)
            $rec | update name ($item.name? | default $rec.name)
        }
    } else if $t == 'string' {
        ws-core-info $item
    } else {
        error make {msg: $"unsupported workspace input type: ($t)"}
    }
}

def run-in-workspace [rec: record, action: closure] {
    cd $rec.path
    $rec | do $action $rec
}

# GENERATED-BEGIN: mechanical wrappers from the ws-core registry (codegen.rs). Do not edit by hand; regenerate with: cargo run -p ws-gen -- mod-nu
const WS_VERSION = "0.2.0"

# List discovered workspaces
export def list [
    --group (-g): string@complete-groups  # Filter by configured group name
    --kind (-k): string@complete-kinds    # Filter by kind (default, repo, worktree)
]: nothing -> list<record> {
    ws-core-list --group=$group --kind=$kind
}
# Inspect a workspace and its children
export def info [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
]: nothing -> record {
    ws-core-info $target
}
# Resolve a workspace target to its canonical path (noninteractive surface; the shell composes interactive overrides on it)
def ws-core-path-value [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
]: nothing -> string {
    ws-core-path $target
}
# Create a new workspace directory
export def create [
    name_or_path: string                  # Directory name (with --group) or path
    --group (-g): string@complete-groups  # Create inside a configured group
    --git                                 # Initialize a git repository
]: nothing -> record {
    ws-core-create $name_or_path --group=$group --git=$git
}
# Attach an existing directory as a child
export def "child add" [
    target: string@complete-targets         # Child workspace target
    --parent (-p): string@complete-targets  # Parent workspace (defaults to PWD)
    --owned                                 # Mark child as owned by parent workspace
]: nothing -> record {
    ws-core-child-add $target --parent=$parent --owned=$owned
}
# Detach (and optionally delete) a child workspace
export def "child rm" [
    target: string@complete-targets         # Child path, relative path, or name
    --parent (-p): string@complete-targets  # Parent workspace (defaults to PWD)
    --delete                                # Also remove the child directory on disk (owned only)
    --force (-f)                            # Force removal of a dirty worktree or git repository
    --dry-run                               # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-child-rm $target --parent=$parent --delete=$delete --force=$force --dry-run=$dry_run
}
# Create a linked git worktree
export def "worktree add" [
    branch: string                          # Branch name to check out or create
    --repo (-r): string@complete-targets    # Source repository (defaults to PWD)
    --base (-b): string                     # Base ref for new branches
    --dest (-d): path                       # Explicit destination directory
    --parent (-p): string@complete-targets  # Parent workspace to place worktree inside and register owned
]: nothing -> record {
    ws-core-worktree-add $branch --repo=$repo --base=$base --dest=$dest --parent=$parent
}
# Remove a linked git worktree (branch kept)
export def "worktree rm" [
    target?: string@complete-targets  # Worktree target (defaults to PWD)
    --force (-f)                      # Remove even with uncommitted changes
    --dry-run                         # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-worktree-rm $target --force=$force --dry-run=$dry_run
}
# Remove a workspace with child and repository guardrails
export def rm [
    target?: string@complete-targets  # Workspace target (required; name it explicitly)
    --recursive (-r)                  # Remove owned children before the workspace
    --force (-f)                      # Force removal of dirty worktrees or git repositories
    --dry-run                         # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-rm $target --recursive=$recursive --force=$force --dry-run=$dry_run
}
# Show structured git status for a workspace and children
export def status [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
]: nothing -> list<record> {
    ws-core-status $target
}
# Run health checks on configuration and workspaces
export def doctor []: nothing -> list<record> {
    ws-core-doctor
}
# Manage the optional Rex integration link
export def "rex setup" [
    --config: string  # Rex entry file path
    --force           # Replace a foreign file or link (setup only)
]: nothing -> record {
    rex-call setup --config=$config --force=$force
}
# Manage the optional Rex integration link
export def "rex status" [
    --config: string  # Rex entry file path
]: nothing -> record {
    rex-call status --config=$config
}
# Manage the optional Rex integration link
export def "rex unlink" [
    --config: string  # Rex entry file path
]: nothing -> record {
    rex-call unlink --config=$config
}
# `ws child` subcommands: child add, child rm.
export def child [] {
    error make {msg: "usage: ws child add|rm ...", code: "usage"}
}
# `ws worktree` subcommands: worktree add, worktree rm.
export def worktree [] {
    error make {msg: "usage: ws worktree add|rm ...", code: "usage"}
}
# Manage the optional Rex integration link
export def rex [] {
    error make {msg: "usage: ws rex setup|status|unlink ...", code: "usage"}
}
# GENERATED-END

# Show module help, or the ws version with --version.
export def main [
    --version (-V)  # Print the ws version and exit
] {
    if $version {
        return $WS_VERSION
    }
    help modules ws
}

# Show module help, or native Nushell help for a command/group topic
# (`ws help`, `ws help rex`, `ws help child add`, ...), mirroring the
# standalone CLI's `help` command for this shell's actual surface —
# including Nu-only commands (`cd`, `exec`) and excluding CLI-only
# flags (`--json`) the Nu wrappers do not accept. Bare `ws help` is
# module help, like bare `ws`. (`^ws help ...` remains available for
# the binary's exact text.) Existence is pre-checked against the
# `help commands` table (which covers aliases too): the dynamic
# `help commands ws ...$topic` call's not-found error is not catchable.
export def help [...topic: string] {
    if ($topic | is-empty) {
        return (help modules ws)
    }
    let target = $"ws ($topic | str join ' ')"
    if (help commands | where name == $target | is-empty) {
        error make {msg: $"unknown help topic: ($topic | str join ' ')", code: "usage"}
    }
    help commands ws ...$topic
}

# Transport for the generated `rex *` wrappers: run one lifecycle action
# through the binary, returning its JSON result as a record; failures
# keep the stable domain error code.
def rex-call [action: string, --config: string, --force]: nothing -> record {
    mut args = [$action]
    if $config != null { $args = $args ++ ["--config" $config] }
    if $force { $args = $args ++ ["--force"] }
    let result = (^ws rex ...$args --json | complete)
    if $result.exit_code != 0 {
        let err = ($result.stderr | from json)
        error make {msg: $err.message, code: $err.code}
    }
    $result.stdout | from json
}

# Resolve a workspace target to its canonical path (defaults to PWD, or --pick to fuzzy-select).
# Interactive override composed on the generated noninteractive surface
# (`ws-core-path-value` above): --pick is shell-owned, so it lives only
# here; every other flag/param comes from the generated helper's spec.
export def path [
    target?: string@complete-targets  # Path, group/name, or unique workspace name (defaults to PWD)
    --pick (-p)                       # Interactively fuzzy-pick a workspace
]: nothing -> string {
    if $pick {
        if $target != null {
            error make {msg: 'cannot pass both a target and --pick'}
        }
        return (pick-workspace | get path)
    }
    ws-core-path-value $target
}

# Change directory into a workspace (or fuzzy-pick when target is omitted).
def --env ws-cd [
    target?: string@complete-targets  # Path, group/name, or unique workspace name
] {
    let dest = if $target == null {
        pick-workspace | get path
    } else {
        ws-core-path-value $target
    }
    cd $dest
}

export alias cd = ws-cd

# Execute a closure at a workspace, its children, or a piped table of workspaces.
export def exec [
    action: closure                   # Closure to execute (receives workspace record as $in and arg)
    target?: string@complete-targets  # Workspace target (defaults to PWD; ignored when piping workspaces)
    --children (-c)                   # Execute across explicit .ws.toml children
] {
    let piped = $in

    let parents = if $piped == null {
        [ (ws-core-info $target) ]
    } else {
        let items = if ($piped | describe) =~ '^(list|table)' { $piped } else { [$piped] }
        $items
        | where {|item| not (($item | describe) =~ '^record' and ($item.missing? | default false)) }
        | each {|item| normalize-workspace $item }
    }
    if not $children and $piped == null {
        return (run-in-workspace $parents.0 $action)
    }
    let selected = if $children {
        $parents
        | each {|p| $p.children }
        | flatten
        | where {|child| not $child.missing }
        | each {|child| normalize-workspace $child }
    } else { $parents }
    $selected | each {|rec| run-in-workspace $rec $action }
}
