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

export def read-children [parent: path]: nothing -> list<record> {
    let parent_dir = ($parent | path expand)
    let manifest = (manifest-path $parent_dir)
    if ($manifest | path type) != 'file' {
        return []
    }

    let raw = (open $manifest)
    let entries = ($raw.children? | default [])

    $entries | each {|entry|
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
    if ($entries | is-empty) {
        if ($manifest | path exists) {
            rm $manifest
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

    { children: $serialized } | to toml | save --force $manifest
}

def format-stored-path [parent: path, child: path]: nothing -> string {
    let parent_dir = ($parent | path expand)
    let child_dir = ($child | path expand)
    let prefix = $"($parent_dir)/"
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

export def detach-child [
    parent: path
    child_ref: string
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

    let matches = (
        $existing | where {|e|
            ($e.path == $expanded_ref) or ($e.raw_path == $child_ref) or ($e.name == $child_ref)
        }
    )

    if ($matches | is-empty) {
        error make { msg: $"child not found in ($parent_dir): ($child_ref)" }
    }
    if ($matches | length) > 1 {
        let names = ($matches | get path | str join ', ')
        error make { msg: $"ambiguous child reference '($child_ref)': ($names)" }
    }

    let removed = ($matches | first)
    let remaining = ($existing | where {|e| $e.path != $removed.path })
    write-children $parent_dir $remaining
    $removed
}
