# Removal deals in literal directory entries, not glob patterns or link targets.
export def contains [parent: string, entry: string] {
    let parts = $parent | path split
    ($entry | path split | take ($parts | length)) == $parts
}

export def check-ancestors [entry: string] {
    mut p = $entry | path dirname
    loop {
        if ($p | path type) == 'symlink' {
            error make {
                msg: $"refusing removal through symlink ancestor ($p); use the real path"
            }
        }
        let next = $p | path dirname
        if $p == $next { break }
        $p = $next
    }
}

export def key [entry: string] {
    let parts = $entry | path split
    if not ($entry | str starts-with '/') or ($parts | any {|s| $s =~ '^\.{2,}$' }) {
        error make {msg: $"expected an absolute removal entry without traversal: ($entry)"}
    }
    # A trailing slash asks the OS to follow a final link, even for lstat.
    let selected = $parts | path join
    check-ancestors $selected
    if ($selected | path type) == 'dir' {
        $selected | path expand --strict
    } else {
        ($selected | path dirname | path expand) | path join ($selected | path basename)
    }
}

export def identity [entry: string] {
    if ($entry | path type) == null { return null }
    let id = ls --all --long --directory $entry | first | select type inode created
    if $id.type != 'symlink' { return $id }
    let link = (^readlink $entry | complete)
    if $link.exit_code != 0 { error make {msg: $"cannot inspect symlink: ($entry)"} }
    $id | insert target ($link.stdout | str replace --regex '\n\z' '')
}

export def protect [entry: string, cfg: record] {

    # Unlinking a final alias does not erase the target, but must not invalidate
    # the shell's logical working directory.
    let link = ($entry | path type) == 'symlink'
    let cwd = if $link {
        $env.PWD | path expand --no-symlink
    } else {
        $env.PWD | path expand --strict
    }
    if (contains $entry $cwd) {
        error make {
            msg: $"refusing to remove current directory or ancestor: ($entry); retry from outside the workspace"
        }
    }
    if not $link {
        let protected = ['/' $env.HOME] | append ($cfg.groups | values)
        for dir in $protected {
            if (contains $entry ($dir | path expand)) {
                error make {
                    msg: $"refusing to remove protected root ($dir) or its ancestor: ($entry)"
                }
            }
        }
    }
}

export def stamp [manifest: string] {
    match ($manifest | path type) {
        null => null
        'file' => {
            open --raw $manifest | hash sha256
        }
        _ => { error make {msg: $"refusing non-regular manifest: ($manifest)"} }
    }
}

export def writable-dir [dir: string] {
    if (^test -w $dir | complete).exit_code != 0 or (^test -x $dir | complete).exit_code != 0 {
        error make {msg: $"cannot update entries in directory: ($dir)"}
    }
}

# A multi-action operation can fail after consuming a registration's target.
# This temporary sibling receipt records identities, never grants deletion
# authority. Replanning still requires all normal checks. It is also held over
# child deletion until the caller has persisted the detach. No receipt is
# created on a preflight rejection or for an ordinary single-action ws rm.
export def receipt-path [root: string] {
    $root | path dirname | path join $".ws-removal-($root | hash sha256).nuon"
}

export def check-receipt [root: string, --detach-only] {
    let file = (receipt-path $root)
    if ($file | path type) == null { return null }
    if ($file | path type) != 'file' {
        error make {msg: $"invalid removal retry receipt: ($file)"}
    }
    let text = (open --raw $file)
    let prior = $text | from nuon
    if $prior.version != 1 or $prior.root != $root or $root not-in $prior.entries.path {
        error make {msg: $"invalid removal retry receipt: ($file)"}
    }
    for row in $prior.entries {
        if not (contains $root $row.path) or ($row.path | path split | any {|s| $s =~ '^\.{2,}$' }) {
            error make {msg: $"invalid removal retry entry in ($file)"}
        }
        check-ancestors $row.path
        let id = (identity $row.path)
        if not $detach_only and $id != null and $id != $row.id {
            error make {
                msg: $"removal retry refused: substitute entry at ($row.path); reconcile it before retrying"
            }
        }
    }
    {
        file: $file
        digest: ($text | hash sha256)
        entries: $prior.entries
        owner: $prior.owner
    }
}

export def hold [
    root: string
    entries: list<any>
    prior
    owner
] {
    if $prior != null {
        if $prior.owner != $owner {
            error make {
                msg: $"unfinished removal at ($root); retry the original removal or child detach"
            }
        }
        for row in $entries {
            if $row.id != null and $row not-in $prior.entries {
                error make {msg: $"removal retry refused: new deletion target ($row.path)"}
            }
        }
        return $prior
    }
    let file = (receipt-path $root)
    let text = ({
        version: 1
        root: $root
        entries: $entries
        owner: $owner
    } | to nuon)
    $text | save --raw $file
    {
        file: $file
        digest: ($text | hash sha256)
        entries: $entries
        owner: $owner
    }
}

export def release [receipt] {
    if $receipt == null { return }
    check-ancestors $receipt.file
    if (stamp $receipt.file) != $receipt.digest {
        error make {msg: $"removal retry receipt changed: ($receipt.file)"}
    }
    rm $receipt.file
}
