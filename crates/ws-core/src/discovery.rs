//! Discovery of group entries and pins, target resolution, and workspace
//! record construction. Selection keeps the picked `entry` spelling separate
//! from the canonical `path` it resolves to.

use crate::config::{load_config, Config};
use crate::context::Context;
use crate::error::{Candidate, WsError, WsResult};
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
    let parent_norm = paths::normalize_lexical(parent);
    for (name, root) in &cfg.groups {
        if paths::normalize_lexical(root) == parent_norm {
            return Some(name.clone());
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
    /// to that one configured group (pins excluded).
    pub fn from_config(cfg: Config, group: Option<&str>) -> WsResult<Self> {
        if let Some(g) = group {
            if cfg.group_root(g).is_none() {
                return Err(WsError::unknown_group(g, cfg.group_names()));
            }
        }
        let mut out: Vec<Entry> = Vec::new();
        let group_rows: Vec<(String, PathBuf)> = match group {
            Some(g) => vec![(g.to_string(), cfg.group_root(g).unwrap())],
            None => cfg.groups.clone(),
        };
        for (gname, root) in &group_rows {
            let resolved_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if !resolved_root.is_dir() {
                continue;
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
                        group: Some(gname.clone()),
                    });
                }
            }
        }
        if group.is_none() {
            for pin in &cfg.pins {
                let name = pin
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                out.push(Entry {
                    entry: pin.clone(),
                    name,
                    group: infer_group(pin, &cfg),
                });
            }
        }
        // Deduplicate identical entry spellings, keeping the first.
        let mut seen = std::collections::HashSet::new();
        out.retain(|e| seen.insert(e.entry.clone()));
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

    /// Bare-name matches: directories always; dangling links only when
    /// the caller allows dangling targets.
    pub fn find_by_name(&self, name: &str, allow_dangling: bool) -> Vec<DiscoveredEntry> {
        self.entries
            .iter()
            .filter(|e| e.entry.name == name && (e.is_dir() || (allow_dangling && e.is_dangling())))
            .cloned()
            .collect()
    }

    /// All completable target spellings: `group:name` for every
    /// directory entry, plus the bare name when it is unique across
    /// the snapshot. Dangling links never complete — they do not
    /// resolve for ordinary selection either.
    pub fn target_spellings(&self) -> Vec<String> {
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for e in self.dirs() {
            *counts.entry(e.entry.name.clone()).or_default() += 1;
        }
        let mut out: Vec<String> = Vec::new();
        for e in self.dirs() {
            if let Some(g) = &e.entry.group {
                out.push(format_group_qualified(g, &e.entry.name));
            }
            if counts.get(&e.entry.name).cloned().unwrap_or(0) == 1 {
                out.push(e.entry.name.clone());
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

#[allow(clippy::too_many_arguments)]
fn selection(
    cfg: &Config,
    candidate_lexical: PathBuf,
    candidate_raw: &str,
    group_hint: Option<String>,
    allow_dangling: bool,
    had_parent_ref: bool,
    display: &str,
) -> WsResult<SelectedTarget> {
    let entry = paths::normalize_lexical(&candidate_lexical);
    let canonical = paths::canonicalized(&entry).ok();
    if had_parent_ref {
        if let Some(c) = &canonical {
            if c.as_path() != entry {
                return Err(WsError::invalid_path(format!(
                    "ambiguous path through a symlink and '..': {display}; use a direct path"
                )));
            }
        }
    }
    let is_final_link = paths::is_symlink_entry(&entry);
    let is_dir = canonical
        .as_ref()
        .map(|c| c.as_path().is_dir())
        .unwrap_or(false);
    let dangling_ok = allow_dangling && is_final_link && canonical.is_none();
    if !is_dir && !dangling_ok {
        let _ = candidate_raw;
        return Err(WsError::not_found(format!(
            "workspace not found or not a directory: {display}"
        )));
    }
    let name = paths::base_name(&entry)?;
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

fn has_parent_component(raw: &str) -> bool {
    raw.split('/').any(|p| p == "..")
}

/// Resolve a user target per the contract: explicit paths first, then
/// `group:name`, then unique bare entry names, then a literal relative path.
pub fn select_target(
    ctx: &Context,
    cfg: &Config,
    target: Option<&str>,
    allow_dangling: bool,
) -> WsResult<SelectedTarget> {
    let Some(raw) = target else {
        let cwd = ctx.cwd.clone();
        return selection(
            cfg,
            cwd,
            "",
            None,
            allow_dangling,
            false,
            &ctx.cwd.to_string_lossy(),
        );
    };
    if raw.trim().is_empty() {
        return Err(WsError::invalid_path("workspace target cannot be empty"));
    }
    let is_explicit = raw.starts_with('/')
        || raw.starts_with('~')
        || raw == "."
        || raw == ".."
        || raw.starts_with("./")
        || raw.starts_with("../");
    if is_explicit {
        let p = paths::expand_tilde(raw, ctx.home());
        let lex = paths::absolutize_lexical(&p, &ctx.cwd);
        return selection(
            cfg,
            lex,
            raw,
            None,
            allow_dangling,
            has_parent_component(raw),
            raw,
        );
    }

    if let Some((head, name)) = split_group_qualified(raw) {
        if let Some(root) = cfg.group_root(head) {
            if !paths::is_direct_name(name) {
                return Err(WsError::invalid_path(format!(
                    "group:name must name one direct directory entry: {raw}"
                )));
            }
            let lex = root.join(name);
            return selection(
                cfg,
                lex,
                raw,
                Some(head.to_string()),
                allow_dangling,
                false,
                raw,
            );
        }
    }
    if !raw.contains('/') {
        let disc = Discovery::from_config(cfg.clone(), None)?;
        let matches = disc.find_by_name(raw, allow_dangling);
        if matches.len() == 1 {
            let m = &matches[0];
            return selection(
                cfg,
                m.entry.entry.clone(),
                raw,
                m.entry.group.clone(),
                allow_dangling,
                false,
                raw,
            );
        }
        if matches.len() > 1 {
            let options: Vec<String> = matches
                .iter()
                .map(|m| match &m.entry.group {
                    Some(g) => format_group_qualified(g, &m.entry.name),
                    None => m.entry.entry.to_string_lossy().into_owned(),
                })
                .collect();
            let candidates: Vec<Candidate> = matches
                .iter()
                .map(|m| {
                    Candidate::workspace(
                        m.entry.entry.to_string_lossy().into_owned(),
                        m.entry.group.clone(),
                        m.entry.name.clone(),
                    )
                })
                .collect();
            return Err(WsError::ambiguous(
                format!(
                    "ambiguous workspace '{raw}'; specify one of: {}",
                    options.join(", ")
                ),
                candidates,
            ));
        }
    }

    let lex = paths::absolutize_lexical(Path::new(raw), &ctx.cwd);
    selection(
        cfg,
        lex,
        raw,
        None,
        allow_dangling,
        has_parent_component(raw),
        raw,
    )
}

/// Load the config and resolve a target in one step — the single entry
/// operations use instead of pairing `load_config` with `select_target`
/// at every call site.
pub fn resolve_target(
    ctx: &Context,
    target: Option<&str>,
    allow_dangling: bool,
) -> WsResult<(Config, SelectedTarget)> {
    let cfg = load_config(ctx)?;
    let sel = select_target(ctx, &cfg, target, allow_dangling)?;
    Ok((cfg, sel))
}

/// Resolve a target all the way to its workspace record.
pub fn resolve_workspace(ctx: &Context, target: Option<&str>) -> WsResult<Workspace> {
    let (cfg, sel) = resolve_target(ctx, target, false)?;
    make_record(
        ctx,
        &cfg,
        sel.entry.as_path(),
        sel.canonical.as_ref().map(|c| c.as_path()),
        sel.group.clone(),
        true,
    )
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

/// Absent-workspace identity resolution: resolve a target to its
/// canonical path even when the workspace directory itself is already
/// gone. For an absolute target whose strict resolution fails,
/// canonicalize the surviving parent prefix (recursively) and
/// re-append the missing components lexically — `.` stays, `..`
/// climbs one canonical level. Non-absolute targets keep the strict
/// error untouched.
///
/// This is deliberately a separate operation from strict target
/// resolution (not a permissive mode of it): `ws path --lenient`
/// needs the identity a deleted workspace had, and adapters must
/// not re-implement it.
pub fn resolve_absent_workspace_path(ctx: &Context, target: Option<&str>) -> WsResult<PathBuf> {
    let Some(target) = target else {
        let (_, sel) = resolve_target(ctx, None, false)?;
        return Ok(sel.canonical_required()?.into_path());
    };
    match resolve_target(ctx, Some(target), false) {
        Ok((_, sel)) => Ok(sel.canonical_required()?.into_path()),
        Err(strict_err) => {
            if !target.starts_with('/') || target == "/" {
                return Err(strict_err);
            }
            let missing = target.trim_end_matches('/');
            let Some(parent) = parent_prefix(missing) else {
                return Err(strict_err);
            };
            let prefix = resolve_absent_workspace_path(
                ctx,
                Some(if parent.is_empty() { "/" } else { &parent }),
            )?;
            let leaf = leaf_component(missing);
            if leaf == "." {
                return Ok(prefix);
            }
            if leaf == ".." {
                let up = parent_prefix(&prefix.to_string_lossy());
                return Ok(match up {
                    Some(u) if !u.is_empty() => PathBuf::from(u),
                    _ => PathBuf::from("/"),
                });
            }
            let base = prefix.to_string_lossy().into_owned();
            let base = match base.strip_suffix('/') {
                Some(stripped) => stripped.to_string(),
                None => base,
            };
            Ok(PathBuf::from(format!("{base}/{leaf}")))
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
    ctx: &Context,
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
            let recs = snap.children(ctx)?.into_iter().map(|e| e.child).collect();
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
    let Ok(cfg) = crate::config::load_config(ctx) else {
        return Vec::new();
    };
    let mut names = cfg.group_names();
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
        case: PathBuf,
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
        Fixture {
            root,
            ga,
            case,
            ctx,
        }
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
        let err = resolve_target(&f.ctx, Some("ga:"), false).unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_path");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn slash_form_is_not_group_qualified() {
        let f = fixture();
        // Hard switch: `ga/shared` is a literal relative path now, not
        // a group-qualified target — it must not find the group entry.
        let err = resolve_target(&f.ctx, Some("ga/shared"), false).unwrap_err();
        assert_eq!(err.code.as_str(), "not_found");
        // A literal ./ga/shared under the cwd still resolves as a path.
        let literal = f.case.join("ga").join("shared");
        std::fs::create_dir_all(&literal).unwrap();
        let (_, sel) = resolve_target(&f.ctx, Some("ga/shared"), false).unwrap();
        assert_eq!(sel.entry, literal);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn qualified_name_with_colon_in_entry() {
        let f = fixture();
        let odd = f.ga.join("a:b");
        std::fs::create_dir_all(&odd).unwrap();
        let (_, sel) = resolve_target(&f.ctx, Some("ga:a:b"), false).unwrap();
        assert_eq!(sel.entry, odd);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn unknown_group_head_falls_through_to_literal() {
        let f = fixture();
        let literal = f.case.join("zz:thing");
        std::fs::create_dir_all(&literal).unwrap();
        let (_, sel) = resolve_target(&f.ctx, Some("zz:thing"), false).unwrap();
        assert_eq!(sel.entry, literal);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn bare_name_ambiguous_across_groups() {
        let f = fixture();
        let err = resolve_target(&f.ctx, Some("shared"), false).unwrap_err();
        assert_eq!(err.code.as_str(), "ambiguous");
        assert!(
            err.message.contains("ga:shared") && err.message.contains("gb:shared"),
            "ambiguity must list qualified spellings: {}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn qualified_group_name_resolves() {
        let f = fixture();
        let (_, sel) = resolve_target(&f.ctx, Some("ga:shared"), false).unwrap();
        assert_eq!(sel.entry, f.ga.join("shared"));
        assert_eq!(sel.group.as_deref(), Some("ga"));
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn explicit_and_relative_paths_resolve() {
        let f = fixture();
        let abs = f.ga.join("shared");
        let (_, sel) = resolve_target(&f.ctx, Some(abs.to_str().unwrap()), false).unwrap();
        assert_eq!(sel.entry, abs);
        let (_, sel) = resolve_target(&f.ctx, Some("./rel"), false).unwrap();
        assert_eq!(sel.entry, f.case.join("rel"));
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn resolve_workspace_builds_record() {
        let f = fixture();
        let rec = resolve_workspace(&f.ctx, Some("ga:shared")).unwrap();
        assert_eq!(rec.name, "shared");
        assert_eq!(rec.kind.as_str(), "default");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_requires_allow_dangling() {
        let f = fixture();
        std::os::unix::fs::symlink(f.ga.join("absent-target"), f.ga.join("dangling")).unwrap();
        let (_, sel) = resolve_target(&f.ctx, Some("ga:dangling"), true).unwrap();
        assert!(sel.canonical.is_none());
        assert!(resolve_target(&f.ctx, Some("ga:dangling"), false).is_err());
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
    /// on dangling links: never completed, and bare-name selection only
    /// finds them when dangling targets are explicitly allowed.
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
        assert!(disc.find_by_name("dangling", false).is_empty());
        assert_eq!(disc.find_by_name("dangling", true).len(), 1);
        let (_, sel) = resolve_target(&f.ctx, Some("dangling"), true).unwrap();
        assert_eq!(sel.entry, f.ga.join("dangling"));
        assert!(resolve_target(&f.ctx, Some("dangling"), false).is_err());
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn pin_duplicating_group_entry_is_enumerated_once() {
        let f = fixture();
        let cfg_path = f.ctx.home().join(".config").join("ws").join("config.toml");
        let body = std::fs::read_to_string(&cfg_path).unwrap();
        std::fs::write(
            &cfg_path,
            format!("pins = [\"{}\"]\n{body}", f.ga.join("shared").display()),
        )
        .unwrap();
        let disc = Discovery::build(&f.ctx, None).unwrap();
        let hits = disc
            .entries()
            .iter()
            .filter(|e| e.entry.entry == f.ga.join("shared"))
            .count();
        assert_eq!(hits, 1);
        let _ = std::fs::remove_dir_all(&f.root);
    }
    #[test]
    fn absent_workspace_resolve_existing_and_missing_tails() {
        let f = fixture();
        // Existing targets resolve strictly.
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, Some("ga:shared")).unwrap(),
            std::fs::canonicalize(f.ga.join("shared")).unwrap()
        );
        // A missing tail re-appends lexically under the canonical prefix.
        let missing = format!("{}/shared/nope/deeper", f.ga.display());
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, Some(&missing)).unwrap(),
            f.ga.join("shared").join("nope").join("deeper")
        );
        // `..` as the missing leaf climbs one level from the resolved
        // prefix (the semantics the Lua recursion had).
        let up = format!("{}/shared/nope/deeper/..", f.ga.display());
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, Some(&up)).unwrap(),
            f.ga.join("shared").join("nope")
        );
        // Non-absolute missing targets keep the strict error.
        assert!(resolve_absent_workspace_path(&f.ctx, Some("ga:nope")).is_err());
        // Root resolves to itself.
        assert_eq!(
            resolve_absent_workspace_path(&f.ctx, Some("/")).unwrap(),
            PathBuf::from("/")
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
