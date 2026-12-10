# Removal integration fixtures. Every Git and filesystem mutation is scoped to
# a new temporary directory, removed on both success and failure.
use std/assert
use ../ws/remove.nu [remove-workspace remove-worktree remove-child]

def rejected [fragment: string, action: closure] {
    let message = (
        try {
            do $action | ignore
            null
        } catch {|e|
            $e.msg
        }
    )
    assert ($message != null) $"expected rejection containing: ($fragment)"
    assert ($message | str contains $fragment) $"expected '($fragment)' in: ($message)"
    $message
}

def git-ok [dir: string, ...args: string] {
    let r = (^git -C $dir ...$args | complete)
    assert equal $r.exit_code 0 $r.stderr
    $r.stdout
}

def repo [dir: string] {
    mkdir $dir
    git-ok $dir init '-b' main | ignore
    git-ok $dir config user.name 'Removal Suite' | ignore
    git-ok $dir config user.email 'ws@example.invalid' | ignore
    'tracked' | save ($dir | path join 'tracked.txt')
    git-ok $dir add . | ignore
    git-ok $dir commit '-qm' init | ignore
}

def linked [main: string, dir: string, branch: string] {
    git-ok $main worktree add '-b' $branch $dir | ignore
}

def members [main: string] {
    git-ok $main worktree list '--porcelain' '-z'
}

def register [parent: string, entries: list<any>] {
    {children: $entries} | to toml | save --force ($parent | path join '.ws.toml')
}

def guards [root: string, cfg: record] {
    let parent = $root | path join 'bundle'
    let child = $parent | path join 'child'
    let other = $root | path join 'bundle-outside'
    let link = $root | path join 'alias'
    mkdir $child $other
    'keep' | save ($other | path join 'sentinel')
    let owned = {path: child, owned: true}
    register $parent [
        $owned
        {path: $other, owned: true}
    ]
    let m = $parent | path join '.ws.toml'
    let original = (open --raw $m)
    rejected 'strictly inside' { remove-workspace $parent $cfg --recursive --force } | ignore
    rejected 'strictly inside' { remove-child $parent $other $cfg --delete --force } | ignore
    assert equal (open --raw $m) $original
    assert equal ($child | path type) 'dir'
    assert equal (open --raw ($other | path join 'sentinel')) 'keep'
    let detached = (remove-child $parent $other $cfg)
    assert (not $detached.deleted)
    do {
        cd $child
        rejected 'retry from outside' { remove-workspace $parent $cfg --recursive --force } | ignore
        rejected 'retry from outside' { remove-child $parent child $cfg --delete --force } | ignore
    }
    assert equal (open $m).children [$owned]
    assert equal ($child | path type) 'dir'

    ^ln -s $parent $link
    rejected 'symlink ancestor' { remove-workspace ($link | path join child) $cfg --force } | ignore
    assert equal ($link | path type) 'symlink'
    assert equal ($child | path type) 'dir'
    let unlink = (remove-workspace $"($link)/" $cfg --force)
    assert equal $unlink.path $link
    assert equal ($link | path type) null
    assert equal (open $m).children [$owned]
    ^ln -s ($root | path join absent) $link
    remove-workspace $link $cfg | ignore
    assert equal ($link | path type) null

    let protected = $parent | path join 'nested-group'
    mkdir $protected
    let guarded = $cfg | update groups {group: $protected}
    for p in [$protected $parent $env.HOME] {
        rejected 'protected root' { remove-workspace $p $guarded --force --recursive } | ignore
    }
    assert equal ($protected | path type) 'dir'
    assert equal ($env.HOME | path type) 'dir'
    assert equal (open $m).children [$owned]

    register $child [
        {path: $parent, owned: true}
    ]
    rejected 'cycle' { remove-workspace $parent $cfg --recursive --force } | ignore
    assert equal (open $m).children [$owned]
    assert equal (open ($child | path join '.ws.toml')).children.0.path $parent
    rm ($child | path join '.ws.toml')
    let inside = $child | path join 'non-owned'
    mkdir $inside
    let refs = [
        $owned
        {path: 'child/non-owned', owned: false}
    ]
    register $parent $refs
    rejected 'non-owned child would be destroyed' { remove-workspace $parent $cfg --recursive --force } | ignore
    rejected 'non-owned child would be destroyed' { remove-child $parent child $cfg --delete --force } | ignore
    assert equal (open $m).children $refs
    assert equal ($inside | path type) 'dir'

    register $parent [
        $owned
        {path: 'gone', owned: true}
        {path: $other, owned: false}
    ]
    let gone = (remove-child $parent gone $cfg --delete)
    assert $gone.missing
    assert (not $gone.deleted)
    let result = (remove-child $parent child $cfg --delete)
    assert $result.deleted
    assert (not $result.missing)
    assert equal $result.kind 'default'
    assert equal ($child | path type) null
    assert equal (open $m).children [
        {path: $other, owned: false}
    ]
    let rr = (remove-workspace $parent $cfg --recursive)
    assert equal $rr.detached_children [$other]
    assert equal (open --raw ($other | path join sentinel)) 'keep'
}

