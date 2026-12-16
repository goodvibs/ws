//! `.worktreeinclude` copying. Relative globs expand component by component;
//! symlinks are never descended through, and only leaf links that stay
//! internal in both checkouts are copied (as links).

use crate::error::{WsError, WsResult};
use crate::paths;
use std::path::{Path, PathBuf};

fn is_dot_git_name(s: &str) -> bool {
    s.to_lowercase() == ".git"
}

fn is_git_name(p: &Path) -> bool {
    p.file_name()
        .map(|n| is_dot_git_name(&n.to_string_lossy()))
        .unwrap_or(false)
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}
#[cfg(not(unix))]
fn same_file(a: &Path, b: &Path) -> bool {
    std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok() && a.exists()
}

fn git_entry(p: &Path) -> bool {
    if is_git_name(p) {
        return true;
    }
    if paths::is_symlink_entry(p) {
        return false;
    }
    if let Some(parent) = p.parent() {
        let git = parent.join(".git");
        if std::fs::symlink_metadata(&git).is_ok() && same_file(p, &git) {
            return true;
        }
    }
    false
}

fn eligible(p: &Path, target: &Path) -> bool {
    if git_entry(p) || p == target {
        return false;
    }
    if std::fs::symlink_metadata(p)
        .map(|m| m.is_dir())
        .unwrap_or(false)
        && same_file(p, target)
    {
        return false;
    }
    true
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false)
}

fn read_dir_sorted(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            out.push(e.path());
        }
    }
    out.sort();
    out
}

/// One compiled path component of a `.worktreeinclude` pattern. Per-component
/// matching is delegated to `globset`; traversal (and the `**` recursion)
/// stays here so symlink-eligibility pruning is preserved.
enum Part {
    Recursive,
    Literal(String),
    Glob(globset::GlobMatcher),
}

fn compile_part(s: &str) -> Part {
    if s == "**" {
        return Part::Recursive;
    }
    if !s.chars().any(|c| matches!(c, '*' | '?' | '[' | '{')) {
        return Part::Literal(s.to_string());
    }
    // Collapse runs of `*` inside a component (globset treats a bare `**`
    // component specially; we handle that above as recursion).
    let mut collapsed = String::with_capacity(s.len());
    let mut prev_star = false;
    for c in s.chars() {
        if c == '*' {
            if prev_star {
                continue;
            }
            prev_star = true;
        } else {
            prev_star = false;
        }
        collapsed.push(c);
    }
    match globset::GlobBuilder::new(&collapsed)
        .literal_separator(true)
        .build()
    {
        Ok(g) => Part::Glob(g.compile_matcher()),
        // Invalid glob (e.g. unterminated `[`): match the literal name.
        Err(_) => Part::Literal(s.to_string()),
    }
}

fn matches(dir: &Path, parts: &[Part], target: &Path) -> Vec<PathBuf> {
    if parts.is_empty() {
        return vec![dir.to_path_buf()];
    }
    let part = &parts[0];
    let rest = &parts[1..];
    let mut found = Vec::new();
    match part {
        Part::Recursive => {
            if !rest.is_empty() {
                found.extend(matches(dir, rest, target));
            }
            for child in read_dir_sorted(dir) {
                if !eligible(&child, target) {
                    continue;
                }
                if rest.is_empty() {
                    found.push(child.clone());
                    if is_real_dir(&child) {
                        found.extend(matches(&child, parts, target));
                    }
                } else if is_real_dir(&child) {
                    found.extend(matches(&child, parts, target));
                }
            }
        }
        Part::Literal(name) => {
            let literal = dir.join(name);
            if std::fs::symlink_metadata(&literal).is_ok() && eligible(&literal, target) {
                if rest.is_empty() {
                    found.push(literal);
                } else if is_real_dir(&literal) {
                    found.extend(matches(&literal, rest, target));
                }
                // A symlink intermediate is never descended through.
            }
        }
        Part::Glob(matcher) => {
            for child in read_dir_sorted(dir) {
                if !eligible(&child, target) {
                    continue;
                }
                let name = child
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !matcher.is_match(Path::new(&name)) {
                    continue;
                }
                if rest.is_empty() {
                    found.push(child);
                } else if is_real_dir(&child) {
                    found.extend(matches(&child, rest, target));
                }
            }
        }
    }
    found
}

