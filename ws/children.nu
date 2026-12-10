# Explicit child workspace manifest (`.ws.toml`) management.

export const MANIFEST_NAME = '.ws.toml'

export def detect-kind [dir: path]: nothing -> string {
    if ($dir | path type) != 'dir' {
        return 'missing'
    }
    let dotgit = $dir | path join '.git'
    match ($dotgit | path type) {
        'dir' => 'repo'
        'file' => 'worktree'
        _ => 'default'
    }
}

export def manifest-path [parent: path]: nothing -> string {
    $parent | path expand | path join $MANIFEST_NAME
}

# Unlike `path type`, distinguish an unavailable entry from a failed lookup.
def entry-type [p: string] {
    let kind: any = $p | path type
    if $kind != null { return $kind }
    try {
        ls --all --directory $p | first | get type
    } catch {|err|
        if $err.details.code in ['nu::shell::io::not_found' 'nu::shell::io::file_not_found'] {
            null
        } else if $err.details.help == 'no matches found' {
            # ls can report a glob miss for a *literal* missing path containing
            # brackets. Confirm absence from the actual parent in that case.
            let dir = $p | path dirname
            if ($dir != $p) and ((entry-type $dir) == null) { return null }
            if (ls --all $dir | any {|row| ($row.name | path basename) == ($p | path basename) }) {
                error make $err
            }
            null
        } else {
            error make $err
        }
    }
}

def manifest-content [manifest: string] {
    let kind = (entry-type $manifest)
    if $kind == null { return null }
    if $kind != 'file' {
        error make {msg: $"($manifest) must be a regular file, not ($kind)"}
    }
    let text = open --raw $manifest | collect
    if ($text | describe) != 'string' { error make {msg: 'manifest is not valid UTF-8'} }
    $text
}

def check-schema [doc, marker: string] {
    if not ($doc | describe | str starts-with 'record') {
        error make {msg: 'root must be a TOML table'}
    }
    let entries = $doc.children? | default []
    if not (($entries | describe) =~ '^(list|table)') {
        error make {msg: "'children' must be an array of tables"}
    }
    for row in ($entries | enumerate) {
        let e = $row.item
        let id = $"children[($row.index)]"
        if not ($e | describe | str starts-with 'record') {
            error make {msg: $"($id) must be a table"}
        }
        if (($e.path? | describe) != 'string') or ($e.path | str trim | is-empty) or ($e.path | str contains (char nul)) or ($e.path | str starts-with $marker) {
            error make {msg: $"($id).path must be a nonempty path string"}
        }
        if ('owned' in $e) and (($e.owned | describe) != 'bool') {
            error make {msg: $"($id).owned must be a boolean"}
        }
    }
}

# Nu's TOML reader collapses local date/time types into datetime/string. Keep
# the native parsed document for callers and a lossless editable version for
# writes. Skip whole TOML strings and comments; only tag bare temporal tokens.
# First parse the original, so tagging can never make an invalid document valid.
const TEMPORAL = r#'(?<![A-Za-z0-9_-])(?:\d{4}-\d\d-\d\d(?:[Tt ]\d\d:\d\d(?::\d\d(?:\.\d+)?)?(?:[Zz]|[+-]\d\d:\d\d)?)?|\d\d:\d\d(?::\d\d(?:\.\d+)?)?)(?![A-Za-z0-9_-])'#
const TOML_TEXT = r#'(?s:"""(?:\\.|(?!""")[^\\])*"{3,5}|'''(?:(?!''').)*'{3,5}|"(?:\\.|[^"\\])*"|'[^']*')|#[^\r\n]*'#

def editable-doc [content: string, marker: string]: nothing -> record {
    let tokens = $TOML_TEXT + '|(?<temporal>' + $TEMPORAL + ')'
    $content | str replace --all --regex $tokens {|stamp|
        let token = $in
        if ($stamp | is-empty) { $token } else { $'"($marker)($stamp)"' }
    } | from toml
}

def render [doc: record, marker: string]: nothing -> string {
    let text = $doc | to toml | str replace --all --regex ('"' + $marker + '([^"]+)"') '$1'
    if ($text | str contains $marker) { error make {msg: 'could not preserve TOML literal'} }
    $text
}

# Keep the exact original for optimistic write checks (including an absent file).
def snapshot [parent: path]: nothing -> record {
    let manifest = (manifest-path $parent)
    try {
        let content = (manifest-content $manifest)
        let doc = if $content == null {
            {}
        } else {
            $content | from toml
        }
        let marker = $"!ws-(random uuid)!"
        let editable = if ($content != null) and ($content =~ $TEMPORAL) { editable-doc $content $marker } else { $doc }
        check-schema $editable $marker
        {
            manifest: $manifest
            content: $content
            doc: $doc
            editable: $editable
            marker: $marker
        }
    } catch {|err|
        error make {msg: $"invalid manifest ($manifest): ($err.msg)"}
    }
}

export def load-manifest [parent: path]: nothing -> record {
    (snapshot $parent).doc
}

