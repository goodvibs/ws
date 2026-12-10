# Git worktree lifecycle and safe workspace removal.

use children.nu
use discover.nu

def copy-include-item [src: path, main_repo: path, target: path] {
    let prefix = if $main_repo == '/' { '/' } else { $"($main_repo)/" }
    let src_no_follow = ($src | path expand --no-symlink)
    if not ($src_no_follow | str starts-with $prefix) {
        return
    }

    let rel = ($src_no_follow | path relative-to $main_repo)
    let dest = ($target | path join $rel)
    let kind = ($src_no_follow | path type)

    if $kind == 'dir' {
        if not ($dest | path exists) {
            mkdir $dest
        }
        let sub_entries = (try { ls --all --full-paths $src_no_follow } catch { [] })
        for entry in $sub_entries {
            copy-include-item $entry.name $main_repo $target
        }
    } else {
        let dest_parent = ($dest | path dirname)
        if not ($dest_parent | path exists) {
            mkdir $dest_parent
        }
        if ($dest | path type) == 'symlink' {
            rm --force $dest
        }
        cp --no-dereference --force --preserve [mode timestamps] $src_no_follow $dest
    }
}

def copy-worktree-includes [main_repo: path, target: path, include_file: path] {
    let entries = (
        open --raw $include_file
        | lines
        | each {|line| $line | str trim }
        | where {|line| ($line | is-not-empty) and not ($line | str starts-with '#') }
    )

    let repo_root = ($main_repo | path expand)
    cd $repo_root
    for line in $entries {
        let pattern = ($line | str replace --regex '^\./' '')
        let is_unsafe = (
            ($pattern | str starts-with '/')
            or $pattern == '..'
            or ($pattern | str starts-with '../')
            or ($pattern | str ends-with '/..')
            or ($pattern | str contains '/../')
        )
        if $is_unsafe {
            print -e $"ws: skipping unsafe ($include_file | path basename) entry: ($line)"
            continue
        }

        let matches = (do --ignore-errors { glob $pattern } | default [])
        for match_path in $matches {
            copy-include-item $match_path $repo_root $target
        }
    }
}

def resolve-default-remote [main_repo: path]: nothing -> any {
    let res = (^git -C $main_repo remote | complete)
    if $res.exit_code != 0 {
        return null
    }
    let remotes = ($res.stdout | lines | each { str trim } | where { is-not-empty })
    if ('origin' in $remotes) {
        'origin'
    } else if ($remotes | length) == 1 {
        $remotes | first
    } else {
        null
    }
}