/// Every implicit parent of `parts` below `root` must be a real directory
/// (or absent); a symlink parent makes the selection unsafe to copy, and a
/// non-directory parent is a hard type collision.
fn parents_safe(root: &Path, parts: &[String]) -> WsResult<bool> {
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if canon_root != root {
        return Err(WsError::io(format!(
            "worktree include root changed: {}",
            root.display()
        )));
    }
    let mut dir = root.to_path_buf();
    for part in parts {
        dir = dir.join(part);
        if git_entry(&dir) {
            return Ok(false);
        }
        match std::fs::symlink_metadata(&dir) {
            Err(_) => {}
            Ok(md) if md.file_type().is_symlink() => return Ok(false),
            Ok(md) if md.is_dir() => {}
            Ok(_) => {
                return Err(WsError::io(format!(
                    "worktree include type collision: {} is not a directory",
                    dir.display()
                )))
            }
        }
    }
    Ok(true)
}

fn internal_link(root: &Path, from: &Path, value: &str, avoid: Option<&Path>) -> bool {
    if value.starts_with('/') {
        return false;
    }
    let mut parts: std::collections::VecDeque<String> =
        value.split('/').map(|s| s.to_string()).collect();
    let mut dir = from.to_path_buf();
    let mut hops = 0;
    while let Some(s) = parts.pop_front() {
        if s.is_empty() || s == "." {
            continue;
        }
        if s == ".." {
            if dir == root {
                return false;
            }
            dir = dir
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("/"));
            continue;
        }
        if s.len() >= 3 && s.chars().all(|c| c == '.') {
            return false;
        }
        if is_dot_git_name(&s) {
            return false;
        }
        let p = dir.join(&s);
        if git_entry(&p) {
            return false;
        }
        if paths::is_symlink_entry(&p) {
            hops += 1;
            if hops > 40 {
                return false;
            }
            let next = match std::fs::read_link(&p) {
                Ok(t) => t.to_string_lossy().into_owned(),
                Err(_) => return false,
            };
            if next.starts_with('/') {
                return false;
            }
            let mut merged: std::collections::VecDeque<String> =
                next.split('/').map(|x| x.to_string()).collect();
            merged.extend(parts);
            parts = merged;
        } else {
            if let Some(av) = avoid {
                if is_real_dir(&p) && same_file(&p, av) {
                    return false;
                }
            }
            dir = p;
        }
    }
    true
}

#[cfg(unix)]
fn set_times(path: &Path, md: &std::fs::Metadata) {
    use std::os::unix::ffi::OsStrExt;
    let to_ts = |t: std::io::Result<std::time::SystemTime>| -> libc::timespec {
        match t {
            Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => libc::timespec {
                    tv_sec: d.as_secs() as libc::time_t,
                    tv_nsec: d.subsec_nanos() as libc::c_long,
                },
                Err(_) => libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
            },
            Err(_) => libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
        }
    };
    let times = [to_ts(md.accessed()), to_ts(md.modified())];
    let mut buf = path.as_os_str().as_bytes().to_vec();
    buf.push(0);
    unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            buf.as_ptr() as *const libc::c_char,
            times.as_ptr(),
            0,
        );
    }
}
#[cfg(not(unix))]
fn set_times(_path: &Path, _md: &std::fs::Metadata) {}

