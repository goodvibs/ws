# Contract tests across target resolution, closure execution, and the standalone wrapper.
use std/assert
use ../ws

def rejects [message: string, action: closure] {
    let err = (
        try {
            do $action | ignore
            null
        } catch {|e|
            $e.msg
        }
    )
    assert ($err != null and ($err | str contains $message)) $"expected '($message)', got '($err)'"
}

def aliases [root: string] {
    let external = $root | path join elsewhere
    let alias = $root | path join group alias
    mkdir $external
    'keep' | save ($external | path join sentinel)
    ^ln -s $external $alias
    let listed = ws list --group g | where name == alias | first
    assert equal (ws info 'g/alias') $listed
    assert equal (ws info alias).name alias
    assert equal (ws path alias) $external
    assert equal (ws exec {|w| $w.name } alias) alias
    let ref = ws create ($root | path join reference)
    ws child add $ref.path --parent alias | ignore
    assert equal (ws child rm reference --parent alias).deleted false
    assert ($ref.path | path exists)
    for bad in [
        'g/'
        'g/.'
        'g/..'
        'g/...'
        'g/a/b'
        'g//alias'
    ] {
        rejects 'one direct directory entry' { ws rm $bad --force }
    }
    rejects 'cannot be empty' { ws rm '   ' }
    rejects 'not a directory' { ws info ($external | path join sentinel) }
    let other = $root | path join other
    mkdir ($other | path join alias)
    rejects 'ambiguous workspace' { ws rm alias }
    assert equal (ws path 'other/alias') ($other | path join alias)
    assert equal (ws rm 'g/alias').removed true
    assert equal ($alias | path type) null
    assert equal (open --raw ($external | path join sentinel)) keep
    rm --recursive ($other | path join alias)
    ^ln -s $external $alias
    ws rm alias | ignore
    assert equal (open --raw ($external | path join sentinel)) keep
    assert equal ($alias | path type) null
    ^ln -s ($root | path join missing) $alias
    rejects 'workspace not found' { ws path 'g/alias' }
    ws rm alias | ignore
    assert equal ($alias | path type) null
    ^ln -s $external $alias
    ws rm $"($alias)/" | ignore
    assert equal ($alias | path type) null
    assert equal (open --raw ($external | path join sentinel)) keep

    # Canonical deduplication is a display rule. It must not hide an alias
    # from explicit or basename selection, including aliases registered as pins.
    let direct = $root | path join group direct
    let pinned = $root | path join pinned-alias
    mkdir $direct
    ^ln -s $direct $pinned
    let pin_config = $root | path join pin-config
    {
        groups: {
            g: ($root | path join group)
        }
        pins: [$pinned]
    } | to toml | save $pin_config
    with-env {WS_CONFIG: $pin_config} {
        assert equal (ws list | where path == $direct | length) 1
        assert equal (ws info pinned-alias).name pinned-alias
        assert equal (ws path pinned-alias) $direct
        ws rm pinned-alias | ignore
        assert ($direct | path exists)
        assert equal ($pinned | path type) null
    }
}

def closures [root: string] {
    for p in [one two] {
        let parent = (ws create $p --group g)
        let child = ws create ($parent.path | path join $"child-($p)")
        ws child add $child.path --parent $p --owned | ignore
    }
    let rows = [one two] | each {|p| ws status $p | first }
    let actual = ($rows | ws exec --children {|w|
        let input = $in
        {name: $w.name, same_input: ($w == $input), in_workspace: ($env.PWD == $w.path)}
    })
    assert equal ($actual | get name) [child-one child-two]
    assert ($actual | all {|r| $r.same_input and $r.in_workspace })
    assert equal (ws exec {|w| $in.name } one) one
    assert equal (['one' 'two'] | ws exec {|w| $w.name }) [one two]
    assert equal ('one' | ws exec {|w| $w.name }) [one]
    let missing = ws create ($root | path join gone)
    ws child add $missing.path --parent one | ignore
    rm --recursive $missing.path
    assert equal (ws status one | where missing | ws exec {|w| $w.path }) []
    assert equal (ws status one | ws exec {|w| $w.name }) [one child-one]
}

def --wrapped cli-json [cli: string, ...args: string] {
    let r = (^$cli ...$args --json | complete)
    assert equal $r.exit_code 0 $"ws ($args | str join ' '): ($r.stderr)"
    assert equal ($r.stdout | lines | length) 1 'expected one compact JSON value'
    $r.stdout | from json
}

def standalone [root: string, cli: string] {
    let repo = (cli-json $cli create source -g g --git)
    assert equal $repo.kind repo
    ^git -C $repo.path -c user.name=Tests -c user.email=tests@localhost commit --allow-empty -m initial | ignore
    let parent = (cli-json $cli create bundle --group g)
    let child = (
        (cli-json
            $cli
            worktree
            add
            topic
            --repo
            g/source
            --parent
            g/bundle
            --base
            HEAD
        )
    )
    assert equal $child.kind worktree
    assert equal (cli-json $cli info g/bundle | get children.0.path) $child.path
    assert equal (cli-json $cli status g/bundle) (ws status g/bundle)
    assert equal (cli-json $cli list -g g -k worktree | get path) (ws list --group g --kind worktree | get path)
    assert equal (^$cli path g/bundle | str trim --right) $parent.path
    let alias = $root | path join group topic-alias
    ^ln -s $child.path $alias
    let refused = (^$cli worktree rm g/topic-alias --force | complete)
    assert ($refused.exit_code != 0)
    assert ($refused.stderr | str contains 'real')
    assert equal (ws path g/topic-alias) $child.path
    ws rm g/topic-alias | ignore
    let deleted = (cli-json $cli child rm source -p g/bundle --delete)
    assert $deleted.deleted
    assert equal $deleted.kind worktree
    assert equal $deleted.missing false
    assert (not ($child.path | path exists))
    let dest = $root | path join 'explicit checkout'
    let added = (cli-json $cli worktree add topic -r g/source -d $dest)
    assert equal $added.path $dest
    assert (cli-json $cli worktree rm $dest -f | get removed)
    assert (not ($dest | path exists))
    assert equal (^git -C $repo.path branch --list topic | str trim) topic
    let reference = (cli-json $cli child add g/source --parent g/bundle)
    assert equal $reference.owned false
    let result = (cli-json $cli rm g/bundle -r)
    assert equal $result.detached_children [$repo.path]
    assert ($repo.path | path exists)
    assert equal (cli-json $cli doctor) (ws doctor)
    assert (cli-json $cli rm g/source --force | get removed)
}

export def run-tests [] {
    let tmp = mktemp -d | path expand
    const cli = path self ../bin/ws
    try {
        mkdir ($tmp | path join group) ($tmp | path join other) ($tmp | path join home)
        let cfg = $tmp | path join config
        {
            groups: {
                g: ($tmp | path join group)
                other: ($tmp | path join other)
            }
        } | to toml | save $cfg
        with-env {HOME: ($tmp | path join home), WS_CONFIG: $cfg, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null'} {
            aliases $tmp
            closures $tmp
            standalone $tmp $cli
        }
    } catch {|err|
        rm --recursive $tmp
        error make $err.raw
    }
    rm --recursive $tmp
}
