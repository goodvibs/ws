//! Lexical path handling. Selection keeps the spelling the user picked
//! (`entry`) separate from the canonical directory it resolves to (`path`);
//! removal authority comes only from the former.

use crate::error::{WsError, WsResult};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

pub fn path_to_string(p: &Path) -> WsResult<String> {
    match p.to_str() {
        Some(s) => Ok(s.to_string()),
        None => Err(WsError::unrepresentable_path(format!(
            "path is not representable as UTF-8: {}",
            p.display()
        ))),
    }
}

pub fn os_str_to_string(s: &OsStr) -> WsResult<String> {
    match s.to_str() {
        Some(v) => Ok(v.to_string()),
        None => Err(WsError::unrepresentable_path(format!(
            "name is not representable as UTF-8: {}",
            s.to_string_lossy()
        ))),
    }
}

/// Lexically normalize an absolute path: resolve `.` and `..` components
/// without touching the filesystem (symlinks are not followed).
pub fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
            Component::Prefix(_) => {}
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

/// Expand a leading `~` (or `~/`) using the caller-provided home directory.
pub fn expand_tilde(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    }
}

/// Absolutize `p` against `cwd` (when relative) and normalize lexically.
/// Does not resolve symlinks.
pub fn absolutize_lexical(p: &Path, cwd: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    normalize_lexical(&joined)
}

/// Join `raw` onto `base` keeping the original components (including `..`)
/// for later validation, expanding `~` lexically. No normalization.
pub fn absolute_spelling(base: &Path, raw: &str, home: &Path) -> PathBuf {
    if raw.starts_with('/') {
        PathBuf::from(raw)
    } else if raw == "~" || raw.starts_with("~/") {
        expand_tilde(raw, home)
    } else {
        base.join(raw)
    }
}

/// Component-aware `a` is `b` or strictly below `b`.
pub fn contains(parent: &Path, entry: &Path) -> bool {
    let mut pc = parent.components();
    let mut ec = entry.components();
    loop {
        match (pc.next(), ec.next()) {
            (None, _) => return true,
            (Some(p), Some(e)) => {
                if p.as_os_str() != e.as_os_str() {
                    return false;
                }
            }
            (Some(_), None) => return false,
        }
    }
}

pub fn strictly_contains(parent: &Path, entry: &Path) -> bool {
    parent != entry && contains(parent, entry)
}

/// The final component as a string.
pub fn base_name(p: &Path) -> WsResult<String> {
    match p.file_name() {
        Some(n) => os_str_to_string(n),
        // The filesystem root has no final component; report it as itself so
        // downstream protection checks can refuse it by name.
        None => Ok(path_to_string(p)?),
    }
}

/// A usable single directory name (group entry names, child segments):
/// nonblank, not all dots, not starting with `~`, no path separators.
pub fn is_direct_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.chars().all(|c| c == '.')
        && !name.starts_with('~')
        && !name.contains('/')
        && !name.contains('\\')
}

/// Stable 64-bit FNV-1a hash, used for lock-file names (cross-process).
pub fn fnv1a_hex(s: &str) -> String {
    let mut hash: u64 = 0xcbf29ce4_84222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Directory identity from `symlink_metadata` (no following).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub dev: u64,
    pub ino: u64,
    pub ty: String,
    pub link_target: Option<OsString>,
}

#[cfg(unix)]
pub fn identity_of(p: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(p).ok()?;
    let ft = md.file_type();
    let ty = if ft.is_symlink() {
        "symlink"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_file() {
        "file"
    } else {
        "other"
    };
    Some(Identity {
        dev: md.dev(),
        ino: md.ino(),
        ty: ty.to_string(),
        link_target: if ft.is_symlink() {
            std::fs::read_link(p).ok().map(|t| t.into_os_string())
        } else {
            None
        },
    })
}

#[cfg(not(unix))]
pub fn identity_of(p: &Path) -> Option<Identity> {
    let md = std::fs::symlink_metadata(p).ok()?;
    Some(Identity {
        dev: 0,
        ino: 0,
        ty: if md.is_dir() {
            "dir".into()
        } else if md.is_file() {
            "file".into()
        } else {
            "other".into()
        },
        link_target: None,
    })
}

pub fn is_symlink_entry(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

pub fn entry_exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Refuse removal through a symlinked ancestor directory.
pub fn check_ancestors(entry: &Path) -> WsResult<()> {
    let mut cur = entry.parent().map(|p| p.to_path_buf());
    while let Some(dir) = cur {
        if is_symlink_entry(&dir) {
            return Err(WsError::protected(format!(
                "refusing removal through symlink ancestor ({}); use the real path",
                dir.display()
            )));
        }
        let parent = dir.parent().map(|p| p.to_path_buf());
        if parent.as_deref() == Some(dir.as_path()) {
            break;
        }
        cur = parent;
    }
    Ok(())
}

/// Is `dir` writable+searchable by this process?
#[cfg(unix)]
pub fn writable_dir(dir: &Path) -> WsResult<()> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = dir.as_os_str().as_bytes().to_vec();
    buf.push(0);
    let ok = unsafe { libc::access(buf.as_ptr() as *const libc::c_char, libc::W_OK | libc::X_OK) };
    if ok != 0 {
        return Err(WsError::busy(format!(
            "cannot update entries in directory: {}",
            dir.display()
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn writable_dir(dir: &Path) -> WsResult<()> {
    let md = std::fs::metadata(dir)
        .map_err(|e| WsError::busy(format!("cannot inspect directory {}: {e}", dir.display())))?;
    if md.permissions().readonly() {
        return Err(WsError::busy(format!(
            "cannot update entries in directory: {}",
            dir.display()
        )));
    }
    Ok(())
}

/// Format a SystemTime as RFC 3339 (UTC, seconds precision).
pub fn format_rfc3339(dt: time::OffsetDateTime) -> String {
    // Truncate to whole seconds: rebuild at second precision, then render.
    let secs = dt.unix_timestamp();
    let dt =
        time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    dt.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_normalization() {
        assert_eq!(normalize_lexical(Path::new("/a/../b")), PathBuf::from("/b"));
        assert_eq!(
            normalize_lexical(Path::new("/a/./b/")),
            PathBuf::from("/a/b")
        );
        assert_eq!(normalize_lexical(Path::new("a/../b")), PathBuf::from("b"));
        assert_eq!(normalize_lexical(Path::new("/")), PathBuf::from("/"));
    }

    #[test]
    fn containment_is_component_aware() {
        assert!(contains(Path::new("/a"), Path::new("/a")));
        assert!(contains(Path::new("/a"), Path::new("/a/b")));
        assert!(!contains(Path::new("/a"), Path::new("/ab")));
        assert!(strictly_contains(Path::new("/a"), Path::new("/a/b")));
        assert!(!strictly_contains(Path::new("/a"), Path::new("/a")));
    }

    #[test]
    fn direct_name_rules() {
        assert!(is_direct_name("notes"));
        assert!(!is_direct_name(""));
        assert!(!is_direct_name(".."));
        assert!(!is_direct_name("~x"));
        assert!(!is_direct_name("a/b"));
    }

    #[test]
    fn fnv1a_known_values() {
        // FNV-1a offset basis for the empty string.
        assert_eq!(fnv1a_hex(""), "cbf29ce484222325");
        assert_ne!(fnv1a_hex("a"), fnv1a_hex("b"));
    }
}
