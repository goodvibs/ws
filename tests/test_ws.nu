#!/usr/bin/env nu

# End-to-end test suite for the `ws` Nushell module and `bin/ws` CLI.

use std/assert
use ../ws
use fixture.nu isolated
use manifest.nu
use removal.nu
use worktree_add.nu
use diagnostics.nu
use interfaces.nu

def --wrapped git-ok [...args: string] {
    let result = (^git ...$args | complete)
    assert equal $result.exit_code 0 $"git ($args | str join ' '): ($result.stderr)"
    $result.stdout
}

def make-git-repo [dir: path] {
    mkdir $dir
    git-ok -C $dir init -b main | ignore
    'hello' | save ($dir | path join 'README.md')
    git-ok -C $dir add .
    git-ok -C $dir commit -m 'init' | ignore
}

def assert-error [pattern: string, block: closure] {
    let msg = (
        try {
            do $block | ignore
            null
        } catch {|err|
            $err.msg
        }
    )
    assert ($msg != null) $"expected a diagnostic matching: ($pattern)"
    assert ($msg =~ $pattern) $"expected '($pattern)' in: ($msg)"
}

# Baseline groups share only their layout, never their filesystem state.
def configure [] {
    mkdir work personal pinned-proj ($env.WS_CONFIG | path dirname)
    {
        groups: {
            work: ($env.PWD | path join work)
            personal: ($env.PWD | path join personal)
        }
        pins: [
            ($env.PWD | path join pinned-proj)
        ]
        worktree: {separator: '--', include_file: '.worktreeinclude'}
    } | to toml | save $env.WS_CONFIG
}

