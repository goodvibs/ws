//! Lexical path handling. Selection keeps the spelling the user picked
//! (`entry`) separate from the canonical directory it resolves to (`path`);
//! removal authority comes only from the former.

use crate::error::{WsError, WsResult};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

// ---------------------------------------------------------------------------
// Entry spelling vs canonical path.
//
// The two path roles are distinct types at the discovery → ownership →
// removal boundaries: an `EntryPath` is the spelling selection picked
// (removal authority derives from it); a `CanonicalPath` is a
// canonicalized observation of where that spelling pointed *at
// observation time*. A `CanonicalPath` is never identity proof —
// identity is re-verified at execution time against fresh filesystem
// state — and it can only be constructed where canonicalization
// actually happened (discovery), never from an arbitrary spelling.

/// The selected entry spelling of a workspace or child.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryPath(PathBuf);

/// A canonicalized path observation. Time-bound: the filesystem may
/// have moved on since it was produced.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CanonicalPath(PathBuf);

macro_rules! path_newtype {
    ($ty:ty) => {
        impl $ty {
            pub fn as_path(&self) -> &Path {
                &self.0
            }
            pub fn into_path(self) -> PathBuf {
                self.0
            }
            pub fn to_path_buf(&self) -> PathBuf {
                self.0.clone()
            }
        }
        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0.display())
            }
        }
        impl PartialEq<Path> for $ty {
            fn eq(&self, other: &Path) -> bool {
                self.0.as_path() == other
            }
        }
        impl PartialEq<PathBuf> for $ty {
            fn eq(&self, other: &PathBuf) -> bool {
                &self.0 == other
            }
        }
        impl PartialEq<&Path> for $ty {
            fn eq(&self, other: &&Path) -> bool {
                self.0.as_path() == *other
            }
        }
    };
}

path_newtype!(EntryPath);
path_newtype!(CanonicalPath);

impl EntryPath {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
}

impl CanonicalPath {
    /// Wrap a path the caller has already canonicalized. Outside
    /// this crate, canonical values come only from [`canonicalized`].
    pub(crate) fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
}

/// Canonicalize `p` into the typed observation. The only public
/// construction site for [`CanonicalPath`]: every canonical value
/// must come from an actual canonicalization, never a spelling.
pub fn canonicalized(p: &Path) -> WsResult<CanonicalPath> {
    std::fs::canonicalize(p)
        .map(CanonicalPath::new)
        .map_err(|e| WsError::io(format!("cannot canonicalize {}: {e}", p.display())))
}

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

/// Filesystem entry classification from `symlink_metadata`, normalized
/// to one closed vocabulary so callers match variants instead of
/// re-deriving (and re-spelling) the taxonomy at each site. Internal
/// only — never serialized. `Other` covers sockets/FIFOs/devices and,
/// in the symlink-collapsing contexts below, symlinks themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryType {
    Dir,
    File,
    Symlink,
    Other,
}

impl EntryType {
    /// The lowercase diagnostic spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            EntryType::Dir => "dir",
            EntryType::File => "file",
            EntryType::Symlink => "symlink",
            EntryType::Other => "other",
        }
    }

    /// Classify a `FileType` for contexts whose policy has no symlink
    /// category (the non-unix identity arm and include destinations):
    /// symlinks collapse into `Other`, exactly as the former
    /// string checks (`is_dir`/`is_file`/else) classified them.
    pub fn from_file_type_collapsing_symlink(ft: &std::fs::FileType) -> Self {
        if ft.is_dir() {
            EntryType::Dir
        } else if ft.is_file() {
            EntryType::File
        } else {
            EntryType::Other
        }
    }
}

impl From<std::fs::FileType> for EntryType {
    fn from(ft: std::fs::FileType) -> Self {
        if ft.is_symlink() {
            EntryType::Symlink
        } else if ft.is_dir() {
            EntryType::Dir
        } else if ft.is_file() {
            EntryType::File
        } else {
            EntryType::Other
        }
    }
}

impl std::fmt::Display for EntryType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Directory identity from `symlink_metadata` (no following).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub dev: u64,
    pub ino: u64,
    pub ty: EntryType,
    pub link_target: Option<OsString>,
}

