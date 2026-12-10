# Workspace, worktree and child removal share a single snapshot and executor.
use children.nu
use removal-git.nu
use removal-identity.nu [
    contains
    check-ancestors
    key
    identity
    protect
    stamp
    writable-dir
    check-receipt
    hold
    release
]

def manifest [dir: string] {
    $dir | path join '.ws.toml'
}

def manifest-stamp [dir: string] {
    let file = (manifest $dir)
    if ($"($file).lock" | path exists --no-symlink) {
        error make {
            msg: $"manifest is locked: ($file); retry after the registration update finishes"
        }
    }
    stamp $file
}

def snapshot [dir: string] {
    let before = (manifest-stamp $dir)
    let doc = (children load-manifest $dir)
    let entries = (children manifest-children $dir $doc)
    let raw = $doc.children? | default []
    if $before != (manifest-stamp $dir) {
        error make {msg: $"manifest changed during removal planning: ($dir)"}
    }
    let edges = ($entries | each {|c|
        let entry = (children child-entry-path $dir $c.raw_path)
        $c | insert entry $entry
    })
    let disposable = (($raw | is-not-empty) and ($doc | columns) == ['children'] and ($raw | all {|r|
        ($r.owned? == true) and ($r | columns | all {|k| $k in ['path' 'owned'] })
    }))
    {stamp: $before, edges: $edges, disposable: $disposable}
}

# Only owned *entries* become actions. A final symlink is an unlink action;
# inspecting its target's manifest or Git repository would grant it authority.
def collect-nodes [
    path: string
    cfg: record
    recursive: bool
    stack: list<any>
    known: list<any>
] {
    if $path in $stack {
        error make {msg: $"ownership cycle: ($stack | append $path | str join ' -> ')"}
    }
    if ($known | any {|n| $n.path == $path }) { return $known }
    protect $path $cfg
    let id = (identity $path)
    if $id == null or $id.type not-in ['dir' 'symlink'] {
        error make {msg: $"workspace directory does not exist: ($path)"}
    }
    let kind = if $id.type == 'symlink' { 'symlink' } else { removal-git removal-kind $path (children detect-kind $path) }
    if $kind != 'symlink' and (($path | path join '.git' | path type) not-in [null 'file' 'dir']) {
        error make {msg: $"unexpected .git entry at ($path)"}
    }
    let data = if $kind == 'symlink' {
        {
            stamp: null
            edges: []
            disposable: false
        }
    } else { snapshot $path }
    if not $recursive and ($data.edges | is-not-empty) {
        error make {
            msg: $"workspace has ($data.edges | length) child registrations; deal with children first or pass --recursive: ($path)"
        }
    }
    let node = {
        path: $path
        id: $id
        kind: $kind
        manifest: $data
        git: (removal-git inspect $path $kind)
    }
    mut result = $known | append $node
    let active = $stack | append $path
    for edge in ($data.edges | where owned) {
        if $edge.path in $active {
            error make {
                msg: $"ownership cycle: ($active | append $edge.path | str join ' -> ')"
            }
        }
        children assert-owned $path $edge
        let key = (key $edge.entry)
        if ($key | path type) != null {
            $result = (collect-nodes $key $cfg $recursive $active $result)
        }
    }
    $result
}

def check-references [nodes: list<any>, edges: list<any>] {
    for c in ($edges | where {|e| not $e.owned }) {
        let dest = $c.entry | path expand
        if ($nodes | any {|n|
            $n.kind != 'symlink' and ([$dest $c.path] | any {|p| ($p | path type) == 'dir' and (contains $n.path $p) })
        }) {
            error make {
                msg: $"non-owned child would be destroyed: ($c.raw_path) \(($dest)\); move it outside the removal footprint first"
            }
        }
    }
}

