# Worktree includes are relative to the main checkout. Never use a recursive
# cp: the *other* checkout can have a completely different tree of symlinks.

def warn [entry: string] {
    print -e $"ws: skipping unsafe worktree include: ($entry)"
}

def metadata-name [s: string] {
    ($s | str lowercase) == '.git'
}

def git-entry [p: path] {
    if (metadata-name ($p | path basename)) { return true }
    if ($p | path type) == 'symlink' { return false }
    let git = $p | path dirname | path join '.git'
    (($git | path type) in ['dir' 'file']) and ((^test $p -ef $git | complete).exit_code == 0)
}

def eligible [p: path, target: path] {

    # Nu expands multi-dot components, and a case-insensitive filesystem can
    # return an alternate spelling for a literal glob prefix. Exclude both.
    if ($p | path expand --no-symlink) != $p or (git-entry $p) or ($p == $target) or (
        ($p | path type) == 'dir' and (^test $p -ef $target | complete).exit_code == 0
    ) {
        warn $p
        false
    } else {
        true
    }
}

# Expand one path component at a time. Even with link-following disabled,
# giving a glob walker a *literal prefix* like link/subdir starts its walk
# on the other side of the link. Here it only ever sees one approved directory.
def matches [dir: path, parts: list<string>, target: path]: nothing -> list<string> {
    if ($parts | is-empty) { return [$dir] }
    let part = $parts | first
    let rest = $parts | skip 1
    cd $dir
    let deep = ($part == '**')
    let children = if $deep {
        ls --all --full-paths $dir | get name
    } else if $part !~ '[\\*?{}\[\]()<>]' {
        # glob's literal-prefix optimization misses dangling symlinks.
        let literal = $dir | path join $part
        if ($literal | path type) != null { [$literal] } else { [] }
    } else {
        glob --depth 1 $"./($part)"
    }
    mut found = if $deep and ($rest | is-not-empty) { matches $dir $rest $target } else { [] }
    for p in $children {
        # Also exclude non-child expansions (e.g. Nu multi-dot paths).
        if ($p | path dirname) != $dir or not (eligible $p $target) {
            continue
        }
        let kind = $p | path type
        if ($rest | is-empty) {
            $found = ($found | append $p)
        } else if $kind == 'dir' {
            let next = if $deep { $parts } else { $rest }
            $found = ($found | append (matches $p $next $target))
        } else if $kind == 'symlink' {
            warn $p
        }
    }
    $found
}

# Check every component, including implicit parents of a glob match. A real
# file in place of a directory is a setup failure, not an unsafe entry to skip.
def parents-safe [root: path, parts: list<string>] {
    if ($root | path type) != 'dir' or ($root | path expand --strict) != $root {
        error make {msg: $"worktree include root changed: ($root)"}
    }
    mut dir = $root
    for part in $parts {
        $dir = ($dir | path join $part)
        if (git-entry $dir) {
            warn $dir
            return false
        }
        match ($dir | path type) {
            'symlink' => {
                warn $dir
                return false
            }
            'dir' | null => { }
            _ => { error make {msg: $"worktree include type collision: ($dir) is not a directory"} }
        }
    }
    true
}

def under [p: path, root: path] {
    try {
        $p | path relative-to $root | ignore
        true
    } catch {
        false
    }
}

def link-text [p: path] {
    let r = (^readlink $p | complete)
    if $r.exit_code != 0 { error make {msg: $"cannot read include link: ($p)"} }
    $r.stdout | str replace --regex '\n\z' ''
}

