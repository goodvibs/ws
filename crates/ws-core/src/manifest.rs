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

/// Selected entry spelling for a stored raw path, relative to `parent`.
pub(crate) fn child_entry_path(parent: &Path, home: &Path, raw: &str) -> PathBuf {
    let spelling = paths::absolute_spelling(parent, raw, home);
    paths::normalize_lexical(&spelling)
}

pub(crate) fn child_record(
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

/// Validate an owned child exactly as the legacy implementation did:
/// contained as selected, no symlink intermediates granting authority,
/// and contained after resolution. The typed path roles keep the
/// selected spelling (`EntryPath`, authority) apart from the
/// canonical observation (`CanonicalPath`, time-bound) it is checked
/// against.
pub fn assert_owned(
    home: &Path,
    parent_entry: &paths::EntryPath,
    parent_canonical: &paths::CanonicalPath,
    child: &Child,
) -> WsResult<()> {
    let parent_entry = parent_entry.as_path();
    let parent_canonical = parent_canonical.as_path();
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
                if entry_type(&prefix)? != Some(paths::EntryType::Dir) {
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
                if let Some(t) = entry_type(&prefix)? {
                    if t != paths::EntryType::Dir {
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

    let absent = entry_type(&selected)?.is_none();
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
/// Comparison is lexical first, then canonical: a snapshot taken
/// under the canonical parent must still match entry-spelled targets
/// (and registrations stored as alias-absolute paths).
fn registrations_matching(
    parent: &Path,
    home: &Path,
    entries: &[RawEntry],
    target: &Path,
) -> Vec<Registration> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let joined = child_entry_path(parent, home, &e.raw_path);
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
///
/// A `Snapshot` exists only by inspecting: it can be constructed
/// solely through [`Snapshot::take`], so holding one is proof the
/// manifest was read. Nodes whose manifest must never be read (a
/// symlink workspace) hold a [`ManifestObservation::NotApplicable`]
/// instead — never a synthetic empty snapshot.
#[derive(Debug, Clone)]
pub struct Snapshot {
    parent: paths::CanonicalPath,
    content: Option<String>,
    entries: Vec<RawEntry>,
}

/// What was observed about one node's manifest. Registration and
/// detachment require the `Inspected` arm (extract it with
/// [`ManifestObservation::require_inspected`]); `NotApplicable` nodes
/// (symlinks) contribute no registrations and can never authorize a
/// manifest mutation.
#[derive(Debug, Clone)]
pub enum ManifestObservation {
    /// No manifest applies: the node is a symlink, whose target's
    /// manifest must never be read through the alias.
    NotApplicable { parent: PathBuf },
    /// The manifest at the parent was read and parsed as one step.
    Inspected(Snapshot),
}

impl ManifestObservation {
    /// Inspect the manifest at `parent` as one step.
    pub fn inspect(parent: &Path) -> WsResult<Self> {
        Ok(Self::Inspected(Snapshot::take(parent)?))
    }

    /// Record that no manifest applies at `parent` (nothing read).
    pub fn not_applicable(parent: &Path) -> Self {
        Self::NotApplicable {
            parent: parent.to_path_buf(),
        }
    }

    pub fn is_not_applicable(&self) -> bool {
        matches!(self, Self::NotApplicable { .. })
    }

    pub fn parent(&self) -> &Path {
        match self {
            Self::NotApplicable { parent } => parent,
            Self::Inspected(s) => s.parent().as_path(),
        }
    }

    /// The inspected snapshot, if one was taken.
    pub fn snapshot(&self) -> Option<&Snapshot> {
        match self {
            Self::NotApplicable { .. } => None,
            Self::Inspected(s) => Some(s),
        }
    }

    /// The inspected snapshot, or an ownership refusal. Mutation
    /// entry points call this at their boundary so a `NotApplicable`
    /// observation can never silently authorize an edit.
    pub fn require_inspected(&self) -> WsResult<&Snapshot> {
        match self {
            Self::Inspected(s) => Ok(s),
            Self::NotApplicable { parent } => Err(WsError::ownership(format!(
                "manifest was not inspected (not applicable): {}; refusing mutation",
                parent.display()
            ))),
        }
    }

    /// Registrations as live child records; none when not applicable.
    pub fn children(&self, ctx: &Context) -> WsResult<Vec<ChildEntry>> {
        match self {
            Self::NotApplicable { .. } => Ok(Vec::new()),
            Self::Inspected(s) => s.children(ctx),
        }
    }

    /// Whether the manifest is disposable (see [`Snapshot::disposable`]);
    /// never for a not-applicable observation.
    pub fn disposable(&self) -> bool {
        self.snapshot().is_some_and(|s| s.disposable())
    }

    /// Whether the observed bytes are still current. Vacuously true
    /// when not applicable (there are no bytes to go stale); mutation
    /// APIs still refuse the `NotApplicable` arm outright.
    pub fn is_current(&self) -> bool {
        match self {
            Self::NotApplicable { .. } => true,
            Self::Inspected(s) => s.is_current(),
        }
    }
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
    pub fn children(&self, ctx: &Context) -> WsResult<Vec<ChildEntry>> {
        let mut out = Vec::new();
        for e in &self.entries {
            out.push(child_record(
                self.parent.as_path(),
                ctx.home(),
                &e.raw_path,
                e.owned,
            )?);
        }
        Ok(out)
    }

    /// Whether this snapshot's manifest holds nothing but owned
    /// `path`/`owned` registrations.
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
    pub fn matching(&self, home: &Path, target: &Path) -> Vec<Registration> {
        registrations_matching(self.parent.as_path(), home, &self.entries, target)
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
pub fn update_manifest_staged(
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
pub fn update_manifest(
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
    owned: bool,
) -> WsResult<()> {
    let raw = raw_string.to_string();
    update_manifest(ctx, guard, expected, |doc| {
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
    parent_entry: &paths::EntryPath,
    parent_canonical: &paths::CanonicalPath,
    child_entry: &paths::EntryPath,
    child_canonical: &paths::CanonicalPath,
    child_name: &str,
    owned: bool,
) -> WsResult<Child> {
    let snapshot = Snapshot::take(parent_canonical.as_path())?;
    if owned {
        let synthetic = Child {
            name: child_name.to_string(),
            path: paths::path_to_string(child_canonical.as_path())?,
            raw_path: child_entry.as_path().to_string_lossy().into_owned(),
            owned: true,
            kind: crate::git::detect_kind(child_canonical.as_path()),
            missing: false,
        };
        assert_owned(ctx.home(), parent_entry, parent_canonical, &synthetic)?;
    }
    let raw_store: PathBuf =
        if paths::strictly_contains(parent_entry.as_path(), child_entry.as_path()) {
            child_entry
                .as_path()
                .strip_prefix(parent_entry.as_path())
                .unwrap()
                .to_path_buf()
        } else {
            child_entry.to_path_buf()
        };
    let raw_string = paths::path_to_string(&raw_store)?;
    let prior = snapshot.registration_for(ctx.home(), child_entry.as_path())?;
    let match_idx = prior.map(|r| r.index);
    // The record exactly as it will be stored.
    let result = child_record(parent_entry.as_path(), ctx.home(), &raw_string, owned)?;
    if result.child.path != paths::path_to_string(child_canonical.as_path())?
        || result.child.missing
    {
        return Err(WsError::invalid_path(format!(
            "selected entry does not resolve to the requested child: {}",
            child_entry
        )));
    }
    if owned {
        assert_owned(ctx.home(), parent_entry, parent_canonical, &result.child)?;
    }
    apply_registration(ctx, guard, &snapshot, match_idx, &raw_string, owned)?;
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
    let prior = snapshot.registration_for(ctx.home(), target_canonical)?;
    let match_idx = prior.map(|r| r.index);
    let raw_string = match match_idx {
        Some(idx) => snapshot.entries()[idx].raw_path.clone(),
        None => match target_canonical.strip_prefix(parent_canonical.as_path()) {
            Ok(rel) => paths::path_to_string(rel)?,
            Err(_) => paths::path_to_string(target_canonical)?,
        },
    };
    let result = child_record(parent_canonical.as_path(), ctx.home(), &raw_string, true)?;
    // The snapshot's parent is the canonical parent worktree-add
    // selected, so it honestly serves as both typed roles here.
    assert_owned(
        ctx.home(),
        &paths::EntryPath::new(parent_canonical.to_path_buf()),
        &paths::CanonicalPath::new(parent_canonical.to_path_buf()),
        &result.child,
    )?;
    apply_registration(ctx, guard, snapshot, match_idx, &raw_string, true)?;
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

/// Whether a manifest holds nothing but owned `path`/`owned` registrations —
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
        assert_eq!(err.code.as_str(), "invalid_manifest");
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
            "[[children]]\npath = \"a\"\n[[children]]\npath = \"a\"\nowned = true\n",
        )
        .unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        let target = child_entry_path(&parent, &parent, "a");
        let err = snap.registration_for(&parent, &target).unwrap_err();
        assert_eq!(err.code.as_str(), "ambiguous");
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

        // `parent` is a real directory under the canonicalized temp
        // root, so it can honestly play both typed roles.
        let entry = paths::EntryPath::new(parent.clone());
        let canon = paths::CanonicalPath::new(parent.clone());

        let inside = child_record(&parent, &root, "sub", true).unwrap().child;
        assert_owned(&root, &entry, &canon, &inside).unwrap();

        let outside = child_record(&parent, &root, "../outside", true)
            .unwrap()
            .child;
        assert!(assert_owned(&root, &entry, &canon, &outside).is_err());

        let non_owned = child_record(&parent, &root, "sub", false).unwrap().child;
        assert!(assert_owned(&root, &entry, &canon, &non_owned).is_err());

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
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"kid\"\nowned = true\n",
        )
        .unwrap();
        let ctx = test_ctx(&parent);
        let snap = Snapshot::take(&parent).unwrap();
        assert!(snap.disposable());
        let children = snap.children(&ctx).unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].child.path, kid.to_string_lossy().into_owned());
        assert!(!children[0].child.missing);

        // A non-owned registration is not disposable.
        std::fs::write(parent.join(".ws.toml"), "[[children]]\npath = \"kid\"\n").unwrap();
        let snap = Snapshot::take(&parent).unwrap();
        assert!(!snap.disposable());

        // A not-applicable observation carries no registrations, and
        // snapshot extraction refuses it outright.
        let na = ManifestObservation::not_applicable(&parent);
        assert!(na.is_not_applicable());
        assert!(na.snapshot().is_none());
        assert!(na.children(&ctx).unwrap().is_empty());
        assert!(!na.disposable());
        let err = na.require_inspected().unwrap_err();
        assert_eq!(err.code.as_str(), "ownership");
        // Inspected absence (manifest file missing) is still inspected.
        std::fs::remove_file(parent.join(".ws.toml")).unwrap();
        let absent = ManifestObservation::inspect(&parent).unwrap();
        assert!(!absent.is_not_applicable());
        assert!(absent.require_inspected().unwrap().entries().is_empty());
        let _ = std::fs::remove_dir_all(&parent);
    }
}