fn copy_item(src: &Path, repo: &Path, target: &Path) -> WsResult<()> {
    if !eligible(src, target) {
        return Ok(());
    }
    let Ok(rel) = src.strip_prefix(repo) else {
        return Ok(());
    };
    let rel_parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let parent_parts = &rel_parts[..rel_parts.len().saturating_sub(1)];
    if !parents_safe(repo, parent_parts)? || !parents_safe(target, parent_parts)? {
        return Ok(());
    }
    let dest = target.join(rel);
    if git_entry(&dest) {
        return Ok(());
    }
    let src_md = std::fs::symlink_metadata(src).map_err(|e| {
        WsError::io(format!(
            "worktree include {} unavailable: {e}",
            src.display()
        ))
    })?;
    let src_ft = src_md.file_type();
    let dst_md = std::fs::symlink_metadata(&dest).ok();
    if let Some(dm) = &dst_md {
        if dm.file_type().is_symlink() {
            return Ok(());
        }
    }
    let kind = match paths::EntryType::from(src_ft) {
        paths::EntryType::Other => {
            return Err(WsError::io(format!(
                "unsupported or missing worktree include: {}",
                src.display()
            )));
        }
        kind => kind,
    };
    if kind == paths::EntryType::Symlink {
        let text = std::fs::read_link(src)
            .map_err(|e| WsError::io(format!("cannot read include link {}: {e}", src.display())))?;
        let text_s = text.to_string_lossy().into_owned();
        let src_parent = src.parent().unwrap_or(repo);
        let dst_parent = dest.parent().unwrap_or(target);
        if !internal_link(repo, src_parent, &text_s, Some(target))
            || !internal_link(target, dst_parent, &text_s, None)
        {
            return Ok(());
        }
    }
    if let Some(dm) = &dst_md {
        // Destination policy has no symlink category (a symlink dest
        // already returned above): links and specials collapse to Other.
        let dst_kind = paths::EntryType::from_file_type_collapsing_symlink(&dm.file_type());
        use paths::EntryType;
        let ok = matches!(
            (kind, dst_kind),
            (EntryType::Dir, EntryType::Dir)
                | (EntryType::File, EntryType::File)
                | (EntryType::Symlink, EntryType::File)
        );
        if !ok {
            return Err(WsError::already_exists(format!(
                "worktree include type collision: {} -> {}",
                src.display(),
                dest.display()
            )));
        }
    }
    if kind == paths::EntryType::Dir {
        if dst_md.is_none() {
            std::fs::create_dir(&dest)
                .map_err(|e| WsError::io(format!("could not create {}: {e}", dest.display())))?;
        }
        for item in read_dir_sorted(src) {
            copy_item(&item, repo, target)?;
        }
        let _ = std::fs::set_permissions(&dest, src_md.permissions());
        set_times(&dest, &src_md);
        Ok(())
    } else {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if dst_md.is_some() {
            // Never overwrite the inode behind an existing hard link.
            std::fs::remove_file(&dest)?;
        }
        if kind == paths::EntryType::Symlink {
            let text = std::fs::read_link(src)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&text, &dest)?;
            #[cfg(not(unix))]
            {
                let _ = text;
                return Err(WsError::io("symlink includes unsupported on this platform"));
            }
        } else {
            std::fs::copy(src, &dest)?;
        }
        set_times(&dest, &src_md);
        Ok(())
    }
}

