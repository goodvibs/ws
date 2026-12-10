# Ergonomic workspace target resolution and Nushell tab completion.

use config.nu
use discover.nu

export def complete-targets []: nothing -> list<string> {
    let cfg = (try { config load } catch { config default-config })
    let items = (try { discover list-workspaces $cfg } catch { [] })

    let counts = (
        $items
        | group-by name
        | transpose name rows
        | reduce --fold {} {|row, acc| $acc | insert $row.name ($row.rows | length) }
    )

    mut completions = []
    for item in $items {
        if ($item.group != null) {
            $completions = ($completions | append $"($item.group)/($item.name)")
        }
        if (($counts | get -o $item.name | default 0) == 1) {
            $completions = ($completions | append $item.name)
        }
    }

    $completions | uniq | sort
}

export def complete-groups []: nothing -> list<string> {
    let cfg = (try { config load } catch { config default-config })
    $cfg.groups | columns | sort
}

# Resolve a target string into a canonical path using strict precedence:
#   1. Explicit path (starts with /, ~, ./, ../, ., or ..)
#   2. group/name (e.g. work/backend)
#   3. Unique basename across discovered workspaces (groups + pins)
#   4. Existing directory relative to PWD
export def resolve-target [
    target?: string
    cfg?: record
    --must-exist
] {
    let resolved_cfg = ($cfg | default (config load))

    if ($target == null) or (($target | str trim) == '') {
        return ($env.PWD | path expand)
    }

    let raw = ($target | str trim)

    # 1. Explicit path
    let looks_like_path = (
        ($raw | str starts-with '/')
        or ($raw | str starts-with '~')
        or ($raw | str starts-with './')
        or ($raw | str starts-with '../')
        or ($raw == '.')
        or ($raw == '..')
    )
    if $looks_like_path {
        let expanded = ($raw | path expand)
        if $must_exist and not ($expanded | path exists) {
            error make { msg: $"workspace path does not exist: ($expanded)" }
        }
        return $expanded
    }

    # 2. group/name
    if ($raw | str contains '/') {
        let parts = ($raw | split row --number 2 '/')
        let group_name = ($parts | first)
        let rest = ($parts | last)
        if ($group_name in ($resolved_cfg.groups | columns)) {
            let candidate = (($resolved_cfg.groups | get $group_name) | path join $rest | path expand)
            if $must_exist and not ($candidate | path exists) {
                error make { msg: $"workspace not found: ($raw) (($candidate))" }
            }
            return $candidate
        }

        let rel_candidate = ($env.PWD | path join $raw | path expand)
        if ($rel_candidate | path type) == 'dir' {
            return $rel_candidate
        }
        if not $must_exist {
            return $rel_candidate
        }
        let available = ($resolved_cfg.groups | columns | sort | str join ', ')
        if ($available | is-not-empty) {
            error make { msg: $"workspace not found: ($raw) \(unknown group '($group_name)'; available groups: ($available)\)" }
        }
        error make { msg: $"workspace not found: ($raw)" }
    }

    # 3. Basename lookup across discovered workspaces
    let all = (discover list-workspaces $resolved_cfg)
    let matches = ($all | where {|w| $w.name == $raw })

    if ($matches | length) == 1 {
        return ($matches | first | get path)
    }

    if ($matches | length) > 1 {
        let options = (
            $matches | each {|m|
                if ($m.group != null) { $"($m.group)/($m.name)" } else { $m.path }
            } | str join ', '
        )
        error make { msg: $"ambiguous workspace '($raw)'; specify one of: ($options)" }
    }

    # 4. Fallback to an existing directory relative to PWD
    let rel_candidate = ($env.PWD | path join $raw | path expand)
    if ($rel_candidate | path type) == 'dir' {
        return $rel_candidate
    }

    error make { msg: $"workspace not found: ($raw)" }
}
