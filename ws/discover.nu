# Live filesystem discovery and workspace record construction.

use children.nu

export def infer-group [dir: path, cfg: record]: nothing -> any {
    let parent = ($dir | path expand | path dirname)
    let matches = (
        $cfg.groups
        | transpose name root
        | where {|row| $row.root == $parent }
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

export def make-record [
    dir: path
    cfg: record
    --group: any
]: nothing -> record {
    let expanded = ($dir | path expand)
    let resolved_group = if ($group != null) {
        $group
    } else {
        infer-group $expanded $cfg
    }

    {
        name: ($expanded | path basename)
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
    let clean = ($name_or_path | str trim)
    if ($clean | is-empty) {
        error make { msg: 'workspace name or path cannot be empty' }
    }

    let target = if ($group | is-not-empty) {
        if not ($group in ($cfg.groups | columns)) {
            let available = ($cfg.groups | columns | str join ', ')
            error make { msg: $"unknown group '($group)' (available: ($available))" }
        }
        let invalid_name = (
            ($clean | str starts-with '/')
            or ($clean | str starts-with '~')
            or ($clean | str contains '/')
            or ($clean | str contains '\')
            or $clean == '.'
            or $clean == '..'
        )
        if $invalid_name {
            error make { msg: $"workspace name with --group must be a simple directory name: ($clean)" }
        }
        ($cfg.groups | get $group) | path join $clean | path expand
    } else {
        $clean | path expand
    }

    if ($target | path exists) {
        error make { msg: $"workspace path already exists: ($target)" }
    }

    mkdir $target

    if $git {
        let init_res = (^git -C $target init -b main | complete)
        if $init_res.exit_code != 0 {
            rm --recursive --force $target
            error make { msg: $"git init failed: ($init_res.stderr | str trim)" }
        }
    }

    make-record $target $cfg
}

export def list-workspaces [
    cfg: record
    --group: string
    --kind: string
]: nothing -> list<record> {
    if ($group | is-not-empty) and not ($group in ($cfg.groups | columns)) {
        let available = ($cfg.groups | columns | str join ', ')
        error make { msg: $"unknown group '($group)' (available: ($available))" }
    }

    if ($kind | is-not-empty) and not ($kind in ['default' 'repo' 'worktree']) {
        error make { msg: $"invalid kind '($kind)' (expected: default, repo, worktree)" }
    }

    let group_rows = if ($group | is-not-empty) {
        [{ name: $group, root: ($cfg.groups | get $group) }]
    } else {
        $cfg.groups | transpose name root
    }

    mut records = []
    mut seen = {}

    for g in $group_rows {
        if ($g.root | path type) != 'dir' {
            continue
        }

        let entries = (
            try {
                ls --full-paths $g.root | where {|e| $e.type in ['dir' 'symlink'] }
            } catch {
                []
            }
        )

        for entry in $entries {
            let p = ($entry.name | path expand)
            if ($p | path type) != 'dir' or ($p in $seen) {
                continue
            }
            $seen = ($seen | insert $p true)
            let rec = {
                name: ($entry.name | path basename)
                path: $p
                group: $g.name
                kind: (children detect-kind $p)
                modified: $entry.modified
                children: (children read-children $p)
            }
            $records = ($records | append $rec)
        }
    }

    if ($group | is-empty) {
        for pin in $cfg.pins {
            let p = ($pin | path expand)
            if ($p | path type) != 'dir' or ($p in $seen) {
                continue
            }
            $seen = ($seen | insert $p true)
            $records = ($records | append (make-record $p $cfg))
        }
    }

    let filtered = if ($kind | is-not-empty) {
        $records | where {|r| $r.kind == $kind }
    } else {
        $records
    }

    $filtered | sort-by {|r| [($r.name | str lowercase) $r.path] }
}
