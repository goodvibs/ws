use std/assert
use fixture.nu isolated
use ../ws/worktree.nu add-worktree
use ../ws/config.nu default-config

def --wrapped git-ok [...args: string] {
    let r = (^git ...$args | complete)
    assert equal $r.exit_code 0 $r.stderr
    $r.stdout
}

def repo [] {
    git-ok init -b main repo | ignore
    'tracked' | save repo/tracked
    git-ok -C repo add .
    git-ok -C repo commit -m initial | ignore
}

def state [] {
    {
        trees: (git-ok -C repo worktree list --porcelain -z)
        refs: (git-ok -C repo for-each-ref)
        config: (git-ok -C repo config --local --list -z)
    }
}

def fails [pattern: string, f: closure] {
    let msg = (
        try {
            do $f | ignore
            null
        } catch {|e|
            $e.msg
        }
    )
    assert ($msg != null and ($msg =~ $pattern)) $"expected ($pattern), got: ($msg)"
    assert (not ($msg | str contains 'cleanup incomplete')) $msg
}

export def run-tests [] {
    isolated 'worktree include boundaries, merges and metadata' {
        repo
        let cfg = (default-config)
        let outside = $env.PWD | path join outside
        mkdir $outside repo/settings
        'preserve outside' | save outside/note
        'base only' | save repo/settings/base
        ^ln -s $outside repo/destination-link
        git-ok -C repo add .
        git-ok -C repo commit -m 'checkout layout' | ignore
        rm repo/destination-link
        rm repo/settings/base
        mkdir repo/destination-link repo/container repo/logs/nested
        'do not copy through a checkout symlink' | save repo/destination-link/note
        ^ln -s $outside repo/source-link
        '.env*' | save repo/.gitignore
        'local env' | save repo/.env.local
        'merged' | save repo/settings/local
        'globbed' | save repo/logs/nested/a.txt
        'omitted' | save repo/logs/nested/b.log
        'sibling' | save repo/container/keep
        ^ln -s .env.local repo/env-link
        ^ln -s env-link repo/second-link
        ^ln -s not-created-yet repo/pending-link
        ^chmod 640 repo/.env.local
        ^chmod 750 repo/settings
        touch --date '2001-02-03 04:05:06' repo/settings repo/.env.local
        let entries = [
            '.env*' settings env-link second-link pending-link 'logs/**/*.txt' container
            'destination-link/note' 'source-link/note' '.git' '../outside/note'
        ]
        $entries | str join "\n" | save repo/.worktreeinclude
        let target = $env.PWD | path join repo container checkout
        let wt = (add-worktree topic $cfg --repo repo --dest $target)
        assert equal $wt.path $target
        assert equal (open --raw ($target | path join settings base)) 'base only'
        assert equal (open --raw ($target | path join settings local)) 'merged'
        assert equal (open --raw ($target | path join logs nested a.txt)) 'globbed'
        assert equal ($target | path join logs nested b.log | path type) null
        assert equal (open --raw ($target | path join container keep)) 'sibling'
        assert equal ($target | path join container checkout | path type) null
        assert equal ($target | path join .git | path type) 'file'
        assert equal ($target | path join source-link | path type) null
        assert equal ($target | path join destination-link | path type) 'symlink'
        assert equal (open --raw outside/note) 'preserve outside'
        assert equal ($target | path join env-link | path type) 'symlink'
        assert equal (^readlink ($target | path join env-link)) '.env.local'
        assert equal (^readlink ($target | path join second-link)) 'env-link'
        assert equal (^readlink ($target | path join pending-link)) 'not-created-yet'
        assert equal (open --raw ($target | path join .env.local)) 'local env'
        for item in ['.env.local' settings] {
            let src = ls -lD (['repo' $item] | path join) | first
            let dst = ls -lD ($target | path join $item) | first
            assert equal ($dst | select mode modified) ($src | select mode modified)
        }
    }

    isolated 'worktree copy failure, precise cleanup and retry' {
        repo
        let cfg = (default-config)
        mkdir parent
        'owner = "fixture"' | save parent/.ws.toml
        git-ok -C repo branch reusable main
        # The base contains a regular file; the include source is a directory.
        rm repo/tracked
        mkdir repo/tracked
        'not lost' | save repo/tracked/note
        'tracked' | save repo/.worktreeinclude
        let baseline = (state)
        for branch in [fresh reusable] {
            fails 'type collision' { add-worktree $branch $cfg --repo repo --parent parent }
            assert equal (state) $baseline
            assert equal ('parent/repo' | path type) null
            assert equal (open --raw parent/.ws.toml) 'owner = "fixture"'
            assert equal (open --raw repo/tracked/note) 'not lost'
        }
        rm repo/.worktreeinclude
        let record = (add-worktree reusable $cfg --repo repo --parent parent)
        assert equal $record.kind 'worktree'
        assert equal (open parent/.ws.toml | get children.0) {path: repo owned: true}
    }

    isolated 'worktree parent write failure and pre-existing targets' {
        repo
        let cfg = (default-config)
        mkdir parent parent/.ws.toml.lock
        'owner = "mine"' | save parent/.ws.toml
        'existing' | save parent/.ws.toml.lock/keep
        git-ok -C repo remote add upstream .
        git-ok -C repo update-ref refs/remotes/upstream/topic refs/heads/main
        let baseline = (state)
        fails 'cannot lock' { add-worktree topic $cfg --repo repo --parent parent }
        assert equal (state) $baseline
        assert equal ('parent/repo' | path type) null
        assert equal (open --raw parent/.ws.toml.lock/keep) 'existing'
        assert equal (open --raw parent/.ws.toml) 'owner = "mine"'
        ^ln -s not-created blocked
        fails 'already exists' { add-worktree topic $cfg --repo repo --dest blocked }
        assert equal ('blocked' | path type) 'symlink'
        assert equal ('not-created' | path type) null
        mkdir existing
        fails 'already exists' { add-worktree topic $cfg --repo repo --dest existing }
        assert equal ('existing' | path type) 'dir'
        fails 'invalid git base' { add-worktree topic $cfg --repo repo --dest unavailable --base='--help' }
        fails 'invalid git branch' { add-worktree '-option' $cfg --repo repo --dest unavailable }
        fails 'already exists' { add-worktree main $cfg --repo repo --dest unavailable --base=HEAD }
        fails 'already (used|checked)' { add-worktree main $cfg --repo repo --dest unavailable/nested }
        assert equal ('unavailable' | path type) null
        assert equal (state) $baseline
        rm --recursive parent/.ws.toml.lock
        add-worktree topic $cfg --repo repo --parent parent | ignore
        assert equal (open parent/.ws.toml | get owner) 'mine'
    }

    isolated 'worktree cleanup preserves a newly advanced branch' {
        repo
        mkdir parent parent/.ws.toml.lock
        let hook = 'repo/.git/hooks/post-checkout'
        "#!/bin/sh\nexec git commit --allow-empty -m 'checkout initialization'\n" | save $hook
        ^chmod +x $hook
        let trees = (git-ok -C repo worktree list --porcelain -z)
        let msg = (try {
            add-worktree advanced (default-config) --repo repo --parent parent | ignore
            null
        } catch {|e| $e.msg })
        assert ($msg != null and ($msg =~ 'cleanup incomplete.*advanced')) $"expected incomplete branch cleanup: ($msg)"
        assert equal (git-ok -C repo worktree list --porcelain -z) $trees
        assert equal (git-ok -C repo show -s --format=%s refs/heads/advanced | str trim) 'checkout initialization'
        assert equal ('parent/repo' | path type) null
        assert equal ('parent/.ws.toml' | path type) null
    }

    isolated 'worktree remote default, reuse, and origin preference' {
        repo
        let cfg = (default-config)
        git-ok -C repo remote add upstream .
        git-ok -C repo branch other main
        git-ok -C repo switch other | ignore
        'other tip' | save repo/other
        git-ok -C repo add other
        git-ok -C repo commit -m other | ignore
        git-ok -C repo switch main | ignore
        git-ok -C repo fetch upstream | ignore
        git-ok -C repo remote set-head upstream other
        add-worktree topic $cfg --repo repo --dest wt | ignore
        assert equal (open --raw wt/other) 'other tip'
        git-ok -C repo update-ref refs/remotes/upstream/reuse refs/heads/other
        add-worktree reuse $cfg --repo repo --dest wt2 | ignore
        assert equal (open --raw wt2/other) 'other tip'
        assert equal (git-ok -C wt2 rev-parse --abbrev-ref '@{upstream}' | str trim) 'upstream/reuse'
        git-ok -C repo remote add origin .
        git-ok -C repo fetch origin | ignore
        git-ok -C repo remote set-head origin main
        add-worktree from-default $cfg --repo repo --dest wt3 | ignore
        assert equal ('wt3/other' | path type) null
    }
}