# Resolve link text component by component. Unlike canonicalize(), this
# handles dangling internal links and rejects an escape *before* following it.
# A link must stay internal in both checkouts (which can have different trees).
def internal-link [
    root: path
    from: path
    value: string
    avoid
] {
    if ($value | str starts-with '/') { return false }
    mut parts = $value | split row '/'
    mut dir = $from
    mut hops = 0
    while ($parts | is-not-empty) {
        let s = $parts.0
        $parts = ($parts | skip 1)
        if $s in ['.' ''] { continue }
        if $s == '..' {
            if $dir == $root { return false }
            $dir = ($dir | path dirname)
            continue
        }
        if ($s =~ '^\.{3,}$') or (metadata-name $s) { return false }
        let p = $dir | path join $s
        if (git-entry $p) { return false }
        let t = $p | path type | default 'missing'
        if $t == 'symlink' {
            $hops += 1
            let next = (link-text $p)
            if $hops > 40 or ($next | str starts-with '/') { return false }
            $parts = ($next | split row '/' | append $parts)
        } else {
            if $avoid != null and $t == 'dir' and (^test $p -ef $avoid | complete).exit_code == 0 { return false }
            $dir = $p
        }
    }
    true
}

def copy-item [src: path, repo: path, target: path] {
    if not (eligible $src $target) { return }
    let rel = $src | path relative-to $repo
    let parts = $rel | path split
    let parents = $parts | drop 1
    if not (parents-safe $repo $parents) or not (parents-safe $target $parents) { return }
    let dest = $target | path join $rel
    if (git-entry $dest) {
        warn $dest
        return
    }
    let dst_type = $dest | path type | default 'missing'
    let kind = $src | path type | default 'missing'
    if $dst_type == 'symlink' {
        warn $dest
        return
    }
    if $kind == 'symlink' {
        let link = (link-text $src)
        if not (internal-link $repo ($src | path dirname) $link $target) or not (internal-link $target ($dest | path dirname) $link null) {
            warn $src
            return
        }
    }
    if $kind not-in ['file' 'symlink' 'dir'] {
        error make {msg: $"unsupported or missing worktree include: ($src)"}
    }
    if $dst_type != 'missing' and not (($kind == 'dir' and $dst_type == 'dir') or ($kind != 'dir' and $dst_type == 'file')) {
        error make {msg: $"worktree include type collision: ($src) -> ($dest)"}
    }
    if $kind == 'dir' {
        if $dst_type == 'missing' { mkdir $dest }
        for item in (ls --all --full-paths $src) {
            copy-item $item.name $repo $target
        }
        # Apply directory attributes last, after populating read-only dirs.
        let mode = if $nu.os-info.name == 'macos' {
            ^stat -f '%Lp' $src
        } else {
            ^stat -c '%a' $src
        }
        ^chmod $mode $dest
        touch --reference $src $dest
    } else {
        mkdir ($dest | path dirname)
        # Never overwrite the inode behind an existing hard link.
        if $dst_type == 'file' { rm $dest }
        cp --no-dereference --preserve [mode timestamps] $src $dest
    }
}

export def copy [repo: path, target: path, include_name: string] {
    let parts = $include_name | split row '/'
    if ($parts | any {|p| $p == '' or $p =~ '^\.{2,}$' or (metadata-name $p) }) {
        warn $include_name
        return
    }
    if not (parents-safe $repo ($parts | drop 1)) { return }
    let file = $repo | path join $include_name
    match ($file | path type) {
        null => { return }
        'symlink' => {
            warn $file
            return
        }
        'file' => { }
        _ => { error make {msg: $"worktree include list is not a file: ($file)"} }
    }
    mut selected = []
    for line in (open --raw $file | lines | each { str trim }) {
        if $line == '' or ($line | str starts-with '#') { continue }
        let components = $line | split row '/'
        if ($line | str starts-with '/') or ($line | str starts-with '~') or ($components | any {|p|
            ($p =~ '^\.{2,}$') or (metadata-name $p)
        }) {
            warn $line
            continue
        }
        let pattern = $components | where {|p| $p not-in ['.' ''] }
        let pattern = if ($pattern | is-empty) { ['*'] } else { $pattern }
        $selected = ($selected | append (matches $repo $pattern $target))
    }
    # Parent directories sort before their descendants. Copy overlapping
    # matches once, so a later match cannot invalidate preserved metadata.
    mut copied_dirs = []
    for src in ($selected | uniq | sort) {
        if ($copied_dirs | any {|d| under $src $d }) { continue }
        copy-item $src $repo $target
        if ($src | path type) == 'dir' { $copied_dirs = ($copied_dirs | append $src) }
    }
}
