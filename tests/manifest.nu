use std/assert
use ../ws/children.nu

def rejects [message: string, action: closure] {
    let diagnostic = (
        try {
            do $action | ignore
            null
        } catch {|err|
            $err.msg
        }
    )
    assert ($diagnostic != null) $"expected an error containing: ($message)"
    assert ($diagnostic | str contains $message) $"expected '($message)' in: ($diagnostic)"
}

def invalid-documents [root: path] {
    let parent = $root | path join 'manifest [test]'
    let child = $parent | path join 'child'
    let manifest = $parent | path join '.ws.toml'
    mkdir $child
    'child files' | save ($child | path join 'sentinel')
    assert equal (children load-manifest $parent) {}
    assert equal (children validate-manifest $parent) {exists: false, ok: true, error: null}
    '' | save --raw $manifest
    assert equal (children load-manifest $parent) {}
    assert equal (children validate-manifest $parent) {exists: true, ok: true, error: null}
    for bad in [
        {text: 'not = [', error: 'invalid manifest'}
        {text: 'children = {}', error: 'array of tables'}
        {text: 'children = ["child"]', error: 'children[0] must be a table'}
        {text: 'children = [{}]', error: 'children[0].path'}
        {
            text: 'children = [{path = "ok"}, {path = 1}]'
            error: 'children[1].path'
        }
        {text: 'children = [{path = "   "}]', error: 'children[0].path'}
        {text: 'children = [{path = "\u0000"}]', error: 'children[0].path'}
        {text: 'children = [{path = 07:32:00}]', error: 'children[0].path'}
        {
            text: 'children = [{path = "child", owned = "false"}]'
            error: 'children[0].owned'
        }
    ] {
        $bad.text | save --force --raw $manifest
        let report = (children validate-manifest $parent)
        assert $report.exists
        assert (not $report.ok)
        assert ($report.error | str contains $manifest)
        assert ($report.error | str contains $bad.error)
        assert equal (children read-children $parent) []
        rejects $bad.error { children find-child $parent 'child' }
        rejects $bad.error { children add-child $parent $child --owned }
        assert equal (open --raw $manifest) $bad.text
        assert equal (open --raw ($child | path join 'sentinel')) 'child files'
    }

    0x[ff] | save --raw --force $manifest
    rejects 'invalid manifest' { children add-child $parent $child }
    assert equal (open --raw $manifest | into binary) 0x[ff]

    let outside = $root | path join 'unrelated.toml'
    'a = "untouched"' | save --raw $outside
    rm $manifest
    ^ln -s $outside $manifest
    rejects 'regular file' { children add-child $parent $child }
    assert equal (open --raw $outside) 'a = "untouched"'
    assert equal ($manifest | path type) 'symlink'
    rm $outside
    rejects 'regular file' { children add-child $parent $child }
    assert (not ($outside | path exists))
    assert equal ($manifest | path type) 'symlink'
    rm $manifest
    mkdir $manifest
    rejects 'regular file' { children add-child $parent $child }
    assert equal ($manifest | path type) 'dir'
    rm $manifest
    children add-child $parent $child --owned | ignore
    let original = (open --raw $manifest)
    let lock = $parent | path join '.ws.toml.lock'
    mkdir $lock
    rejects 'cannot lock' { children add-child $parent $child }
    assert equal (open --raw $manifest) $original
    assert equal ($lock | path type) 'dir'
    rm $lock
    let selected = (children find-child $parent 'child')
    children detach-selected $parent $selected | ignore
    assert (not ($manifest | path exists --no-symlink))

    if not (is-admin) {
        let content = 'children = [{path = "child"}]'
        $content | save --raw $manifest
        ^chmod 000 $manifest
        try {
            assert (not (children validate-manifest $parent).ok)
            rejects 'invalid manifest' { children add-child $parent $child }
        } catch {|err|
            ^chmod 600 $manifest
            error make $err
        }
        ^chmod 600 $manifest
        assert equal (open --raw $manifest) $content

        ^chmod 000 $parent
        try {
            rejects 'invalid manifest' { children load-manifest $parent }
        } catch {|err|
            ^chmod 700 $parent
            error make $err
        }
        ^chmod 700 $parent
        assert equal (open --raw $manifest) $content
    }
}

