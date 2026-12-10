# Create Git worktrees. Removal (including recursive workspace policy) lives
# in remove.nu; rollback here is limited to resources created by this add.
use children.nu
use discover.nu
use includes.nu

def checked [r: record] {
    if $r.exit_code != 0 {
        error make {
            msg: (
                $r.stderr
                | str trim
                | default --empty $"command failed with status ($r.exit_code)"
            )
        }
    }
    $r.stdout
}

def --wrapped git-line [repo: path, ...args: string] {
    checked (^git -C $repo ...$args | complete) | str replace --regex '\n\z' ''
}

def remote-name [repo: path] {
    let remotes = git-line $repo remote | lines
    if 'origin' in $remotes { 'origin' } else if ($remotes | length) == 1 { $remotes.0 }
}

def has-ref [repo: path, ref: string] {
    let r = (^git -C $repo show-ref --verify --quiet -- $ref | complete)
    match $r.exit_code {
        0 => true
        1 => false
        _ => { checked $r }
    }
}

def worktrees [repo: path] {
    let raw = checked (^git -C $repo worktree list --porcelain -z | complete)
    $raw | split row "\u{0}\u{0}" | where { is-not-empty } | each {|row|
        let fields = $row | split row "\u{0}"
        if not ($fields.0 | str starts-with 'worktree ') { error make {msg: 'invalid git worktree list'} }
        {path: ($fields.0 | str substring 9..), fields: $fields}
    }
}

export def resolve-main-repo [repo_dir: path]: nothing -> string {
    let dir = $repo_dir | path expand
    let inside = (^git -C $dir rev-parse --is-inside-work-tree | complete)
    if $inside.exit_code != 0 or ($inside.stdout | str trim) != 'true' {
        error make {msg: $"not a git repository worktree: ($dir)"}
    }
    let common = (git-line $dir rev-parse --path-format=absolute --git-common-dir)
    if ($common | path basename) == '.git' {
        $common | path dirname | path expand --strict
    } else {
        git-line $dir rev-parse --show-toplevel | path expand --strict
    }
}

# Reserve every missing directory with exclusive mkdir. Even an empty directory
# that already belonged to the user must never be handed to Git for cleanup.
def missing-directories [dest: path] {
    mut cursor = $dest | path expand --no-symlink
    if ($cursor | path type) != null { error make {msg: $"target path already exists: ($cursor)"} }
    mut suffix = []
    while ($cursor | path type) == null {
        $suffix = ($suffix | prepend ($cursor | path basename))
        $cursor = ($cursor | path dirname)
    }
    mut dir = $cursor | path expand --strict
    if ($dir | path type) != 'dir' { error make {msg: $"not a destination directory: ($cursor)"} }
    mut paths = []
    for component in $suffix {
        $dir = ($dir | path join $component)
        $paths = ($paths | append $dir)
    }
    if ($dir | path split | any {|s| ($s | str lowercase) == '.git' }) {
        error make {msg: $"refusing destination inside Git metadata: ($dir)"}
    }
    $paths
}

def dir-id [dir: path] {
    if ($dir | path type) != 'dir' or ($dir | path expand --strict) != $dir { return null }
    let r = if $nu.os-info.name == 'macos' {
        ^stat -f '%d:%i' $dir | complete
    } else {
        ^stat -c '%d:%i' $dir | complete
    }
    checked $r
}

def registration [parent: path, target: path] {
    let doc = (children load-manifest $parent)
    $doc.children? | default [] | where {|e| (children child-entry-path $parent $e.path) == $target }
}

# Git may write these local tracking keys when it creates a branch from a
# remote ref. Snapshot just those keys, not the whole config or branch section.
def tracking [repo: path, branch: string] {
    [remote merge rebase] | each {|suffix|
        let key = $"branch.($branch).($suffix)"
        let r = (^git -C $repo config --local -z --get-all $key | complete)
        let values = if $r.exit_code == 1 { [] } else { checked $r | split row "\u{0}" | drop 1 }
        {key: $key, values: $values}
    }
}