def graph [root: string, cfg: record] {
    let bundle = $root | path join 'git-bundle'
    let main = $bundle | path join main
    let wt = $bundle | path join "linked \n checkout "
    let outsider = $root | path join 'outside checkout'
    repo $main
    linked $main $wt topic
    linked $main $outsider elsewhere
    let refs = [
        {path: $main, owned: true}
        {path: $wt, owned: true}
    ]
    register $bundle $refs
    let state = (members $main)
    rejected 'without --force' { remove-workspace $bundle $cfg --recursive } | ignore
    rejected 'outside the plan' { remove-workspace $bundle $cfg --recursive --force } | ignore
    assert equal (members $main) $state
    for path in [$main $wt $outsider] { assert equal (open --raw ($path | path join tracked.txt)) 'tracked' }
    assert equal (open ($bundle | path join '.ws.toml')).children $refs
    remove-worktree $outsider $cfg | ignore
    git-ok $main worktree lock $wt | ignore
    let locked = (members $main)
    rejected 'locked' { remove-workspace $bundle $cfg --recursive --force } | ignore
    assert equal (members $main) $locked
    assert equal (open ($bundle | path join '.ws.toml')).children $refs
    git-ok $main worktree unlock $wt | ignore

    let alias = $root | path join 'worktree-link'
    ^ln -s $wt $alias
    rejected 'use the real path' { remove-worktree $alias $cfg --force } | ignore
    assert equal ($alias | path type) 'symlink'
    assert equal (open --raw ($wt | path join tracked.txt)) 'tracked'
    rm $alias

    let pointer = $wt | path join '.git'
    let original = (open --raw $pointer)
    'unavailable fixture' | save --force $pointer
    let broken = (members $main)
    rejected 'could not inspect Git state' { remove-workspace $bundle $cfg --recursive --force } | ignore
    assert equal (members $main) $broken
    assert equal (open --raw $pointer) 'unavailable fixture'
    assert equal (open ($bundle | path join '.ws.toml')).children $refs
    $original | save --force $pointer
    let result = (remove-workspace $bundle $cfg --recursive --force)
    assert $result.removed
    assert equal ($bundle | path type) null
}

def overlap-and-order [root: string, cfg: record] {
    let parent = $root | path join 'overlap'
    let inner = $parent | path join 'inner'
    let shared = $inner | path join 'shared'
    let alias = $inner | path join 'shared-alias'
    mkdir $shared
    ^ln -s $shared $alias
    register $parent [
        {path: 'inner/shared', owned: true}
        {path: inner, owned: true}
    ]
    register $inner [
        {path: shared, owned: true}
        {path: shared-alias, owned: true}
    ]
    let r = (remove-workspace $parent $cfg --recursive)
    assert equal $r.removed_children [$shared $inner]
    assert equal ($parent | path type) null

    let main = $root | path join 'move-main'
    let wt = $root | path join 'outer-worktree'
    let nested = $wt | path join 'main'
    repo $main
    linked $main $wt cycle
    mv $main $nested
    git-ok $nested worktree repair $wt | ignore
    let refs = [
        {path: main, owned: true}
    ]
    register $wt $refs
    let state = (members $nested)
    rejected 'unsatisfiable removal dependency cycle' { remove-workspace $wt $cfg --recursive --force } | ignore
    assert equal (members $nested) $state
    assert equal (open ($wt | path join '.ws.toml')).children $refs
    assert equal (open --raw ($nested | path join tracked.txt)) 'tracked'
    assert equal (open --raw ($wt | path join tracked.txt)) 'tracked'
}

def bare-main [root: string, cfg: record] {
    let src = $root | path join 'bare-source'
    let bare = $root | path join 'bare.git'
    let wt = $root | path join 'bare-linked'
    repo $src
    git-ok $root clone '--bare' $src $bare | ignore
    linked $bare $wt 'bare-topic'
    let state = (members $bare)
    rejected 'outside the plan' { remove-workspace $bare $cfg --force } | ignore
    assert equal (members $bare) $state
    assert equal (open --raw ($wt | path join tracked.txt)) 'tracked'
    remove-worktree $wt $cfg | ignore
    assert (git-ok $bare branch '--list' 'bare-topic' | str contains 'bare-topic')
    remove-workspace $bare $cfg --force | ignore
    assert equal ($bare | path type) null
    assert equal (open --raw ($src | path join tracked.txt)) 'tracked'
}

