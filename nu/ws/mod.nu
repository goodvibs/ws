# Workspace manager for Nushell: discovered groups (scan and explicit),
# contained `.ws.toml` children, git worktrees, and guarded removal —
# returned as structured
# values by the native plugin for Nushell itself to render.
#
# Register the plugin once (`plugin add nu_plugin_ws`); this module is
# then autoloaded. The standalone `ws` binary shares the same core for
# non-Nushell shells.
#
# Shell-owned extras live here: `main`/`help` entry points, `cd`, scoped
# `exec`, and the interactive picker behind `path --pick`. Group
# commands (`child`, `worktree`) are generated from the command tree
# like every leaf.

use complete.nu [complete-targets complete-groups complete-kinds complete-scan-groups]

def pick-workspace []: nothing -> record {
    let items = (ws-core-list)
    if ($items | is-empty) {
        error make {msg: 'no workspaces discovered from configured groups'}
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

# Derive the qualified target (`group:name`) for a
# record carrying `group` + `name`, verified against the record's
# canonical `path` so a nested record (leaf name only) never
# resolves to a same-named direct entry by accident. Returns
# nothing when no verified spelling exists.
def qualified-for-record [rec]: nothing -> any {
    let grp = ($rec.group? | default null)
    if $grp == null or not ('name' in $rec) {
        return null
    }
    let candidate = $"($grp):($rec.name)"
    try {
        if (ws-core-path-value $candidate) == $rec.path {
            $candidate
        } else {
            null
        }
    } catch {
        null
    }
}

def normalize-workspace [item]: nothing -> record {
    let t = ($item | describe)
    if ($t | str starts-with 'record') and ('path' in $item) {
        if ('kind' in $item) and ('name' in $item) and ('children' in $item) {
            $item
        } else {
            let qualified = (qualified-for-record $item)
            if $qualified != null {
                let rec = (ws-core-info $qualified)
                $rec | update name ($item.name? | default $rec.name)
            } else {
                # No verified qualified spelling (a child or status
                # row piped without its parent context): pass the
                # record through — it still carries name/path/kind
                # for the closure.
                $item
            }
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

# GENERATED-BEGIN: mechanical wrappers from the ws clap tree (codegen.rs). Do not edit by hand; regenerate with: cargo run -p ws-gen -- write
const WS_VERSION = "0.1.0-alpha.0"

# List discovered workspaces
export def list [
    group?: string@complete-groups      # Filter by configured group name
    --kind (-k): string@complete-kinds  # Filter by kind (default, repo, worktree)
]: nothing -> list<record> {
    ws-core-list $group --kind=$kind
}
# Inspect a workspace and its children
export def info [
    target: string@complete-targets  # Workspace target (group:name)
]: nothing -> record {
    ws-core-info $target
}
# Resolve a workspace target to its canonical path (noninteractive surface; the shell composes interactive overrides on it)
def ws-core-path-value [
    target?: string@complete-targets  # Workspace target (group:name)
]: nothing -> string {
    ws-core-path $target
}
# Create a new workspace directory
export def create [
    target: string@complete-scan-groups  # New workspace as group:name
    --git                                # Initialize a git repository
]: nothing -> record {
    ws-core-create $target --git=$git
}
# Attach an existing directory as a child
export def "child add" [
    target: string@complete-targets         # Child directory inside the parent (path relative to parent, or group:name)
    --parent (-p): string@complete-targets  # Parent workspace (group:name)
]: nothing -> record {
    ws-core-child-add $target --parent=$parent
}
# Detach (and optionally delete) a child workspace
export def "child rm" [
    target: string@complete-targets         # Child path relative to the parent (or a qualified group:name target)
    --parent (-p): string@complete-targets  # Parent workspace (group:name)
    --delete                                # Also remove the child directory on disk
    --force (-f)                            # Force removal of a dirty worktree or git repository
    --dry-run                               # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-child-rm $target --parent=$parent --delete=$delete --force=$force --dry-run=$dry_run
}
# Create a linked git worktree
export def "worktree add" [
    branch: string                          # Branch name to check out or create
    --repo (-r): string@complete-targets    # Source repository (group:name)
    --base (-b): string                     # Base ref for new branches
    --parent (-p): string@complete-targets  # Parent workspace (group:name) to place the worktree inside as a contained child
]: nothing -> record {
    ws-core-worktree-add $branch --repo=$repo --base=$base --parent=$parent
}
# Remove a linked git worktree (branch kept)
export def "worktree rm" [
    target: string@complete-targets  # Worktree target (group:name)
    --force (-f)                     # Remove even with uncommitted changes
    --dry-run                        # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-worktree-rm $target --force=$force --dry-run=$dry_run
}
# Remove a workspace with child and repository guardrails
export def rm [
    target?: string@complete-targets  # Workspace target (required; name it explicitly)
    --recursive (-r)                  # Remove contained children before the workspace
    --force (-f)                      # Force removal of dirty worktrees or git repositories
    --dry-run                         # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-rm $target --recursive=$recursive --force=$force --dry-run=$dry_run
}
# Show structured git status for a workspace and children
export def status [
    target: string@complete-targets  # Workspace target (group:name)
]: nothing -> list<record> {
    ws-core-status $target
}
# Run health checks on configuration and workspaces
export def doctor []: nothing -> list<record> {
    ws-core-doctor
}
# `ws child` subcommands: child add, child rm.
export def child [] {
    error make {msg: "usage: ws child add|rm ...", code: "usage"}
}
# `ws worktree` subcommands: worktree add, worktree rm.
export def worktree [] {
    error make {msg: "usage: ws worktree add|rm ...", code: "usage"}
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
# (`ws help`, `ws help child add`, ...), mirroring the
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

# Resolve a workspace target to its canonical path (--pick to fuzzy-select).
# Interactive override composed on the generated noninteractive surface
# (`ws-core-path-value` above): --pick is shell-owned, so it lives only
# here; every other flag/param comes from the generated helper's spec.
export def path [
    target?: string@complete-targets  # Workspace target (group:name)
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
# The one command that operates on the shell itself — and, like every
# other `ws` command, it takes only qualified workspace targets
# (`group:name`), never paths relative to PWD.
def --env ws-cd [
    target?: string@complete-targets  # Workspace target (group:name)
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
    target?: string@complete-targets  # Workspace target (group:name; required unless piping workspaces)
    --children (-c)                   # Execute across explicit .ws.toml children
] {
    let piped = $in

    let parents = if $piped == null {
        if $target == null {
            error make {msg: 'exec requires a target (group:name) or piped workspaces', code: 'usage'}
        }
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
        # Child records upgrade to full workspace records through
        # the parent's qualified spelling + the child's stored
        # relative path (`<parent>/api`); when no verified parent
        # spelling exists the child record passes through as-is.
        # Wrapped in records: `each` drops null results, which
        # would misalign targets with parent indices.
        let parent_targets = if $piped == null {
            [ {target: $target} ]
        } else {
            $parents | each {|p| {target: (qualified-for-record $p)} }
        }
        $parents
        | enumerate
        | each {|pair|
            let parent_target = ($parent_targets | get $pair.index).target
            ($pair.item.children? | default [])
            | where {|child| not $child.missing }
            | each {|child|
                if $parent_target == null {
                    $child
                } else {
                    try {
                        ws-core-info $"($parent_target)/($child.raw_path)"
                    } catch {
                        $child
                    }
                }
            }
        }
        | flatten
    } else { $parents }
    $selected | each {|rec| run-in-workspace $rec $action }
}
