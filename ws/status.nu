# Structured git status and workspace health (`doctor`) checks.

use config.nu
use children.nu
use discover.nu

export def git-status [dir: path, kind: string]: nothing -> record {
    if ($kind not-in ['repo' 'worktree']) or (($dir | path type) != 'dir') {
        return {
            branch: null
            dirty: false
            changes: 0
            ahead: 0
            behind: 0
        }
    }

    let res = (^git -C $dir status --porcelain=v2 --branch | complete)
    if $res.exit_code != 0 {
        return {
            branch: null
            dirty: false
            changes: 0
            ahead: 0
            behind: 0
        }
    }

    mut branch: any = null
    mut ahead = 0
    mut behind = 0
    mut changes = 0

    for line in ($res.stdout | lines) {
        if ($line | str starts-with '# branch.head ') {
            $branch = ($line | str replace '# branch.head ' '' | str trim)
        } else if ($line | str starts-with '# branch.ab ') {
            let parts = ($line | str replace '# branch.ab ' '' | split row ' ')
            if ($parts | length) >= 2 {
                $ahead = ($parts.0 | str replace '+' '' | into int)
                $behind = ($parts.1 | str replace '-' '' | into int)
            }
        } else if not ($line | str starts-with '#') and (($line | str trim) != '') {
            $changes = $changes + 1
        }
    }

    {
        branch: $branch
        dirty: ($changes > 0)
        changes: $changes
        ahead: $ahead
        behind: $behind
    }
}

export def workspace-status [dir: path, cfg: record]: nothing -> list<record> {
    let rec = (discover make-record $dir $cfg)
    let self_git = (git-status $rec.path $rec.kind)

    let self_row = {
        role: 'self'
        name: $rec.name
        path: $rec.path
        kind: $rec.kind
        owned: false
        missing: false
        branch: $self_git.branch
        dirty: $self_git.dirty
        changes: $self_git.changes
        ahead: $self_git.ahead
        behind: $self_git.behind
    }

    let child_rows = (
        $rec.children | each {|c|
            let cg = (git-status $c.path $c.kind)
            {
                role: 'child'
                name: $c.name
                path: $c.path
                kind: $c.kind
                owned: $c.owned
                missing: $c.missing
                branch: $cg.branch
                dirty: $cg.dirty
                changes: $cg.changes
                ahead: $cg.ahead
                behind: $cg.behind
            }
        }
    )

    [$self_row] | append $child_rows
}

export def run-doctor [cfg: record]: nothing -> list<record> {
    mut checks = []

    let cfg_path = (config config-path)
    $checks = ($checks | append {
        check: 'config'
        target: $cfg_path
        ok: ($cfg_path | path exists)
        message: (if ($cfg_path | path exists) { 'config file found' } else { 'config file not found (using empty defaults)' })
    })

    let git_path = (which git)
    $checks = ($checks | append {
        check: 'binary'
        target: 'git'
        ok: ($git_path | is-not-empty)
        message: (if ($git_path | is-not-empty) { $git_path | first | get path } else { 'git not found on PATH' })
    })

    for row in ($cfg.groups | transpose name root) {
        let ok = (($row.root | path type) == 'dir')
        $checks = ($checks | append {
            check: 'group'
            target: $"($row.name) -> ($row.root)"
            ok: $ok
            message: (if $ok { 'directory exists' } else { 'group directory missing' })
        })
    }

    for pin in $cfg.pins {
        let ok = (($pin | path type) == 'dir')
        $checks = ($checks | append {
            check: 'pin'
            target: $pin
            ok: $ok
            message: (if $ok { 'directory exists' } else { 'pinned directory missing' })
        })
    }

    let workspaces = (discover list-workspaces $cfg)
    for w in $workspaces {
        let manifest_check = (children validate-manifest $w.path)
        if not $manifest_check.ok {
            $checks = ($checks | append {
                check: 'manifest'
                target: (children manifest-path $w.path)
                ok: false
                message: $"invalid .ws.toml: ($manifest_check.error)"
            })
        }

        for c in $w.children {
            if $c.missing {
                $checks = ($checks | append {
                    check: 'child'
                    target: $"($w.path) -> ($c.raw_path)"
                    ok: false
                    message: $"missing child directory: ($c.path)"
                })
            }
        }

        if $w.kind == 'worktree' {
            let valid = ((^git -C $w.path rev-parse --is-inside-work-tree | complete).exit_code == 0)
            if not $valid {
                $checks = ($checks | append {
                    check: 'worktree'
                    target: $w.path
                    ok: false
                    message: 'broken worktree .git pointer'
                })
            }
        }
    }

    $checks
}
