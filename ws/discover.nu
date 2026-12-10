# Live filesystem discovery and workspace record construction.

use children.nu

# Nu expands `...` and longer all-dot components as multiple parent steps.
export def direct-name [name: string]: nothing -> bool {
    ($name | str trim | is-not-empty) and not ($name =~ '^\.+$|^~|[/\\]')
}

export def infer-group [dir: path, cfg: record]: nothing -> any {
    let parent = $dir | path expand --no-symlink | path dirname
    let matches = (
        $cfg.groups
        | transpose name root
        | where {|row| ($row.root | path split | path join) == $parent }
    )
    if ($matches | is-empty) {
        null
    } else {
        $matches | first | get name
    }
}

def dir-modified [dir: path]: nothing -> any {
    try {
        ls -D $dir | first | get modified
    } catch {
        null
    }
}

export def make-record [dir: path, cfg: record, --group: any]: nothing -> record {
    let expanded = $dir | path expand
    let resolved_group = if $group != null {
        $group
    } else {
        infer-group $dir $cfg
    }

    {
        name: ($dir | path expand --no-symlink | path basename)
        path: $expanded
        group: $resolved_group
        kind: (children detect-kind $expanded)
        modified: (dir-modified $expanded)
        children: (children read-children $expanded)
    }
}

export def create-workspace [
    name_or_path: string
    cfg: record
    --group: string
    --git
]: nothing -> record {
    let clean = $name_or_path | str trim
    if ($clean | is-empty) {
        error make {msg: 'workspace name or path cannot be empty'}
    }

    let target = if $group != null {
        if not ($group in ($cfg.groups | columns)) {
            let available = $cfg.groups | columns | str join ', '
            error make {msg: $"unknown group '($group)' (available: ($available))"}
        }
        if not (direct-name $clean) {
            error make {
                msg: $"workspace name with --group must be a simple directory name: ($clean)"
            }
        }
        ($cfg.groups | get $group) | path join $clean
    } else {
        $clean | path expand --no-symlink
    }

    if ($target | path type) != null {
        error make {msg: $"workspace path already exists: ($target)"}
    }

    mkdir $target

    if $git {
        let init_res = (^git -C $target init -b main | complete)
        if $init_res.exit_code != 0 {
            rm --recursive --force $target
            error make {msg: $"git init failed: ($init_res.stderr | str trim)"}
        }
    }

    make-record $target $cfg
}

# Keep entry identity until the caller chooses whether to deduplicate by
# destination (list) or by selected directory entry (basename resolution).
export def entries [cfg: record, --group: string]: nothing -> list<record> {
    if ($group != null) and not ($group in ($cfg.groups | columns)) {
        let available = $cfg.groups | columns | str join ', '
        error make {msg: $"unknown group '($group)' (available: ($available))"}
    }

    let group_rows = if $group != null {
        [
            {
                name: $group
                root: ($cfg.groups | get $group)
            }
        ]
    } else {
        $cfg.groups | transpose name root
    }

    let grouped = ($group_rows | each {|g|
        if ($g.root | path expand | path type) != 'dir' { return [] }
        try {
            ls --short-names $g.root
            | where type in ['dir' 'symlink']
            | each {|e| {entry: ($g.root | path join $e.name), name: $e.name, group: $g.name} }
        } catch { [] }
    } | flatten)
    let pins = if $group == null {
        $cfg.pins | each {|p| {entry: $p, name: ($p | path basename), group: (infer-group $p $cfg)} }
    } else {
        []
    }
    $grouped | append $pins | uniq-by entry
}

export def list-workspaces [cfg: record, --group: string, --kind: string]: nothing -> list<record> {
    if ($kind != null) and not ($kind in ['default' 'repo' 'worktree']) {
        error make {msg: $"invalid kind '($kind)' (expected: default, repo, worktree)"}
    }
    entries $cfg --group=$group
    | insert path {|e| $e.entry | path expand }
    | where {|e| ($e.path | path type) == 'dir' }
    | uniq-by path
    | each {|e| make-record $e.entry $cfg --group=$e.group }
    | where {|r| $kind == null or $r.kind == $kind }
    | sort-by {|r| [($r.name | str lowercase) $r.path] }
}
