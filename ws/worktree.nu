# Git worktree lifecycle and safe workspace removal.

use children.nu
use discover.nu
use status.nu

def copy-worktree-includes [main_repo: path, target: path, include_file: path] {
    let entries = (
        open --raw $include_file
        | lines
        | each {|line| $line | str trim }
        | where {|line| ($line | is-not-empty) and not ($line | str starts-with '#') }
    )

    cd $main_repo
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
            let rel = ($match_path | path relative-to $main_repo)
            let dest = ($target | path join $rel)
            let dest_parent = ($dest | path dirname)
            if not ($dest_parent | path exists) {
                mkdir $dest_parent
            }
            cp --recursive --no-dereference --preserve [mode timestamps] $rel $dest
        }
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

    let target_parent = ($target | path dirname)
    if not ($target_parent | path exists) {
        mkdir $target_parent
    }

    let has_local = ((^git -C $main_repo show-ref --verify --quiet $"refs/heads/($clean_branch)" | complete).exit_code == 0)
    let has_remote = ((^git -C $main_repo show-ref --verify --quiet $"refs/remotes/origin/($clean_branch)" | complete).exit_code == 0)

    let add_args = if $has_local {
        ['worktree' 'add' $target $clean_branch]
    } else if $has_remote {
        ['worktree' 'add' '-b' $clean_branch $target $"origin/($clean_branch)"]
    } else {
        let resolved_base = if ($base | is-not-empty) {
            $base
        } else {
            let sym = (^git -C $main_repo symbolic-ref --quiet refs/remotes/origin/HEAD | complete)
            let sym_out = ($sym.stdout | str trim)
            if $sym.exit_code == 0 and ($sym_out | is-not-empty) {
                $sym_out
            } else {
                'HEAD'
            }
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
        error make { msg: $"could not resolve main repository for: ($target)" }
    }
    let common_dir = ($common_res.stdout | str trim)
    if ($common_dir | path basename) != '.git' {
        error make { msg: $"could not resolve main repository for: ($target)" }
    }
    let main_repo = ($common_dir | path dirname)

    let rm_args = if $force {
        ['worktree' 'remove' '--force' $target]
    } else {
        ['worktree' 'remove' $target]
    }

    let rm_res = (^git -C $main_repo ...$rm_args | complete)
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

export def remove-workspace [
    target_dir: path
    cfg: record
    --recursive
    --force
]: nothing -> record {
    let target = ($target_dir | path expand)
    if ($target | path type) != 'dir' {
        error make { msg: $"workspace directory does not exist: ($target)" }
    }

    let kind = (children detect-kind $target)
    let child_list = (children read-children $target)

    if ($child_list | is-not-empty) and not $recursive {
        let names = ($child_list | get name | str join ', ')
        error make { msg: $"workspace has ($child_list | length) child\(ren\) \(($names)\); deal with children first or pass --recursive" }
    }

    if $kind == 'repo' and not $force {
        error make { msg: $"refusing to remove git repository without --force: ($target)" }
    }

    # Pre-flight validation for recursive child teardown before mutating anything.
    if ($child_list | is-not-empty) and $recursive {
        for c in $child_list {
            if not $c.owned or $c.missing {
                continue
            }
            if $c.kind == 'repo' and not $force {
                error make { msg: $"refusing to remove owned child git repository without --force: ($c.path)" }
            }
            if $c.kind == 'worktree' and not $force {
                let st = (status git-status $c.path 'worktree')
                if $st.dirty {
                    error make { msg: $"refusing to remove dirty child worktree without --force: ($c.path)" }
                }
            }
        }
    }

    mut removed_children = []
    mut detached_children = []

    if ($child_list | is-not-empty) and $recursive {
        for c in $child_list {
            if $c.owned and not $c.missing {
                if $c.kind == 'worktree' {
                    remove-worktree $c.path --force=$force | ignore
                } else {
                    rm --recursive --force $c.path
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
