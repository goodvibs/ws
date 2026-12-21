//! Discovery of group entries (scan and explicit), target resolution, and workspace
//! record construction. Selection keeps the picked `entry` spelling separate
//! from the canonical `path` it resolves to.

use crate::config::{load_config, Config};
use crate::context::Context;
use crate::error::{WsError, WsResult};
use crate::manifest;
use crate::paths;
use crate::types::Workspace;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Entry {
    pub entry: PathBuf,
    pub name: String,
    pub group: Option<String>,
}

fn is_dir_or_symlink(p: &Path) -> bool {
    match std::fs::symlink_metadata(p) {
        Ok(md) => {
            let ft = md.file_type();
            ft.is_dir() || ft.is_symlink()
        }
        Err(_) => false,
    }
}

pub fn infer_group(entry: &Path, cfg: &Config) -> Option<String> {
    let parent = entry.parent()?;
    // Compare canonical identities (falling back to lexical when a
    // side does not exist): a scan root spelled through a symlink
    // (`/tmp/...` vs `/private/tmp/...`) must still match entries
    // spelled canonically, e.g. a fresh worktree sibling.
    let parent_id =
        std::fs::canonicalize(parent).unwrap_or_else(|_| paths::normalize_lexical(parent));
    for (name, kind) in &cfg.groups {
        // Only scan groups have a root an entry can sit under;
        // explicit entries are enumerated (and grouped) directly.
        if let crate::config::GroupKind::Scan(root) = kind {
            let root_id =
                std::fs::canonicalize(root).unwrap_or_else(|_| paths::normalize_lexical(root));
            if root_id == parent_id {
                return Some(name.clone());
            }
        }
    }
    None
}

/// One enumerated entry plus the canonical path resolved once, at
/// enumeration time. Every consumer (list, selection, completions,
/// doctor) reads `canonical` from here instead of re-canonicalizing
/// (or unwrapping) per call site — so the surfaces cannot disagree
/// about what exists or where it points.
#[derive(Debug, Clone)]
pub struct DiscoveredEntry {
    pub entry: Entry,
    pub canonical: Option<paths::CanonicalPath>,
}

impl DiscoveredEntry {
    /// Resolves to an existing directory.
    pub fn is_dir(&self) -> bool {
        self.canonical
            .as_ref()
            .is_some_and(|c| c.as_path().is_dir())
    }
    /// A symlink whose target does not resolve.
    pub fn is_dangling(&self) -> bool {
        self.canonical.is_none() && paths::is_symlink_entry(&self.entry.entry)
    }
}

/// Per-call discovery snapshot: enumeration, canonicalization,
/// filtering, and deduplication happen exactly once, when the snapshot
/// is built from the call's config. No cross-call caching (per-call
/// env/cwd semantics forbid it); built once per invocation and shared
/// by whichever operations the call performs.
#[derive(Debug, Clone)]
pub struct Discovery {
    cfg: Config,
    entries: Vec<DiscoveredEntry>,
}

impl Discovery {
    /// Load the call's config and snapshot it.
    pub fn build(ctx: &Context, group: Option<&str>) -> WsResult<Self> {
        Self::from_config(load_config(ctx)?, group)
    }

    /// Snapshot an already-loaded config. `group` restricts enumeration
    /// to that one configured group (scan or explicit alike).
    pub fn from_config(cfg: Config, group: Option<&str>) -> WsResult<Self> {
        if let Some(g) = group {
            if cfg.group_kind(g).is_none() {
                return Err(WsError::unknown_group(g, cfg.namespaces()));
            }
        }
        let mut out: Vec<Entry> = Vec::new();
        for (gname, kind) in &cfg.groups {
            if group.is_some_and(|g| g != gname) {
                continue;
            }
            match kind {
                crate::config::GroupKind::Explicit(paths) => {
                    // Explicit entries are known by spelling alone,
                    // even when the path does not currently exist.
                    for path in paths {
                        if let Some(name) = crate::config::explicit_entry_name(path) {
                            out.push(Entry {
                                entry: path.clone(),
                                name,
                                group: Some(gname.clone()),
                            });
                        }
                    }
                }
                crate::config::GroupKind::Scan(root) => {
                    Self::enumerate_scan(&mut out, gname, root);
                }
            }
        }
        // Deduplicate identical (spelling, namespace, name) rows,
        // keeping the first: an explicit entry may alias a scan
        // group's entry path under its own `group:name` spelling
        // without duplicating the scan row.
        let mut seen = std::collections::HashSet::new();
        out.retain(|e| seen.insert((e.entry.clone(), e.group.clone(), e.name.clone())));
        // Canonicalize each surviving entry exactly once, here.
        let entries = out
            .into_iter()
            .map(|entry| {
                let canonical = paths::canonicalized(&entry.entry).ok();
                DiscoveredEntry { entry, canonical }
            })
            .collect();
        Ok(Self { cfg, entries })
    }

