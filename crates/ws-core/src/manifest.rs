//! `.ws.toml` child-manifest handling: strict reading, child records,
//! ownership validation, and snapshot-checked atomic edits.

use crate::context::Context;
use crate::error::{Candidate, WsError, WsResult};
use crate::paths;
use crate::types::{Child, Kind};
use std::io::Write;
use std::path::{Path, PathBuf};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};

pub const MANIFEST_NAME: &str = ".ws.toml";

#[derive(Debug, Clone)]
pub struct RawEntry {
    pub raw_path: String,
    pub owned: bool,
}

#[derive(Debug, Clone)]
pub struct ManifestData {
    /// Exact original bytes, for optimistic-concurrency checks.
    pub content: String,
    pub entries: Vec<RawEntry>,
}

/// A resolved child plus its selected entry spelling.
#[derive(Debug, Clone)]
pub struct ChildEntry {
    pub child: Child,
    pub entry: PathBuf,
}

pub fn manifest_path(parent: &Path) -> PathBuf {
    parent.join(MANIFEST_NAME)
}

fn entry_type(p: &Path) -> Option<&'static str> {
    let ft = std::fs::symlink_metadata(p).ok()?.file_type();
    Some(if ft.is_symlink() {
        "symlink"
    } else if ft.is_dir() {
        "dir"
    } else if ft.is_file() {
        "file"
    } else {
        "other"
    })
}

/// Read the exact manifest bytes: `Ok(None)` when absent.
pub fn read_manifest_content(parent: &Path) -> WsResult<Option<String>> {
    let path = manifest_path(parent);
    match entry_type(&path) {
        None => Ok(None),
        Some("file") => {
            let bytes = std::fs::read(&path).map_err(|e| {
                WsError::invalid_manifest(format!("invalid manifest ({}): {e}", path.display()))
            })?;
            String::from_utf8(bytes).map(Some).map_err(|_| {
                WsError::invalid_manifest(format!(
                    "manifest is not valid UTF-8: {}",
                    path.display()
                ))
            })
        }
        Some(kind) => Err(WsError::invalid_manifest(format!(
            "invalid manifest ({}): must be a regular file, not {kind}",
            path.display()
        ))),
    }
}

enum FieldRef<'a> {
    Item(&'a Item),
    Value(&'a Value),
}

impl FieldRef<'_> {
    fn as_str(&self) -> Option<&str> {
        match self {
            FieldRef::Item(i) => i.as_str(),
            FieldRef::Value(v) => v.as_str(),
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            FieldRef::Item(i) => i.as_bool(),
            FieldRef::Value(v) => v.as_bool(),
        }
    }
}

fn entry_field<'a>(item: &'a Item, key: &str) -> Option<FieldRef<'a>> {
    match item {
        Item::Table(t) => t.get(key).map(FieldRef::Item),
        Item::Value(Value::InlineTable(t)) => t.get(key).map(FieldRef::Value),
        _ => None,
    }
}

fn validate_entry_path(id: &str, item: &Item) -> WsResult<String> {
    match entry_field(item, "path").and_then(|v| v.as_str().map(|s| s.to_string())) {
        Some(s) if !s.trim().is_empty() && !s.contains('\0') => Ok(s.to_string()),
        _ => Err(WsError::invalid_manifest(format!(
            "{id}.path must be a nonempty path string"
        ))),
    }
}

/// Parse and validate a manifest document body.
pub fn parse_manifest(content: &str, path: &Path) -> WsResult<Vec<RawEntry>> {
    let doc: DocumentMut = content.parse().map_err(|e| {
        WsError::invalid_manifest(format!("invalid manifest ({}): {e}", path.display()))
    })?;
    parse_doc_entries(&doc).map_err(|e| {
        let msg = e.message.clone();
        WsError::invalid_manifest(format!("invalid manifest ({}): {msg}", path.display()))
    })
}

