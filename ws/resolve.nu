# Ergonomic workspace target resolution and Nushell tab completion.

use config.nu
use discover.nu

export def complete-targets []: nothing -> list<string> {
    let cfg = (try { config load } catch { config default-config })
    let items = (
        discover entries $cfg
        | where {|e| ($e.entry | path expand | path type) == 'dir' }
    )

    let counts = (
        $items
        | group-by name
        | transpose name rows
        | reduce --fold {} {|row, acc| $acc | insert $row.name ($row.rows | length) }
    )

    mut completions = []
    for item in $items {
        if $item.group != null {
            $completions = ($completions | append $"($item.group)/($item.name)")
        }
        if ($counts | get -o $item.name | default 0) == 1 {
            $completions = ($completions | append $item.name)
        }
    }

    $completions | uniq | sort
}

export def complete-groups []: nothing -> list<string> {
    let cfg = (try { config load } catch { config default-config })
    $cfg.groups | columns | sort
}

# `entry` names the selected filesystem entry; `path` is its destination.
# Never recover the former from the latter when handing off a removal.
def selection [
    candidate: string
    cfg: record
    group
    allow_dangling: bool
] {
    let entry = (
        $candidate
        | path expand --no-symlink
        | path split
        | path join
    )
    let path = $candidate | path expand
    if ($entry | path expand) != $path {
        error make {
            msg: $"ambiguous path through a symlink and '..': ($candidate); use a direct path"
        }
    }
    let link = ($entry | path type) == 'symlink'
    if ($path | path type) != 'dir' and not ($allow_dangling and $link and not ($entry | path exists)) {
        error make {msg: $"workspace not found or not a directory: ($candidate)"}
    }
    {
        entry: $entry
        path: $path
        symlink: $link
        name: ($entry | path basename)
        group: (if $group != null { $group } else { discover infer-group $entry $cfg })
    }
}

export def select-target [target, cfg: record, --allow-dangling]: nothing -> record {
    if $target == null { return (selection $env.PWD $cfg null false) }
    if ($target | str trim | is-empty) { error make {msg: 'workspace target cannot be empty'} }
    if $target =~ '^(/|~|\.{1,2}(/|$))' {
        return (selection $target $cfg null $allow_dangling)
    }

    let parts = $target | split row '/'
    if ($parts | length) > 1 {
        if $parts.0 in $cfg.groups {
            if ($parts | length) != 2 or not (discover direct-name $parts.1) {
                error make {
                    msg: $"group/name must name one direct directory entry: ($target)"
                }
            }
            return (
                (selection
                    (($cfg.groups | get $parts.0) | path join $parts.1)
                    $cfg
                    $parts.0
                    $allow_dangling
                )
            )
        }
    } else {
        let matches = (discover entries $cfg | where name == $target | where {|w|
            ($w.entry | path expand | path type) == 'dir' or (
                $allow_dangling and ($w.entry | path type) == 'symlink' and not ($w.entry | path exists)
            )
        })
        if ($matches | length) == 1 {
            return ((selection
                $matches.0.entry
                $cfg
                $matches.0.group
                $allow_dangling
            ))
        }
        if ($matches | length) > 1 {
            let options = ($matches | each {|m|
                if $m.group != null { $"($m.group)/($m.name)" } else { $m.entry }
            } | str join ', ')
            error make {
                msg: $"ambiguous workspace '($target)'; specify one of: ($options)"
            }
        }
    }
    selection ($env.PWD | path join $target) $cfg null $allow_dangling
}
