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
    let external_dir = ($tmp | path join 'external-linked')
    let cfg_path = ($tmp | path join 'config.toml')

    mkdir $work_dir $personal_dir $pinned_dir $external_dir
    mkdir ($work_dir | path join '.hidden-dir')
    ^ln -s $external_dir ($personal_dir | path join 'linked-ws')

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
        # 1. Create workspaces (default + git repo) & verify discovery (including symlinks)
        let plain = (ws create 'notes' --group personal)
        assert equal $plain.kind 'default'
        assert equal $plain.group 'personal'

        # Reject path escape / nested paths with --group
        assert-fails 'create --group traversal' { ws create '../escape' --group personal }
        assert-fails 'create --group nested' { ws create 'a/b' --group personal }
        assert-fails 'create --group abs' { ws create '/tmp/ws-escape' --group personal }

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
        assert ('linked-ws' in $names)
        assert (not ('.hidden-dir' in $names))

        let only_repos = (ws list --group work --kind repo)
        assert equal ($only_repos | get name | sort) ['alpha' 'backend']

        # 2. Target resolution: explicit path, group/name, unique basename, symlink, PWD fallback, shadowing guard
        assert equal (ws path 'notes') ($personal_dir | path join 'notes')
        assert equal (ws path 'work/shared') ($work_dir | path join 'shared')
        assert equal (ws path 'personal/shared') ($personal_dir | path join 'shared')
        assert equal (ws path 'linked-ws') $external_dir
        assert equal (ws path 'personal/linked-ws') $external_dir
        assert-fails 'ambiguous basename' { ws path 'shared' }
        assert-fails 'missing target' { ws path 'does-not-exist' }
        assert-fails 'unknown group target' { ws path 'wrok/backend' }
        assert-fails 'path both target and --pick' { ws path 'notes' --pick }

        # Local $PWD subdirectories must NOT shadow configured workspaces or group/name,
        # while explicit ./ and non-colliding local subdirectories still resolve.
        let scratch = ($tmp | path join 'scratch')
        mkdir ($scratch | path join 'notes') ($scratch | path join 'work' 'shared') ($scratch | path join 'local-only')
        do {
            cd $scratch
            assert equal (ws path) $scratch
            assert equal (ws path 'notes') ($personal_dir | path join 'notes')
            assert equal (ws path 'work/shared') ($work_dir | path join 'shared')
            assert equal (ws path './notes') ($scratch | path join 'notes')
            assert equal (ws path 'local-only') ($scratch | path join 'local-only')
        }

        # 3. Worktree add with .worktreeinclude (including traversal guard + directory merge without nesting)
        let backend_path = ($work_dir | path join 'backend')
        mkdir ($backend_path | path join '.cursor')
        '{"tracked": true}' | save ($backend_path | path join '.cursor' 'tracked.json')
        ".env.local\n.worktreeinclude\n.cursor/local.json\n" | save ($backend_path | path join '.gitignore')
        ^git -C $backend_path add '.gitignore' '.cursor/tracked.json'
        ^git -C $backend_path commit -m 'ignore local env and track cursor dir' | ignore
        'SECRET=123' | save ($backend_path | path join '.env.local')
        '{"local": true}' | save ($backend_path | path join '.cursor' 'local.json')
        ".env.local\n.cursor\n../escape\n/etc/passwd\n" | save ($backend_path | path join '.worktreeinclude')

        let wt = (ws worktree add 'feat/test-branch' --repo 'work/backend')
        assert equal $wt.kind 'worktree'
        assert equal ($wt.path | path basename) 'backend--feat-test-branch'
        assert (($wt.path | path join '.env.local') | path exists)
        assert (($wt.path | path join '.cursor' 'tracked.json') | path exists)
        assert (($wt.path | path join '.cursor' 'local.json') | path exists)
        assert (not (($wt.path | path join '.cursor' '.cursor') | path exists))

        # Reject --base on existing branch and combining --dest with --parent
        assert-fails 'worktree add --base on existing branch' {
            ws worktree add 'feat/test-branch' --repo 'work/backend' --base main
        }
        assert-fails 'worktree add --dest and --parent' {
            ws worktree add 'feat/conflict' --repo 'work/backend' --dest ($tmp | path join 'wt-conflict') --parent 'personal/notes'
        }

        # Non-origin remote branch checkout + bare-repo worktree removal
        let bare_remote = ($tmp | path join 'upstream.git')
        ^git init --bare -b main $bare_remote | ignore
        let seed = ($tmp | path join 'seed-upstream')
        ^git clone $bare_remote $seed | ignore
        ^git -C $seed config user.name 'Test User'
        ^git -C $seed config user.email 'test@example.com'
        'seed' | save ($seed | path join 'README.md')
        ^git -C $seed add .
        ^git -C $seed commit -m 'init' | ignore
        ^git -C $seed push origin main | ignore
        ^git -C $seed checkout -b 'feat/from-upstream' | ignore
        'from upstream' | save ($seed | path join 'up.txt')
        ^git -C $seed add .
        ^git -C $seed commit -m 'upstream branch' | ignore
        ^git -C $seed push origin 'feat/from-upstream' | ignore

        let up_repo = ($work_dir | path join 'uprepo')
        ^git clone --origin upstream $bare_remote $up_repo | ignore
        let up_wt = (ws worktree add 'feat/from-upstream' --repo 'work/uprepo')
        assert (($up_wt.path | path join 'up.txt') | path exists)
        ws worktree rm $up_wt.path | ignore

        let bare_wt = ($tmp | path join 'bare-wt')
        ^git -C $bare_remote worktree add $bare_wt main | ignore
        let bare_rm = (ws worktree rm $bare_wt)
        assert equal $bare_rm.removed true
        assert (not ($bare_wt | path exists))

        # 4. Multi-repo workspace with explicit owned + non-owned children & extra .ws.toml keys preserved
        let feature_ws = (ws create 'dai-100' --group work)
        "owner = 'team-a'\n" | save ($feature_ws.path | path join '.ws.toml')

        let child_wt = (ws worktree add 'feat/dai-100' --repo 'work/backend' --parent 'work/dai-100')
        assert equal $child_wt.path ($feature_ws.path | path join 'backend')

        let attached = (ws child add 'notes' --parent 'work/dai-100')
        assert equal $attached.owned false
        assert equal ((open ($feature_ws.path | path join '.ws.toml')).owner) 'team-a'

        let info = (ws info 'work/dai-100')
        assert equal ($info.children | length) 2

        # 5. ws exec: single workspace, piped table aggregation, status -> --children, flat piped --children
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

        # Piping ws status (which lacks a children column) into ws exec --children
        let status_pipe_res = (
            ws status 'work/dai-100'
            | where role == 'self'
            | ws exec --children {|w| $w.name }
        )
        assert equal ($status_pipe_res | sort) ['backend' 'notes']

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
        # - Refuses removing git repo with active linked worktrees even WITH --force
        assert-fails 'rm repo with active worktrees --force' { ws rm 'work/backend' --force }

        # - Refuses deleting non-owned child AND leaves .ws.toml untouched
        assert-fails 'child rm --delete non-owned' { ws child rm 'notes' --parent 'work/dai-100' --delete }
        assert equal ((ws info 'work/dai-100').children | length) 2

        # - Supports group/name target in child rm and preserves extra .ws.toml keys
        ws child rm 'personal/notes' --parent 'work/dai-100' | ignore
        assert equal ((ws info 'work/dai-100').children | length) 1
        assert equal ((open ($feature_ws.path | path join '.ws.toml')).owner) 'team-a'
        ws child add 'personal/notes' --parent 'work/dai-100' | ignore

        # - Missing owned child with --delete detaches and reports deleted: false
        let gone_dir = (ws create 'ephemeral' --group personal)
        ws child add 'personal/ephemeral' --parent 'work/dai-100' --owned | ignore
        rm --recursive --force $gone_dir.path
        let gone_rm = (ws child rm 'ephemeral' --parent 'work/dai-100' --delete)
        assert equal $gone_rm.deleted false
        assert equal ((ws info 'work/dai-100').children | length) 2

        # - Recursive pre-flight validates dirty target worktree BEFORE touching owned children
        let owned_sub = (ws create 'sub-owned' --group personal)
        ws child add 'personal/sub-owned' --parent $wt.path --owned | ignore
        'dirty target' | save ($wt.path | path join 'dirty-target.txt')
        assert-fails 'rm dirty target worktree --recursive' { ws rm $wt.path --recursive }
        assert ($owned_sub.path | path exists)
        assert equal ((ws info $wt.path).children | length) 1
        rm ($wt.path | path join 'dirty-target.txt')
        ws rm $wt.path --recursive | ignore
        assert (not ($wt.path | path exists))
        assert (not ($owned_sub.path | path exists))

        # Clean dirty file and remove parent recursively
        rm ($child_wt.path | path join 'dirty.txt')
        let rm_res = (ws rm 'work/dai-100' --recursive)
        assert equal $rm_res.removed true
        assert (not ($feature_ws.path | path exists))
        assert (not ($child_wt.path | path exists))
        assert (($personal_dir | path join 'notes') | path exists)

        # 8. Malformed .ws.toml must not crash list/path/doctor and must be reported by doctor
        let broken_ws = (ws create 'broken-manifest' --group personal)
        "this is = [not valid toml" | save ($broken_ws.path | path join '.ws.toml')
        assert ('broken-manifest' in (ws list | get name))
        assert equal (ws path 'broken-manifest') $broken_ws.path
        let doc = (ws doctor)
        assert (($doc | where check == 'binary' | first | get ok))
        let bad_manifest = ($doc | where check == 'manifest')
        assert equal ($bad_manifest | length) 1
        assert equal ($bad_manifest | first | get ok) false

        # 9. bin/ws CLI --json round-trip and default-PWD `bin/ws path`
        let bin_ws = ($env.FILE_PWD | path expand | path dirname | path join 'bin' 'ws')
        let cli_json = (^$bin_ws list --group personal --json | from json)
        assert ('notes' in ($cli_json | get name))
        do {
            cd $plain.path
            assert equal (^$bin_ws path | str trim) $plain.path
        }
    }

    rm --recursive --force $tmp
    print 'All ws tests passed!'
}