fn parse_doc_entries(doc: &DocumentMut) -> WsResult<Vec<RawEntry>> {
    let mut out = Vec::new();
    match doc.get("children") {
        None => Ok(out),
        Some(Item::ArrayOfTables(aot)) => {
            for (i, t) in aot.iter().enumerate() {
                let item = Item::Table(t.clone());
                out.push(parse_one(&item, i)?);
            }
            Ok(out)
        }
        Some(Item::Value(Value::Array(arr))) => {
            for (i, v) in arr.iter().enumerate() {
                let item = Item::Value(v.clone());
                out.push(parse_one(&item, i)?);
            }
            Ok(out)
        }
        Some(_) => Err(WsError::invalid_manifest(
            "'children' must be an array of tables",
        )),
    }
}

fn parse_one(item: &Item, i: usize) -> WsResult<RawEntry> {
    let id = format!("children[{i}]");
    match item {
        Item::Table(_) | Item::Value(Value::InlineTable(_)) => {}
        _ => return Err(WsError::invalid_manifest(format!("{id} must be a table"))),
    }
    let raw_path = validate_entry_path(&id, item)?;
    let owned = match entry_field(item, "owned") {
        None => false,
        Some(v) => match v.as_bool() {
            Some(b) => b,
            None => {
                return Err(WsError::invalid_manifest(format!(
                    "{id}.owned must be a boolean"
                )))
            }
        },
    };
    Ok(RawEntry { raw_path, owned })
}

/// Read + validate the manifest in `parent` (canonical). Absent is valid-empty.
pub fn read_manifest(parent: &Path) -> WsResult<Option<ManifestData>> {
    match read_manifest_content(parent)? {
        None => Ok(None),
        Some(content) => {
            let entries = parse_manifest(&content, &manifest_path(parent))?;
            Ok(Some(ManifestData { content, entries }))
        }
    }
}

/// Problem description for `doctor`, or `None` when the manifest is fine.
pub fn manifest_problem(parent: &Path) -> Option<String> {
    match read_manifest(parent) {
        Ok(_) => None,
        Err(e) => Some(e.message),
    }
}

/// Selected entry spelling for a stored raw path, relative to `parent`.
pub fn child_entry_path(parent: &Path, home: &Path, raw: &str) -> PathBuf {
    let spelling = paths::absolute_spelling(parent, raw, home);
    paths::normalize_lexical(&spelling)
}

pub fn child_record(
    parent_canonical: &Path,
    home: &Path,
    raw_path: &str,
    owned: bool,
) -> WsResult<ChildEntry> {
    let entry = child_entry_path(parent_canonical, home, raw_path);
    let resolved = std::fs::canonicalize(&entry).unwrap_or_else(|_| entry.clone());
    let kind = crate::git::detect_kind(&resolved);
    let missing = kind == Kind::Missing;
    let name = if missing {
        entry
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        paths::base_name(&resolved).unwrap_or_default()
    };
    Ok(ChildEntry {
        child: Child {
            name,
            path: paths::path_to_string(&resolved)?,
            raw_path: raw_path.to_string(),
            owned,
            kind,
            missing,
        },
        entry,
    })
}

/// Records for every manifest entry. A malformed manifest is an error here;
/// tolerant callers (`list`) catch it per-workspace.
pub fn manifest_children(ctx: &Context, parent_canonical: &Path) -> WsResult<Vec<ChildEntry>> {
    let mut out = Vec::new();
    if let Some(data) = read_manifest(parent_canonical)? {
        for e in &data.entries {
            out.push(child_record(
                parent_canonical,
                &ctx.home,
                &e.raw_path,
                e.owned,
            )?);
        }
    }
    Ok(out)
}

