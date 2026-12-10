# Diagnostics regression fixtures. Run independently with:
# nu -n -c 'use tests/diagnostics.nu; diagnostics run-tests'
use std/assert
use ../ws/config.nu
use ../ws/status.nu

def expect-check [
    rows: list<record>
    name: string
    target: string
    ok: bool
    detail?: string
] {
    let matches = $rows | where {|r| $r.check == $name and $r.target == $target }
    assert equal ($matches | length) 1 $"expected one ($name) check at ($target): ($rows | to nuon)"
    assert equal $matches.0.ok $ok $"unexpected check: ($matches.0 | to nuon)"
    if $detail != null {
        assert ($matches.0.message | str contains $detail) $"expected '($detail)' in: ($matches.0.message)"
    }
}

def test-config [tmp: path] {
    let home_cfg = $env.HOME | path join .config ws config.toml
    let xdg_cfg = $env.XDG_CONFIG_HOME | path join ws config.toml
    mkdir ($home_cfg | path dirname) ($xdg_cfg | path dirname)
    "pins = ['~/home-pin']" | save $home_cfg
    "pins = ['~/xdg-pin']" | save $xdg_cfg
    with-env {WS_CONFIG: '  ', XDG_CONFIG_HOME: ''} {
        assert equal (config config-path) $home_cfg
        assert equal (config load).pins [($env.HOME | path join home-pin)]
    }
    with-env {WS_CONFIG: ''} {
        assert equal (config config-path) $xdg_cfg
        assert equal (config load).pins [($env.HOME | path join xdg-pin)]
    }

    # A missing explicit config is optional; do not silently use the XDG one.
    assert equal (config load) (config default-config)
    (expect-check
        (status run-doctor)
        config
        $env.WS_CONFIG
        true
        'using empty defaults'
    )
    mkdir ($tmp | path join real-root)
    ^ln -s ($tmp | path join real-root) ($tmp | path join aliased-root)
    ^ln -s ($tmp | path join real-root) ($tmp | path join aliased-pin)
    let custom = {
        groups: {
            personal: ($tmp | path join aliased-root)
        }
        pins: [
            ($tmp | path join aliased-pin)
        ]
        worktree: {include_file: '.local/includes', separator: '+'}
    }
    $custom | to toml | save $env.WS_CONFIG
    assert equal (config load) $custom
    let rows = (status run-doctor)
    expect-check $rows group $"personal -> ($custom.groups.personal)" true
    expect-check $rows pin $custom.pins.0 true
    with-env {WS_CONFIG: ($tmp | path join config.json)} {
        ^ln -s ($tmp | path join explicit) $env.WS_CONFIG
        assert equal (config load) $custom 'parser must ignore config filename suffix'
    }
    let absent = $tmp | path join missing-directory
    {
        groups: {missing: $absent}
        pins: [$absent]
    } | to toml | save --force $env.WS_CONFIG
    let missing = (status run-doctor)
    (expect-check
        $missing
        group
        $"missing -> ($absent)"
        false
        'directory missing'
    )
    expect-check $missing pin $absent false 'directory missing'

    for bad in [
        ['text', 'field'];
        ['invalid = [', 'TOML']
        ['groups = 12', 'groups']
        ['[groups]', null]
        ['groups = {work = false}', 'groups.work']
        ['groups = {work = " "}', 'groups.work']
        ['groups = {"bad/name" = "."}', 'group name']
        ['pins = "foo"', 'pins']
        ['pins = [{path = "foo"}]', 'pins[0]']
        ['pins = ["valid", " "]', 'pins[1]']
        ['worktree = []', 'worktree']
        ['worktree = {separator = 3}', 'worktree.separator']
        ['worktree = {separator = "../x/"}', 'worktree.separator']
        ['worktree = {include_file = true}', 'worktree.include_file']
        ['worktree = {include_file = ""}', 'worktree.include_file']
        ['worktree = {include_file = "/absolute"}', 'worktree.include_file']
        ['worktree = {include_file = "a/../outside"}', 'worktree.include_file']
        ['worktree = {include_file = ".../outside"}', 'worktree.include_file']
        ['worktree = {include_file = ".git/config"}', 'worktree.include_file']
    ] {
        $bad.text | save --force $env.WS_CONFIG
        if $bad.field == null {
            assert equal (config load) (config default-config)
            continue
        }
        let err = (
            try {
                config load | ignore
                null
            } catch {|e|
                $e.msg
            }
        )
        assert (
            $err != null and ($err | str contains $env.WS_CONFIG) and ($err | str contains $bad.field)
        ) $"unexpected config error: ($err)"
        with-env {PATH: []} {
            let doc = (status run-doctor)
            expect-check $doc config $env.WS_CONFIG false $bad.field
            expect-check $doc binary git false 'not found'
        }
        assert equal (open --raw $env.WS_CONFIG) $bad.text
    }
    with-env {WS_CONFIG: ($tmp | path join dangling-config)} {
        ^ln -s ($tmp | path join nowhere) $env.WS_CONFIG
        expect-check (status run-doctor) config $env.WS_CONFIG false 'regular TOML file'
    }
}