def ownership [root: path] {
    let parent = $root | path join 'p'
    let nested = $parent | path join 'team' 'nested'
    let external = $root | path join 'p-neighbor'
    let manifest = $parent | path join '.ws.toml'
    mkdir $nested $external
    'preserve' | save ($external | path join 'sentinel')

    let child = (children add-child $parent $nested --owned)
    assert equal $child {name: nested, path: $nested, raw_path: 'team/nested', owned: true, kind: default, missing: false}
    children assert-owned $parent $child
    assert equal (children child-entry-path $parent $child.raw_path) $nested
    let original = (open --raw $manifest)

    rejects 'strictly inside parent' { children add-child $parent $external --owned }
    rejects 'child of itself' { children add-child $parent $parent --owned }
    let inward = $external | path join 'in'
    ^ln -s $nested $inward
    rejects 'strictly inside parent' { children add-child $parent $inward --owned }
    let outward = $parent | path join 'out'
    ^ln -s $external $outward
    rejects 'strictly inside parent' { children add-child $parent $outward --owned }
    let hop = $parent | path join 'hop'
    ^ln -s ($parent | path join 'team') $hop
    rejects 'unsafe intermediate symlink' { children add-child $parent ($hop | path join 'nested') --owned }
    rejects 'unsafe intermediate symlink' {
        children assert-owned $parent {owned: true, raw_path: 'hop/../team/nested', path: $nested}
    }
    rejects 'unsafe intermediate symlink' {
        children assert-owned $parent {owned: true, raw_path: 'out/missing', path: ($outward | path join 'missing')}
    }
    rejects 'unsafe traversal' {
        children assert-owned $parent {owned: true, raw_path: 'team/nested/missing/..', path: $nested}
    }
    assert equal (open --raw $manifest) $original
    assert equal (open --raw ($external | path join 'sentinel')) 'preserve'

    # A formerly-accepted external owned child is valid data, not deletion authority.
    let reference = (children add-child $parent $external)
    assert (not $reference.owned)
    rejects 'non-owned' { children assert-owned $parent $reference }
    let legacy = {path: $external, owned: true, note: 'manually registered'}
    let keep = {path: 'team/nested', owned: true, label: 'custom'}
    {
        owner: {team: 'dai'}
        children: [$legacy $keep]
    } | to toml | save --raw --force $manifest
    let bytes = (open --raw $manifest)
    let selected = (children find-child $parent $external)
    assert equal (children read-children $parent | length) 2
    assert $selected.owned
    assert (children validate-manifest $parent).ok
    rejects 'strictly inside parent' { children assert-owned $parent $selected }
    assert equal (open --raw $manifest) $bytes
    children detach-selected $parent $selected | ignore
    assert equal (children load-manifest $parent) {owner: {team: 'dai'}, children: [$keep]}
    assert equal (open --raw ($external | path join 'sentinel')) 'preserve'

    rm $nested
    let missing = (children find-child $parent 'nested')
    assert $missing.missing
    children assert-owned $parent $missing
    let detached = (children detach-selected $parent $missing)
    assert $detached.missing
    assert equal $detached.kind 'missing'
    assert equal (children load-manifest $parent) {owner: {team: 'dai'}}
}

def stable-detach [root: path] {
    let parent = $root | path join 'stable'
    let real = $parent | path join 'real'
    let alias = $parent | path join 'alias'
    let manifest = $parent | path join '.ws.toml'
    mkdir $real
    ^ln -s $real $alias
    let keep = {
        path: real
        tag: {a: 1}
    }
    let chosen = {path: alias, owned: true, tag: 'selected'}
    {
        children: [$keep $chosen]
    } | to toml | save --raw $manifest
    let selected = (children find-child $parent 'alias' --resolved-path=$real)
    assert equal $selected.raw_path 'alias'
    assert equal $selected.path $real
    assert equal (children child-entry-path $parent $selected.raw_path) $alias
    children assert-owned $parent $selected
    # Updates keep the selected spelling and extras; aliases aren't duplicates.
    children add-child $parent $real --owned | ignore
    let updated = $keep | insert owned true
    assert equal (children load-manifest $parent).children [$updated $chosen]
    let changed = $chosen | update tag 'changed elsewhere'
    for entries in [
        [$updated $changed]
        [$updated]
        [$chosen $chosen $updated]
    ] {
        {children: $entries} | to toml | save --raw --force $manifest
        let before = (open --raw $manifest)
        rejects 'registration changed' { children detach-selected $parent $selected }
        assert equal (open --raw $manifest) $before
        assert equal ($real | path type) 'dir'
        assert equal ($alias | path type) 'symlink'
    }
    # Another writer reorders entries and updates unrelated metadata. Never use
    # an index or re-resolve the alias after its on-disk entry was unlinked.
    {
        children: [$chosen $updated]
        revision: 3
    } | to toml | save --raw --force $manifest
    rm $alias
    let detached = (children detach-selected $parent $selected)
    assert equal $detached ($selected | reject manifest_entry)
    assert (not $detached.missing)
    assert equal $detached.path $real
    assert equal (children load-manifest $parent) {children: [$updated], revision: 3}
    assert equal ($real | path type) 'dir'
    assert equal (
        ls --all $parent
        | get name
        | each {|s| $s | path basename }
        | sort
    ) ['.ws.toml' real]
}

def temporal-metadata [root: path] {
    let parent = $root | path join 'calendar'
    let child = $parent | path join '23:01:00'
    let manifest = $parent | path join '.ws.toml'
    mkdir $child
    let initial = r#'children = [{path = "23:01:00", added = 1979-05-27}]
date = 1979-05-27
time = 07:32:00
local = 1979-05-27 07:32:00.123
offset = 1979-05-27T07:32:00-07:00
string = "07:32:00"
quoted = """A "date" is not a literal: 1979-05-27"""
literal = '''17:35:00'''
[1979-05-27]
examples = [12:35:00, 2026-01-01] # dates in arrays
'#
    $initial | save --raw $manifest
    let before = (children load-manifest $parent)
    children add-child $parent $child --owned | ignore
    let bytes = (open --raw $manifest)
    for token in [
        'date = 1979-05-27'
        'time = 07:32:00'
        'local = 1979-05-27 07:32:00.123'
        'added = 1979-05-27'
        '[1979-05-27]'
    ] {
        assert ($bytes | str contains $token) $"lost TOML literal: ($token)"
    }
    assert ($bytes =~ 'examples = \[\s*12:35:00,\s*2026-01-01,?\s*\]')
    let after = (children load-manifest $parent)
    assert equal ($before | reject children) ($after | reject children)
    assert equal $after.children.0.path '23:01:00'
    assert equal $after.children.0.added $before.children.0.added
    let selected = (children find-child $parent '23:01:00')
    children detach-selected $parent $selected | ignore
    assert equal (children load-manifest $parent) ($before | reject children)
}

export def run-tests [] {
    let root = mktemp -d | path expand
    try {
        invalid-documents $root
        ownership $root
        stable-detach $root
        temporal-metadata $root
    } catch {|err|
        rm --recursive --force $root
        error make $err
    }
    rm --recursive --force $root
}
