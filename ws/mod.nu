# Nushell-native workspace manager (`use ws`).

use config.nu [load]
use children.nu [add-child]
use discover.nu [list-workspaces make-record create-workspace]
use resolve.nu [select-target complete-targets complete-groups]
use status.nu [workspace-status run-doctor]
use worktree.nu [add-worktree]
use remove.nu [remove-worktree remove-workspace remove-child]

def complete-kinds []: nothing -> list<string> {
    ['default' 'repo' 'worktree']
}

def selected-record [target, cfg: record] {
    let s = (select-target $target $cfg)
    make-record $s.entry $cfg --group=$s.group
}

def normalize-workspace [item, cfg: record]: nothing -> record {
    let t = $item | describe
    if ($t | str starts-with 'record') and ('path' in $item) {
        if ('kind' in $item) and ('name' in $item) and ('children' in $item) {
            $item
        } else {
            let rec = (make-record $item.path $cfg)
            $rec | update name ($item.name? | default $rec.name)
        }
    } else if $t == 'string' {
        selected-record $item $cfg
    } else {
        error make {msg: $"unsupported workspace input type: ($t)"}
    }
}

def pick-workspace [cfg: record]: nothing -> record {
    let items = (list-workspaces $cfg)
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

def run-in-workspace [rec: record, action: closure] {
    cd $rec.path
    $rec | do $action $rec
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
    selected-record $target $cfg
}

# Resolve a workspace target to its canonical path (defaults to PWD, or --pick to fuzzy-select).
def ws-path [
    target?: string@complete-targets  # Path, group/name, or unique workspace name (defaults to PWD)
    --pick (-p)                       # Interactively fuzzy-pick a workspace
]: nothing -> path {
    let cfg = (load)
    if $pick {
        if $target != null {
            error make {msg: 'cannot pass both a target and --pick'}
        }
        return (pick-workspace $cfg | get path)
    }
    select-target $target $cfg | get path
}

# Resolve a workspace target to its canonical path (defaults to PWD, or --pick to fuzzy-select).
export alias path = ws-path

# Change directory into a workspace (or fuzzy-pick when target is omitted).
def --env ws-cd [
    target?: string@complete-targets  # Path, group/name, or unique workspace name
] {
    let cfg = (load)
    let dest = if $target == null {
        pick-workspace $cfg | get path
    } else {
        select-target $target $cfg | get path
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

    let parents = if $piped == null {
        [
            (selected-record $target $cfg)
        ]
    } else {
        let items = if ($piped | describe) =~ '^(list|table)' { $piped } else { [$piped] }
        $items
        | where {|item| not (($item | describe) =~ '^record' and ($item.missing? | default false)) }
        | each {|item| normalize-workspace $item $cfg }
    }
    if not $children and $piped == null {
        return (run-in-workspace $parents.0 $action)
    }
    let selected = if $children {
        $parents
        | each {|p| $p.children }
        | flatten
        | where {|child| not $child.missing }
        | each {|child| normalize-workspace $child $cfg }
    } else { $parents }
    $selected | each {|rec| run-in-workspace $rec $action }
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
    let repo_path = select-target $repo $cfg | get path
    let parent_path = if $parent != null {
        select-target $parent $cfg | get path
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
    let selected = (select-target $target $cfg --allow-dangling)
    remove-worktree $selected.entry $cfg --force=$force
}

# Attach an existing directory as a child of a parent workspace (.ws.toml).
export def "child add" [
    target: string@complete-targets        # Child workspace target
    --parent (-p): string@complete-targets # Parent workspace target (defaults to PWD)
    --owned                                # Mark child as owned by parent workspace
]: nothing -> record {
    let cfg = (load)
    let parent_path = select-target $parent $cfg | get path
    let child_entry = select-target $target $cfg | get entry
    add-child $parent_path $child_entry --owned=$owned
}

# Detach a child from a parent workspace (and optionally delete if owned).
export def "child rm" [
    target: string                         # Child target, path, relative path, or name
    --parent (-p): string@complete-targets # Parent workspace target (defaults to PWD)
    --delete                               # Also remove the child directory/worktree on disk (owned children only)
    --force (-f)                           # Force removal if child is dirty or a git repo
]: nothing -> record {
    let cfg = (load)
    let parent_sel = (select-target $parent $cfg)
    if ($target | str trim | is-empty) { error make {msg: 'child target cannot be empty'} }
    let hint = (
        try {
            select-target $target $cfg --allow-dangling | get entry
        } catch {
            null
        }
    )
    # Detach edits the selected parent's manifest; only deletion requires a
    # real path all the way to the directory being removed.
    let dir = if $delete { $parent_sel.entry } else { $parent_sel.path }
    remove-child $dir $target $cfg --resolved-path=$hint --delete=$delete --force=$force
}

# Safely remove a workspace with child and repository guardrails.
def ws-rm [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
    --recursive (-r)                  # Detach non-owned children and remove owned children
    --force (-f)                      # Force removal of dirty worktrees or git repositories
]: nothing -> record {
    let cfg = (load)
    let selected = (select-target $target $cfg --allow-dangling)
    remove-workspace $selected.entry $cfg --recursive=$recursive --force=$force
}

# Safely remove a workspace with child and repository guardrails.
export alias rm = ws-rm

# Show structured git status for a workspace and its explicit children.
export def status [
    target?: string@complete-targets  # Workspace target (defaults to PWD)
]: nothing -> list<record> {
    let cfg = (load)
    let selected = (select-target $target $cfg)
    workspace-status $selected.entry $cfg
}

# Run health checks on ws configuration, groups, git, children, and worktrees.
export def doctor []: nothing -> list<record> {
    run-doctor
}
