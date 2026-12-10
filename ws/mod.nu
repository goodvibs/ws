# Nushell-native workspace manager (`use ws`).

use config.nu [load]
use children.nu [add-child find-child detach-child]
use discover.nu [list-workspaces make-record create-workspace]
use resolve.nu [resolve-target complete-targets complete-groups]
use status.nu [workspace-status run-doctor]
use worktree.nu [add-worktree remove-worktree remove-workspace]

def complete-kinds []: nothing -> list<string> {
    ['default' 'repo' 'worktree']
}

def normalize-workspace [item: any, cfg: record]: nothing -> record {
    let t = ($item | describe)
    if ($t | str starts-with 'record') and ('path' in $item) {
        if ('kind' in $item) and ('name' in $item) and ('children' in $item) {
            $item
        } else {
            make-record $item.path $cfg
        }
    } else if $t == 'string' {
        let p = (resolve-target $item $cfg --must-exist)
        make-record $p $cfg
    } else {
        error make { msg: $"unsupported workspace input type: ($t)" }
    }
}

def pick-workspace [cfg: record]: nothing -> record {
    let items = (list-workspaces $cfg)
    if ($items | is-empty) {
        error make { msg: 'no workspaces discovered from configured groups or pins' }
    }
    let chosen = (
        $items | input list --fuzzy --display {|w|
            let grp = if ($w.group != null) { $"[($w.group)] " } else { '' }
            $"($grp)($w.name) \(($w.kind)\) — ($w.path)"
        } 'Select workspace'
    )
    if ($chosen == null) {
        error make { msg: 'selection cancelled' }
    }
    $chosen
}

def run-on-children [rec: record, action: closure, cfg: record] {
    $rec.children
    | where {|c| not $c.missing }
    | each {|c|
        let child_rec = (make-record $c.path $cfg)
        cd $child_rec.path
        $child_rec | do $action $child_rec
    }
}

# List discovered workspaces across configured groups and pins.
export def list [
    --group (-g): string@complete-groups  # Filter by configured group name
    --kind (-k): string@complete-kinds    # Filter by kind (default, repo, worktree)
]: nothing -> list<record> {
    let cfg = (load)
    list-workspaces $cfg --group=$group --kind=$kind
}

# Inspect a single workspace and its explicit children.
export def info [
    target?: string@complete-targets  # Path, group/name, or unique workspace name (defaults to PWD)
]: nothing -> record {
    let cfg = (load)
    let resolved = (resolve-target $target $cfg --must-exist)
    make-record $resolved $cfg
}

# Resolve a workspace target to its canonical path (defaults to PWD, or --pick to fuzzy-select).
def ws-path [
    target?: string@complete-targets  # Path, group/name, or unique workspace name (defaults to PWD)
    --pick (-p)                       # Interactively fuzzy-pick a workspace
]: nothing -> path {
    let cfg = (load)
    if $pick {
        if ($target != null) and (($target | str trim) | is-not-empty) {
            error make { msg: 'cannot pass both a target and --pick' }
        }
        return (pick-workspace $cfg | get path)
    }
    resolve-target $target $cfg --must-exist
}

# Resolve a workspace target to its canonical path (defaults to PWD, or --pick to fuzzy-select).
export alias path = ws-path

# Change directory into a workspace (or fuzzy-pick when target is omitted).
def --env ws-cd [
    target?: string@complete-targets  # Path, group/name, or unique workspace name
] {
    let cfg = (load)
    let dest = if ($target == null) or (($target | str trim) == '') {
        pick-workspace $cfg | get path
    } else {
        resolve-target $target $cfg --must-exist
    }
    cd $dest
}

# Change directory into a workspace (or fuzzy-pick when target is omitted).
export alias cd = ws-cd

# Execute a Nushell closure at a workspace, its children, or a piped table of workspaces.
export def exec [
    action: closure                   # Closure to execute (receives workspace record as $in and arg)
    target?: string@complete-targets  # Workspace target (defaults to PWD; ignored when piping workspaces)
    --children (-c)                   # Execute across explicit .ws.toml children
] {
    let piped = $in
    let cfg = (load)

    if ($piped != null) {
        let items = if (($piped | describe) | str starts-with 'record') {
            [$piped]
        } else {
            $piped
        }

        if $children {
            mut results = []
            for item in $items {
                let rec = (normalize-workspace $item $cfg)
                $results = ($results | append (run-on-children $rec $action $cfg))
            }
            return $results
        }

        return (
            $items | each {|item|
                let rec = (normalize-workspace $item $cfg)
                cd $rec.path
                $rec | do $action $rec
            }
        )
    }

    let resolved = (resolve-target $target $cfg --must-exist)
    let rec = (make-record $resolved $cfg)

    if $children {
        return (run-on-children $rec $action $cfg)
    }

    cd $rec.path
    $rec | do $action $rec
}