    /// Enumerate direct children of a scan group's root.
    fn enumerate_scan(out: &mut Vec<Entry>, gname: &str, root: &Path) {
        let resolved_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if !resolved_root.is_dir() {
            return;
        }
        let mut names: Vec<std::ffi::OsString> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                names.push(e.file_name());
            }
        }
        names.sort();
        for name in names {
            let entry = root.join(&name);
            if is_dir_or_symlink(&entry) {
                out.push(Entry {
                    entry,
                    name: name.to_string_lossy().into_owned(),
                    group: Some(gname.to_string()),
                });
            }
        }
    }

    pub fn cfg(&self) -> &Config {
        &self.cfg
    }

    pub fn entries(&self) -> &[DiscoveredEntry] {
        &self.entries
    }

    /// Entries resolving to directories, in enumeration order.
    pub fn dirs(&self) -> impl Iterator<Item = &DiscoveredEntry> {
        self.entries.iter().filter(|e| e.is_dir())
    }

    /// The snapshot entry with this exact spelling, if enumerated.
    pub fn lookup(&self, entry: &Path) -> Option<&DiscoveredEntry> {
        self.entries.iter().find(|e| e.entry.entry == entry)
    }

    /// All completable target spellings: the qualified
    /// `group:name` spelling of every directory entry.
    /// Qualified names are the only target syntax, so completions
    /// never offer a bare or path spelling. Dangling links never
    /// complete — they do not resolve for ordinary selection either.
    pub fn target_spellings(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in self.dirs() {
            if let Some(g) = &e.entry.group {
                out.push(format_group_qualified(g, &e.entry.name));
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// The selected target: entry spelling plus resolved directory.
/// Types keep the roles apart across the discovery → ownership →
/// removal boundary: `entry` is the spelling selection picked,
/// `canonical` is where it pointed when selection canonicalized it.
#[derive(Debug, Clone)]
pub struct SelectedTarget {
    pub entry: paths::EntryPath,
    pub canonical: Option<paths::CanonicalPath>,
    pub is_final_link: bool,
    pub name: String,
    pub group: Option<String>,
}

impl SelectedTarget {
    pub fn canonical_required(&self) -> WsResult<paths::CanonicalPath> {
        match &self.canonical {
            Some(p) => Ok(p.clone()),
            None => Err(WsError::not_found(format!(
                "workspace not found or not a directory: {}",
                self.entry
            ))),
        }
    }
}

fn selection(
    cfg: &Config,
    candidate_lexical: PathBuf,
    group_hint: Option<String>,
    name_hint: Option<String>,
    allow_dangling: bool,
    display: &str,
) -> WsResult<SelectedTarget> {
    let entry = paths::normalize_lexical(&candidate_lexical);
    let canonical = paths::canonicalized(&entry).ok();
    let is_final_link = paths::is_symlink_entry(&entry);
    let is_dir = canonical
        .as_ref()
        .map(|c| c.as_path().is_dir())
        .unwrap_or(false);
    let dangling_ok = allow_dangling && is_final_link && canonical.is_none();
    if !is_dir && !dangling_ok {
        return Err(WsError::not_found(format!(
            "workspace not found or not a directory: {display}"
        )));
    }
    let name = match name_hint {
        Some(n) => n,
        None => paths::base_name(&entry)?,
    };
    let group = group_hint.or_else(|| infer_group(&entry, cfg));
    Ok(SelectedTarget {
        entry: paths::EntryPath::new(entry),
        canonical: if is_dir { canonical } else { None },
        is_final_link,
        name,
        group,
    })
}

/// Separator between group and entry name in a qualified target
/// (`group:name`). `/` stays reserved for filesystem paths and
/// child components. Group names may not contain the separator
/// (config validity enforces this), so formatting and splitting
/// round-trip for every configured group.
pub const GROUP_SEPARATOR: char = ':';

/// Split a `group:name` qualified target at the first separator.
/// Returns `None` when the string contains no separator.
pub fn split_group_qualified(raw: &str) -> Option<(&str, &str)> {
    raw.split_once(GROUP_SEPARATOR)
}

/// Format one qualified target spelling (`group:name`).
pub fn format_group_qualified(group: &str, name: &str) -> String {
    format!("{group}{GROUP_SEPARATOR}{name}")
}

/// A parsed qualified target (`group:name`, with an optional
/// `/nested/path` suffix after the entry name).
pub struct QualifiedTarget {
    pub namespace: String,
    /// Absolute entry path the spelling selects (scan root + entry
    /// path, or explicit entry path + nested suffix).
    pub entry: PathBuf,
    /// Display name: the entry name for a direct entry, otherwise
    /// the final path component.
    pub display_name: String,
}

/// Whether `raw` starts with a known namespace (`<group>:`) —
/// the test that distinguishes a qualified spelling from a
/// parent-relative child path (see `child add`).
pub fn qualified_namespace_known(cfg: &Config, raw: &str) -> bool {
    match split_group_qualified(raw) {
        Some((ns, _)) => cfg.group_kind(ns).is_some(),
        None => false,
    }
}

/// Parse a qualified target spelling. This is the *only* target
/// syntax: `group:name` for an entry of a configured group —
/// a direct child of a scan root, or a listed path of an explicit
/// group (conventionally `pins:name`) — optionally followed by
/// `/nested/path` segments below that entry. Paths (absolute,
/// `~`, or relative), bare names, and `..` segments are rejected —
/// a target never depends on the caller's cwd.
pub fn parse_qualified_target(cfg: &Config, raw: &str) -> WsResult<QualifiedTarget> {
    let invalid = |msg: String| WsError::invalid_path(msg);
    if raw.trim().is_empty() {
        return Err(invalid(
            "workspace target cannot be empty; expected group:name".to_string(),
        ));
    }
    let Some((ns, rest)) = split_group_qualified(raw) else {
        return Err(invalid(format!(
            "workspace target must be a qualified group:name: {raw}"
        )));
    };
    if ns.is_empty() || rest.is_empty() {
        return Err(invalid(format!(
            "malformed qualified target (expected group:name): {raw}"
        )));
    }
    if !crate::config::valid_group_name(ns) {
        // A path-like spelling containing `:` (e.g. `/tmp/a:b`)
        // must fail as a malformed target, not as an unknown group.
        return Err(invalid(format!(
            "workspace target must be a qualified group:name: {raw}"
        )));
    }
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.iter().any(|s| !paths::is_direct_name(s)) {
        return Err(invalid(format!(
            "qualified target name must be a direct entry or nested path without '..': {raw}"
        )));
    }
    let Some(kind) = cfg.group_kind(ns) else {
        return Err(WsError::unknown_group(ns, cfg.namespaces()));
    };
    let root = match kind {
        crate::config::GroupKind::Explicit(paths) => {
            let base = segments[0];
            let Some(root) = paths
                .iter()
                .find(|path| crate::config::explicit_entry_name(path).as_deref() == Some(base))
            else {
                return Err(WsError::not_found(format!(
                    "workspace not found: {ns}:{base}"
                )));
            };
            let mut entry = (*root).clone();
            for seg in &segments[1..] {
                entry.push(seg);
            }
            return Ok(QualifiedTarget {
                namespace: ns.to_string(),
                entry,
                display_name: segments[segments.len() - 1].to_string(),
            });
        }
        crate::config::GroupKind::Scan(root) => root.clone(),
    };
    let mut entry = root;
    for seg in &segments {
        entry.push(seg);
    }
    Ok(QualifiedTarget {
        namespace: ns.to_string(),
        display_name: segments[segments.len() - 1].to_string(),
        entry,
    })
}

/// Resolve a qualified workspace target (`group:name`, optional
/// nested suffix) to its selected entry.
pub fn select_target(
    _ctx: &Context,
    cfg: &Config,
    target: &str,
    allow_dangling: bool,
) -> WsResult<SelectedTarget> {
    let q = parse_qualified_target(cfg, target)?;
    selection(
        cfg,
        q.entry,
        Some(q.namespace),
        Some(q.display_name),
        allow_dangling,
        target,
    )
}

/// Load the config and resolve a target in one step — the single entry
/// operations use instead of pairing `load_config` with `select_target`
/// at every call site.
pub fn resolve_target(
    ctx: &Context,
    target: &str,
    allow_dangling: bool,
) -> WsResult<(Config, SelectedTarget)> {
    let cfg = load_config(ctx)?;
    let sel = select_target(ctx, &cfg, target, allow_dangling)?;
    Ok((cfg, sel))
}

/// Resolve a target all the way to its workspace record.
pub fn resolve_workspace(ctx: &Context, target: &str) -> WsResult<Workspace> {
    let (cfg, sel) = resolve_target(ctx, target, false)?;
    let mut rec = make_record(
        ctx,
        &cfg,
        sel.entry.as_path(),
        sel.canonical.as_ref().map(|c| c.as_path()),
        sel.group.clone(),
        true,
    )?;
    // The selection's display name wins over the entry basename
    // (identical for direct entries; the last segment otherwise).
    rec.name = sel.name.clone();
    Ok(rec)
}

/// Lua `dirname` semantics (`^(.*)/[^/]+$`): everything before the
/// last slash, or `None` when no non-slash tail follows it.
fn parent_prefix(path: &str) -> Option<String> {
    let idx = path.rfind('/')?;
    if idx + 1 >= path.len() {
        return None;
    }
    Some(path[..idx].to_string())
}

/// Lua `basename` semantics: last component after stripping trailing
/// slashes (`"/"` for an all-slashes path).
fn leaf_component(path: &str) -> String {
    let cleaned = path.trim_end_matches('/');
    if cleaned.is_empty() {
        return "/".to_string();
    }
    match cleaned.rfind('/') {
        Some(i) => cleaned[i + 1..].to_string(),
        None => cleaned.to_string(),
    }
}

/// Canonical identity of an entry path that may not exist:
/// canonicalize the longest surviving ancestor and re-append the
/// missing tail lexically.
pub(crate) fn absent_entry_identity(entry: &Path) -> Option<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(entry) {
        return Some(c);
    }
    let s = entry.to_string_lossy();
    let parent = parent_prefix(&s)?;
    let prefix = absent_entry_identity(Path::new(if parent.is_empty() { "/" } else { &parent }))?;
    let leaf = leaf_component(&s);
    if leaf == "." || leaf == "/" {
        return Some(prefix);
    }
    if leaf == ".." {
        let up = parent_prefix(&prefix.to_string_lossy());
        return Some(match up {
            Some(u) if !u.is_empty() => PathBuf::from(u),
            _ => PathBuf::from("/"),
        });
    }
    let base = prefix.to_string_lossy().into_owned();
    let base = match base.strip_suffix('/') {
        Some(stripped) => stripped.to_string(),
        None => base,
    };
    Some(PathBuf::from(format!("{base}/{leaf}")))
}

/// Absent-workspace identity resolution: resolve a qualified target
/// to its canonical path even when the workspace directory itself
/// is already gone, by canonicalizing the surviving ancestor of the
/// selected entry and re-appending the missing tail. A target that
/// does not parse as a qualified spelling keeps the strict error.
///
/// This is deliberately a separate operation from strict target
/// resolution (not a permissive mode of it): `ws path --lenient`
/// needs the identity a deleted workspace had, and adapters must
/// not re-implement it.
pub fn resolve_absent_workspace_path(ctx: &Context, target: &str) -> WsResult<PathBuf> {
    let cfg = load_config(ctx)?;
    match select_target(ctx, &cfg, target, false) {
        Ok(sel) => Ok(sel.canonical_required()?.into_path()),
        Err(strict_err) => {
            let q = parse_qualified_target(&cfg, target).map_err(|_| strict_err)?;
            absent_entry_identity(&q.entry).ok_or_else(|| {
                WsError::not_found(format!("workspace not found or not a directory: {target}"))
            })
        }
    }
}

pub fn modified_of(dir: &Path) -> Option<crate::types::Timestamp> {
    use std::time::UNIX_EPOCH;
    let st = std::fs::metadata(dir).ok()?.modified().ok()?;
    let secs = match st.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    time::OffsetDateTime::from_unix_timestamp(secs)
        .ok()
        .map(crate::types::Timestamp)
}

/// Build a workspace record for a selected entry.
/// `strict_manifest` turns a malformed `.ws.toml` into `invalid_manifest`;
/// otherwise the record carries `children: null` plus the diagnostic.
pub fn make_record(
    _ctx: &Context,
    cfg: &Config,
    entry: &Path,
    canonical: Option<&Path>,
    group_hint: Option<String>,
    strict_manifest: bool,
) -> WsResult<Workspace> {
    // Callers that already resolved the target (selection, the discovery
    // snapshot) pass its canonical path; only genuinely new paths are
    // canonicalized here.
    let canonical = match canonical {
        Some(c) => c.to_path_buf(),
        None => std::fs::canonicalize(entry).map_err(|_| {
            WsError::not_found(format!(
                "workspace not found or not a directory: {}",
                entry.display()
            ))
        })?,
    };
    let name = paths::base_name(entry)?;
    let group = group_hint.or_else(|| infer_group(entry, cfg));
    let kind = crate::git::detect_kind(&canonical);
    let (children, manifest_error) = match manifest::Snapshot::take(&canonical) {
        Ok(snap) => {
            let recs = snap.children()?.into_iter().map(|e| e.child).collect();
            (Some(recs), None)
        }
        Err(e) => {
            if strict_manifest {
                return Err(e);
            }
            (None, Some(e.message.clone()))
        }
    };
    Ok(Workspace {
        name,
        entry: paths::path_to_string(entry)?,
        path: paths::path_to_string(&canonical)?,
        group,
        kind,
        modified: modified_of(&canonical),
        children,
        manifest_error,
    })
}

/// All completable target spellings, from the one per-call snapshot —
/// the same enumeration selection resolves against.
pub fn target_completions(ctx: &Context) -> Vec<String> {
    match Discovery::build(ctx, None) {
        Ok(disc) => disc.target_spellings(),
        Err(_) => Vec::new(),
    }
}

/// Configured group names, sorted (completion source for the `list`
/// group filter and the `create` group:name prefix).
pub fn group_completions(ctx: &Context) -> Vec<String> {
    group_completions_filtered(ctx, false)
}

/// Groups `ws create` can actually target: scan groups only.
pub fn scan_group_completions(ctx: &Context) -> Vec<String> {
    group_completions_filtered(ctx, true)
}

fn group_completions_filtered(ctx: &Context, scan_only: bool) -> Vec<String> {
    let Ok(cfg) = crate::config::load_config(ctx) else {
        return Vec::new();
    };
    let mut names: Vec<String> = cfg
        .groups
        .iter()
        .filter(|(_, kind)| !scan_only || matches!(kind, crate::config::GroupKind::Scan(_)))
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        ga: PathBuf,
        ctx: Context,
    }

    fn fixture() -> Fixture {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::fs::canonicalize(
            std::env::temp_dir().join(format!("ws-discovery-test-{}-{n}", std::process::id())),
        )
        .unwrap_or_else(|_| {
            let dir =
                std::env::temp_dir().join(format!("ws-discovery-test-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::canonicalize(&dir).unwrap()
        });
        let home = root.join("home");
        let ga = root.join("ga");
        let gb = root.join("gb");
        let case = root.join("case");
        for d in [
            &home,
            &ga,
            &gb,
            &case,
            &ga.join("shared"),
            &gb.join("shared"),
            &case.join("rel"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        let cfg_dir = home.join(".config").join("ws");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            format!(
                "[groups]\nga = \"{}\"\ngb = \"{}\"\n",
                ga.display(),
                gb.display()
            ),
        )
        .unwrap();
        let ctx = Context::from_env_pairs(
            case.clone(),
            [("HOME".to_string(), home.to_string_lossy().into_owned())],
        );
        Fixture { root, ga, ctx }
    }

    #[test]
    fn group_qualified_helpers_split_and_format() {
        assert_eq!(split_group_qualified("ga:shared"), Some(("ga", "shared")));
        assert_eq!(split_group_qualified("shared"), None);
        assert_eq!(split_group_qualified(":shared"), Some(("", "shared")));
        assert_eq!(split_group_qualified("ga:"), Some(("ga", "")));
        assert_eq!(split_group_qualified("ga:a:b"), Some(("ga", "a:b")));
        assert_eq!(format_group_qualified("ga", "shared"), "ga:shared");
        assert_eq!(
            split_group_qualified(&format_group_qualified("ga", "a:b")),
            Some(("ga", "a:b"))
        );
    }

    #[test]
    fn qualified_empty_name_is_invalid_path() {
        let f = fixture();
        let err = resolve_target(&f.ctx, "ga:", false).unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_path");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn unqualified_spellings_are_invalid() {
        let f = fixture();
        // Bare names, slash forms, relative and absolute paths are
        // all rejected: `group:name` / `pins:name` is the only
        // target syntax, which keeps selection cwd-independent.
        for raw in [
            "shared",
            "ga/shared",
            "./rel",
            "../rel",
            "rel",
            "/abs/path",
            "~/x",
            ".",
            "..",
        ] {
            let err = resolve_target(&f.ctx, raw, false).unwrap_err();
            assert_eq!(err.code.as_str(), "invalid_path", "{raw:?}: {err:?}");
        }
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn qualified_name_with_colon_in_entry() {
        let f = fixture();
        let odd = f.ga.join("a:b");
        std::fs::create_dir_all(&odd).unwrap();
        let (_, sel) = resolve_target(&f.ctx, "ga:a:b", false).unwrap();
        assert_eq!(sel.entry, odd);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn scan_group_completions_exclude_explicit_groups() {
        let f = fixture();
        let cfg_path = f.ctx.home().join(".config").join("ws").join("config.toml");
        let body = std::fs::read_to_string(&cfg_path).unwrap();
        std::fs::write(
            &cfg_path,
            format!("{body}pins = [\"{}\"]\n", f.ga.join("shared").display()),
        )
        .unwrap();
        assert_eq!(scan_group_completions(&f.ctx), vec!["ga", "gb"]);
        assert_eq!(group_completions(&f.ctx), vec!["ga", "gb", "pins"]);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn unknown_namespace_names_available_namespaces() {
        let f = fixture();
        let err = resolve_target(&f.ctx, "zz:thing", false).unwrap_err();
        assert_eq!(err.code.as_str(), "not_found");
        assert!(
            err.message.contains("unknown group 'zz'"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn qualified_group_name_resolves() {
        let f = fixture();
        let (_, sel) = resolve_target(&f.ctx, "ga:shared", false).unwrap();
        assert_eq!(sel.entry, f.ga.join("shared"));
        assert_eq!(sel.group.as_deref(), Some("ga"));
        assert_eq!(sel.name, "shared");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn nested_qualified_suffix_resolves() {
        let f = fixture();
        let deep = f.ga.join("shared").join("sub").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        let (_, sel) = resolve_target(&f.ctx, "ga:shared/sub/deep", false).unwrap();
        assert_eq!(sel.entry, deep);
        assert_eq!(sel.name, "deep");
        assert_eq!(sel.group.as_deref(), Some("ga"));
        // `..` segments cannot escape the entry.
        let err = resolve_target(&f.ctx, "ga:shared/../x", false).unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_path");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn qualified_targets_are_pwd_independent() {
        let f = fixture();
        let elsewhere = Context::from_env_pairs(
            f.root.clone(),
            [(
                "HOME".to_string(),
                f.ctx.home().to_string_lossy().into_owned(),
            )],
        );
        let (_, a) = resolve_target(&f.ctx, "ga:shared", false).unwrap();
        let (_, b) = resolve_target(&elsewhere, "ga:shared", false).unwrap();
        assert_eq!(a.entry, b.entry);
        assert_eq!(a.canonical, b.canonical);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn explicit_group_resolves_listed_path_by_basename() {
        let f = fixture();
        let sub = f.ga.join("shared").join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let cfg_path = f.ctx.home().join(".config").join("ws").join("config.toml");
        let body = std::fs::read_to_string(&cfg_path).unwrap();
        std::fs::write(
            &cfg_path,
            format!("{body}pins = [\"{}\"]\n", f.ga.join("shared").display()),
        )
        .unwrap();
        // The entry name is the listed path's basename.
        let (_, sel) = resolve_target(&f.ctx, "pins:shared", false).unwrap();
        assert_eq!(sel.entry, f.ga.join("shared"));
        assert_eq!(sel.name, "shared");
        assert_eq!(sel.group.as_deref(), Some("pins"));
        let (_, sel) = resolve_target(&f.ctx, "pins:shared/sub", false).unwrap();
        assert_eq!(sel.entry, sub);
        assert_eq!(sel.name, "sub");
        let err = resolve_target(&f.ctx, "pins:ghost", false).unwrap_err();
        assert_eq!(err.code.as_str(), "not_found");
        let spellings = target_completions(&f.ctx);
        assert!(
            spellings.contains(&"pins:shared".to_string()),
            "{spellings:?}"
        );
        assert!(
            spellings.contains(&"ga:shared".to_string()),
            "{spellings:?}"
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn resolve_workspace_builds_record() {
        let f = fixture();
        let rec = resolve_workspace(&f.ctx, "ga:shared").unwrap();
        assert_eq!(rec.name, "shared");
        assert_eq!(rec.kind.as_str(), "default");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_requires_allow_dangling() {
        let f = fixture();
        std::os::unix::fs::symlink(f.ga.join("absent-target"), f.ga.join("dangling")).unwrap();
        let (_, sel) = resolve_target(&f.ctx, "ga:dangling", true).unwrap();
        assert!(sel.canonical.is_none());
        assert!(resolve_target(&f.ctx, "ga:dangling", false).is_err());
        let _ = std::fs::remove_dir_all(&f.root);
    }
    #[test]
    fn snapshot_records_canonical_once() {
        let f = fixture();
        let disc = Discovery::build(&f.ctx, None).unwrap();
        let shared = disc
            .lookup(&f.ga.join("shared"))
            .expect("ga:shared enumerated");
        assert_eq!(
            shared.canonical,
            Some(paths::CanonicalPath::new(
                std::fs::canonicalize(f.ga.join("shared")).unwrap()
            ))
        );
        assert!(shared.is_dir());
        assert!(!shared.is_dangling());
        // ga:shared and gb:shared are the only directory entries.
        assert_eq!(disc.dirs().count(), 2);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    /// Completions and resolution read the same snapshot, so they agree
    /// on dangling links: never completed, and qualified selection
    /// resolves them only when dangling targets are allowed.
    #[cfg(unix)]
    #[test]
    fn dangling_links_agree_between_completion_and_resolution() {
        let f = fixture();
        std::os::unix::fs::symlink(f.ga.join("absent-target"), f.ga.join("dangling")).unwrap();
        let disc = Discovery::build(&f.ctx, None).unwrap();
        let d = disc.lookup(&f.ga.join("dangling")).expect("enumerated");
        assert!(d.is_dangling() && !d.is_dir());
        let spellings = disc.target_spellings();
        assert!(
            !spellings.iter().any(|x| x.contains("dangling")),
            "{spellings:?}"
        );
        assert!(spellings.contains(&"ga:shared".to_string()));
        assert!(!target_completions(&f.ctx)
            .iter()
            .any(|x| x.contains("dangling")));
        let (_, sel) = resolve_target(&f.ctx, "ga:dangling", true).unwrap();
        assert_eq!(sel.entry, f.ga.join("dangling"));
        assert!(resolve_target(&f.ctx, "ga:dangling", false).is_err());
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn explicit_entry_aliasing_scan_entry_keeps_both_spellings() {
        let f = fixture();
        let cfg_path = f.ctx.home().join(".config").join("ws").join("config.toml");
        let body = std::fs::read_to_string(&cfg_path).unwrap();
        std::fs::write(
            &cfg_path,
            format!("{body}pins = [\"{}\"]\n", f.ga.join("shared").display()),
        )
        .unwrap();
        let disc = Discovery::build(&f.ctx, None).unwrap();
        let spellings = disc.target_spellings();
        assert!(
            spellings.contains(&"ga:shared".to_string()),
            "{spellings:?}"
        );
        assert!(
            spellings.contains(&"pins:shared".to_string()),
            "{spellings:?}"
        );
        let hits = disc
            .entries()
            .iter()
            .filter(|e| e.entry.entry == f.ga.join("shared"))
            .count();
        assert_eq!(hits, 2);
        let _ = std::fs::remove_dir_all(&f.root);
    }
    #[test]
    fn absent_workspace_resolve_existing_and_missing_tails() {
        let f = fixture();
        // Existing targets resolve strictly.
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, "ga:shared").unwrap(),
            std::fs::canonicalize(f.ga.join("shared")).unwrap()
        );
        // A missing tail re-appends lexically under the canonical prefix.
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, "ga:shared/nope/deeper").unwrap(),
            f.ga.join("shared").join("nope").join("deeper")
        );
        // A wholly missing entry still has an identity under its
        // (existing) group root.
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, "ga:ghost").unwrap(),
            f.ga.join("ghost")
        );
        // Unqualified spellings keep the strict error.
        assert!(resolve_absent_workspace_path(&f.ctx, "/abs/path").is_err());
        assert!(resolve_absent_workspace_path(&f.ctx, "shared").is_err());
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