export def validate-manifest [parent: path]: nothing -> record {
    try {
        let state = (snapshot $parent)
        {
            exists: ($state.content != null)
            ok: true
            error: null
        }
    } catch {|err|
        {exists: true, ok: false, error: $err.msg}
    }
}

# Keep the unnormalized spelling until ownership has checked even ancestors
# that a subsequent `..` would otherwise hide.
def absolute-spelling [base: string, raw: string]: nothing -> string {
    if ($raw | str starts-with '/') { return $raw }
    if ($raw | str starts-with '~') {
        let parts = $raw | path split
        return (
            [
                ($parts.0 | path expand --no-symlink)
            ]
            | append ($parts | skip 1)
            | path join
        )
    }
    $base | path join $raw
}

export def child-entry-path [parent: path, raw_path: string]: nothing -> string {
    absolute-spelling ($parent | path expand --no-symlink) $raw_path | path expand --no-symlink
}

def child-record [parent: path, entry: record]: nothing -> record {
    let resolved = (
        absolute-spelling ($parent | path expand --no-symlink) $entry.path
        | path expand
    )
    let kind = (detect-kind $resolved)
    {
        name: ($resolved | path basename)
        path: $resolved
        raw_path: $entry.path
        owned: ($entry.owned? | default false)
        kind: $kind
        missing: ($kind == 'missing')
    }
}

export def manifest-children [parent: path, doc: record]: nothing -> list<record> {
    $doc.children? | default [] | each {|e| child-record $parent $e }
}

export def read-children [parent: path]: nothing -> list<record> {
    try { manifest-children $parent (load-manifest $parent) } catch { [] }
}

def strictly-under [child: string, parent: string]: nothing -> bool {
    try {
        $child | path relative-to $parent | is-not-empty
    } catch {
        false
    }
}

export def assert-owned [parent: path, child: record] {
    if not $child.owned { error make {msg: $"refusing to delete non-owned child: ($child.raw_path)"} }
    let base = $parent | path expand --no-symlink
    let real_base = $parent | path expand --strict
    let spelling = (absolute-spelling $base $child.raw_path)
    let selected = $spelling | path expand --no-symlink
    let reason = $"owned child must be strictly inside parent ($base): ($child.raw_path)"
    if not (strictly-under $selected $base) { error make {msg: $reason} }

    # Check every intermediate entry below (or diverging from) the supplied
    # parent. A final symlink is an entry, but may not claim an external target.
    let parts = $spelling | path split
    mut prefix = $parts.0
    let end = ($parts | length) - 2
    for step in ($parts | skip 1 | enumerate) {
        let part = $step.item
        if $part == '..' {
            if (entry-type $prefix) != 'dir' {
                error make {msg: $"unsafe traversal in owned child path: ($spelling)"}
            }
            $prefix = ($prefix | path dirname)
        } else if $part =~ '^\.\.\.+$' {
            error make {msg: $"ambiguous traversal in owned child path: ($spelling)"}
        } else {
            $prefix = ($prefix | path join $part)
            if ($step.index == $end) or ($prefix == $base) or (strictly-under $base $prefix) { continue }
            let t = (entry-type $prefix)
            if ($t != null) and ($t != 'dir') {
                error make {
                    msg: $"unsafe intermediate ($t) in owned child path: ($prefix)"
                }
            }
        }
    }
    let kind = (entry-type $selected)
    let physical = if $kind == null {
        # No intermediate symlinks, so a missing suffix projects below real_base.
        $real_base | path join ($selected | path relative-to $base)
    } else {
        let real = (
            try {
                $selected | path expand --strict
            } catch {
                error make {msg: $"unresolvable owned child: ($selected)"}
            }
        )
        if ($real | path type) != 'dir' { error make {msg: $"owned child is not a directory: ($selected)"} }
        $real
    }
    if not (strictly-under $physical $real_base) { error make {msg: $reason} }
    let paths = if $kind == null { [$physical $selected] } else { [$physical] }
    if ($child.path not-in $paths) or (('missing' in $child) and ($child.missing != ($kind == null))) {
        error make {msg: $"owned child target changed: ($selected)"}
    }
}

def assert-current [state: record] {
    if (manifest-content $state.manifest) != $state.content {
        error make {msg: $"manifest changed during update: ($state.manifest); retry"}
    }
}

def replace-manifest [state: record, doc: record] {
    assert-current $state
    if ($doc | is-empty) {
        if $state.content != null { rm $state.manifest }
        return
    }
    let tmp = mktemp --tmpdir-path ($state.manifest | path dirname) '.ws.toml.XXXXXXXX'
    try {
        if $state.content != null {
            cp --no-dereference --preserve [mode] $state.manifest $tmp
            if (entry-type $tmp) != 'file' { error make {msg: $"manifest changed: ($state.manifest)"} }
        }
        render $doc $state.marker | save --raw --force $tmp
        assert-current $state
        mv --force $tmp $state.manifest
    } catch {|err|
        rm --force $tmp
        error make $err
    }
}