def cleanup [
    repo: path
    reserved: list<any>
    target: path
    branch: string
    new_oid
    before: list<any>
    after: list<any>
] {
    let registered = worktrees $repo | where path == $target
    if ($registered | is-not-empty) {
        let own = $reserved | where path == $target
        if ($own | is-empty) or (dir-id $target) != $own.0.id or $"branch refs/heads/($branch)" not-in $registered.0.fields {
            error make {
                msg: $"worktree identity changed; kept ($target) and branch ($branch)"
            }
        }
        checked (^git -C $repo worktree remove --force -- $target | complete) | ignore
    }
    if $new_oid != null {
        let ref = $"refs/heads/($branch)"
        if (worktrees $repo | any {|w| $"branch ($ref)" in $w.fields }) {
            error make {msg: $"branch ($branch) is in use; kept it"}
        }
        checked (^git -C $repo update-ref --no-deref -d $ref $new_oid | complete) | ignore
        let current = (tracking $repo $branch)
        for pair in ($before | enumerate) {
            let i = $pair.index
            let old = $pair.item
            if ($after | is-empty) or $old == ($after | get $i) { continue }
            if ($current | get $i) != ($after | get $i) {
                error make {msg: $"tracking configuration changed; kept ($old.key)"}
            }
            checked (^git -C $repo config --local --unset-all $old.key | complete) | ignore
            for value in $old.values {
                checked (^git -C $repo config --local --add $old.key $value | complete) | ignore
            }
        }
    }
    for d in ($reserved | reverse) {
        if ($d.path | path type) == null { continue }
        if (dir-id $d.path) != $d.id { error make {msg: $"directory identity changed; kept ($d.path)"} }
        # Empty directories only: never recursively clean up an unknown file.
        checked (^rmdir $d.path | complete) | ignore
    }
}

