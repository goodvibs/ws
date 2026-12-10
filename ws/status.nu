# Structured git status and workspace health (`doctor`) checks.

use config.nu
use children.nu
use discover.nu

def git-query [dir: path, args: list<string>]: nothing -> record {
    try {
        ^git --no-optional-locks -C $dir ...$args | complete
    } catch {|err|
        {exit_code: -1, stdout: '', stderr: $err.msg}
    }
}

export def git-status [dir: path, kind: string]: nothing -> record {
    if $kind not-in ['repo' 'worktree'] {
        return {
            branch: null
            dirty: false
            changes: 0
            ahead: 0
            behind: 0
        }
    }

    let res = (git-query $dir [status --porcelain=v2 --branch --ahead-behind])
    if $res.exit_code != 0 {
        let detail = $res.stderr | str trim
        return {
            branch: null
            dirty: null
            changes: null
            ahead: null
            behind: null
            error: $"git status failed at ($dir) \(exit ($res.exit_code)\): ($detail)"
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
            let parts = $line | str replace '# branch.ab ' '' | split row ' '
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

def status-row [role: string, rec: record]: nothing -> record {
    {
        role: $role
        name: $rec.name
        path: $rec.path
        kind: $rec.kind
        owned: ($rec.owned? | default false)
        missing: ($rec.missing? | default false)
    } | merge (git-status $rec.path $rec.kind)
}

export def workspace-status [workspace, cfg: record]: nothing -> list<record> {
    let rec = if (($workspace | describe) | str starts-with 'record') {
        $workspace
    } else {
        discover make-record $workspace $cfg
    }
    [
        (status-row self $rec)
    ] | append ($rec.children | each {|c| status-row child $c })
}

def check [
    name: string
    target: string
    ok: bool
    message: string
]: nothing -> record {
    {
        check: $name
        target: $target
        ok: $ok
        message: $message
    }
}

def git-health-error [dir: path, kind: string] {
    let inside = (git-query $dir [rev-parse --is-inside-work-tree])
    if $inside.exit_code != 0 { return ($inside.stderr | str trim) }
    if ($inside.stdout | str trim) != 'true' { return 'not inside a work tree' }
    if $kind != 'worktree' { return null }

    # A copied or manually moved .git pointer can resolve successfully while
    # the linked checkout's administrative directory still names another path.
    let result = (git-query $dir [rev-parse --absolute-git-dir])
    if $result.exit_code != 0 { return ($result.stderr | str trim) }
    let admin = $result.stdout | str replace --regex '\n\z' ''
    try {
        # A regular checkout with --separate-git-dir (and a submodule) need
        # not have a backlink; only linked worktrees use commondir.
        if not ($admin | path join commondir | path exists --no-symlink) { return null }
        let backlink = $admin | path join gitdir
        if ($backlink | path type) != 'file' { return 'missing or invalid worktree backlink' }
        let path = open --raw $backlink | str replace --regex '\n\z' ''
        if ($admin | path join $path | path expand) != ($dir | path join .git) {
            return $"worktree backlink points elsewhere: ($path)"
        }
        null
    } catch {|err| $err.msg }
}

def workspace-checks [roots: list<string>, has_git: bool]: nothing -> list<record> {
    mut checks = []
    mut pending = $roots
    mut seen = {}
    while ($pending | is-not-empty) {
        let dir = $pending | last | path expand
        $pending = ($pending | drop)
        if $dir in $seen { continue }
        $seen = ($seen | insert $dir true)

        let probe = (
            try {
                {
                    kind: (children detect-kind $dir)
                }
            } catch {|err|
                {error: $err.msg}
            }
        )
        if 'error' in $probe {
            $checks = ($checks | append (check workspace $dir false $probe.error))
            continue
        }
        # A symlink entry listed under a group need not point to a directory.
        if $probe.kind == 'missing' { continue }
        if $has_git and $probe.kind in ['worktree' 'repo'] {
            let issue = (git-health-error $dir $probe.kind)
            if $issue != null {
                $checks = (
                    $checks
                    | append (
                        (check
                            $probe.kind
                            $dir
                            false
                            $"broken ($probe.kind) .git metadata: ($issue)"
                        )
                    )
                )
            }
        }

        let manifest = (children validate-manifest $dir)
        if not $manifest.ok {
            $checks = (
                $checks
                | append (
                    (check
                        manifest
                        (children manifest-path $dir)
                        false
                        $"invalid .ws.toml: ($manifest.error)"
                    )
                )
            )
            continue
        }
        for c in (children read-children $dir) {
            let edge = $"($dir) -> ($c.raw_path)"
            if $c.owned {
                let issue = (
                    try {
                        children assert-owned $dir $c
                        null
                    } catch {|err|
                        $err.msg
                    }
                )
                if $issue != null {
                    $checks = ($checks | append (check ownership $edge false $issue))
                }
            }
            if $c.missing {
                $checks = (
                    $checks
                    | append (
                        (check
                            child
                            $edge
                            false
                            $"missing child directory: ($c.path)"
                        )
                    )
                )
            } else {
                $pending = ($pending | append $c.path)
            }
        }
    }
    $checks
}

# Unlike tolerant `list` discovery, doctor must tell a failed directory read
# from an empty group, without abandoning other configured roots.
def probe-source [kind: string, dir: path, target: string]: nothing -> record {
    try {
        let root = $dir | path expand
        if ($root | path type) != 'dir' {
            return {
                check: ((check
                    $kind
                    $target
                    false
                    $"($kind) directory missing"
                ))
                roots: []
            }
        }
        let roots = if $kind == 'group' {
            ls --full-paths $root | where type in [dir symlink] | get name
        } else { [$root] }
        {
            check: (check $kind $target true 'directory exists')
            roots: $roots
        }
    } catch {|err|
        {
            check: ((check
                $kind
                $target
                false
                $"cannot inspect directory: ($err.msg)"
            ))
            roots: []
        }
    }
}

export def run-doctor []: nothing -> list<record> {
    let result = (try { config inspect-config } catch {|err|
        {config: (config default-config), path: 'ws config', exists: false, errors: [$err.msg]}
    })
    let valid = $result.errors | is-empty
    let message = if not $valid {
        $result.errors | str join '; '
    } else if $result.exists {
        'config file valid'
    } else { 'config file not found (using empty defaults)' }
    let binary = which --all git | where type == external
    let has_git = $binary | is-not-empty
    mut checks = [
        (check config $result.path $valid $message)
        (
            check binary git $has_git (
                if $has_git {
                    $binary | first | get path
                } else {
                    'git not found on PATH'
                }
            )
        )
    ]

    let cfg = $result.config
    mut roots = []
    for row in ($cfg.groups | transpose name root) {
        let probe = (probe-source group $row.root $"($row.name) -> ($row.root)")
        $checks = ($checks | append $probe.check)
        $roots = ($roots | append $probe.roots)
    }
    for pin in $cfg.pins {
        let probe = (probe-source pin $pin $pin)
        $checks = ($checks | append $probe.check)
        $roots = ($roots | append $probe.roots)
    }
    $checks | append (workspace-checks $roots $has_git)
}
