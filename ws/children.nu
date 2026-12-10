# Explicit child workspace manifest (`.ws.toml`) management.

export const MANIFEST_NAME = '.ws.toml'

export def detect-kind [dir: path]: nothing -> string {
    if ($dir | path type) != 'dir' {
        return 'missing'
    }
    let dotgit = ($dir | path join '.git')
    match ($dotgit | path type) {
        'dir' => 'repo'
        'file' => 'worktree'
        _ => 'default'
    }
}

export def manifest-path [parent: path]: nothing -> path {
    $parent | path expand | path join $MANIFEST_NAME
}

export def validate-manifest [parent: path]: nothing -> record {
    let manifest = (manifest-path $parent)
    if ($manifest | path type) != 'file' {
        return { exists: false, ok: true, error: null }
    }

    let parsed = (
        try {
            { ok: true, data: (open $manifest), error: null }
        } catch {|err|
            { ok: false, data: null, error: $err.msg }
        }
    )
    if not $parsed.ok {
        return { exists: true, ok: false, error: $parsed.error }
    }

    let raw = $parsed.data
    if not (($raw | describe) | str starts-with 'record') {
        return { exists: true, ok: false, error: 'manifest root must be a TOML table' }
    }

    if ('children' in $raw) {
        let entries = $raw.children
        let t = ($entries | describe)
        if not (($t | str starts-with 'list') or ($t | str starts-with 'table')) {
            return { exists: true, ok: false, error: "'children' must be an array of tables" }
        }
        for entry in $entries {
            if not ((($entry | describe) | str starts-with 'record') and ('path' in $entry)) {
                return { exists: true, ok: false, error: "each child entry must be a table with a 'path' field" }
            }
        }
    }

    { exists: true, ok: true, error: null }
}

export def read-children [parent: path]: nothing -> list<record> {
    let parent_dir = ($parent | path expand)
    let manifest = (manifest-path $parent_dir)
    if ($manifest | path type) != 'file' {
        return []
    }

    let raw = (try { open $manifest } catch { return [] })
    if not (($raw | describe) | str starts-with 'record') {
        return []
    }

    let entries = ($raw.children? | default [])
    let t = ($entries | describe)
    if not (($t | str starts-with 'list') or ($t | str starts-with 'table')) {
        return []
    }

    $entries
    | where {|entry| (($entry | describe) | str starts-with 'record') and ('path' in $entry) }
    | each {|entry|
        let raw_path = ($entry.path | into string)
        let resolved = if ($raw_path | str starts-with '/') or ($raw_path | str starts-with '~') {
            $raw_path | path expand
        } else {
            $parent_dir | path join $raw_path | path expand
        }
        let exists = (($resolved | path type) == 'dir')
        let kind = if $exists { detect-kind $resolved } else { 'missing' }
        {
            name: ($resolved | path basename)
            path: $resolved
            raw_path: $raw_path
            owned: ($entry.owned? | default false)
            kind: $kind
            missing: (not $exists)
        }
    }
}

export def write-children [parent: path, entries: list<record>] {
    let manifest = (manifest-path $parent)
    let existing_doc = if ($manifest | path type) == 'file' {
        try {
            let doc = (open $manifest)
            if (($doc | describe) | str starts-with 'record') { $doc } else { {} }
        } catch {
            {}
        }
    } else {
        {}
    }

    if ($entries | is-empty) {
        let remaining = ($existing_doc | reject -o children)
        if ($remaining | is-empty) {
            if ($manifest | path exists) {
                rm $manifest
            }
        } else {
            $remaining | to toml | save --force $manifest
        }
        return
    }

    let serialized = (
        $entries | each {|entry|
            {
                path: $entry.raw_path
                owned: ($entry.owned? | default false)
            }
        }
    )

    $existing_doc | upsert children $serialized | to toml | save --force $manifest
}

def format-stored-path [parent: path, child: path]: nothing -> string {
    let parent_dir = ($parent | path expand)
    let child_dir = ($child | path expand)
    let prefix = if $parent_dir == '/' { '/' } else { $"($parent_dir)/" }
    if ($child_dir | str starts-with $prefix) {
        $child_dir | path relative-to $parent_dir
    } else {
        $child_dir
    }
}

export def add-child [
    parent: path
    child: path
    --owned
]: nothing -> record {
    let parent_dir = ($parent | path expand)
    let child_dir = ($child | path expand)

    if ($parent_dir | path type) != 'dir' {
        error make { msg: $"parent workspace directory does not exist: ($parent_dir)" }
    }
    if ($child_dir | path type) != 'dir' {
        error make { msg: $"child workspace directory does not exist: ($child_dir)" }
    }
    if $parent_dir == $child_dir {
        error make { msg: $"workspace cannot be a child of itself: ($parent_dir)" }
    }

    let existing = (read-children $parent_dir)
    let raw_path = (format-stored-path $parent_dir $child_dir)
    let new_entry = {
        name: ($child_dir | path basename)
        path: $child_dir
        raw_path: $raw_path
        owned: $owned
        kind: (detect-kind $child_dir)
        missing: false
    }

    let filtered = ($existing | where {|e| $e.path != $child_dir })
    write-children $parent_dir ($filtered | append $new_entry)
    $new_entry
}

export def find-child [
    parent: path
    child_ref: string
    --resolved-path: any
]: nothing -> record {
    let parent_dir = ($parent | path expand)
    let existing = (read-children $parent_dir)
    if ($existing | is-empty) {
        error make { msg: $"workspace has no children: ($parent_dir)" }
    }

    let expanded_ref = if ($child_ref | str starts-with '/') or ($child_ref | str starts-with '~') {
        $child_ref | path expand
    } else {
        $parent_dir | path join $child_ref | path expand
    }

    let resolved_expanded = if ($resolved_path != null) and (($resolved_path | into string | str trim) | is-not-empty) {
        $resolved_path | path expand
    } else {
        null
    }

    let matches = (
        $existing | where {|e|
            (
                ($e.path == $expanded_ref)
                or (($resolved_expanded != null) and ($e.path == $resolved_expanded))
                or ($e.raw_path == $child_ref)
                or ($e.name == $child_ref)
            )
        }
    )

    if ($matches | is-empty) {
        error make { msg: $"child not found in ($parent_dir): ($child_ref)" }
    }
    if ($matches | length) > 1 {
        let names = ($matches | get path | str join ', ')
        error make { msg: $"ambiguous child reference '($child_ref)': ($names)" }
    }

    $matches | first
}

export def detach-child [
    parent: path
    child_ref: string
    --resolved-path: any
]: nothing -> record {
    let parent_dir = ($parent | path expand)
    let existing = (read-children $parent_dir)
    let removed = (find-child $parent_dir $child_ref --resolved-path=$resolved_path)
    let remaining = ($existing | where {|e| $e.path != $removed.path })
    write-children $parent_dir $remaining
    $removed
}
