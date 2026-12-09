# Configuration loader for workspace (`ws`).

export def config-path []: nothing -> path {
    let from_env = ($env.WS_CONFIG? | default '' | str trim)
    if ($from_env | is-not-empty) {
        return ($from_env | path expand)
    }

    let xdg = ($env.XDG_CONFIG_HOME? | default '' | str trim)
    if ($xdg | is-not-empty) {
        return ($xdg | path expand | path join 'ws' 'config.toml')
    }

    $env.HOME | path expand | path join '.config' 'ws' 'config.toml'
}

export def default-config []: nothing -> record {
    {
        groups: {}
        pins: []
        worktree: {
            separator: '--'
            include_file: '.worktreeinclude'
        }
    }
}

export def load []: nothing -> record {
    let defaults = (default-config)
    let path = (config-path)

    if not ($path | path exists) {
        return $defaults
    }

    let raw = (open $path)

    let raw_groups = ($raw.groups? | default {})
    let groups = (
        $raw_groups
        | transpose name dir
        | reduce --fold {} {|row, acc|
            $acc | insert $row.name ($row.dir | path expand)
        }
    )

    let pins = (
        $raw.pins?
        | default []
        | each {|p| $p | path expand }
    )

    let raw_wt = ($raw.worktree? | default {})
    let worktree = {
        separator: ($raw_wt.separator? | default $defaults.worktree.separator)
        include_file: ($raw_wt.include_file? | default $defaults.worktree.include_file)
    }

    {
        groups: $groups
        pins: $pins
        worktree: $worktree
    }
}