def broken-manifests [root: string, cfg: record] {
    let parent = $root | path join 'broken-late'
    let first = $parent | path join first
    let second = $parent | path join second
    let refs = [
        {path: first, owned: true}
        {path: second, owned: true}
    ]
    mkdir $first $second
    register $parent $refs
    'invalid = [' | save ($second | path join '.ws.toml')
    rejected 'invalid manifest' { remove-workspace $parent $cfg --recursive --force } | ignore
    rejected 'invalid manifest' { remove-child $parent second $cfg --delete --force } | ignore
    assert equal (open ($parent | path join '.ws.toml')).children $refs
    assert equal (open --raw ($second | path join '.ws.toml')) 'invalid = ['
    assert equal ($first | path type) 'dir'
}

def dirty-worktrees [root: string, cfg: record] {
    let main = $root | path join 'persistent-main'
    let wt = $root | path join 'tracked-manifest-tree'
    repo $main
    register $main [
        {path: sub, owned: true}
    ]
    git-ok $main add '.ws.toml' | ignore
    git-ok $main commit '-qm' 'track manifest' | ignore
    linked $main $wt tracked-manifest
    let sub = $wt | path join sub
    mkdir $sub
    'fixture' | save ($sub | path join data)
    let before = (members $main)
    let manifest = $wt | path join '.ws.toml'
    let original = (open --raw $manifest)
    rejected 'child registrations' { remove-worktree $wt $cfg --force } | ignore
    'unrelated' | save ($wt | path join 'sub-sibling')
    rejected 'dirty worktree' { remove-workspace $wt $cfg --recursive } | ignore
    assert equal (open --raw ($wt | path join sub-sibling)) 'unrelated'
    rm ($wt | path join sub-sibling)
    'staged' | save --force ($wt | path join tracked.txt)
    git-ok $wt add tracked.txt | ignore
    rejected 'dirty worktree' { remove-workspace $wt $cfg --recursive } | ignore
    assert equal (git-ok $wt show :tracked.txt) 'staged'
    assert equal (open --raw $manifest) $original
    assert equal (open --raw ($sub | path join data)) 'fixture'
    assert equal (members $main) $before
    (git-ok
        $wt
        restore
        '--source=HEAD'
        '--staged'
        '--worktree'
        '--'
        tracked.txt
    ) | ignore
    git-ok $wt add sub/data | ignore
    git-ok $wt commit '-qm' 'tracked files in a planned child' | ignore
    rejected 'child removal would dirty tracked files' { remove-workspace $wt $cfg --recursive } | ignore
    assert equal (open --raw ($sub | path join data)) 'fixture'
    assert equal (open --raw $manifest) $original
    git-ok $wt rm '--cached' sub/data | ignore
    git-ok $wt commit '-qm' 'untrack child data' | ignore
    remove-workspace $wt $cfg --recursive | ignore
    assert equal ($wt | path type) null
    assert (
        git-ok $main branch '--list' tracked-manifest
        | str contains 'tracked-manifest'
    )

    let disposable = $root | path join 'disposable-tree'
    git-ok $main rm '.ws.toml' | ignore
    git-ok $main commit '-qm' 'remove tracked manifest' | ignore
    linked $main $disposable disposable
    let nest = $disposable | path join 'nested dir'
    mkdir $nest
    let reg = [
        {path: 'nested dir', owned: true}
    ]
    register $disposable $reg
    'fixture' | save ($nest | path join 'keep-until-approved')
    let file = $disposable | path join '.ws.toml'
    let simple = (open --raw $file)
    let state = (members $main)
    {title: 'user metadata', children: $reg} | to toml | save --force $file
    rejected 'dirty worktree' { remove-workspace $disposable $cfg --recursive } | ignore
    assert equal (open $file).title 'user metadata'
    assert equal (open --raw ($nest | path join keep-until-approved)) 'fixture'
    assert equal (members $main) $state
    $simple | save --force $file
    remove-workspace $disposable $cfg --recursive | ignore
    assert equal ($disposable | path type) null
    assert (not (members $main | str contains $disposable))
    assert (git-ok $main branch '--list' disposable | str contains 'disposable')
}