# Create a new default (or git repo) workspace directory.
export def create [
    name_or_path: string                  # Directory name (with --group) or path
    --group (-g): string@complete-groups  # Create inside a configured group directory
    --git                                 # Initialize a git repository
]: nothing -> record {
    let cfg = (load)
    create-workspace $name_or_path $cfg --group=$group --git=$git
}

# Create a linked git worktree, copy .worktreeinclude, and optionally attach to a parent workspace.
export def "worktree add" [
    branch: string                         # Branch name to check out or create
    --repo (-r): string@complete-targets   # Source repository target (defaults to PWD)
    --base (-b): string                    # Base ref for new branches
    --dest (-d): path                      # Explicit destination directory
    --parent (-p): string@complete-targets # Parent workspace to place worktree inside and register as owned child
]: nothing -> record {
    let cfg = (load)
    let repo_path = (resolve-target $repo $cfg --must-exist)
    let parent_path = if ($parent | is-not-empty) {
        resolve-target $parent $cfg --must-exist
    } else {
        null
    }

    add-worktree $branch $cfg --repo=$repo_path --base=$base --dest=$dest --parent=$parent_path
}

# Remove a linked git worktree while keeping its git branch.
export def "worktree rm" [
    target?: string@complete-targets  # Worktree target (defaults to PWD)
    --force (-f)                      # Remove even with uncommitted changes
]: nothing -> record {
    let cfg = (load)
    let resolved = (resolve-target $target $cfg --must-exist)
    remove-worktree $resolved --force=$force
}

# Attach an existing directory as a child of a parent workspace (.ws.toml).
export def "child add" [
    target: string@complete-targets        # Child workspace target
    --parent (-p): string@complete-targets # Parent workspace target (defaults to PWD)
    --owned                                # Mark child as owned by parent workspace
]: nothing -> record {
    let cfg = (load)
    let parent_path = (resolve-target $parent $cfg --must-exist)
    let child_path = (resolve-target $target $cfg --must-exist)
    add-child $parent_path $child_path --owned=$owned
}

# Detach a child from a parent workspace (and optionally delete if owned).
export def "child rm" [
    target: string                         # Child target, path, relative path, or name
    --parent (-p): string@complete-targets # Parent workspace target (defaults to PWD)
    --delete                               # Also remove the child directory/worktree on disk (owned children only)
    --force (-f)                           # Force removal if child is dirty or a git repo
]: nothing -> record {
    let cfg = (load)
    let parent_path = (resolve-target $parent $cfg --must-exist)
    let resolved_hint = (try { resolve-target $target $cfg --must-exist } catch { null })
    let child = (find-child $parent_path $target --resolved-path=$resolved_hint)

    if $delete {
        if not $child.owned {
            error make { msg: $"refusing to delete non-owned child: ($child.path)" }
        }
        if not $child.missing {
            remove-workspace $child.path $cfg --force=$force | ignore
        }
    }

    let detached = (detach-child $parent_path $child.path)
    $detached | insert deleted ($delete and (not $child.missing))
}

# Safely remove a workspace with child and repository guardrails.
def ws-rm [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
    --recursive (-r)                  # Detach non-owned children and remove owned children
    --force (-f)                      # Force removal of dirty worktrees or git repositories
]: nothing -> record {
    let cfg = (load)
    let resolved = (resolve-target $target $cfg --must-exist)
    remove-workspace $resolved $cfg --recursive=$recursive --force=$force
}

# Safely remove a workspace with child and repository guardrails.
export alias rm = ws-rm

# Show structured git status for a workspace and its explicit children.
export def status [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
]: nothing -> list<record> {
    let cfg = (load)
    let resolved = (resolve-target $target $cfg --must-exist)
    workspace-status $resolved $cfg
}

# Run health checks on ws configuration, groups, git, children, and worktrees.
export def doctor []: nothing -> list<record> {
    let cfg = (load)
    run-doctor $cfg
}
