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

/// Classify the manifest entry. Verified absence (`NotFound`) is
/// `Ok(None)`; any other metadata failure is an error — an
/// uninspectable manifest must never masquerade as an absent one.
fn entry_type(p: &Path) -> WsResult<Option<paths::EntryType>> {
    match std::fs::symlink_metadata(p) {
        Ok(md) => Ok(Some(paths::EntryType::from(md.file_type()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(WsError::io(format!("cannot inspect {}: {e}", p.display()))),
    }
}

/// Read the exact manifest bytes: `Ok(None)` when absent. Private:
/// callers read manifests only through [`Snapshot::take`].
fn read_content(parent: &Path) -> WsResult<Option<String>> {
    let path = manifest_path(parent);
    match entry_type(&path)? {
        None => Ok(None),
        Some(paths::EntryType::File) => {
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
fn parse_manifest(content: &str, path: &Path) -> WsResult<Vec<RawEntry>> {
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
    if !valid_child_path(&raw_path) {
        return Err(WsError::invalid_manifest(format!(
            "{id}.path must be a relative path inside the parent workspace: {raw_path}"
        )));
    }
    Ok(RawEntry { raw_path })
}

/// A stored child path is a relative path strictly inside its
/// parent: one or more direct-name segments (`api`, `sub/api`).
/// Absolute paths, `~`, `.`/`..` segments, and empty segments are
/// not representable — containment is a property of the format,
/// not a flag that can disagree with it.
pub(crate) fn valid_child_path(raw: &str) -> bool {
    !raw.is_empty() && !raw.contains('\\') && raw.split('/').all(paths::is_direct_name)
}

/// Selected entry spelling for a stored raw path, relative to `parent`.
pub(crate) fn child_entry_path(parent: &Path, raw: &str) -> PathBuf {
    paths::normalize_lexical(&parent.join(raw))
}

pub(crate) fn child_record(parent_canonical: &Path, raw_path: &str) -> WsResult<ChildEntry> {
    let entry = child_entry_path(parent_canonical, raw_path);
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
            kind,
            missing,
        },
        entry,
    })
}

/// Validate a contained child: contained as selected, no symlink
/// intermediates granting authority, and contained after
/// resolution. The typed path roles keep the selected spelling
/// (`EntryPath`, authority) apart from the canonical observation
/// (`CanonicalPath`, time-bound) it is checked against. This is
/// the deletion authority check: it re-derives containment from
/// current filesystem state, so a registration whose target moved
/// or was retargeted through a symlink is refused here even though
/// the stored relative path still parses.
pub fn assert_contained(
    parent_entry: &paths::EntryPath,
    parent_canonical: &paths::CanonicalPath,
    child: &Child,
) -> WsResult<()> {
    let parent_entry = parent_entry.as_path();
    let parent_canonical = parent_canonical.as_path();
    let reason = format!(
        "child must be strictly inside parent ({}): {}",
        parent_entry.display(),
        child.raw_path
    );
    if Path::new(&child.raw_path).is_absolute() {
        return Err(WsError::ownership(reason.clone()));
    }
    let spelling = parent_entry.join(&child.raw_path);
    let selected = paths::normalize_lexical(&spelling);
    if !paths::strictly_contains(parent_entry, &selected) {
        return Err(WsError::ownership(reason.clone()));
    }

    let comps: Vec<std::path::Component<'_>> = spelling.components().collect();
    let nonroot = comps.len().saturating_sub(1);
    let mut prefix = PathBuf::from("/");
    for (idx, comp) in comps.iter().skip(1).enumerate() {
        match comp {
            std::path::Component::ParentDir => {
                if entry_type(&prefix)? != Some(paths::EntryType::Dir) {
                    return Err(WsError::ownership(format!(
                        "unsafe traversal in child path: {}",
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
                        "ambiguous traversal in child path: {}",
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
                if let Some(t) = entry_type(&prefix)? {
                    if t != paths::EntryType::Dir {
                        return Err(WsError::ownership(format!(
                            "unsafe intermediate ({t}) in child path: {}",
                            prefix.display()
                        )));
                    }
                }
            }
            _ => {}
        }
    }

    let absent = entry_type(&selected)?.is_none();
    let physical = if absent {
        match selected.strip_prefix(parent_entry) {
            Ok(rel) => parent_canonical.join(rel),
            Err(_) => return Err(WsError::ownership(reason.clone())),
        }
    } else {
        let real = std::fs::canonicalize(&selected).map_err(|_| {
            WsError::ownership(format!("unresolvable child: {}", selected.display()))
        })?;
        if !real.is_dir() {
            return Err(WsError::ownership(format!(
                "child is not a directory: {}",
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
            "child target changed: {}",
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
    fn push_entry(&mut self, raw_path: &str) {
        match self {
            ChildrenMut::Aot(aot) => {
                let mut t = Table::new();
                t["path"] = toml_edit::value(raw_path);
                aot.push(t);
            }
            ChildrenMut::Arr(arr) => {
                let mut t = InlineTable::new();
                t.insert("path", Value::from(raw_path));
                arr.push_formatted(Value::InlineTable(t));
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

/// Append a new child registration `{path}`.
fn doc_add_entry(doc: &mut DocumentMut, raw_path: &str) {
    let _ = with_children(doc, true, |c| c.push_entry(raw_path));
}

/// One existing registration that resolves to a given target directory.
#[derive(Debug, Clone)]
pub struct Registration {
    pub index: usize,
    pub raw_path: String,
}

/// Registrations in `entries` resolving to `target` under `parent`.
/// Comparison is lexical first, then canonical: a snapshot taken
/// under the canonical parent must still match entry-spelled targets
/// (and registrations stored as alias-absolute paths).
fn registrations_matching(parent: &Path, entries: &[RawEntry], target: &Path) -> Vec<Registration> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let joined = child_entry_path(parent, &e.raw_path);
            if joined == target {
                return true;
            }
            match (
                std::fs::canonicalize(&joined),
                std::fs::canonicalize(target),
            ) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            }
        })
        .map(|(i, e)| Registration {
            index: i,
            raw_path: e.raw_path.clone(),
        })
        .collect()
}

/// Opaque snapshot of one manifest at one moment: the exact bytes plus
/// the parsed registrations. Snapshot -> fingerprint -> compare and
/// snapshot-checked edits all go through this type, so callers anchor
/// to a token instead of shuttling `(content, registrations)` pairs
/// and hand-rolling comparisons. The parent spelling the snapshot was
/// taken under is also the base registrations resolve against.
///
/// A `Snapshot` exists only by inspecting: it can be constructed
/// solely through [`Snapshot::take`], so holding one is proof the
/// manifest was read. Callers that must never read a node's
/// manifest (a symlink workspace) hold no snapshot (`None`) instead
/// — never a synthetic empty snapshot.
#[derive(Debug, Clone)]
pub struct Snapshot {
    parent: paths::CanonicalPath,
    content: Option<String>,
    entries: Vec<RawEntry>,
}

impl Snapshot {
    /// Read + parse the manifest at `parent` as one step. This is the
    /// only parsed-read entry point; a parse failure surfaces as
    /// `invalid_manifest` here, once. The snapshot binds the
    /// canonicalized parent: every later read/write derives its path
    /// from the snapshot, never from a separately-passed spelling.
    /// An uninspectable parent (including one that cannot be
    /// canonicalized) is an error, never a synthetic empty snapshot.
    pub fn take(parent: &Path) -> WsResult<Self> {
        let parent = paths::canonicalized(parent)?;
        let content = read_content(parent.as_path())?;
        let entries = match &content {
            Some(text) => parse_manifest(text, &manifest_path(parent.as_path()))?,
            None => Vec::new(),
        };
        Ok(Self {
            parent,
            content,
            entries,
        })
    }

    /// Freshly derived child records for this snapshot's
    /// registrations, resolved against the snapshot's parent on
    /// every call. Derivation is live filesystem state — the exact
    /// bytes stay frozen in [`Snapshot::content`] for currency
    /// checks, but a retargeted entry resolves to its new target
    /// here. Callers that need current state (removal revalidation)
    /// call this again instead of reusing an earlier result.
    pub fn children(&self) -> WsResult<Vec<ChildEntry>> {
        let mut out = Vec::new();
        for e in &self.entries {
            out.push(child_record(self.parent.as_path(), &e.raw_path)?);
        }
        Ok(out)
    }

    /// Whether this snapshot's manifest holds nothing but `path`
    /// child registrations.
    pub fn disposable(&self) -> bool {
        self.content
            .as_ref()
            .map(|c| is_disposable(c))
            .unwrap_or(false)
    }

    /// The canonical parent this snapshot was taken under. Mutation
    /// entry points derive every path from here.
    pub fn parent(&self) -> &paths::CanonicalPath {
        &self.parent
    }

    pub(crate) fn content(&self) -> &Option<String> {
        &self.content
    }

    pub fn entries(&self) -> &[RawEntry] {
        &self.entries
    }

    /// Whether the manifest on disk is still exactly these bytes. A
    /// read failure counts as changed — never silently current.
    pub fn is_current(&self) -> bool {
        matches!(read_content(self.parent.as_path()), Ok(ref c) if c == &self.content)
    }

    /// All registrations resolving to `target`.
    pub fn matching(&self, target: &Path) -> Vec<Registration> {
        registrations_matching(self.parent.as_path(), &self.entries, target)
    }

    /// The one registration resolving to `target`, if any; more than
    /// one match is an `ambiguous` domain error.
    pub fn registration_for(&self, target: &Path) -> WsResult<Option<Registration>> {
        let matches = self.matching(target);
        match matches.len() {
            0 => Ok(None),
            1 => Ok(Some(matches.into_iter().next().unwrap())),
            _ => Err(WsError::ambiguous(
                format!("ambiguous existing child entry: {}", target.display()),
                vec![Candidate::entry(target.to_string_lossy().into_owned())],
            )),
        }
    }

    /// Comparable fingerprint of the raw paths of the registrations resolving to
    /// `target`, for stale checks across a multi-step operation.
    pub fn fingerprint(&self, target: &Path) -> Vec<String> {
        self.matching(target)
            .iter()
            .map(|r| r.raw_path.clone())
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

static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Which side of the publish boundary a manifest mutation failed
/// on. `Refused` failures happened before any publish attempt
/// (lock, stale check, validation, temp-file prepare): nothing was
/// attempted, so the operation is simply not done. `Uncertain`
/// failures happened at or after the publish attempt (rename /
/// unlink): the mutation may have landed and must be reported as
/// such, never as a clean refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationStage {
    Refused,
    Uncertain,
}

/// A staged mutation failure: the stage plus the error to report.
#[derive(Debug)]
pub struct StagedFailure {
    pub stage: MutationStage,
    pub error: WsError,
}

impl StagedFailure {
    fn refused(error: impl Into<WsError>) -> Self {
        StagedFailure {
            stage: MutationStage::Refused,
            error: error.into(),
        }
    }
    fn uncertain(error: impl Into<WsError>) -> Self {
        StagedFailure {
            stage: MutationStage::Uncertain,
            error: error.into(),
        }
    }
}

/// Apply `mutate` to the manifest under lock, verifying the snapshot
/// first, then publishing via same-directory temp file + atomic
/// rename. An empty resulting document removes the file instead.
/// `precheck` runs under the manifest lock after the currency check
/// and before the edit is prepared; its failure refuses the update.
/// Failures are stage-classified (see [`MutationStage`]).
fn update_manifest_staged(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    expected: &Snapshot,
    precheck: impl FnOnce() -> WsResult<()>,
    mutate: impl FnOnce(&mut DocumentMut) -> WsResult<()>,
) -> Result<(), StagedFailure> {
    // The manifest path derives from the snapshot's canonical
    // parent: there is no separately-passed spelling to mismatch.
    let parent_canonical = expected.parent();
    // Writer authority is required to obtain manifest authority: the
    // manifest lock taken here nests inside the writer lock the guard
    // proves held. The returned guard is bound to this exact manifest
    // path, and every path below is read back from it.
    let locks =
        crate::locking::manifest_locks(ctx, guard, &[&manifest_path(parent_canonical.as_path())])
            .map_err(StagedFailure::refused)?;
    let _lock = &locks[0];
    let path = locks[0].manifest_path().to_path_buf();
    let stale = |path: &Path| {
        StagedFailure::refused(WsError::stale(format!(
            "manifest changed during update: {}; retry",
            path.display()
        )))
    };
    let current = read_content(parent_canonical.as_path()).map_err(StagedFailure::refused)?;
    if current != *expected.content() {
        return Err(stale(&path));
    }
    let mut doc: DocumentMut = match &current {
        Some(text) => text.parse().map_err(|e| {
            StagedFailure::refused(WsError::invalid_manifest(format!(
                "invalid manifest ({}): {e}",
                path.display()
            )))
        })?,
        None => DocumentMut::new(),
    };
    precheck().map_err(StagedFailure::refused)?;
    mutate(&mut doc).map_err(StagedFailure::refused)?;
    let rendered = doc.to_string();
    if rendered.trim().is_empty() {
        if current.is_some() {
            // Re-check right before unlinking.
            if read_content(parent_canonical.as_path()).map_err(StagedFailure::refused)? != current
            {
                return Err(stale(&path));
            }
            // The unlink is the publish attempt for an empty document.
            std::fs::remove_file(&path).map_err(|e| {
                StagedFailure::uncertain(WsError::io(format!(
                    "could not remove {}: {e}",
                    path.display()
                )))
            })?;
        }
        return Ok(());
    }
    let n = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent_canonical
        .as_path()
        .join(format!(".ws.toml.tmp{}.{}", std::process::id(), n));
    let prepare = (|| -> Result<(), StagedFailure> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(StagedFailure::refused)?;
        f.write_all(rendered.as_bytes())
            .map_err(StagedFailure::refused)?;
        drop(f);
        if current.is_some() {
            if let Ok(md) = std::fs::metadata(&path) {
                let _ = std::fs::set_permissions(&tmp, md.permissions());
            }
        }
        if read_content(parent_canonical.as_path()).map_err(StagedFailure::refused)? != current {
            return Err(stale(&path));
        }
        Ok(())
    })();
    if let Err(failure) = prepare {
        let _ = std::fs::remove_file(&tmp);
        return Err(failure);
    }
    // The rename is the publish attempt: its failure is uncertain.
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(StagedFailure::uncertain(WsError::io(format!(
            "could not publish {}: {e}",
            path.display()
        ))));
    }
    Ok(())
}

/// Apply `mutate` to the manifest under lock (see
/// [`update_manifest_staged`]), discarding the stage classification.
fn update_manifest(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    expected: &Snapshot,
    mutate: impl FnOnce(&mut DocumentMut) -> WsResult<()>,
) -> WsResult<()> {
    update_manifest_staged(ctx, guard, expected, || Ok(()), mutate).map_err(|failure| failure.error)
}

fn apply_registration(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    expected: &Snapshot,
    match_idx: Option<usize>,
    raw_string: &str,
) -> WsResult<()> {
    let raw = raw_string.to_string();
    update_manifest(ctx, guard, expected, |doc| {
        match match_idx {
            // Already registered: the stored path is the same
            // relative spelling, so the edit is a no-op — but it
            // still runs snapshot-checked under the manifest lock.
            Some(_) => {}
            None => doc_add_entry(doc, &raw),
        }
        Ok(())
    })
}

/// Register a contained child under a parent manifest as one deep
/// step: snapshot, parse, prior-registration lookup, containment
/// validation (before and on the stored record), then a
/// snapshot-checked edit. The stored path is the child entry
/// relative to the parent entry spelling; registration is
/// contained-only, so a child outside the parent is refused.
/// Re-registering an existing entry is a no-op edit.
#[allow(clippy::too_many_arguments)]
pub fn register_child(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    parent_entry: &paths::EntryPath,
    parent_canonical: &paths::CanonicalPath,
    child_entry: &paths::EntryPath,
    child_canonical: &paths::CanonicalPath,
    child_name: &str,
) -> WsResult<Child> {
    let snapshot = Snapshot::take(parent_canonical.as_path())?;
    let raw_store: PathBuf =
        child_entry
            .as_path()
            .strip_prefix(parent_entry.as_path())
            .map_err(|_| {
                WsError::invalid_path(format!(
                    "child must be inside the parent workspace ({}): {}; use a path relative to the parent",
                    parent_entry, child_entry
                ))
            })?
            .to_path_buf();
    let raw_string = paths::path_to_string(&raw_store)?;
    if !valid_child_path(&raw_string) {
        return Err(WsError::invalid_path(format!(
            "child must be inside the parent workspace ({}): {}",
            parent_entry, child_entry
        )));
    }
    let synthetic = Child {
        name: child_name.to_string(),
        path: paths::path_to_string(child_canonical.as_path())?,
        raw_path: raw_string.clone(),
        kind: crate::git::detect_kind(child_canonical.as_path()),
        missing: false,
    };
    assert_contained(parent_entry, parent_canonical, &synthetic)?;
    let prior = snapshot.registration_for(child_entry.as_path())?;
    let match_idx = prior.map(|r| r.index);
    // Re-registering an already-registered child keeps its stored
    // spelling (apply_registration is a no-op then), so the
    // returned record must be built from that spelling, not the
    // caller's alias for the same directory.
    let raw_string = match match_idx {
        Some(idx) => snapshot.entries()[idx].raw_path.clone(),
        None => raw_string,
    };
    // The record exactly as it will be stored.
    let result = child_record(parent_entry.as_path(), &raw_string)?;
    if result.child.path != paths::path_to_string(child_canonical.as_path())?
        || result.child.missing
    {
        return Err(WsError::invalid_path(format!(
            "selected entry does not resolve to the requested child: {}",
            child_entry
        )));
    }
    assert_contained(parent_entry, parent_canonical, &result.child)?;
    apply_registration(ctx, guard, &snapshot, match_idx, &raw_string)?;
    Ok(result.child)
}

/// Register a canonical target as a contained child of the
/// snapshot's parent (the final step of add-worktree) against the
/// caller's verified snapshot. An existing registration keeps its
/// stored spelling.
pub fn register_contained_child(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    snapshot: &Snapshot,
    target_canonical: &Path,
) -> WsResult<Child> {
    let parent_canonical = snapshot.parent();
    let prior = snapshot.registration_for(target_canonical)?;
    let match_idx = prior.map(|r| r.index);
    let raw_string = match match_idx {
        Some(idx) => snapshot.entries()[idx].raw_path.clone(),
        None => {
            let rel = target_canonical
                .strip_prefix(parent_canonical.as_path())
                .map_err(|_| {
                    WsError::ownership(format!(
                        "child must be strictly inside parent ({}): {}",
                        parent_canonical,
                        target_canonical.display()
                    ))
                })?;
            paths::path_to_string(rel)?
        }
    };
    let result = child_record(parent_canonical.as_path(), &raw_string)?;
    // The snapshot's parent is the canonical parent worktree-add
    // selected, so it honestly serves as both typed roles here.
    assert_contained(
        &paths::EntryPath::new(parent_canonical.to_path_buf()),
        parent_canonical,
        &result.child,
    )?;
    apply_registration(ctx, guard, snapshot, match_idx, &raw_string)?;
    Ok(result.child)
}

/// Remove the single registration with stored path `raw_path` from
/// the snapshot's manifest, snapshot-checked against `snapshot`.
/// `precheck` runs under the manifest lock before the edit (see
/// [`update_manifest_staged`]); its failure refuses the detach.
pub fn detach_registration_staged(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    snapshot: &Snapshot,
    raw_path: &str,
    precheck: impl FnOnce() -> WsResult<()>,
) -> Result<(), StagedFailure> {
    update_manifest_staged(ctx, guard, snapshot, precheck, |doc| {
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

/// Remove the single registration with stored path `raw_path` from
/// the snapshot's manifest, snapshot-checked against `snapshot`.
pub fn detach_registration(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    snapshot: &Snapshot,
    raw_path: &str,
) -> WsResult<()> {
    detach_registration_staged(ctx, guard, snapshot, raw_path, || Ok(()))
        .map_err(|failure| failure.error)
}

/// Whether a manifest holds nothing but `path` child registrations —
/// the only shape allowed to ride along invisibly in a worktree removal.
fn is_disposable(content: &str) -> bool {
    let doc: DocumentMut = match content.parse() {
        Ok(d) => d,
        Err(_) => return false,
    };
    let keys: Vec<&str> = doc.iter().map(|(k, _)| k).collect();
    if keys != ["children"] {
        return false;
    }
    match parse_doc_entries(&doc) {
        Ok(entries) => !entries.is_empty() && entries_only_path(&doc),
        Err(_) => false,
    }
}

fn entries_only_path(doc: &DocumentMut) -> bool {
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
                .all(|k| k == "path")
        }),
        Some(Item::Value(Value::Array(arr))) => arr.iter().all(|v| {
            item_keys(&Item::Value(v.clone()))
                .iter()
                .all(|k| k == "path")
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
    fn parse_array_of_tables_and_inline_array() {
        let entries =
            parse("[[children]]\npath = \"a\"\n[[children]]\npath = \"sub/b\"\n").unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].raw_path, "a");
        assert_eq!(entries[1].raw_path, "sub/b");
        let entries = parse("children = [{ path = \"a\" }, { path = \"b\" }]\n").unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn parse_rejects_paths_that_escape_the_parent() {
        for bad in ["/b", "../b", "a/../b", "~/b", "./b", "a//b", ""] {
            let err = parse(&format!("[[children]]\npath = \"{bad}\"\n")).unwrap_err();
            assert_eq!(err.code.as_str(), "invalid_manifest", "{bad:?}");
        }
    }

    #[test]
    fn parse_rejects_blank_path() {
        let err = parse("[[children]]\npath = \"  \"\n").unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_manifest");
    }

    #[test]
    fn registration_for_detects_ambiguity() {
        let parent = temp_root("ambig");
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"a\"\n[[children]]\npath = \"a\"\n",
        )
        .unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        let target = child_entry_path(&parent, "a");
        let err = snap.registration_for(&target).unwrap_err();
        assert_eq!(err.code.as_str(), "ambiguous");
        let none = snap.registration_for(&parent.join("nope")).unwrap();
        assert!(none.is_none());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn snapshot_currency_and_fingerprint_track_the_file() {
        let parent = temp_root("snap");
        let file = parent.join(".ws.toml");
        std::fs::write(&file, "[[children]]\npath = \"kid\"\n").unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        let target = child_entry_path(&parent, "kid");
        assert!(snap.is_current());
        assert_eq!(snap.fingerprint(&target), vec!["kid".to_string()]);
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
        assert_eq!(fresh.matching(&target).len(), 2);
        assert_ne!(fresh.fingerprint(&target), snap.fingerprint(&target));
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
        assert_eq!(err.code.as_str(), "stale");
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
        let snap = Snapshot {
            parent: paths::canonicalized(&parent).unwrap(),
            content: Some(body.to_string()),
            entries: Vec::new(),
        };
        assert!(snap.is_current());
        let err = detach_registration(&ctx, &guard, &snap, "a").unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_manifest", "{}", err.message);
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn disposable_detection() {
        assert!(is_disposable("[[children]]\npath = \"a\"\n"));
        assert!(!is_disposable("[[children]]\npath = \"a\"\nextra = 1\n"));
        assert!(!is_disposable(
            "title = \"x\"\n[[children]]\npath = \"a\"\n"
        ));
        assert!(!is_disposable("not toml [["));
    }

    #[test]
    fn assert_contained_accepts_inside_and_rejects_outside() {
        let root = temp_root("contained");
        let parent = root.join("parent");
        std::fs::create_dir_all(parent.join("sub")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();

        // `parent` is a real directory under the canonicalized temp
        // root, so it can honestly play both typed roles.
        let entry = paths::EntryPath::new(parent.clone());
        let canon = paths::CanonicalPath::new(parent.clone());

        let inside = child_record(&parent, "sub").unwrap().child;
        assert_contained(&entry, &canon, &inside).unwrap();

        // A stored path that climbs out, or a symlink retargeted
        // outside, fails containment even though it parses as a
        // relative spelling at rest.
        let outside = child_record(&parent, "../outside").unwrap().child;
        assert!(assert_contained(&entry, &canon, &outside).is_err());
        let link = parent.join("link");
        std::os::unix::fs::symlink(root.join("outside"), &link).unwrap();
        let escaped = child_record(&parent, "link").unwrap().child;
        assert!(assert_contained(&entry, &canon, &escaped).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn take_rejects_symlink_and_directory_manifests() {
        let parent = temp_root("linkmanifest");
        let real = parent.join("real.toml");
        std::fs::write(&real, "[[children]]\npath = \"kid\"\n").unwrap();
        std::os::unix::fs::symlink(&real, parent.join(".ws.toml")).unwrap();
        let err = Snapshot::take(&parent).unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_manifest", "{}", err.message);

        std::fs::remove_file(parent.join(".ws.toml")).unwrap();
        std::fs::create_dir(parent.join(".ws.toml")).unwrap();
        let err = Snapshot::take(&parent).unwrap_err();
        assert_eq!(err.code.as_str(), "invalid_manifest", "{}", err.message);

        // Absent is valid-empty and current.
        std::fs::remove_dir(parent.join(".ws.toml")).unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        assert!(snap.entries().is_empty());
        assert!(snap.is_current());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[cfg(unix)]
    #[test]
    fn take_errors_when_the_parent_cannot_be_inspected() {
        use std::os::unix::fs::PermissionsExt;
        let parent = temp_root("unreadable");
        std::fs::write(parent.join(".ws.toml"), "[[children]]\npath = \"kid\"\n").unwrap();
        // Remove read+execute: metadata on the manifest fails with
        // EACCES — an inspection error, never verified absence.
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = Snapshot::take(&parent);
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let err = result.unwrap_err();
        assert_eq!(err.code.as_str(), "io", "{}", err.message);
        assert!(err.message.contains(".ws.toml"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn snapshot_children_derive_live_and_disposable_reads_snapshot() {
        let parent = temp_root("liveresolve");
        let kid = parent.join("kid");
        std::fs::create_dir_all(&kid).unwrap();
        std::fs::write(parent.join(".ws.toml"), "[[children]]\npath = \"kid\"\n").unwrap();
        let _ctx = test_ctx(&parent);
        let snap = Snapshot::take(&parent).unwrap();
        assert!(snap.disposable());
        let children = snap.children().unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].child.path, kid.to_string_lossy().into_owned());
        assert!(!children[0].child.missing);

        // An extra field makes the manifest non-disposable.
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"kid\"\nnote = \"x\"\n",
        )
        .unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        assert!(!snap.disposable());

        // Inspected absence (manifest file missing) is still inspected:
        // a snapshot exists with no entries.
        std::fs::remove_file(parent.join(".ws.toml")).unwrap();
        let absent = Snapshot::take(&parent).unwrap();
        assert!(absent.entries().is_empty());
        let _ = std::fs::remove_dir_all(&parent);
    }
}
