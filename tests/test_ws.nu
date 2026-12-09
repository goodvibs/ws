#!/usr/bin/env nu

# End-to-end test suite for the `ws` Nushell module and `bin/ws` CLI.

use std/assert
use ../ws

def make-git-repo [dir: path] {
    mkdir $dir
    ^git -C $dir init -b main | ignore
    ^git -C $dir config user.name 'Test User'
    ^git -C $dir config user.email 'test@example.com'
    'hello' | save ($dir | path join 'README.md')
    ^git -C $dir add .
    ^git -C $dir commit -m 'init' | ignore
}

def assert-fails [label: string, block: closure] {
    let failed = (try { do $block; false } catch { true })
    assert $failed $"expected failure: ($label)"
}

def main [] {
    let tmp = (mktemp -d | path expand)
    let work_dir = ($tmp | path join 'work')
    let personal_dir = ($tmp | path join 'personal')
    let pinned_dir = ($tmp | path join 'pinned-proj')
    let cfg_path = ($tmp | path join 'config.toml')

    mkdir $work_dir $personal_dir $pinned_dir
    mkdir ($work_dir | path join '.hidden-dir')

    {
        groups: {
            work: $work_dir
            personal: $personal_dir
        }
        pins: [$pinned_dir]
        worktree: {
            separator: '--'
            include_file: '.worktreeinclude'
        }
    } | to toml | save --force $cfg_path

    with-env { WS_CONFIG: $cfg_path } {
        # 1. Create workspaces (default + git repo) & verify discovery
        let plain = (ws create 'notes' --group personal)
        assert equal $plain.kind 'default'
        assert equal $plain.group 'personal'

        let repo_a = (ws create 'alpha' --group work --git)
        assert equal $repo_a.kind 'repo'
        assert equal $repo_a.group 'work'
        make-git-repo ($work_dir | path join 'backend')

        # Duplicate basename across groups to test ambiguity handling
        ws create 'shared' --group work | ignore
        ws create 'shared' --group personal | ignore

        let all = (ws list)
        let names = ($all | get name)
        assert ('notes' in $names)
        assert ('alpha' in $names)
        assert ('backend' in $names)
        assert ('pinned-proj' in $names)
        assert (not ('.hidden-dir' in $names))

        let only_repos = (ws list --group work --kind repo)
        assert equal ($only_repos | get name | sort) ['alpha' 'backend']

        # 2. Target resolution: explicit path, group/name, unique basename, ambiguous basename
        assert equal (ws path 'notes') ($personal_dir | path join 'notes')
        assert equal (ws path 'work/shared') ($work_dir | path join 'shared')
        assert equal (ws path 'personal/shared') ($personal_dir | path join 'shared')
        assert-fails 'ambiguous basename' { ws path 'shared' }
        assert-fails 'missing target' { ws path 'does-not-exist' }

        # 3. Worktree add with .worktreeinclude (including traversal guard)
        let backend_path = ($work_dir | path join 'backend')
        ".env.local\n.worktreeinclude\n" | save ($backend_path | path join '.gitignore')
        ^git -C $backend_path add '.gitignore'
        ^git -C $backend_path commit -m 'ignore local env' | ignore
        'SECRET=123' | save ($backend_path | path join '.env.local')
        ".env.local\n../escape\n/etc/passwd\n" | save ($backend_path | path join '.worktreeinclude')

        let wt = (ws worktree add 'feat/test-branch' --repo 'work/backend')
        assert equal $wt.kind 'worktree'
        assert equal ($wt.path | path basename) 'backend--feat-test-branch'
        assert (($wt.path | path join '.env.local') | path exists)

        # 4. Multi-repo workspace with explicit owned + non-owned children
        let feature_ws = (ws create 'dai-100' --group work)
        let child_wt = (ws worktree add 'feat/dai-100' --repo 'work/backend' --parent 'work/dai-100')
        assert equal $child_wt.path ($feature_ws.path | path join 'backend')

        let attached = (ws child add 'notes' --parent 'work/dai-100')
        assert equal $attached.owned false

        let info = (ws info 'work/dai-100')
        assert equal ($info.children | length) 2

        # 5. ws exec: single workspace, piped table aggregation, and --children fan-out
        let single_res = (ws exec {|w| { name: $w.name, cwd: $env.PWD } } 'work/backend')
        assert equal $single_res.name 'backend'
        assert equal $single_res.cwd $backend_path

        let piped_res = (
            ws list --group work
            | where kind == 'worktree'
            | ws exec {|w| { name: $w.name, branch: (^git branch --show-current | str trim) } }
        )
        assert equal ($piped_res | length) 1
        assert equal ($piped_res | first | get branch) 'feat/test-branch'

        let child_res = (ws exec --children {|w| $w.name } 'work/dai-100')
        assert equal ($child_res | sort) ['backend' 'notes']

        # 6. ws status
        'dirty change' | save ($child_wt.path | path join 'dirty.txt')
        let st = (ws status 'work/dai-100')
        let child_backend_st = ($st | where role == 'child' and name == 'backend' | first)
        assert equal $child_backend_st.dirty true
        assert equal $child_backend_st.branch 'feat/dai-100'

        # 7. Removal guardrails
        # - Refuses removing workspace with children without --recursive
        assert-fails 'rm parent without recursive' { ws rm 'work/dai-100' }
        # - Refuses removing dirty owned child worktree without --force
        assert-fails 'rm parent with dirty owned worktree' { ws rm 'work/dai-100' --recursive }
        # - Refuses removing git repo without --force
        assert-fails 'rm repo without force' { ws rm 'work/backend' }
        # - Refuses deleting non-owned child
        assert-fails 'child rm --delete non-owned' { ws child rm 'notes' --parent 'work/dai-100' --delete }
        # Re-attach notes so we can test recursive detach preserves non-owned child on disk
        ws child add 'notes' --parent 'work/dai-100' | ignore

        # Clean dirty file and remove parent recursively
        rm ($child_wt.path | path join 'dirty.txt')
        let rm_res = (ws rm 'work/dai-100' --recursive)
        assert equal $rm_res.removed true
        assert (not ($feature_ws.path | path exists))
        assert (not ($child_wt.path | path exists))
        assert (($personal_dir | path join 'notes') | path exists)

        # Clean worktree rm
        let wt_rm = (ws worktree rm $wt.path)
        assert equal $wt_rm.removed true
        assert (not ($wt.path | path exists))

        # 8. bin/ws CLI --json round-trip
        let bin_ws = ($env.FILE_PWD | path expand | path dirname | path join 'bin' 'ws')
        let cli_json = (^$bin_ws list --group personal --json | from json)
        assert (('notes' in ($cli_json | get name)))

        let doc = (ws doctor)
        assert (($doc | where check == 'binary' | first | get ok))
    }

    rm --recursive --force $tmp
    print 'All ws tests passed!'
}