export def add-worktree [
    branch: string
    cfg: record
    --repo: path
    --base: string
    --dest: path
    --parent: path
]: nothing -> record {
    if ($branch | str trim | is-empty) { error make {msg: 'branch name cannot be empty'} }
    if ($branch | str starts-with '-') { error make {msg: $"invalid git branch name: ($branch)"} }
    if $dest != null and $parent != null { error make {msg: 'cannot specify both --dest and --parent'} }
    let main = resolve-main-repo ($repo | default $env.PWD)
    let valid = (^git -C $main check-ref-format --branch $branch | complete)
    if $valid.exit_code != 0 or ($valid.stdout | str replace --regex '\n\z' '') != $branch {
        error make {msg: $"invalid git branch name: ($branch)"}
    }
    if $base != null and (($base | str starts-with '-') or ($base | str trim | is-empty)) {
        error make {msg: $"invalid git base: ($base)"}
    }
    let remote = (remote-name $main)
    let local = (has-ref $main $"refs/heads/($branch)")
    if not $local and (^git -C $main symbolic-ref --quiet $"refs/heads/($branch)" | complete).exit_code == 0 {
        error make {
            msg: $"refusing to overwrite an existing symbolic branch ref: ($branch)"
        }
    }
    let remote_ref = if $remote != null { $"refs/remotes/($remote)/($branch)" }
    let on_remote = ($remote_ref != null and (has-ref $main $remote_ref))
    if $base != null and ($local or $on_remote) {
        error make {msg: $"cannot use --base when branch '($branch)' already exists"}
    }
    let start = if $base != null { $base } else if $on_remote { $remote_ref } else if $remote != null {
        let head = (
            ^git -C $main symbolic-ref --quiet $"refs/remotes/($remote)/HEAD"
            | complete
        )
        if $head.exit_code == 0 {
            $head.stdout | str replace --regex '\n\z' ''
        } else {
            'HEAD'
        }
    } else { 'HEAD' }
    let oid = if not $local { git-line $main rev-parse --verify --end-of-options $"($start)^{commit}" }

    let name = $main | path basename
    let parent_dir = if $parent != null {
        if ($parent | str trim | is-empty) or ($parent | path expand | path type) != 'dir' {
            error make {msg: $"parent workspace directory does not exist: ($parent)"}
        }
        $parent | path expand --strict
    }
    let candidate = if $dest != null { $dest } else if $parent_dir != null {
        $parent_dir | path join $name
    } else {
        let slug = (
            $branch
            | str replace --all --regex '[^A-Za-z0-9._-]+' '-'
            | str replace --all --regex '-+' '-'
            | str trim --char '-'
        )
        if ($slug | is-empty) or ($cfg.worktree.separator | str contains '/') {
            error make {msg: $"could not derive a directory name for branch: ($branch)"}
        }
        ($main | path dirname) | path join $"($name)($cfg.worktree.separator)($slug)"
    }
    let dirs = (missing-directories $candidate)
    let target = $dirs | last
    let common = (
        git-line $main rev-parse --path-format=absolute --git-common-dir
        | path expand --strict
    )
    if (try {
        $target | path relative-to $common | ignore
        true
    } catch {
        false
    }) {
        error make {msg: $"refusing destination inside Git metadata: ($target)"}
    }
    if (worktrees $main | any {|w| $w.path == $target }) { error make {msg: $"worktree already registered: ($target)"} }
    let prior_entry = if $parent_dir == null { [] } else { registration $parent_dir $target }
    if ($prior_entry | length) > 1 { error make {msg: $"ambiguous existing child entry: ($target)"} }
    if ($prior_entry | is-not-empty) {
        children assert-owned $parent_dir {owned: true, path: $target, raw_path: $prior_entry.0.path}
    }

    let before = if $local { [] } else { tracking $main $branch }
    mut reserved = []
    mut created_oid: any = null
    mut after = []
    mut registering = false
    let result = try {
        for d in $dirs {
            checked (^mkdir $d | complete) | ignore
            $reserved = ($reserved | append {path: $d, id: (dir-id $d)})
        }
        if not $local {
            # Separate exclusive branch creation from checkout. An add failure
            # (including a failing checkout hook) now has unambiguous ownership.
            checked (^git -C $main branch -- $branch $start | complete) | ignore
            $created_oid = $oid
            $after = (tracking $main $branch)
        }
        checked (^git -C $main worktree add -- $target $branch | complete) | ignore
        if (dir-id $target) != ($reserved | last | get id) { error make {msg: $"worktree identity changed: ($target)"} }
        includes copy $main $target $cfg.worktree.include_file
        let rec = (discover make-record $target $cfg)
        # Last fallible operation: no Git or copy errors can invalidate a
        # successful parent registration.
        if $parent_dir != null {
            let current_entry = (registration $parent_dir $target)
            $registering = true
            if $current_entry != $prior_entry {
                error make {
                    msg: $"child registration changed during add: ($target); retry"
                }
            }
            children add-child $parent_dir $target --owned | ignore
        }
        {value: $rec}
    } catch {|err| {failure: $err.msg, details: $err.details} }
    if 'failure' in $result {
        let incomplete = try {
            if $registering and (registration $parent_dir $target) != $prior_entry {
                error make {
                    msg: $"parent registration changed; kept registered worktree ($target) and branch ($branch)"
                }
            }
            (cleanup
                $main
                $reserved
                $target
                $branch
                $created_oid
                $before
                $after
            )
            null
        } catch {|err| $err.msg }
        if $incomplete != null {
            error make {
                msg: $"($result.failure); cleanup incomplete for ($target), branch ($branch): ($incomplete)"
                inner: [$result.details]
            }
        }
        error make {
            msg: $result.failure
            inner: [$result.details]
        }
    }
    $result.value
}
