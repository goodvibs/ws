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

/// All direct entries: configured groups (in file order, names sorted),
/// then pins. A group filter excludes pins.
pub fn entries(ctx: &Context, cfg: &Config, group: Option<&str>) -> WsResult<Vec<Entry>> {
    let _ = ctx;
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
                group: infer_group(pin, cfg),
            });
        }
    }
    // Deduplicate identical entry spellings, keeping the first.
    let mut seen = std::collections::HashSet::new();
    out.retain(|e| seen.insert(e.entry.clone()));
    Ok(out)
}

/// The selected target: entry spelling plus resolved directory.
#[derive(Debug, Clone)]
pub struct SelectedTarget {
    pub entry: PathBuf,
    pub canonical: Option<PathBuf>,
    pub is_final_link: bool,
    pub name: String,
    pub group: Option<String>,
}

impl SelectedTarget {
    pub fn canonical_required(&self) -> WsResult<PathBuf> {
        match &self.canonical {
            Some(p) => Ok(p.clone()),
            None => Err(WsError::not_found(format!(
                "workspace not found or not a directory: {}",
                self.entry.display()
            ))),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn selection(
    ctx: &Context,
    cfg: &Config,
    candidate_lexical: PathBuf,
    candidate_raw: &str,
    group_hint: Option<String>,
    allow_dangling: bool,
    had_parent_ref: bool,
    display: &str,
) -> WsResult<SelectedTarget> {
    let entry = paths::normalize_lexical(&candidate_lexical);
    let canonical = std::fs::canonicalize(&entry).ok();
    if had_parent_ref {
        if let Some(c) = &canonical {
            if *c != entry {
                return Err(WsError::invalid_path(format!(
                    "ambiguous path through a symlink and '..': {display}; use a direct path"
                )));
            }
        }
    }
    let is_final_link = paths::is_symlink_entry(&entry);
    let is_dir = canonical.as_ref().map(|c| c.is_dir()).unwrap_or(false);
    let dangling_ok = allow_dangling && is_final_link && canonical.is_none();
    if !is_dir && !dangling_ok {
        let _ = candidate_raw;
        return Err(WsError::not_found(format!(
            "workspace not found or not a directory: {display}"
        )));
    }
    let name = paths::base_name(&entry)?;
    let group = group_hint.or_else(|| infer_group(&entry, cfg));
    let _ = ctx;
    Ok(SelectedTarget {
        entry,
        canonical: if is_dir { canonical } else { None },
        is_final_link,
        name,
        group,
    })
}

fn has_parent_component(raw: &str) -> bool {
    raw.split('/').any(|p| p == "..")
}

/// Resolve a user target per the contract: explicit paths first, then
/// `group/name`, then unique bare entry names, then a literal relative path.
pub fn select_target(
    ctx: &Context,
    cfg: &Config,
    target: Option<&str>,
    allow_dangling: bool,
) -> WsResult<SelectedTarget> {
    let Some(raw) = target else {
        let cwd = ctx.cwd.clone();
        return selection(
            ctx,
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
        let p = paths::expand_tilde(raw, &ctx.home);
        let lex = paths::absolutize_lexical(&p, &ctx.cwd);
        return selection(
            ctx,
            cfg,
            lex,
            raw,
            None,
            allow_dangling,
            has_parent_component(raw),
            raw,
        );
    }

    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() > 1 {
        if cfg.group_root(parts[0]).is_some() {
            if parts.len() != 2 || !paths::is_direct_name(parts[1]) {
                return Err(WsError::invalid_path(format!(
                    "group/name must name one direct directory entry: {raw}"
                )));
            }
            let root = cfg.group_root(parts[0]).unwrap();
            let lex = root.join(parts[1]);
            return selection(
                ctx,
                cfg,
                lex,
                raw,
                Some(parts[0].to_string()),
                allow_dangling,
                false,
                raw,
            );
        }
    } else {
        let all = entries(ctx, cfg, None)?;
        let matches: Vec<Entry> = all
            .into_iter()
            .filter(|e| {
                let resolved_is_dir = std::fs::canonicalize(&e.entry)
                    .map(|c| c.is_dir())
                    .unwrap_or(false);
                resolved_is_dir
                    || (allow_dangling
                        && paths::is_symlink_entry(&e.entry)
                        && std::fs::canonicalize(&e.entry).is_err())
            })
            .filter(|e| e.name == raw)
            .collect();
        if matches.len() == 1 {
            let m = &matches[0];
            return selection(
                ctx,
                cfg,
                m.entry.clone(),
                raw,
                m.group.clone(),
                allow_dangling,
                false,
                raw,
            );
        }
        if matches.len() > 1 {
            let options: Vec<String> = matches
                .iter()
                .map(|m| match &m.group {
                    Some(g) => format!("{g}/{}", m.name),
                    None => m.entry.to_string_lossy().into_owned(),
                })
                .collect();
            let candidates: Vec<Candidate> = matches
                .iter()
                .map(|m| {
                    Candidate::workspace(
                        m.entry.to_string_lossy().into_owned(),
                        m.group.clone(),
                        m.name.clone(),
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
        ctx,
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
    make_record(ctx, &cfg, &sel.entry, sel.group.clone(), true)
}

pub fn modified_of(dir: &Path) -> Option<time::OffsetDateTime> {
    use std::time::UNIX_EPOCH;
    let st = std::fs::metadata(dir).ok()?.modified().ok()?;
    let secs = match st.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    time::OffsetDateTime::from_unix_timestamp(secs).ok()
}

/// Build a workspace record for a selected entry.
/// `strict_manifest` turns a malformed `.ws.toml` into `invalid_manifest`;
/// otherwise the record carries `children: null` plus the diagnostic.
pub fn make_record(
    ctx: &Context,
    cfg: &Config,
    entry: &Path,
    group_hint: Option<String>,
    strict_manifest: bool,
) -> WsResult<Workspace> {
    let canonical = std::fs::canonicalize(entry).map_err(|_| {
        WsError::not_found(format!(
            "workspace not found or not a directory: {}",
            entry.display()
        ))
    })?;
    let name = paths::base_name(entry)?;
    let group = group_hint.or_else(|| infer_group(entry, cfg));
    let kind = crate::git::detect_kind(&canonical);
    let (children, manifest_error) = match manifest::read_manifest(&canonical) {
        Ok(Some(data)) => {
            let mut recs = Vec::new();
            for e in &data.entries {
                recs.push(
                    manifest::child_record(&canonical, &ctx.home, &e.raw_path, e.owned)?.child,
                );
            }
            (Some(recs), None)
        }
        Ok(None) => (Some(Vec::new()), None),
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

/// All completable target spellings: `group/name` for every discovered
/// entry, plus the bare name when it is unique across groups.
pub fn target_completions(ctx: &Context) -> Vec<String> {
    let Ok(cfg) = crate::config::load_config(ctx) else {
        return Vec::new();
    };
    let Ok(all) = entries(ctx, &cfg, None) else {
        return Vec::new();
    };
    let dirs: Vec<_> = all
        .into_iter()
        .filter(|e| {
            std::fs::canonicalize(&e.entry)
                .map(|c| c.is_dir())
                .unwrap_or(false)
        })
        .collect();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for e in &dirs {
        *counts.entry(e.name.clone()).or_default() += 1;
    }
    let mut out: Vec<String> = Vec::new();
    for e in &dirs {
        if let Some(g) = &e.group {
            out.push(format!("{g}/{}", e.name));
        }
        if counts.get(&e.name).cloned().unwrap_or(0) == 1 {
            out.push(e.name.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Configured group names, sorted (completion source for `--group`).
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
    fn bare_name_ambiguous_across_groups() {
        let f = fixture();
        let err = resolve_target(&f.ctx, Some("shared"), false).unwrap_err();
        assert_eq!(err.code, "ambiguous");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn qualified_group_name_resolves() {
        let f = fixture();
        let (_, sel) = resolve_target(&f.ctx, Some("ga/shared"), false).unwrap();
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
        let rec = resolve_workspace(&f.ctx, Some("ga/shared")).unwrap();
        assert_eq!(rec.name, "shared");
        assert_eq!(rec.kind.as_str(), "default");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_requires_allow_dangling() {
        let f = fixture();
        std::os::unix::fs::symlink(f.ga.join("absent-target"), f.ga.join("dangling")).unwrap();
        let (_, sel) = resolve_target(&f.ctx, Some("ga/dangling"), true).unwrap();
        assert!(sel.canonical.is_none());
        assert!(resolve_target(&f.ctx, Some("ga/dangling"), false).is_err());
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