def store-entries [state: record, entries: list<any>] {
    let doc = if ($entries | is-empty) {
        $state.editable | reject -o children
    } else {
        $state.editable | upsert children $entries
    }
    # Serialize ws writers so two of them cannot both pass the same snapshot
    # check before renaming. Never steal another invocation's lock.
    let lock = $"($state.manifest).lock"
    let acquired = (^mkdir $lock | complete)
    if $acquired.exit_code != 0 {
        error make {msg: $"cannot lock ($state.manifest): ($acquired.stderr | str trim)"}
    }
    try { replace-manifest $state $doc } catch {|err|
        rm $lock
        error make $err
    }
    rm $lock
}

export def add-child [parent: path, child: path, --owned]: nothing -> record {
    let parent_dir = $parent | path expand --no-symlink
    let spelling = (absolute-spelling $env.PWD $child)
    let selected = $spelling | path expand --no-symlink
    let child_dir = $child | path expand

    if (($parent_dir | path expand) | path type) != 'dir' {
        error make {msg: $"parent workspace directory does not exist: ($parent_dir)"}
    }
    if ($child_dir | path type) != 'dir' {
        error make {msg: $"child workspace directory does not exist: ($child_dir)"}
    }
    if ($parent_dir | path expand) == $child_dir {
        error make {msg: $"workspace cannot be a child of itself: ($parent_dir)"}
    }

    let state = (snapshot $parent_dir)
    if $owned {
        assert-owned $parent_dir {owned: true, path: $child_dir, raw_path: $spelling}
    }
    let raw = if (strictly-under $selected $parent_dir) {
        $selected | path relative-to $parent_dir
    } else { $selected }
    let entries = $state.editable.children? | default []
    let matches = $entries | where {|e| (child-entry-path $parent_dir $e.path) == $selected }
    if ($matches | length) > 1 { error make {msg: $"ambiguous existing child entry: ($selected)"} }
    let updated = if ($matches | is-empty) {
        {path: $raw, owned: $owned}
    } else {
        $matches.0 | upsert owned $owned
    }
    let result = (child-record $parent_dir $updated)
    if ($result.path != $child_dir) or $result.missing {
        error make {
            msg: $"selected entry does not resolve to the requested child: ($spelling)"
        }
    }
    # A legacy spelling for the same selected entry may itself traverse a link.
    if $owned { assert-owned $parent_dir $result }
    let next = if ($matches | is-empty) {
        $entries | append $updated
    } else {
        $entries | each {|e| if $e.path == $updated.path { $updated } else { $e } }
    }
    store-entries $state $next
    $result
}

export def find-child [parent: path, child_ref: string, --resolved-path: any]: nothing -> record {
    let parent_dir = $parent | path expand --no-symlink
    let state = (snapshot $parent_dir)
    let existing = ($state.editable.children? | default [] | each {|e|
        child-record $parent_dir $e | insert manifest_entry (render $e $state.marker)
    })
    if ($existing | is-empty) {
        error make {msg: $"workspace has no children: ($parent_dir)"}
    }

    if ($child_ref | str trim | is-empty) { error make {msg: 'child reference must not be empty'} }
    let selected = (child-entry-path $parent_dir $child_ref)
    mut matches = $existing | where raw_path == $child_ref
    if ($matches | is-empty) {
        $matches = ($existing | where {|e|
            let entry = (child-entry-path $parent_dir $e.raw_path)
            ($entry == $selected) or (($resolved_path != null) and ($entry == ($resolved_path | path expand --no-symlink)))
        })
    }
    if ($matches | is-empty) {
        let expanded_ref = $selected | path expand
        let hint = if $resolved_path == null {
            null
        } else {
            $resolved_path | path expand
        }
        $matches = ($existing | where {|e|
            let basename = child-entry-path $parent_dir $e.raw_path | path basename
            ($e.path == $expanded_ref) or ($e.path == $hint) or ($e.name == $child_ref) or ($basename == $child_ref)
        })
    }

    if ($matches | is-empty) {
        error make {msg: $"child not found in ($parent_dir): ($child_ref)"}
    }
    if ($matches | length) > 1 {
        let names = $matches | get path | str join ', '
        error make {msg: $"ambiguous child reference '($child_ref)': ($names)"}
    }

    $matches | first
}

export def detach-selected [parent: path, selected: record]: nothing -> record {
    let state = (snapshot $parent)
    let entries = $state.editable.children? | default []
    let matching = $entries | where path == $selected.raw_path
    if (($matching | length) != 1) or ((render $matching.0 $state.marker) != $selected.manifest_entry) {
        error make {
            msg: $"selected child registration changed: ($selected.raw_path); no entry detached"
        }
    }
    store-entries $state ($entries | where path != $selected.raw_path)
    $selected | reject manifest_entry
}

export def detach-child [parent: path, child_ref: string, --resolved-path: any]: nothing -> record {
    let selected = (find-child $parent $child_ref --resolved-path=$resolved_path)
    detach-selected $parent $selected
}