#[cfg(unix)]
pub fn identity_of(p: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(p).ok()?;
    let ft = md.file_type();
    Some(Identity {
        dev: md.dev(),
        ino: md.ino(),
        ty: EntryType::from(ft),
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
        // No symlink category on this arm (preserved policy): links
        // collapse into Other, as the former is_dir/is_file checks did.
        ty: EntryType::from_file_type_collapsing_symlink(&md.file_type()),
        link_target: None,
    })
}

pub fn is_symlink_entry(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Whether an entry exists at `p`, distinguishing verified absence
/// (`NotFound`) from inspection failures: an `Err` is never
/// confirmation of absence (or presence) — callers must treat it as
/// uncertainty, not as `false`.
pub fn entry_exists(p: &Path) -> WsResult<bool> {
    match std::fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(WsError::io(format!("cannot inspect {}: {e}", p.display()))),
    }
}

/// Identity of a directory (device, inode), for ownership
/// re-verification of directories this process just created.
/// Unlike the worktree ledger's stricter `dir_id`, this does not
/// require the path spelling to already be canonical.
pub(crate) fn dir_identity(p: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let md = std::fs::metadata(p).ok()?;
        if !md.is_dir() {
            return None;
        }
        Some((md.dev(), md.ino()))
    }
    #[cfg(not(unix))]
    {
        let md = std::fs::metadata(p).ok()?;
        if !md.is_dir() {
            return None;
        }
        Some((0, 0))
    }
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
    fn entry_exists_distinguishes_absence_from_present() {
        let dir = std::env::temp_dir().join(format!("ws-paths-exists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(entry_exists(&dir).unwrap());
        assert!(!entry_exists(&dir.join("child")).unwrap());
        std::fs::write(dir.join("child"), "x").unwrap();
        assert!(entry_exists(&dir.join("child")).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn entry_exists_errors_when_uninspectable() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("ws-paths-exists-denied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = entry_exists(&dir.join("child"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let err = result.unwrap_err();
        assert_eq!(err.code.as_str(), "io");
        let _ = std::fs::remove_dir_all(&dir);
    }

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
    fn entry_type_classification_and_spellings() {
        assert_eq!(EntryType::Dir.as_str(), "dir");
        assert_eq!(EntryType::File.as_str(), "file");
        assert_eq!(EntryType::Symlink.as_str(), "symlink");
        assert_eq!(EntryType::Other.as_str(), "other");
        assert_eq!(EntryType::Dir.to_string(), "dir");

        let root = std::env::temp_dir().join(format!(
            "ws-paths-entry-type-{}-{}",
            std::process::id(),
            fnv1a_hex("entry-type-test")
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::write(root.join("file"), "x").unwrap();
        let classify =
            |p: &Path| EntryType::from(std::fs::symlink_metadata(p).unwrap().file_type());
        assert_eq!(classify(&root.join("dir")), EntryType::Dir);
        assert_eq!(classify(&root.join("file")), EntryType::File);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("dir"), root.join("link-dir")).unwrap();
            std::os::unix::fs::symlink(root.join("file"), root.join("link-file")).unwrap();
            std::os::unix::fs::symlink(root.join("missing"), root.join("link-dangling")).unwrap();
            // Full classification distinguishes links by their own type...
            assert_eq!(classify(&root.join("link-dir")), EntryType::Symlink);
            assert_eq!(classify(&root.join("link-file")), EntryType::Symlink);
            assert_eq!(classify(&root.join("link-dangling")), EntryType::Symlink);
            // ...while the collapsing policy folds every link into Other.
            for link in ["link-dir", "link-file", "link-dangling"] {
                let ft = std::fs::symlink_metadata(root.join(link))
                    .unwrap()
                    .file_type();
                assert_eq!(
                    EntryType::from_file_type_collapsing_symlink(&ft),
                    EntryType::Other
                );
            }
            // Identity carries the full classification for links.
            assert_eq!(
                identity_of(&root.join("link-dir")).unwrap().ty,
                EntryType::Symlink
            );
        }
        assert_eq!(identity_of(&root.join("dir")).unwrap().ty, EntryType::Dir);
        assert_eq!(identity_of(&root.join("file")).unwrap().ty, EntryType::File);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fnv1a_known_values() {
        // FNV-1a offset basis for the empty string.
        assert_eq!(fnv1a_hex(""), "cbf29ce484222325");
        assert_ne!(fnv1a_hex("a"), fnv1a_hex("b"));
    }
}