/// Validate an owned child exactly as the legacy implementation did:
/// contained as selected, no symlink intermediates granting authority,
/// and contained after resolution.
pub fn assert_owned(
    home: &Path,
    parent_entry: &Path,
    parent_canonical: &Path,
    child: &Child,
) -> WsResult<()> {
    if !child.owned {
        return Err(WsError::ownership(format!(
            "refusing to delete non-owned child: {}",
            child.raw_path
        )));
    }
    let spelling = paths::absolute_spelling(parent_entry, &child.raw_path, home);
    let selected = paths::normalize_lexical(&spelling);
    let reason = format!(
        "owned child must be strictly inside parent ({}): {}",
        parent_entry.display(),
        child.raw_path
    );
    if !paths::strictly_contains(parent_entry, &selected) {
        return Err(WsError::ownership(reason.clone()));
    }

    let comps: Vec<std::path::Component<'_>> = spelling.components().collect();
    let nonroot = comps.len().saturating_sub(1);
    let mut prefix = PathBuf::from("/");
    for (idx, comp) in comps.iter().skip(1).enumerate() {
        match comp {
            std::path::Component::ParentDir => {
                if entry_type(&prefix) != Some("dir") {
                    return Err(WsError::ownership(format!(
                        "unsafe traversal in owned child path: {}",
                        spelling.display()
                    )));
                }
                prefix.pop();
            }
            std::path::Component::CurDir => {}
            std::path::Component::Normal(s) => {
                let s_str = s.to_string_lossy();
                if s_str.len() >= 3 && s_str.chars().all(|c| c == '.') {
                    return Err(WsError::ownership(format!(
                        "ambiguous traversal in owned child path: {}",
                        spelling.display()
                    )));
                }
                prefix.push(s);
                if idx == nonroot - 1
                    || prefix == parent_entry
                    || paths::strictly_contains(&prefix, parent_entry)
                {
                    continue;
                }
                if let Some(t) = entry_type(&prefix) {
                    if t != "dir" {
                        return Err(WsError::ownership(format!(
                            "unsafe intermediate ({t}) in owned child path: {}",
                            prefix.display()
                        )));
                    }
                }
            }
            _ => {}
        }
    }

    let absent = entry_type(&selected).is_none();
    let physical = if absent {
        match selected.strip_prefix(parent_entry) {
            Ok(rel) => parent_canonical.join(rel),
            Err(_) => return Err(WsError::ownership(reason.clone())),
        }
    } else {
        let real = std::fs::canonicalize(&selected).map_err(|_| {
            WsError::ownership(format!("unresolvable owned child: {}", selected.display()))
        })?;
        if !real.is_dir() {
            return Err(WsError::ownership(format!(
                "owned child is not a directory: {}",
                selected.display()
            )));
        }
        real
    };
    if !paths::strictly_contains(parent_canonical, &physical) {
        return Err(WsError::ownership(reason));
    }
    let matches = if absent {
        child.path == paths::path_to_string(&physical)?
            || child.path == paths::path_to_string(&selected)?
    } else {
        child.path == paths::path_to_string(&physical)?
    };
    if !matches || child.missing != absent {
        return Err(WsError::ownership(format!(
            "owned child target changed: {}",
            selected.display()
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Snapshot-checked atomic edits.

enum ChildrenMut<'a> {
    Aot(&'a mut ArrayOfTables),
    Arr(&'a mut Array),
}

impl ChildrenMut<'_> {
    fn push_entry(&mut self, raw_path: &str, owned: bool) {
        match self {
            ChildrenMut::Aot(aot) => {
                let mut t = Table::new();
                t["path"] = toml_edit::value(raw_path);
                t["owned"] = toml_edit::value(owned);
                aot.push(t);
            }
            ChildrenMut::Arr(arr) => {
                let mut t = InlineTable::new();
                t.insert("path", Value::from(raw_path));
                t.insert("owned", Value::from(owned));
                arr.push_formatted(Value::InlineTable(t));
            }
        }
    }
    fn set_owned(&mut self, idx: usize, owned: bool) {
        match self {
            ChildrenMut::Aot(aot) => {
                if let Some(t) = aot.get_mut(idx) {
                    t["owned"] = toml_edit::value(owned);
                }
            }
            ChildrenMut::Arr(arr) => {
                if let Some(Value::InlineTable(t)) = arr.get_mut(idx) {
                    t.insert("owned", Value::from(owned));
                }
            }
        }
    }
    fn remove(&mut self, idx: usize) {
        match self {
            ChildrenMut::Aot(aot) => {
                aot.remove(idx);
            }
            ChildrenMut::Arr(arr) => {
                arr.remove(idx);
            }
        }
    }
    fn is_empty(&self) -> bool {
        match self {
            ChildrenMut::Aot(a) => a.is_empty(),
            ChildrenMut::Arr(a) => a.is_empty(),
        }
    }
}

fn with_children<R>(
    doc: &mut DocumentMut,
    create: bool,
    f: impl FnOnce(&mut ChildrenMut<'_>) -> R,
) -> Option<R> {
    // Decide the shape first to satisfy the borrow checker.
    enum Shape {
        Aot,
        Arr,
        Absent,
    }
    let shape = if create && !doc.contains_key("children") {
        let aot = ArrayOfTables::new();
        doc["children"] = Item::ArrayOfTables(aot);
        Shape::Aot
    } else {
        match doc.get_mut("children") {
            Some(Item::ArrayOfTables(_)) => Shape::Aot,
            Some(Item::Value(Value::Array(_))) => Shape::Arr,
            _ => Shape::Absent,
        }
    };
    match shape {
        Shape::Absent => None,
        Shape::Aot => match doc.get_mut("children") {
            Some(Item::ArrayOfTables(aot)) => Some(f(&mut ChildrenMut::Aot(aot))),
            _ => None,
        },
        Shape::Arr => match doc.get_mut("children") {
            Some(Item::Value(Value::Array(arr))) => Some(f(&mut ChildrenMut::Arr(arr))),
            _ => None,
        },
    }
}

/// Append a new child registration `{path, owned}`.
fn doc_add_entry(doc: &mut DocumentMut, raw_path: &str, owned: bool) {
    let _ = with_children(doc, true, |c| c.push_entry(raw_path, owned));
}

/// Update only the `owned` flag of registration `idx`, preserving its
/// original spelling and any other fields.
fn doc_set_owned(doc: &mut DocumentMut, idx: usize, owned: bool) {
    let _ = with_children(doc, false, |c| c.set_owned(idx, owned));
}

/// One existing registration that resolves to a given target directory.
#[derive(Debug, Clone)]
pub struct Registration {
    pub index: usize,
    pub raw_path: String,
    pub owned: bool,
}

/// Registrations in `entries` resolving to `target` under `parent`.
fn registrations_matching(
    parent: &Path,
    home: &Path,
    entries: &[RawEntry],
    target: &Path,
) -> Vec<Registration> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| child_entry_path(parent, home, &e.raw_path) == target)
        .map(|(i, e)| Registration {
            index: i,
            raw_path: e.raw_path.clone(),
            owned: e.owned,
        })
        .collect()
}

/// Opaque snapshot of one manifest at one moment: the exact bytes plus
/// the parsed registrations. Snapshot -> fingerprint -> compare and
/// snapshot-checked edits all go through this type, so callers anchor
/// to a token instead of shuttling `(content, registrations)` pairs
/// and hand-rolling comparisons. The parent spelling the snapshot was
/// taken under is also the base registrations resolve against.
#[derive(Debug, Clone)]
pub struct Snapshot {
    parent: PathBuf,
    content: Option<String>,
    entries: Vec<RawEntry>,
}

impl Snapshot {
    /// Read + parse the manifest at `parent` as one step. A parse
    /// failure surfaces as `invalid_manifest` here, once.
    pub fn take(parent: &Path) -> WsResult<Self> {
        let content = read_manifest_content(parent)?;
        let entries = match &content {
            Some(text) => parse_manifest(text, &manifest_path(parent))?,
            None => Vec::new(),
        };
        Ok(Self {
            parent: parent.to_path_buf(),
            content,
            entries,
        })
    }

    /// Snapshot from an already-read manifest, for callers that loaded
    /// `ManifestData` themselves and should not read twice.
    pub fn from_data(parent: &Path, data: Option<ManifestData>) -> Self {
        match data {
            Some(d) => Self {
                parent: parent.to_path_buf(),
                content: Some(d.content),
                entries: d.entries,
            },
            None => Self {
                parent: parent.to_path_buf(),
                content: None,
                entries: Vec::new(),
            },
        }
    }

    pub fn parent(&self) -> &Path {
        &self.parent
    }

    pub fn content(&self) -> &Option<String> {
        &self.content
    }

    pub fn entries(&self) -> &[RawEntry] {
        &self.entries
    }

    /// Whether the manifest on disk is still exactly these bytes. A
    /// read failure counts as changed — never silently current.
    pub fn is_current(&self) -> bool {
        matches!(read_manifest_content(&self.parent), Ok(ref c) if c == &self.content)
    }

    /// All registrations resolving to `target`.
    pub fn matching(&self, home: &Path, target: &Path) -> Vec<Registration> {
        registrations_matching(&self.parent, home, &self.entries, target)
    }

    /// The one registration resolving to `target`, if any; more than
    /// one match is an `ambiguous` domain error.
    pub fn registration_for(&self, home: &Path, target: &Path) -> WsResult<Option<Registration>> {
        let matches = self.matching(home, target);
        match matches.len() {
            0 => Ok(None),
            1 => Ok(Some(matches.into_iter().next().unwrap())),
            _ => Err(WsError::ambiguous(
                format!("ambiguous existing child entry: {}", target.display()),
                vec![Candidate::entry(target.to_string_lossy().into_owned())],
            )),
        }
    }

    /// Comparable fingerprint of the registrations resolving to
    /// `target`, for stale checks across a multi-step operation.
    pub fn fingerprint(&self, home: &Path, target: &Path) -> Vec<(String, bool)> {
        self.matching(home, target)
            .iter()
            .map(|r| (r.raw_path.clone(), r.owned))
            .collect()
    }
}

/// Indices of registrations whose stored `path` equals `raw_path`.
fn doc_entry_indices(doc: &DocumentMut, raw_path: &str) -> WsResult<Vec<usize>> {
    Ok(parse_doc_entries(doc)?
        .iter()
        .enumerate()
        .filter(|(_, e)| e.raw_path == raw_path)
        .map(|(i, _)| i)
        .collect())
}

/// Remove registration `idx`; drop the `children` key entirely when the
/// last registration goes away.
fn doc_remove_entry(doc: &mut DocumentMut, idx: usize) {
    let empty = with_children(doc, false, |c| {
        c.remove(idx);
        c.is_empty()
    });
    if empty == Some(true) {
        doc.remove("children");
    }
}

/// Exclusive advisory lock for one manifest (released by the OS on process
/// death). The lock file lives in the state directory, never in the repo.
fn manifest_lock(ctx: &Context, parent_canonical: &Path) -> WsResult<crate::locking::FileLock> {
    let target = manifest_path(parent_canonical);
    let name = format!(
        "manifest-{}.lock",
        paths::fnv1a_hex(&target.to_string_lossy())
    );
    crate::locking::FileLock::acquire(&ctx.state_dir.join("locks").join(name))
}

static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Apply `mutate` to the manifest under lock, verifying the snapshot first,
/// then publishing via same-directory temp file + atomic rename. An empty
/// resulting document removes the file instead.
pub fn update_manifest(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    parent_canonical: &Path,
    expected: &Snapshot,
    mutate: impl FnOnce(&mut DocumentMut) -> WsResult<()>,
) -> WsResult<()> {
    // The guard proves the writer lock is held; the manifest lock taken
    // here nests inside it.
    let _ = guard;
    let _lock = manifest_lock(ctx, parent_canonical)?;
    let path = manifest_path(parent_canonical);
    let current = read_manifest_content(parent_canonical)?;
    if current != *expected.content() {
        return Err(WsError::stale(format!(
            "manifest changed during update: {}; retry",
            path.display()
        )));
    }
    let mut doc: DocumentMut = match &current {
        Some(text) => text.parse().map_err(|e| {
            WsError::invalid_manifest(format!("invalid manifest ({}): {e}", path.display()))
        })?,
        None => DocumentMut::new(),
    };
    mutate(&mut doc)?;
    let rendered = doc.to_string();
    if rendered.trim().is_empty() {
        if current.is_some() {
            // Re-check right before unlinking.
            if read_manifest_content(parent_canonical)? != current {
                return Err(WsError::stale(format!(
                    "manifest changed during update: {}; retry",
                    path.display()
                )));
            }
            std::fs::remove_file(&path)?;
        }
        return Ok(());
    }
    let n = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent_canonical.join(format!(".ws.toml.tmp{}.{}", std::process::id(), n));
    let write_result = (|| -> WsResult<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(rendered.as_bytes())?;
        drop(f);
        if current.is_some() {
            if let Ok(md) = std::fs::metadata(&path) {
                let _ = std::fs::set_permissions(&tmp, md.permissions());
            }
        }
        if read_manifest_content(parent_canonical)? != current {
            return Err(WsError::stale(format!(
                "manifest changed during update: {}; retry",
                path.display()
            )));
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_result
}

fn apply_registration(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    parent_canonical: &Path,
    expected: &Snapshot,
    match_idx: Option<usize>,
    raw_string: &str,
    owned: bool,
) -> WsResult<()> {
    let raw = raw_string.to_string();
    update_manifest(ctx, guard, parent_canonical, expected, |doc| {
        match match_idx {
            Some(idx) => doc_set_owned(doc, idx, owned),
            None => doc_add_entry(doc, &raw, owned),
        }
        Ok(())
    })
}

/// Register a selected child under a parent manifest as one deep step:
/// snapshot, parse, prior-registration lookup, ownership validation
/// (before and on the stored record), then snapshot-checked edit.
/// Re-registering an existing entry updates only its `owned` flag.
#[allow(clippy::too_many_arguments)]
pub fn register_child(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    parent_entry: &Path,
    parent_canonical: &Path,
    child_entry: &Path,
    child_canonical: &Path,
    child_name: &str,
    owned: bool,
) -> WsResult<Child> {
    let snapshot = Snapshot::take(parent_entry)?;
    if owned {
        let synthetic = Child {
            name: child_name.to_string(),
            path: paths::path_to_string(child_canonical)?,
            raw_path: child_entry.to_string_lossy().into_owned(),
            owned: true,
            kind: crate::git::detect_kind(child_canonical),
            missing: false,
        };
        assert_owned(&ctx.home, parent_entry, parent_canonical, &synthetic)?;
    }
    let raw_store: PathBuf = if paths::strictly_contains(parent_entry, child_entry) {
        child_entry
            .strip_prefix(parent_entry)
            .unwrap()
            .to_path_buf()
    } else {
        child_entry.to_path_buf()
    };
    let raw_string = paths::path_to_string(&raw_store)?;
    let prior = snapshot.registration_for(&ctx.home, child_entry)?;
    let match_idx = prior.map(|r| r.index);
    // The record exactly as it will be stored.
    let result = child_record(parent_entry, &ctx.home, &raw_string, owned)?;
    if result.child.path != paths::path_to_string(child_canonical)? || result.child.missing {
        return Err(WsError::invalid_path(format!(
            "selected entry does not resolve to the requested child: {}",
            child_entry.display()
        )));
    }
    if owned {
        assert_owned(&ctx.home, parent_entry, parent_canonical, &result.child)?;
    }
    apply_registration(
        ctx,
        guard,
        parent_canonical,
        &snapshot,
        match_idx,
        &raw_string,
        owned,
    )?;
    Ok(result.child)
}

/// Register a canonical target as an owned child of the snapshot's
/// parent (the final step of worktree add) against the caller's
/// verified snapshot. An existing registration keeps its stored
/// spelling.
pub fn register_owned_child(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    snapshot: &Snapshot,
    target_canonical: &Path,
) -> WsResult<Child> {
    let parent_canonical = snapshot.parent();
    let prior = snapshot.registration_for(&ctx.home, target_canonical)?;
    let match_idx = prior.map(|r| r.index);
    let raw_string = match match_idx {
        Some(idx) => snapshot.entries()[idx].raw_path.clone(),
        None => match target_canonical.strip_prefix(parent_canonical) {
            Ok(rel) => paths::path_to_string(rel)?,
            Err(_) => paths::path_to_string(target_canonical)?,
        },
    };
    let result = child_record(parent_canonical, &ctx.home, &raw_string, true)?;
    assert_owned(&ctx.home, parent_canonical, parent_canonical, &result.child)?;
    apply_registration(
        ctx,
        guard,
        parent_canonical,
        snapshot,
        match_idx,
        &raw_string,
        true,
    )?;
    Ok(result.child)
}

/// Remove the single registration with stored path `raw_path` from
/// the snapshot's manifest, snapshot-checked against `snapshot`.
pub fn detach_registration(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    snapshot: &Snapshot,
    raw_path: &str,
) -> WsResult<()> {
    update_manifest(ctx, guard, snapshot.parent(), snapshot, |doc| {
        // A manifest that no longer parses is a parse error, never a
        // stale snapshot: propagate it instead of reporting no match.
        let indices = doc_entry_indices(doc, raw_path)?;
        if indices.len() != 1 {
            return Err(WsError::stale(format!(
                "selected child registration changed: ({raw_path}); no entry detached"
            )));
        }
        doc_remove_entry(doc, indices[0]);
        Ok(())
    })
}

/// Whether a manifest holds nothing but owned `path`/`owned` registrations —
/// the only shape allowed to ride along invisibly in a worktree removal.
pub fn is_disposable(content: &str) -> bool {
    let doc: DocumentMut = match content.parse() {
        Ok(d) => d,
        Err(_) => return false,
    };
    let keys: Vec<&str> = doc.iter().map(|(k, _)| k).collect();
    if keys != ["children"] {
        return false;
    }
    match parse_doc_entries(&doc) {
        Ok(entries) => {
            !entries.is_empty() && entries.iter().all(|e| e.owned) && entries_only_path_owned(&doc)
        }
        Err(_) => false,
    }
}

fn entries_only_path_owned(doc: &DocumentMut) -> bool {
    let item_keys = |item: &Item| -> Vec<String> {
        match item {
            Item::Table(t) => t.iter().map(|(k, _)| k.to_string()).collect(),
            Item::Value(Value::InlineTable(t)) => t.iter().map(|(k, _)| k.to_string()).collect(),
            _ => vec!["?".to_string()],
        }
    };
    match doc.get("children") {
        Some(Item::ArrayOfTables(aot)) => aot.iter().all(|t| {
            item_keys(&Item::Table(t.clone()))
                .iter()
                .all(|k| k == "path" || k == "owned")
        }),
        Some(Item::Value(Value::Array(arr))) => arr.iter().all(|v| {
            item_keys(&Item::Value(v.clone()))
                .iter()
                .all(|k| k == "path" || k == "owned")
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ws-manifest-test-{}-{n}-{label}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn parse(content: &str) -> WsResult<Vec<RawEntry>> {
        parse_manifest(content, Path::new(".ws.toml"))
    }

    #[test]
    fn parse_array_of_tables_defaults_owned_false() {
        let entries =
            parse("[[children]]\npath = \"a\"\nowned = true\n[[children]]\npath = \"/b\"\n")
                .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].raw_path, "a");
        assert!(entries[0].owned);
        assert_eq!(entries[1].raw_path, "/b");
        assert!(!entries[1].owned);
    }

    #[test]
    fn parse_inline_array() {
        let entries =
            parse("children = [{ path = \"a\", owned = true }, { path = \"/b\" }]\n").unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].owned);
        assert!(!entries[1].owned);
    }

    #[test]
    fn parse_rejects_nonboolean_owned() {
        let err = parse("[[children]]\npath = \"a\"\nowned = \"yes\"\n").unwrap_err();
        assert_eq!(err.code, "invalid_manifest");
    }

    #[test]
    fn parse_rejects_blank_path() {
        let err = parse("[[children]]\npath = \"  \"\n").unwrap_err();
        assert_eq!(err.code, "invalid_manifest");
    }

    #[test]
    fn registration_for_detects_ambiguity() {
        let parent = temp_root("ambig");
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"a\"\n[[children]]\npath = \"a\"\nowned = true\n",
        )
        .unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        let target = child_entry_path(&parent, &parent, "a");
        let err = snap.registration_for(&parent, &target).unwrap_err();
        assert_eq!(err.code, "ambiguous");
        let none = snap
            .registration_for(&parent, &parent.join("nope"))
            .unwrap();
        assert!(none.is_none());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn snapshot_currency_and_fingerprint_track_the_file() {
        let parent = temp_root("snap");
        let file = parent.join(".ws.toml");
        std::fs::write(&file, "[[children]]\npath = \"kid\"\nowned = true\n").unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        let target = child_entry_path(&parent, &parent, "kid");
        assert!(snap.is_current());
        assert_eq!(
            snap.fingerprint(&parent, &target),
            vec![("kid".to_string(), true)]
        );
        // An edit makes the token stale; a fresh snapshot's fingerprint
        // reflects both registrations now resolving to the target.
        std::fs::write(
            &file,
            "[[children]]\npath = \"kid\"\n[[children]]\npath = \"kid\"\n",
        )
        .unwrap();
        assert!(!snap.is_current());
        let fresh = Snapshot::take(&parent).unwrap();
        assert!(fresh.is_current());
        assert_eq!(fresh.matching(&parent, &target).len(), 2);
        assert_ne!(
            fresh.fingerprint(&parent, &target),
            snap.fingerprint(&parent, &target)
        );
        // A removed manifest is a currency change, not an error.
        std::fs::remove_file(&file).unwrap();
        assert!(!fresh.is_current());
        let _ = std::fs::remove_dir_all(&parent);
    }

    fn test_ctx(parent: &Path) -> Context {
        Context::from_env_pairs(
            parent.to_path_buf(),
            [("HOME".to_string(), parent.to_string_lossy().into_owned())],
        )
    }

    #[test]
    fn update_against_went_stale_snapshot_is_stale_then_fresh_succeeds() {
        let parent = temp_root("stale");
        let file = parent.join(".ws.toml");
        std::fs::write(&file, "[[children]]\npath = \"a\"\n").unwrap();
        let ctx = test_ctx(&parent);
        let guard = crate::locking::acquire_writer(&ctx).unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        std::fs::write(&file, "[[children]]\npath = \"b\"\n").unwrap();
        let err = detach_registration(&ctx, &guard, &snap, "a").unwrap_err();
        assert_eq!(err.code, "stale");
        // The fresh snapshot detaches; removing the last registration
        // removes the file.
        let fresh = Snapshot::take(&parent).unwrap();
        detach_registration(&ctx, &guard, &fresh, "b").unwrap();
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn detach_surfaces_parse_errors_not_stale() {
        let parent = temp_root("detachbad");
        // Bytes are a valid TOML document but not a valid manifest
        // shape; the snapshot covers exactly these bytes, so the
        // failure must come back as a parse error, not `stale`.
        let body = "children = \"bogus\"\n";
        std::fs::write(parent.join(".ws.toml"), body).unwrap();
        let ctx = test_ctx(&parent);
        let guard = crate::locking::acquire_writer(&ctx).unwrap();
        let snap = Snapshot::from_data(
            &parent,
            Some(ManifestData {
                content: body.to_string(),
                entries: Vec::new(),
            }),
        );
        assert!(snap.is_current());
        let err = detach_registration(&ctx, &guard, &snap, "a").unwrap_err();
        assert_eq!(err.code, "invalid_manifest", "{}", err.message);
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn disposable_detection() {
        assert!(is_disposable("[[children]]\npath = \"a\"\nowned = true\n"));
        assert!(!is_disposable(
            "[[children]]\npath = \"a\"\nowned = false\n"
        ));
        assert!(!is_disposable(
            "[[children]]\npath = \"a\"\nowned = true\nextra = 1\n"
        ));
        assert!(!is_disposable(
            "title = \"x\"\n[[children]]\npath = \"a\"\nowned = true\n"
        ));
        assert!(!is_disposable("not toml [["));
    }

    #[test]
    fn assert_owned_accepts_inside_and_rejects_outside() {
        let root = temp_root("owned");
        let parent = root.join("parent");
        std::fs::create_dir_all(parent.join("sub")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();

        let inside = child_record(&parent, &root, "sub", true).unwrap().child;
        assert_owned(&root, &parent, &parent, &inside).unwrap();

        let outside = child_record(&parent, &root, "../outside", true)
            .unwrap()
            .child;
        assert!(assert_owned(&root, &parent, &parent, &outside).is_err());

        let non_owned = child_record(&parent, &root, "sub", false).unwrap().child;
        assert!(assert_owned(&root, &parent, &parent, &non_owned).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