# Containment imposes child-before-parent even for overlapping registrations.
# Git adds another dependency: all linked checkouts before their main checkout.
def order-nodes [nodes: list<any>, force: bool] {
    mut queue = []
    for n in $nodes {
        mut deps = (
            $nodes
            | where {|x| $x.path != $n.path and (contains $n.path $x.path) }
            | get -o path
            | default []
        )
        if $n.kind == 'repo' {
            if not $force {
                error make {
                    msg: $"refusing to remove git repository without --force: ($n.path)"
                }
            }
            for m in ($n.git.members | where path != $n.path) {
                if not ($nodes | any {|x| $x.kind == 'worktree' and $x.path == $m.path and $x.git.common == $n.git.common }) {
                    error make {
                        msg: $"refusing to remove git repository with active linked worktree outside the plan: ($m.path)"
                    }
                }
                $deps = ($deps | append $m.path)
            }
        }
        $queue = ($queue | append ($n | insert deps ($deps | uniq)))
    }
    mut done = []
    mut ordered = []
    while ($queue | is-not-empty) {
        let completed = $done
        let ready = $queue | where {|n| $n.deps | all {|p| $p in $completed } }
        if ($ready | is-empty) {
            error make {
                msg: $"unsatisfiable removal dependency cycle: ($queue.path | str join ', ')"
            }
        }
        $ordered = ($ordered | append $ready)
        $done = ($done | append $ready.path)
        $queue = ($queue | where {|n| $n.path not-in $ready.path })
    }
    $ordered
}

def check-snapshot [
    nodes: list<any>
    cfg: record
    done: list<any>
    authorizer
] {
    if $authorizer != null {
        check-ancestors $authorizer.path
        writable-dir $authorizer.path
        if (identity $authorizer.path) != $authorizer.id or (manifest-stamp $authorizer.path) != $authorizer.manifest.stamp {
            error make {
                msg: $"parent or registration changed during removal: ($authorizer.path)"
            }
        }
        if ($nodes | is-not-empty) { children assert-owned $authorizer.path $authorizer.selected }
        check-references $nodes $authorizer.manifest.edges
    }
    for n in $nodes {
        check-ancestors $n.path
        if $n.path in $done {
            if ($n.path | path exists --no-symlink) {
                error make {msg: $"removed entry was replaced: ($n.path)"}
            }
            continue
        }
        protect $n.path $cfg
        if (identity $n.path) != $n.id {
            error make {msg: $"removal target changed: ($n.path)"}
        }
        if $n.kind == 'symlink' { continue }
        if (manifest-stamp $n.path) != $n.manifest.stamp {
            error make {msg: $"manifest changed during removal: ($n.path)"}
        }
        check-references $nodes $n.manifest.edges
        for edge in ($n.manifest.edges | where owned) {
            let key = (key $edge.entry)
            if $key not-in $done {
                # Another planned action can make a previously verified alias
                # dangling. Its unchanged inode and link text only authorize
                # unlinking that alias; we never traverse it to delete data.
                let spent_link = (
                    ($done | is-not-empty) and ($key | path type) == 'symlink' and not ($key | path exists)
                )
                if not $spent_link { children assert-owned $n.path $edge }
                if ($key | path type) != null and $key not-in $nodes.path {
                    error make {msg: $"missing child appeared during removal: ($key)"}
                }
            }
        }
    }
}

def check-action [node: record, done: list<any>, force: bool] {
    writable-dir ($node.path | path dirname)
    if $node.kind == 'symlink' { return false }
    if (removal-git removal-kind $node.path (children detect-kind $node.path)) != $node.kind or (($node.path | path join '.git' | path type) not-in [null 'file' 'dir']) {
        error make {msg: $"workspace kind changed: ($node.path)"}
    }
    let git = (removal-git inspect $node.path $node.kind)
    if $git != null {
        let expected = (
            $node.git
            | update members {|g| $g.members | where {|m| $m.path not-in $done } }
        )
        if $git != $expected {
            error make {msg: $"Git worktree registration changed: ($node.path)"}
        }
        if $node.kind == 'worktree' { writable-dir ($git.admin | path dirname) }
    }
    if $node.kind == 'worktree' and not $force {
        return (removal-git check-clean $node.path $node.deps $node.manifest.disposable)
    }
    false
}