export def resolve-main-repo [repo_dir: path]: nothing -> path {
    let expanded = ($repo_dir | path expand)
    let inside = (^git -C $expanded rev-parse --is-inside-work-tree | complete)
    if $inside.exit_code != 0 {
        error make { msg: $"not a git repository: ($expanded)" }
    }

    let common_res = (^git -C $expanded rev-parse --path-format=absolute --git-common-dir | complete)
    if $common_res.exit_code != 0 {
        error make { msg: $"could not resolve git common dir for: ($expanded)" }
    }
    let common_dir = ($common_res.stdout | str trim)
    if ($common_dir | path basename) == '.git' {
        $common_dir | path dirname
    } else {
        let top = (^git -C $expanded rev-parse --show-toplevel | complete)
        if $top.exit_code != 0 {
            error make { msg: $"could not resolve repository root for: ($expanded)" }
        }
        $top.stdout | str trim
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
    let clean_branch = ($branch | str trim)
    if ($clean_branch | is-empty) {
        error make { msg: 'branch name cannot be empty' }
    }
    if ($dest != null) and ($parent != null) {
        error make { msg: 'cannot specify both --dest and --parent' }
    }

    let repo_dir = (($repo | default $env.PWD) | path expand)
    let main_repo = (resolve-main-repo $repo_dir)
    let repo_name = ($main_repo | path basename)

    let target = if ($dest != null) {
        $dest | path expand
    } else if ($parent != null) {
        let parent_dir = ($parent | path expand)
        if ($parent_dir | path type) != 'dir' {
            error make { msg: $"parent workspace directory does not exist: ($parent_dir)" }
        }
        $parent_dir | path join $repo_name
    } else {
        let slug = (
            $clean_branch
            | str replace --all --regex '[/\s]+' '-'
            | str replace --all --regex '[^A-Za-z0-9._-]+' '-'
            | str replace --all --regex '-{2,}' '-'
            | str trim --char '-'
        )
        if ($slug | is-empty) {
            error make { msg: $"could not derive a valid directory slug from branch: ($clean_branch)" }
        }
        ($main_repo | path dirname) | path join $"($repo_name)($cfg.worktree.separator)($slug)"
    }

    if ($target | path exists) {
        error make { msg: $"target path already exists: ($target)" }
    }

    let remote = (resolve-default-remote $main_repo)
    let has_local = ((^git -C $main_repo show-ref --verify --quiet $"refs/heads/($clean_branch)" | complete).exit_code == 0)
    let has_remote = if ($remote != null) {
        ((^git -C $main_repo show-ref --verify --quiet $"refs/remotes/($remote)/($clean_branch)" | complete).exit_code == 0)
    } else {
        false
    }

    if ($base | is-not-empty) and ($has_local or $has_remote) {
        error make { msg: $"cannot use --base when branch '($clean_branch)' already exists" }
    }

    let target_parent = ($target | path dirname)
    if not ($target_parent | path exists) {
        mkdir $target_parent
    }

    let add_args = if $has_local {
        ['worktree' 'add' $target $clean_branch]
    } else if $has_remote {
        ['worktree' 'add' '-b' $clean_branch $target $"($remote)/($clean_branch)"]
    } else {
        let resolved_base = if ($base | is-not-empty) {
            $base
        } else if ($remote != null) {
            let sym = (^git -C $main_repo symbolic-ref --quiet $"refs/remotes/($remote)/HEAD" | complete)
            let sym_out = ($sym.stdout | str trim)
            if $sym.exit_code == 0 and ($sym_out | is-not-empty) {
                $sym_out
            } else {
                'HEAD'
            }
        } else {
            'HEAD'
        }
        ['worktree' 'add' '-b' $clean_branch $target $resolved_base]
    }

    let add_res = (^git -C $main_repo ...$add_args | complete)
    if $add_res.exit_code != 0 {
        let err_msg = ($add_res.stderr | str trim)
        error make { msg: (if ($err_msg | is-not-empty) { $err_msg } else { $"git worktree add failed with code ($add_res.exit_code)" }) }
    }

    let include_file = ($main_repo | path join $cfg.worktree.include_file)
    if ($include_file | path type) == 'file' {
        copy-worktree-includes $main_repo $target $include_file
    }

    if ($parent != null) {
        children add-child ($parent | path expand) $target --owned | ignore
    }

    discover make-record $target $cfg
}

export def remove-worktree [
    worktree_dir: path
    --force
]: nothing -> record {
    let target = ($worktree_dir | path expand)

    if ($target | path type) != 'dir' {
        error make { msg: $"directory does not exist: ($target)" }
    }

    if (($target | path join '.git') | path type) != 'file' {
        error make { msg: $"refusing to remove \(not a linked git worktree\): ($target)" }
    }

    let common_res = (^git -C $target rev-parse --path-format=absolute --git-common-dir | complete)
    if $common_res.exit_code != 0 {
        error make { msg: $"could not resolve git common dir for: ($target)" }
    }
    let common_dir = ($common_res.stdout | str trim)
    if ($common_dir | is-empty) or (($common_dir | path type) != 'dir') {
        error make { msg: $"could not resolve git common dir for: ($target)" }
    }

    let rm_args = if $force {
        ['worktree' 'remove' '--force' $target]
    } else {
        ['worktree' 'remove' $target]
    }

    let rm_res = (^git -C $common_dir ...$rm_args | complete)
    if $rm_res.exit_code != 0 {
        let err_msg = ($rm_res.stderr | str trim)
        error make { msg: (if ($err_msg | is-not-empty) { $err_msg } else { $"git worktree remove failed with code ($rm_res.exit_code)" }) }
    }

    {
        path: $target
        kind: 'worktree'
        removed: true
    }
}

def linked-worktrees [repo_dir: path]: nothing -> list<path> {
    let root = ($repo_dir | path expand)
    let res = (^git -C $root worktree list --porcelain | complete)
    if $res.exit_code != 0 {
        return []
    }
    $res.stdout
    | lines
    | where {|line| $line | str starts-with 'worktree ' }
    | each {|line| $line | str replace 'worktree ' '' | str trim | path expand }
    | where {|p| ($p != $root) and ($p | path exists) }
}

def collect-removal-paths [
    target_dir: path
    --recursive
    --visited: list<path> = []
]: nothing -> list<path> {
    let target = ($target_dir | path expand)
    if ($target in $visited) {
        return []
    }
    mut seen = ($visited | append $target)
    mut planned = [$target]
    if $recursive and (($target | path type) == 'dir') {
        let child_list = (children read-children $target)
        for c in $child_list {
            if $c.owned and not $c.missing {
                let sub = (collect-removal-paths $c.path --recursive --visited=$seen)
                $seen = ($seen | append $sub | uniq)
                $planned = ($planned | append $sub | uniq)
            }
        }
    }
    $planned
}

def worktree-dirty [dir: path, --ignore-manifest]: nothing -> bool {
    let res = (^git -C $dir status --porcelain=v2 | complete)
    if $res.exit_code != 0 {
        return false
    }
    let manifest_entry = $"? ($children.MANIFEST_NAME)"
    let dirty_lines = (
        $res.stdout
        | lines
        | where {|line| ($line | str trim) != '' }
        | where {|line| not ($ignore_manifest and ($line == $manifest_entry)) }
    )
    $dirty_lines | is-not-empty
}

def preflight-remove [
    target_dir: path
    --recursive
    --force
    --planned: list<path> = []
    --visited: list<path> = []
] {
    let target = ($target_dir | path expand)
    if ($target in $visited) {
        return
    }
    if ($target | path type) != 'dir' {
        error make { msg: $"workspace directory does not exist: ($target)" }
    }

    let kind = (children detect-kind $target)
    let child_list = (children read-children $target)

    if ($child_list | is-not-empty) and not $recursive {
        let names = ($child_list | get name | str join ', ')
        error make { msg: $"workspace has ($child_list | length) child\(ren\) \(($names)\); deal with children first or pass --recursive" }
    }

    if $kind == 'repo' {
        if not $force {
            error make { msg: $"refusing to remove git repository without --force: ($target)" }
        }
        let active_wt = (linked-worktrees $target | where {|p| not ($p in $planned) })
        if ($active_wt | is-not-empty) {
            let list_str = ($active_wt | str join ', ')
            error make { msg: $"refusing to remove git repository with active linked worktree\(s\) \(($list_str)\): ($target)" }
        }
    }

    if $kind == 'worktree' and not $force {
        let will_remove_manifest = if $recursive and ($child_list | is-not-empty) {
            let manifest = (children manifest-path $target)
            if ($manifest | path type) == 'file' {
                let remaining = (try { open $manifest | reject -o children } catch { {} })
                $remaining | is-empty
            } else {
                false
            }
        } else {
            false
        }
        if (worktree-dirty $target --ignore-manifest=$will_remove_manifest) {
            error make { msg: $"refusing to remove dirty worktree without --force: ($target)" }
        }
    }

    if ($child_list | is-not-empty) and $recursive {
        let next_visited = ($visited | append $target)
        for c in $child_list {
            if not $c.owned or $c.missing {
                continue
            }
            preflight-remove $c.path --recursive --force=$force --planned=$planned --visited=$next_visited
        }
    }
}

def execute-remove [
    target_dir: path
    --recursive
    --force
]: nothing -> record {
    let target = ($target_dir | path expand)
    let kind = (children detect-kind $target)
    let child_list = (children read-children $target)

    mut removed_children = []
    mut detached_children = []

    if ($child_list | is-not-empty) and $recursive {
        for c in $child_list {
            if $c.owned and not $c.missing {
                if ($c.path | path type) == 'dir' {
                    execute-remove $c.path --recursive --force=$force | ignore
                }
                $removed_children = ($removed_children | append $c.path)
            } else {
                $detached_children = ($detached_children | append $c.path)
            }
        }
        children write-children $target []
    }

    if $kind == 'worktree' {
        remove-worktree $target --force=$force | ignore
    } else {
        rm --recursive --force $target
    }

    {
        path: $target
        kind: $kind
        removed: true
        removed_children: $removed_children
        detached_children: $detached_children
    }
}

export def remove-workspace [
    target_dir: path
    cfg: record
    --recursive
    --force
]: nothing -> record {
    let target = ($target_dir | path expand)
    let planned = (collect-removal-paths $target --recursive=$recursive)
    preflight-remove $target --recursive=$recursive --force=$force --planned=$planned
    execute-remove $target --recursive=$recursive --force=$force
}