def test-workspaces [tmp: path] {
    let parent = $tmp | path join root parent
    let middle = $tmp | path join middle
    let broken = $middle | path join broken
    let bare = $tmp | path join bare
    let not_inside = $middle | path join not-inside
    let malformed = $middle | path join malformed
    let repo = $tmp | path join root repo
    let linked = $middle | path join linked
    let copied = $middle | path join copied
    mkdir $parent $broken $not_inside $malformed $copied
    ^git init -q --bare $bare
    ^git init -q -b main $repo
    ^git -C $repo -c user.name=test -c user.email=test@example.com commit -qm seed --allow-empty
    ^git -C $repo worktree add -q -b diag-test $linked
    cp ($linked | path join .git) ($copied | path join .git)
    "gitdir: ../does-not-exist\n" | save ($broken | path join .git)
    $"gitdir: ($bare)\n" | save ($not_inside | path join .git)
    assert equal (^git -C $not_inside rev-parse --is-inside-work-tree | str trim) 'false'
    let invalid = 'children = ['
    $invalid | save ($malformed | path join .ws.toml)
    {
        children: [
            {path: $middle, owned: true}
            {path: missing}
        ]
    } | to toml | save ($parent | path join .ws.toml)
    # Shared roots and a cycle: all registered paths are visited exactly once.
    {
        children: [
            {path: $parent}
            {path: broken}
            {path: not-inside}
            {path: malformed}
            {path: linked}
            {path: copied}
        ]
    } | to toml | save ($middle | path join .ws.toml)
    let cfg = {
        groups: {
            work: ($tmp | path join root)
        }
        pins: [$parent]
    }
    $cfg | to toml | save --force $env.WS_CONFIG
    let doc = (status run-doctor)
    expect-check $doc worktree $broken false 'broken worktree'
    expect-check $doc worktree $not_inside false 'not inside a work tree'
    expect-check $doc worktree $copied false 'backlink'
    expect-check $doc child $"($parent) -> missing" false 'missing child'
    (expect-check
        $doc
        ownership
        $"($parent) -> ($middle)"
        false
        'inside parent'
    )
    (expect-check
        $doc
        manifest
        ($malformed | path join .ws.toml)
        false
        'invalid .ws.toml'
    )
    assert ($linked not-in ($doc | where ok == false | get target))

    let rows = (status workspace-status $middle (config load))
    let failed = $rows | where path == $broken | first
    assert equal $failed.dirty null
    assert equal $failed.changes null
    assert ($failed.error | str contains 'git status failed')
    let clean = $rows | where path == $linked | first
    assert equal $clean.dirty false
    assert equal $clean.branch diag-test
    'local change' | save ($linked | path join note)
    assert equal (status git-status $linked worktree).changes 1
    let missing = status workspace-status $parent (config load) | where missing | first
    assert equal $missing.role child
    assert equal $missing.kind missing

    # A bad pin does not hide a valid group. Missing Git suppresses only Git
    # probes, not nested manifest/child diagnostics or configuration failures.
    let wrong_type = 'children = [{path = false}]'
    $wrong_type | save --force ($malformed | path join .ws.toml)
    $cfg | upsert pins [false] | to toml | save --force $env.WS_CONFIG
    with-env {PATH: []} {
        let without_git = (status run-doctor)
        expect-check $without_git binary git false 'not found'
        expect-check $without_git config $env.WS_CONFIG false 'pins[0]'
        expect-check $without_git group $"work -> ($cfg.groups.work)" true
        expect-check $without_git child $"($parent) -> missing" false 'missing child'
        expect-check $without_git manifest ($malformed | path join .ws.toml) false 'children[0].path'
        let unknown = (status git-status $linked worktree)
        assert equal $unknown.dirty null
        assert ($unknown.error | str contains 'git status failed')
    }
    assert equal (open --raw ($malformed | path join .ws.toml)) $wrong_type
    assert equal (open --raw ($linked | path join note)) 'local change'
    assert equal (^git -C $linked branch --show-current | str trim) diag-test
}

export def run-tests [] {
    let tmp = mktemp -d | path expand
    try {
        hide-env ...($env | columns | where $it =~ '^GIT_')
        with-env {
            HOME: ($tmp | path join home)
            WS_CONFIG: ($tmp | path join explicit)
            XDG_CONFIG_HOME: ($tmp | path join xdg)
            GIT_CONFIG_NOSYSTEM: '1'
            GIT_CONFIG_GLOBAL: '/dev/null'
        } {
            test-config $tmp
            test-workspaces $tmp
        }
    } catch {|err|
        rm --recursive --force $tmp
        $err.raw
    }
    rm --recursive --force $tmp
}
