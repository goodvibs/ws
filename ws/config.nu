# Configuration loader for workspace (`ws`).

# Use the active Nu environment's HOME, including inside `with-env`, and keep
# the last directory entry (a pin or group root may itself be an alias).
def lexical-path [value: string]: nothing -> string {
    let path = if $value == '~' {
        $env.HOME
    } else if ($value | str starts-with '~/') {
        $"($env.HOME)($value | str substring 1..)"
    } else {
        $value
    }
    $path | path expand --no-symlink
}

export def config-path []: nothing -> string {
    let from_env = $env.WS_CONFIG? | default ''
    if ($from_env | str trim | is-not-empty) {
        return (lexical-path $from_env)
    }

    let xdg = $env.XDG_CONFIG_HOME? | default ''
    if ($xdg | str trim | is-not-empty) {
        return (lexical-path $xdg | path join 'ws' 'config.toml')
    }

    $env.HOME | path expand --no-symlink | path join '.config' 'ws' 'config.toml'
}

export def default-config []: nothing -> record {
    {
        groups: {}
        pins: []
        worktree: {separator: '--', include_file: '.worktreeinclude'}
    }
}

def nonblank-string [value]: nothing -> bool {
    ($value | describe) == 'string' and ($value | str trim | is-not-empty) and not ($value | str contains (char nul))
}

def valid-group-name [name: string]: nothing -> bool {
    (nonblank-string $name) and $name not-in ['.' '..'] and not ($name =~ '^~|[/\\]')
}

def valid-include-file [value]: nothing -> bool {
    if not (nonblank-string $value) or ($value =~ '^[/~]|\\') {
        return false
    }
    let parts = $value | str lowercase | split row '/'
    ($parts | last) not-in ['' '.'] and '.git' not-in $parts and not ($parts | any {|p| $p =~ '^\.\.+$' })
}

# Keep valid settings available to doctor so one bad pin, for example, doesn't
# suppress checks on all the groups. Ordinary commands only get a valid config.
def validate [raw: record]: nothing -> record {
    let defaults = (default-config)
    mut errors = []
    mut groups = {}
    let raw_groups = $raw.groups? | default {}
    if not (($raw_groups | describe) | str starts-with 'record') {
        $errors = ($errors | append 'groups must be a table of directory paths')
    } else {
        for g in ($raw_groups | transpose name root) {
            if not (valid-group-name $g.name) {
                $errors = ($errors | append $"invalid group name: '($g.name)'")
            } else if not (nonblank-string $g.root) {
                $errors = (
                    $errors
                    | append $"groups.($g.name) must be a nonempty directory path string"
                )
            } else {
                $groups = ($groups | insert $g.name (lexical-path $g.root))
            }
        }
    }

    mut pins = []
    let raw_pins = $raw.pins? | default []
    if not (($raw_pins | describe) =~ '^(list|table)') {
        $errors = ($errors | append 'pins must be an array of directory paths')
    } else {
        for item in ($raw_pins | enumerate) {
            if not (nonblank-string $item.item) {
                $errors = (
                    $errors
                    | append $"pins[($item.index)] must be a nonempty directory path string"
                )
            } else {
                $pins = ($pins | append (lexical-path $item.item))
            }
        }
    }

    mut worktree = $defaults.worktree
    let wt = $raw.worktree? | default {}
    if not (($wt | describe) | str starts-with 'record') {
        $errors = ($errors | append 'worktree must be a table')
    } else {
        if 'separator' in $wt {
            if not (nonblank-string $wt.separator) or ($wt.separator =~ '[/\\]') {
                $errors = (
                    $errors
                    | append 'worktree.separator must be a nonempty string without path separators'
                )
            } else {
                $worktree.separator = $wt.separator
            }
        }
        if 'include_file' in $wt {
            let f = $wt.include_file
            if not (valid-include-file $f) {
                $errors = (
                    $errors
                    | append 'worktree.include_file must name a relative file inside the repository, outside .git'
                )
            } else {
                $worktree.include_file = $f
            }
        }
    }

    {
        config: {groups: $groups, pins: $pins, worktree: $worktree}
        errors: $errors
    }
}

# Read TOML independently of the filename. A dangling symlink or a directory
# at the selected path is a bad config, not an absent optional config.
export def inspect-config []: nothing -> record {
    let path = (config-path)
    let result = try {
        if not ($path | path exists --no-symlink) {
            {
                config: (default-config)
                exists: false
                errors: []
            }
        } else if ($path | path expand | path type) != 'file' {
            {
                config: (default-config)
                exists: true
                errors: ['expected a regular TOML file']
            }
        } else {
            let doc = open --raw $path | from toml
            validate $doc | insert exists true
        }
    } catch {|err|
        let detail = $err.details.help? | default $err.msg
        {
            config: (default-config)
            exists: null
            errors: [$"could not read TOML: ($detail)"]
        }
    }
    $result | insert path $path
}

export def load []: nothing -> record {
    let result = (inspect-config)
    if ($result.errors | is-not-empty) {
        error make {
            msg: $"invalid ws config at ($result.path): ($result.errors | str join '; ')"
        }
    }
    $result.config
}
