# Public Nushell interface for `ws`.
#
# Register the plugin before parsing this module:
#   plugin add nu_plugin_ws   (or your installed path to it)
#   use ws
#
# All commands delegate to the native plugin (`ws-core-*`), which shares the
# Rust core with the standalone `ws` CLI. Only shell-owned behavior lives
# here: `cd`, scoped `exec`, and the interactive picker.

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

# List discovered workspaces across configured groups and pins.
export def list [
    --group (-g): string@complete-groups  # Filter by configured group name
    --kind (-k): string@complete-kinds    # Filter by kind (default, repo, worktree)
]: nothing -> list<record> {
    ws-core-list --group=$group --kind=$kind
}

# Inspect a single workspace and its explicit children.
export def info [
    target?: string@complete-targets  # Path, group/name, or unique workspace name (defaults to PWD)
]: nothing -> record {
    ws-core-info $target
}

# Resolve a workspace target to its canonical path (defaults to PWD, or --pick to fuzzy-select).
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
    ws-core-path $target
}

# Change directory into a workspace (or fuzzy-pick when target is omitted).
def --env ws-cd [
    target?: string@complete-targets  # Path, group/name, or unique workspace name
] {
    let dest = if $target == null {
        pick-workspace | get path
    } else {
        ws-core-path $target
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

# Create a new default (or git repo) workspace directory.
export def create [
    name_or_path: string                  # Directory name (with --group) or path
    --group (-g): string@complete-groups  # Create inside a configured group directory
    --git                                 # Initialize a git repository
]: nothing -> record {
    ws-core-create $name_or_path --group=$group --git=$git
}

# Create a linked git worktree, copy .worktreeinclude, and optionally attach to a parent workspace.
export def "worktree add" [
    branch: string                         # Branch name to check out or create
    --repo (-r): string@complete-targets   # Source repository target (defaults to PWD)
    --base (-b): string                    # Base ref for new branches
    --dest (-d): path                      # Explicit destination directory
    --parent (-p): string@complete-targets # Parent workspace to place worktree inside and register as owned child
]: nothing -> record {
    let dest_str = if $dest == null { null } else { $dest | into string }
    ws-core-worktree-add $branch --repo=$repo --base=$base --dest=$dest_str --parent=$parent
}

# Remove a linked git worktree while keeping its git branch.
export def "worktree rm" [
    target?: string@complete-targets  # Worktree target (defaults to PWD)
    --force (-f)                      # Remove even with uncommitted changes
    --dry-run                         # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-worktree-rm $target --force=$force --dry-run=$dry_run
}

# Attach an existing directory as a child of a parent workspace (.ws.toml).
export def "child add" [
    target: string@complete-targets        # Child workspace target
    --parent (-p): string@complete-targets # Parent workspace target (defaults to PWD)
    --owned                                # Mark child as owned by parent workspace
]: nothing -> record {
    ws-core-child-add $target --parent=$parent --owned=$owned
}

# Detach a child from a parent workspace (and optionally delete if owned).
export def "child rm" [
    target: string                         # Child target, path, relative path, or name
    --parent (-p): string@complete-targets # Parent workspace target (defaults to PWD)
    --delete                               # Also remove the child directory/worktree on disk (owned children only)
    --force (-f)                           # Force removal if child is dirty or a git repo
    --dry-run                              # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-child-rm $target --parent=$parent --delete=$delete --force=$force --dry-run=$dry_run
}

# Safely remove a workspace with child and repository guardrails.
export def rm [
    target: string@complete-targets   # Workspace target (required; name it explicitly)
    --recursive (-r)                  # Remove owned children and detach non-owned references
    --force (-f)                      # Force removal of dirty worktrees or git repositories
    --dry-run                         # Preview the removal without mutating anything
]: nothing -> record {
    ws-core-rm $target --recursive=$recursive --force=$force --dry-run=$dry_run
}

# Show structured git status for a workspace and its explicit children.
export def status [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
]: nothing -> list<record> {
    ws-core-status $target
}

# Run health checks on ws configuration, groups, git, children, and worktrees.
export def doctor []: nothing -> list<record> {
    ws-core-doctor
}