def partial-and-retry [root: string, cfg: record] {
    let p = $root | path join 'partial'
    let first = $p | path join 'first'
    let wt = $p | path join 'second'
    let main = $root | path join 'partial-main'
    mkdir $first
    repo $main
    linked $main $wt partial
    register $wt [
        {path: 'previously-removed', owned: true}
    ]
    let disposable_manifest = open --raw ($wt | path join '.ws.toml')
    let refs = [
        {path: first, owned: true}
        {path: second, owned: true}
    ]
    register $p $refs
    let stub = $root | path join 'fixture-bin'
    let actual = which git | first | get path
    mkdir $stub
    # Deterministic I/O failure: real read-only inspection; the removal command
    # itself exits unsuccessfully before Git changes this checkout.
    "#!/bin/sh\ncase \" $* \" in *' worktree remove '*) echo 'fixture removal failure' >&2; exit 1;; esac\nexec \"$WS_FIXTURE_GIT\" \"$@\"\n" | save ($stub | path join git)
    ^chmod +x ($stub | path join git)
    let state = (members $main)
    with-env {PATH: ([$stub] | append $env.PATH), WS_FIXTURE_GIT: $actual} {
        let err = (rejected 'fixture removal failure' { remove-workspace $p $cfg --recursive })
        assert ($err | str contains $"completed: ([$first] | to nuon)")
        assert ($err | str contains 'pending:')
        assert ($err | str contains $wt)
    }
    assert equal ($first | path type) null
    assert equal (open --raw ($wt | path join tracked.txt)) 'tracked'
    assert equal (open --raw ($wt | path join '.ws.toml')) $disposable_manifest
    assert equal (members $main) $state
    assert equal (open ($p | path join '.ws.toml')).children $refs
    mkdir $first
    'new independent directory' | save ($first | path join data)
    rejected 'substitute entry' { remove-workspace $p $cfg --recursive --force } | ignore
    assert equal (open --raw ($first | path join data)) 'new independent directory'
    assert equal (members $main) $state
    mv $first ($root | path join 'preserved')
    remove-workspace $p $cfg --recursive | ignore
    assert equal ($p | path type) null
    assert equal (open --raw ($root | path join preserved data)) 'new independent directory'
    assert (not (members $main | str contains $wt))
}

def detach-retry [root: string, cfg: record] {
    let parent = $root | path join 'detach-retry'
    let child = $parent | path join 'child'
    let bin = $root | path join 'unavailable-writer'
    mkdir $child $bin
    let refs = [
        {path: child, owned: true}
    ]
    register $parent $refs
    # A writer failure after the delete is distinct from a lock visible in
    # preflight. The fixture stub cannot change any data.
    "#!/bin/sh\necho 'fixture writer unavailable' >&2\nexit 1\n" | save ($bin | path join mkdir)
    ^chmod +x ($bin | path join mkdir)
    let lock = $parent | path join '.ws.toml.lock'
    mkdir $lock
    rejected 'manifest is locked' { remove-child $parent child $cfg --delete } | ignore
    assert equal ($child | path type) 'dir'
    assert equal (open ($parent | path join '.ws.toml')).children $refs
    rm $lock
    with-env {PATH: ([$bin] | append $env.PATH)} {
        rejected 'child was deleted, but registration could not be detached' { remove-child $parent child $cfg --delete } | ignore
    }
    assert equal ($child | path type) null
    assert equal (open ($parent | path join '.ws.toml')).children $refs
    mkdir $child
    'keep substitute' | save ($child | path join data)
    rejected 'substitute entry' { remove-child $parent child $cfg --delete --force } | ignore
    assert equal (open --raw ($child | path join data)) 'keep substitute'
    mv $child ($root | path join 'replacement')
    let retry = (remove-child $parent child $cfg --delete)
    assert (not $retry.deleted)
    assert $retry.missing
    assert equal (ls --all $parent | length) 0
    assert equal (open --raw ($root | path join replacement data)) 'keep substitute'
}

export def run-tests [] {
    let root = mktemp -d | path expand --strict
    try {
        let cfg = {
            groups: {
                fixtures: ($root | path join group)
            }
            pins: []
        }
        let home = $root | path join home
        let config = $root | path join config.toml
        mkdir $home $cfg.groups.fixtures
        $cfg | to toml | save $config
        hide-env ...($env | columns | where $it =~ '^GIT_')
        with-env {WS_CONFIG: $config, HOME: $home, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null'} {
            guards $root $cfg
            graph $root $cfg
            overlap-and-order $root $cfg
            bare-main $root $cfg
            broken-manifests $root $cfg
            dirty-worktrees $root $cfg
            partial-and-retry $root $cfg
            detach-retry $root $cfg
        }
    } catch {|e|
        rm --recursive $root
        error make $e
    }
    rm --recursive $root
}

# Nu 0.117.0 reserves `run`. Preserve the requested `removal run` spelling
# while also exposing `run-tests` for suites that import a named command.
export def main [action: string] {
    assert equal $action 'run'
    run-tests
}