/// Copy everything `.worktreeinclude` selects from `repo` (the main checkout)
/// into `target`. A missing list is a no-op.
pub fn copy_includes(repo: &Path, target: &Path, include_name: &str) -> WsResult<()> {
    let name_parts: Vec<String> = include_name.split('/').map(|s| s.to_string()).collect();
    if name_parts.iter().any(|p| {
        p.is_empty() || (p.len() >= 2 && p.chars().all(|c| c == '.')) || is_dot_git_name(p)
    }) {
        return Ok(());
    }
    if name_parts.len() > 1 && !parents_safe(repo, &name_parts[..name_parts.len() - 1])? {
        return Ok(());
    }
    let file = repo.join(include_name);
    match std::fs::symlink_metadata(&file) {
        Err(_) => return Ok(()),
        Ok(md) if md.file_type().is_symlink() => return Ok(()),
        Ok(md) if md.is_file() => {}
        Ok(_) => {
            return Err(WsError::io(format!(
                "worktree include list is not a file: {}",
                file.display()
            )))
        }
    }
    let text = std::fs::read_to_string(&file)
        .map_err(|e| WsError::io(format!("could not read {}: {e}", file.display())))?;
    let mut selected: Vec<PathBuf> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let comps: Vec<&str> = line.split('/').collect();
        if line.starts_with('/')
            || line.starts_with('~')
            || comps
                .iter()
                .any(|p| (p.len() >= 2 && p.chars().all(|c| c == '.')) || is_dot_git_name(p))
        {
            continue;
        }
        let mut pattern: Vec<Part> = comps
            .iter()
            .filter(|p| !p.is_empty() && **p != ".")
            .map(|s| compile_part(s))
            .collect();
        if pattern.is_empty() {
            pattern.push(compile_part("*"));
        }
        selected.extend(matches(repo, &pattern, target));
    }
    selected.sort();
    selected.dedup();
    let mut copied_dirs: Vec<PathBuf> = Vec::new();
    for src in &selected {
        if copied_dirs.iter().any(|d| paths::strictly_contains(d, src)) {
            continue;
        }
        copy_item(src, repo, target)?;
        if is_real_dir(src) {
            copied_dirs.push(src.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ws-includes-test-{}-{n}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn write(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }

    fn tree(label: &str) -> PathBuf {
        let root = temp_root(label);
        write(&root.join(".env"));
        write(&root.join("app.toml"));
        write(&root.join("sub/nested.toml"));
        write(&root.join("sub/deep/file.txt"));
        write(&root.join(".git/config"));
        root
    }

    fn parts(pattern: &str) -> Vec<Part> {
        pattern
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .map(compile_part)
            .collect()
    }

    fn matched(root: &Path, pattern: &str, target: &Path) -> Vec<PathBuf> {
        let mut found = matches(root, &parts(pattern), target);
        found.sort();
        found.dedup();
        found
    }

    #[test]
    fn compile_part_variants() {
        assert!(matches!(compile_part("**"), Part::Recursive));
        assert!(matches!(compile_part("plain"), Part::Literal(_)));
        assert!(matches!(compile_part("*.toml"), Part::Glob(_)));
        assert!(matches!(compile_part("a**b"), Part::Glob(_)));
        // Invalid glob syntax falls back to a literal name.
        assert!(matches!(compile_part("["), Part::Literal(_)));
    }

    #[test]
    fn matches_literal_and_glob_components() {
        let root = tree("basic");
        let target = root.join("elsewhere");
        assert_eq!(matched(&root, ".env", &target), vec![root.join(".env")]);
        assert_eq!(
            matched(&root, "*.toml", &target),
            vec![root.join("app.toml")]
        );
        assert_eq!(
            matched(&root, "sub/*.toml", &target),
            vec![root.join("sub/nested.toml")]
        );
        assert_eq!(
            matched(&root, "sub/deep/file.txt", &target),
            vec![root.join("sub/deep/file.txt")]
        );
        assert!(matched(&root, "missing.txt", &target).is_empty());
    }

    #[test]
    fn matches_recursive_includes_nested_but_not_git() {
        let root = tree("recursive");
        let target = root.join("elsewhere");
        let found = matched(&root, "**", &target);
        for expected in [
            ".env",
            "app.toml",
            "sub",
            "sub/nested.toml",
            "sub/deep",
            "sub/deep/file.txt",
        ] {
            assert!(found.contains(&root.join(expected)), "missing {expected}");
        }
        assert!(!found.contains(&root.join(".git")));
        assert!(!found.contains(&root.join(".git/config")));
        // `**/*.toml` reaches nested components through recursion.
        let found = matched(&root, "**/*.toml", &target);
        assert!(found.contains(&root.join("app.toml")));
        assert!(found.contains(&root.join("sub/nested.toml")));
    }

    #[test]
    fn matches_excludes_the_target_itself() {
        let root = tree("target");
        let found = matched(&root, "**", &root.join("sub"));
        assert!(!found.contains(&root.join("sub")));
        assert!(!found.contains(&root.join("sub/nested.toml")));
        assert!(found.contains(&root.join("app.toml")));
    }

    #[cfg(unix)]
    #[test]
    fn matches_never_descends_through_symlink_intermediates() {
        let root = tree("symlink");
        std::os::unix::fs::symlink(root.join("sub"), root.join("linkdir")).unwrap();
        let target = root.join("elsewhere");
        // The symlink itself is a leaf match, but nothing below it.
        let found = matched(&root, "linkdir", &target);
        assert_eq!(found, vec![root.join("linkdir")]);
        assert!(matched(&root, "linkdir/nested.toml", &target).is_empty());
        let found = matched(&root, "**", &target);
        assert!(found.contains(&root.join("linkdir")));
        assert!(!found.contains(&root.join("linkdir/nested.toml")));
    }

    #[test]
    fn parents_safe_table() {
        let root = tree("parents");
        write(&root.join("plain-file"));
        assert!(parents_safe(&root, &["sub".into(), "deep".into()]).unwrap());
        assert!(parents_safe(&root, &["absent".into()]).unwrap());
        assert!(!parents_safe(&root, &[".git".into()]).unwrap());
        // A file as an intermediate component is a hard collision.
        let err = parents_safe(&root, &["plain-file".into(), "x".into()]).unwrap_err();
        assert!(err.message.contains("not a directory"), "{err:?}");
    }

    #[cfg(unix)]
    #[test]
    fn parents_safe_rejects_symlink_parent() {
        let root = tree("parents-link");
        std::os::unix::fs::symlink(root.join("sub"), root.join("linkdir")).unwrap();
        assert!(!parents_safe(&root, &["linkdir".into()]).unwrap());
    }
}