def run-plan [
    entry: string
    cfg: record
    recursive: bool
    force: bool
    --worktree
    --authorizer: any
] {
    let root = (key $entry)
    if $worktree and ($root | path type) == 'symlink' {
        error make {
            msg: $"refusing worktree removal through a symlink; use the real path: ($root)"
        }
    }
    let prior = (check-receipt $root)
    let nodes = (collect-nodes $root $cfg $recursive [] [])
    let target = $nodes.0
    if $worktree and $target.kind != 'worktree' {
        error make {msg: $"refusing to remove \(not a linked git worktree\): ($root)"}
    }
    let ordered = (order-nodes $nodes $force)
    check-snapshot $ordered $cfg [] $authorizer
    for node in $ordered {
        if $node.path != $root {
            check-receipt $node.path | ignore
        }
        check-action $node [] $force | ignore
    }

    let receipt = if $prior != null or $authorizer != null or ($ordered | length) > 1 {
        hold $root ($ordered | select path id) $prior $authorizer.owner?
    }
    mut done = []
    for node in $ordered {
        let completed = $done
        try {
            let disposable = (check-action $node $completed $force)
            check-snapshot $ordered $cfg $completed $authorizer
            match $node.kind {
                'worktree' => { removal-git remove $node.path $node.git.common $node.id $disposable $force }
                'symlink' => { rm $node.path }
                _ => { rm --recursive $node.path }
            }
            if ($node.path | path exists --no-symlink) {
                error make {msg: $"entry remains after removal: ($node.path)"}
            }
        } catch {|e|
            let pending = $ordered.path | where {|p| $p not-in $completed }
            error make {
                msg: $"removal stopped: ($e.msg); completed: ($completed | to nuon); pending: ($pending | to nuon)"
            }
        }
        $done = ($done | append $node.path)
    }
    if $authorizer == null {
        try { release $receipt } catch {|e| error make {
            msg: $"removed all planned entries, but retry receipt cleanup failed: ($e.msg); completed: ($ordered.path | to nuon); pending: []"
        } }
    }
    let removed = (
        $target.manifest.edges
        | where {|e| $e.owned and ($ordered | any {|n| $n.path == $e.entry or $n.path == $e.path }) }
    )
    {
        receipt: $receipt
        result: {
            path: $root
            kind: $target.kind
            removed: true
            removed_children: ($removed | get -o path | default [])
            detached_children: (
                $target.manifest.edges
                | where {|e| $e not-in $removed }
                | get -o path
                | default []
            )
        }
    }
}

export def remove-workspace [
    entry: string
    cfg: record
    --recursive
    --force
] {
    run-plan $entry $cfg $recursive $force | get result
}

export def remove-worktree [entry: string, cfg: record, --force] {
    run-plan $entry $cfg false $force --worktree | get result | select path kind removed
}

export def remove-child [
    parent: string
    target: string
    cfg: record
    --resolved-path: any
    --delete
    --force
] {
    let dir = (key $parent)
    if ($dir | path type) != 'dir' {
        error make {
            msg: $"parent must be a real workspace directory: ($parent); use the real path"
        }
    }
    let parent_id = (identity $dir)
    let data = (snapshot $dir)
    let selected = (children find-child $dir $target --resolved-path=$resolved_path)
    let owner = {parent: $dir, raw_path: $selected.raw_path}
    let anchor = {
        path: $dir
        id: $parent_id
        manifest: $data
        owner: $owner
        selected: $selected
    }
    let spelling = (children child-entry-path $dir $selected.raw_path)
    mut receipt: any = null
    mut deleted = false
    if $delete {
        if not $selected.owned { error make {msg: $"refusing to delete non-owned child: ($selected.path)"} }
        children assert-owned $dir $selected
        let entry = (key $spelling)
        if $selected.missing != (($entry | path type) == null) {
            error make {
                msg: $"owned child changed during selection: ($selected.raw_path); retry"
            }
        }
        if ($entry | path type) != null {
            let removal = (run-plan $entry $cfg false $force --authorizer=$anchor)
            $receipt = $removal.receipt
            $deleted = true
        } else {
            $receipt = (check-receipt $entry)
            if $receipt != null and $receipt.owner != $owner {
                error make {
                    msg: $"unfinished removal at ($entry); retry the original operation"
                }
            }
        }
    } else if $selected.owned and $spelling != $dir and (contains $dir $spelling) {
        # A plain detach is also a valid retry after a failed post-delete
        # manifest write, including when a replacement must stay untouched.
        let pending = (try {
            check-ancestors $spelling
            check-receipt $spelling --detach-only
        } catch { null })
        if $pending != null and $pending.owner == $owner { $receipt = $pending }
    }
    let did_delete = $deleted
    let detached = (try {
        check-snapshot [] $cfg [] $anchor
        if $delete and ($spelling | path exists --no-symlink) {
            error make {msg: $"child entry reappeared: ($spelling); no registration detached"}
        }
        children detach-selected $dir $selected
    } catch {|e|
        if $did_delete {
            error make {msg: $"child was deleted, but registration could not be detached: ($selected.raw_path); retry the detach: ($e.msg)"}
        }
        error make {msg: $e.msg}
    })
    release $receipt
    $detached | insert deleted $did_delete
}