def main [] {
    let bin_ws = (
        $env.FILE_PWD
        | path expand
        | path dirname
        | path join bin ws
    )
    isolated 'discovery, resolution, doctor and CLI' {
        configure
        let tmp = $env.PWD
        let work_dir = $tmp | path join work
        let personal_dir = $tmp | path join personal
        let external_dir = $tmp | path join external-linked
        mkdir $external_dir ($work_dir | path join '.hidden-dir')
        ^ln -s $external_dir ($personal_dir | path join 'linked-ws')
        let plain = (ws create 'notes' --group personal)
        assert equal $plain.kind 'default'
        assert equal $plain.group 'personal'

        # Reject path escape / nested paths with --group
        let bad_name = 'simple directory name'
        assert-error $bad_name { ws create '../escape' --group personal }
        assert not ($tmp | path join escape | path exists)
        assert-error $bad_name { ws create 'a/b' --group personal }
        assert not ($personal_dir | path join a | path exists)
        let absolute_escape = $tmp | path join absolute-escape
        assert-error $bad_name { ws create $absolute_escape --group personal }
        assert not ($absolute_escape | path exists)

        let repo_a = (ws create 'alpha' --group work --git)
        assert equal $repo_a.kind 'repo'
        assert equal $repo_a.group 'work'
        make-git-repo ($work_dir | path join 'backend')

        # Duplicate basename across groups to test ambiguity handling
        ws create 'shared' --group work | ignore
        ws create 'shared' --group personal | ignore

        let all = (ws list)
        let names = $all | get name
        assert ('notes' in $names)
        assert ('alpha' in $names)
        assert ('backend' in $names)
        assert ('pinned-proj' in $names)
        assert ('linked-ws' in $names)
        assert (not ('.hidden-dir' in $names))

        let only_repos = (ws list --group work --kind repo)
        assert equal ($only_repos | get name | sort) ['alpha' 'backend']

        assert equal (ws path 'notes') ($personal_dir | path join 'notes')
        assert equal (ws path 'work/shared') ($work_dir | path join 'shared')
        assert equal (ws path 'personal/shared') ($personal_dir | path join 'shared')
        assert equal (ws path 'linked-ws') $external_dir
        assert equal (ws path 'personal/linked-ws') $external_dir
        assert-error "ambiguous workspace 'shared'" { ws path 'shared' }
        assert-error 'not found.*does-not-exist' { ws path 'does-not-exist' }
        assert-error '(not found|unknown group).*wrok' { ws path 'wrok/backend' }
        assert-error 'target and --pick' { ws path 'notes' --pick }

        # Local $PWD subdirectories must NOT shadow configured workspaces or group/name,
        # while explicit ./ and non-colliding local subdirectories still resolve.
        let scratch = $tmp | path join 'scratch'
        mkdir ($scratch | path join 'notes') ($scratch | path join 'work' 'shared') ($scratch | path join 'local-only')
        do {
            cd $scratch
            assert equal (ws path) $scratch
            assert equal (ws path 'notes') ($personal_dir | path join 'notes')
            assert equal (ws path 'work/shared') ($work_dir | path join 'shared')
            assert equal (ws path './notes') ($scratch | path join 'notes')
            assert equal (ws path 'local-only') ($scratch | path join 'local-only')
        }

        let broken_ws = (ws create 'broken-manifest' --group personal)
        let manifest = $broken_ws.path | path join '.ws.toml'
        let bad_toml = 'this is = [not valid toml'
        $bad_toml | save $manifest
        assert ('broken-manifest' in (ws list | get name))
        assert equal (ws path 'broken-manifest') $broken_ws.path
        let doc = (ws doctor)
        assert ($doc | where check == 'binary' | first | get ok)
        let bad_manifest = $doc | where check == 'manifest' and ok == false
        assert equal ($bad_manifest | get target) [$manifest]
        assert equal (open --raw $manifest) $bad_toml

        let cli_json = (^$bin_ws list --group personal --json | from json)
        assert ('notes' in ($cli_json | get name))
        cd $plain.path
        assert equal (^$bin_ws path | str trim) $plain.path
    }

    isolated 'worktree includes, conflicts and disposable owned children' {
        configure
        let backend_path = $env.PWD | path join work backend
        make-git-repo $backend_path
        let notes = (ws create notes --group personal)
        mkdir ($backend_path | path join '.cursor')
        '{"tracked": true}' | save ($backend_path | path join '.cursor' 'tracked.json')
        ".env.local\n.worktreeinclude\n.cursor/local.json\n" | save ($backend_path | path join '.gitignore')
        git-ok -C $backend_path add '.gitignore' '.cursor/tracked.json'
        git-ok -C $backend_path commit -m 'ignore local env and track cursor dir' | ignore
        'SECRET=123' | save ($backend_path | path join '.env.local')
        '{"local": true}' | save ($backend_path | path join '.cursor' 'local.json')
        ".env.local\n.cursor\n../escape\n/etc/passwd\n" | save ($backend_path | path join '.worktreeinclude')

        let main_only = (git-ok -C $backend_path worktree list --porcelain)
        let wt = (ws worktree add 'feat/test-branch' --repo 'work/backend')
        assert equal $wt.kind 'worktree'
        assert equal ($wt.path | path basename) 'backend--feat-test-branch'
        assert equal (open --raw ($wt.path | path join '.env.local')) 'SECRET=123'
        assert equal (open --raw ($wt.path | path join '.cursor' 'tracked.json')) '{"tracked": true}'
        assert equal (open --raw ($wt.path | path join '.cursor' 'local.json')) '{"local": true}'
        assert (not (($wt.path | path join '.cursor' '.cursor') | path exists))

        # Reject --base on existing branch and combining --dest with --parent
        let before = (git-ok -C $backend_path worktree list --porcelain)
        let refs = (git-ok -C $backend_path show-ref --heads)
        let conflict_dest = $env.PWD | path join wt-conflict
        assert-error '(--base.*exist|exist.*--base)' {
            ws worktree add 'feat/test-branch' --repo 'work/backend' --base main --dest $conflict_dest
        }
        assert not ($conflict_dest | path exists)
        assert-error '(--dest.*--parent|--parent.*--dest)' {
            ws worktree add 'feat/conflict' --repo 'work/backend' --dest $conflict_dest --parent 'personal/notes'
        }
        assert not ($conflict_dest | path exists)
        assert not ($notes.path | path join '.ws.toml' | path exists)
        assert equal (git-ok -C $backend_path worktree list --porcelain) $before
        assert equal (git-ok -C $backend_path show-ref --heads) $refs

        let piped_res = (
            ws list --group work
            | where kind == 'worktree'
            | ws exec {|w| { name: $w.name, branch: (git-ok branch --show-current | str trim) } }
        )
        assert equal ($piped_res | length) 1
        assert equal ($piped_res | first | get branch) 'feat/test-branch'

        # A dirty worktree must fail preflight before touching even its owned children.
        let owned_sub = ws create ($wt.path | path join sub-owned)
        let sentinel = $owned_sub.path | path join keep
        'owned child contents' | save $sentinel
        ws child add $owned_sub.path --parent $wt.path --owned | ignore
        let manifest = $wt.path | path join '.ws.toml'
        let registration = (open --raw $manifest)
        let dirty = $wt.path | path join dirty-target.txt
        'dirty target' | save $dirty
        assert-error 'dirty worktree without --force' { ws rm $wt.path --recursive }
        assert equal (open --raw $sentinel) 'owned child contents'
        assert equal (open --raw $dirty) 'dirty target'
        assert equal (open --raw $manifest) $registration
        assert equal (git-ok -C $backend_path worktree list --porcelain) $before
        assert equal (git-ok -C $backend_path show-ref --heads) $refs

        rm $dirty
        ws rm $wt.path --recursive | ignore
        assert not ($wt.path | path exists)
        assert not ($owned_sub.path | path exists)
        assert equal (git-ok -C $backend_path worktree list --porcelain) $main_only
        assert equal (git-ok -C $backend_path show-ref --heads) $refs
    }

    isolated 'single non-origin remote and bare repository' {
        configure
        let tmp = $env.PWD
        let bare_remote = $tmp | path join 'upstream.git'
        git-ok init --bare -b main $bare_remote | ignore
        let seed = $tmp | path join 'seed-upstream'
        git-ok clone $bare_remote $seed | ignore
        'seed' | save ($seed | path join 'README.md')
        git-ok -C $seed add .
        git-ok -C $seed commit -m 'init' | ignore
        git-ok -C $seed push origin main | ignore
        git-ok -C $seed checkout -b 'feat/from-upstream' | ignore
        'from upstream' | save ($seed | path join 'up.txt')
        git-ok -C $seed add .
        git-ok -C $seed commit -m 'upstream branch' | ignore
        git-ok -C $seed push origin 'feat/from-upstream' | ignore

        let up_repo = $tmp | path join work uprepo
        git-ok clone --origin upstream $bare_remote $up_repo | ignore
        let up_wt = (ws worktree add 'feat/from-upstream' --repo 'work/uprepo')
        assert equal (open --raw ($up_wt.path | path join 'up.txt')) 'from upstream'
        ws worktree rm $up_wt.path | ignore
        assert not ($up_wt.path | path exists)
        assert equal (git-ok -C $up_repo rev-parse 'feat/from-upstream') (git-ok -C $seed rev-parse HEAD)

        let bare_wt = $tmp | path join 'bare-wt'
        let bare_before = (git-ok -C $bare_remote worktree list --porcelain)
        git-ok -C $bare_remote worktree add $bare_wt main | ignore
        let bare_rm = (ws worktree rm $bare_wt)
        assert equal $bare_rm.removed true
        assert (not ($bare_wt | path exists))
        assert equal (git-ok -C $bare_remote worktree list --porcelain) $bare_before
    }

    isolated 'multi-repository workspace lifecycle' {
        configure
        let backend_path = $env.PWD | path join work backend
        make-git-repo $backend_path
        let notes = (ws create notes --group personal)
        let external_sentinel = $notes.path | path join keep
        'non-owned notes' | save $external_sentinel
        let feature_ws = (ws create 'dai-100' --group work)
        "owner = 'team-a'\n" | save ($feature_ws.path | path join '.ws.toml')

        let main_only = (git-ok -C $backend_path worktree list --porcelain)
        let child_wt = (ws worktree add 'feat/dai-100' --repo 'work/backend' --parent 'work/dai-100')
        assert equal $child_wt.path ($feature_ws.path | path join 'backend')

        let attached = (ws child add 'notes' --parent 'work/dai-100')
        assert equal $attached.owned false
        assert equal ((open ($feature_ws.path | path join '.ws.toml')).owner) 'team-a'

        let info = (ws info 'work/dai-100')
        assert equal ($info.children | length) 2

        let single_res = ws exec {|w| { name: $w.name, cwd: $env.PWD } } 'work/backend'
        assert equal $single_res.name 'backend'
        assert equal $single_res.cwd $backend_path

        let child_res = ws exec --children {|w| $w.name } 'work/dai-100'
        assert equal ($child_res | sort) ['backend' 'notes']

        # Piping ws status (which lacks a children column) into ws exec --children
        let status_pipe_res = (
            ws status 'work/dai-100'
            | where role == 'self'
            | ws exec --children {|w| $w.name }
        )
        assert equal ($status_pipe_res | sort) ['backend' 'notes']

        'dirty change' | save ($child_wt.path | path join 'dirty.txt')
        let st = (ws status 'work/dai-100')
        let child_backend_st = $st | where role == 'child' and name == 'backend' | first
        assert equal $child_backend_st.dirty true
        assert equal $child_backend_st.branch 'feat/dai-100'

        let manifest = $feature_ws.path | path join '.ws.toml'
        let manifest_bytes = (open --raw $manifest)
        let worktrees = (git-ok -C $backend_path worktree list --porcelain)
        let refs = (git-ok -C $backend_path show-ref --heads)
        for case in [
            {msg: 'child.*--recursive', reject: { ws rm 'work/dai-100' }}
            {msg: 'dirty worktree without --force', reject: { ws rm 'work/dai-100' --recursive }}
            {msg: 'git repository without --force', reject: { ws rm 'work/backend' }}
            {msg: 'active linked worktree', reject: { ws rm 'work/backend' --force }}
            {msg: 'delete non-owned child', reject: { ws child rm 'notes' --parent 'work/dai-100' --delete }}
        ] {
            assert-error $case.msg $case.reject
            assert equal (open --raw $manifest) $manifest_bytes
            assert equal (open --raw $external_sentinel) 'non-owned notes'
            assert equal (open --raw ($child_wt.path | path join dirty.txt)) 'dirty change'
            assert equal (git-ok -C $backend_path worktree list --porcelain) $worktrees
            assert equal (git-ok -C $backend_path show-ref --heads) $refs
        }

        # Detach by group/name without discarding unrelated manifest keys.
        ws child rm 'personal/notes' --parent 'work/dai-100' | ignore
        assert equal ((ws info 'work/dai-100').children | length) 1
        assert equal ((open ($feature_ws.path | path join '.ws.toml')).owner) 'team-a'
        ws child add 'personal/notes' --parent 'work/dai-100' | ignore

        # A missing owned child is still detachable, but was not deleted.
        let gone_dir = ws create ($feature_ws.path | path join ephemeral)
        ws child add $gone_dir.path --parent 'work/dai-100' --owned | ignore
        rm --recursive --force $gone_dir.path
        let gone_rm = (ws child rm 'ephemeral' --parent 'work/dai-100' --delete)
        assert equal $gone_rm.deleted false
        assert equal $gone_rm.missing true
        assert equal $gone_rm.path $gone_dir.path
        assert equal ((ws info 'work/dai-100').children | length) 2

        # Clean dirty file and remove parent recursively
        rm ($child_wt.path | path join 'dirty.txt')
        let rm_res = (ws rm 'work/dai-100' --recursive)
        assert equal $rm_res.removed true
        assert (not ($feature_ws.path | path exists))
        assert (not ($child_wt.path | path exists))
        assert equal (open --raw $external_sentinel) 'non-owned notes'
        assert equal (git-ok -C $backend_path worktree list --porcelain) $main_only
        assert equal (git-ok -C $backend_path show-ref --heads) $refs
    }

    isolated 'manifest' { manifest run-tests }
    isolated 'removal' { removal run-tests }
    worktree_add run-tests # owns an isolated fixture per case
    isolated 'diagnostics' { diagnostics run-tests }
    isolated 'interfaces' { interfaces run-tests }
    print 'All ws tests passed!'
}
