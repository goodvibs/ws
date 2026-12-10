# Read-only inspection for the removal planner. Keep NUL-framed Git paths intact.
use removal-identity.nu [identity check-ancestors]

def git-read [dir: string, ...args: string] {
    let r = (^git --no-optional-locks -C $dir ...$args | complete)
    if $r.exit_code != 0 {
        error make {msg: $"could not inspect Git state at ($dir): ($r.stderr | str trim)"}
    }
    $r.stdout
}

def git-path [dir: string, arg: string] {
    git-read $dir rev-parse '--path-format=absolute' $arg
    | str replace --regex '\n\z' ''
    | path expand --strict
}

def registrations [dir: string] {
    git-read $dir worktree list '--porcelain' '-z'
    | split row "\u{0}\u{0}"
    | where { is-not-empty }
    | each {|block|
        let fields = $block | split row "\u{0}"
        let first = $fields | first
        if not ($first | str starts-with 'worktree /') {
            error make {msg: $"invalid Git worktree registration at ($dir)"}
        }
        {
            path: ($first | str substring 9.. | path expand)
            locked: ($fields | any {|s| $s == 'locked' or ($s | str starts-with 'locked ') })
            prunable: ($fields | any {|s| $s == 'prunable' or ($s | str starts-with 'prunable ') })
        }
    }
}

export def removal-kind [dir: string, workspace_kind: string] {
    if $workspace_kind != 'default' { return $workspace_kind }
    if (($dir | path join HEAD | path type) == 'file'
        and ($dir | path join objects | path type) == 'dir'
        and ($dir | path join refs | path type) == 'dir') {
        if (git-read $dir rev-parse '--is-bare-repository') == "true\n" { return 'repo' }
        error make {msg: $"refusing to remove a Git administrative directory: ($dir)"}
    }
    'default'
}

export def inspect [dir: string, kind: string] {
    if $kind not-in ['repo' 'worktree'] { return null }
    let common = (git-path $dir '--git-common-dir')
    let admin = (git-path $dir '--absolute-git-dir')
    let bare = ($kind == 'repo' and $common == $dir)
    let top = if $bare { $dir } else { git-path $dir '--show-toplevel' }
    let members = (registrations $common)
    let own = $members | where path == $dir
    if $dir != $top or ($own | length) != 1 {
        error make {msg: $"not a registered Git ($kind): ($dir)"}
    }
    if $kind == 'worktree' {
        if $admin == $common or ($admin | path dirname) != ($common | path join 'worktrees') {
            error make {msg: $"not a linked git worktree: ($dir)"}
        }
        let back = open --raw ($admin | path join 'gitdir') | str replace --regex '\n\z' ''
        if ($admin | path join $back | path expand --strict) != ($dir | path join '.git') {
            error make {msg: $"broken Git worktree backlink: ($dir)"}
        }
        if $own.0.locked or $own.0.prunable {
            error make {msg: $"locked or prunable worktree cannot be removed: ($dir)"}
        }
    } else if (not $bare and $common != ($dir | path join '.git')) or $admin != $common {
        error make {msg: $"unexpected Git common directory for main repository: ($dir)"}
    }
    {
        common: $common
        admin: $admin
        common_id: (identity $common)
        admin_id: (identity $admin)
        members: $members
    }
}

def covered [p: string, roots: list<any>] {
    let parts = $p | path split
    $roots | any {|root|
        let prefix = $root | path split
        ($parts | take ($prefix | length)) == $prefix
    }
}

# Only untracked entries inside an actual child action may disappear as a side
# effect of that action. Even currently clean tracked files there would become
# deletions in the index's worktree, so catch those *before* removing the child.
export def check-clean [dir: string, roots: list<any>, disposable: bool] {
    let index = (
        git-read $dir ls-files '--stage' '-z'
        | split row "\u{0}"
        | where { is-not-empty }
    )
    for row in $index {
        let name = $row | split row --number 2 "\t" | last
        if ($row | str starts-with '160000 ') {
            error make {msg: $"worktree contains a submodule; use --force: ($dir)"}
        }
        if (covered ($dir | path join $name) $roots) {
            error make {
                msg: $"child removal would dirty tracked files in worktree: ($dir)"
            }
        }
    }
    let changes = (git-read $dir '-c' core.fsmonitor=false status '--porcelain=v1' '-z' '--no-renames' '--untracked-files=all' '--ignore-submodules=none'
        | split row "\u{0}" | where { is-not-empty })
    mut move_manifest = false
    for row in $changes {
        if $row == '?? .ws.toml' and $disposable {
            $move_manifest = true
        } else if not (($row | str starts-with '?? ') and (covered ($dir | path join ($row | str substring 3..)) $roots)) {
            error make {
                msg: $"refusing to remove dirty worktree without --force: ($dir) \(($row)\)"
            }
        }
    }
    $move_manifest
}

# Don't upgrade to --force just to ignore a disposable manifest. Let Git do its
# own last clean check; preserve the original file (including mode) on failure.
export def remove [
    dir: string
    common: string
    dir_id: record
    move_manifest: bool
    force: bool
] {
    let manifest = $dir | path join '.ws.toml'
    let hold = if $move_manifest {
        mktemp -d --tmpdir-path ($dir | path dirname) '.ws-manifest-XXXXXXXX'
    }
    if $hold != null {
        try {
            mv $manifest $hold
        } catch {|e|
            rm $hold
            error make {msg: $e.msg}
        }
    }
    let args = if $force { ['--force'] } else { [] }
    let failure = (try {
        let r = (^git -C $common worktree remove ...$args -- $dir | complete)
        if $r.exit_code != 0 { $r.stderr | str trim } else { null }
    } catch {|e| $e.msg })
    if $failure != null {
        if $hold != null {
            let original_dir = (
                try {
                    check-ancestors $dir
                    (identity $dir) == $dir_id
                } catch {
                    false
                }
            )
            if not $original_dir or ($manifest | path exists --no-symlink) {
                error make {
                    msg: $"git worktree remove failed: ($failure); original manifest preserved in ($hold)"
                }
            }
            mv --no-clobber ($hold | path join '.ws.toml') $manifest
            if (($hold | path join '.ws.toml') | path exists --no-symlink) {
                error make {
                    msg: $"git worktree remove failed: ($failure); original manifest preserved in ($hold)"
                }
            }
            rm $hold
        }
        error make {msg: $"git worktree remove failed for ($dir): ($failure)"}
    }
    if $hold != null {
        rm ($hold | path join '.ws.toml')
        rm $hold
    }
}
