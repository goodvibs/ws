//! Removal: one planner/executor for `rm`, `worktree rm`, and
//! `child rm --delete`, structured in strata:
//! - *Plan* — expansion, authorization, and observation: ephemeral
//!   replanning from current disk state on every invocation (there
//!   is no durable journal, retry receipt, or operation identity).
//! - *Verification* — the pre-action gate: per-effect identity,
//!   ownership, and Git checks immediately before mutation.
//! - *Execution* — exhaustive closed-effect dispatch with
//!   centralized completed/pending/uncertain accounting
//!   ([`EffectLedger`]).
//! - *Preview* — projection of the planned effects; a preview is
//!   not an authorization and borrows nothing at execution time.

use crate::config::{load_config, Config};
use crate::context::Context;
use crate::discovery::select_target;
use crate::error::{Candidate, WsError, WsResult};
use crate::git;
use crate::manifest::{self, ChildEntry};
use crate::paths;
use crate::requests::{ChildRmRequest, RmRequest, WorktreeRmRequest};
use crate::types::{
    Child, ChildRmOutcome, ChildRmResult, Effect, EffectKind, Kind, Preview, RemovalOutcome,
    RemovalResult,
};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Identity / protection helpers.

fn removal_key(entry: &Path) -> WsResult<PathBuf> {
    if !entry.is_absolute() {
        return Err(WsError::invalid_path(format!(
            "expected an absolute removal entry without traversal: {}",
            entry.display()
        )));
    }
    for comp in entry.components() {
        let bad = match &comp {
            std::path::Component::ParentDir => true,
            std::path::Component::Normal(s) => {
                let s = s.to_string_lossy();
                s.len() >= 2 && s.chars().all(|c| c == '.')
            }
            _ => false,
        };
        if bad {
            return Err(WsError::invalid_path(format!(
                "expected an absolute removal entry without traversal: {}",
                entry.display()
            )));
        }
    }
    let selected = paths::normalize_lexical(entry);
    paths::check_ancestors(&selected)?;
    let is_real_dir = std::fs::symlink_metadata(&selected)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if is_real_dir {
        return std::fs::canonicalize(&selected)
            .map_err(|e| WsError::io(format!("cannot resolve {}: {e}", selected.display())));
    }
    match selected.parent() {
        Some(parent) => {
            let canon_parent = std::fs::canonicalize(parent)
                .map_err(|e| WsError::io(format!("cannot resolve {}: {e}", parent.display())))?;
            match selected.file_name() {
                Some(name) => Ok(canon_parent.join(name)),
                None => Ok(selected),
            }
        }
        None => Ok(selected),
    }
}

fn protect(ctx: &Context, cfg: &Config, entry: &Path) -> WsResult<()> {
    let link = paths::is_symlink_entry(entry);
    let cwd_check = if link {
        paths::normalize_lexical(&ctx.cwd)
    } else {
        std::fs::canonicalize(&ctx.cwd).unwrap_or_else(|_| paths::normalize_lexical(&ctx.cwd))
    };
    if paths::contains(entry, &cwd_check) {
        return Err(WsError::protected(format!(
            "refusing to remove current directory or ancestor: ({}); retry from outside the workspace",
            entry.display()
        )));
    }
    if !link {
        let mut roots: Vec<PathBuf> = vec![PathBuf::from("/"), ctx.home().to_path_buf()];
        for (_, root) in &cfg.groups {
            roots.push(
                std::fs::canonicalize(root).unwrap_or_else(|_| paths::normalize_lexical(root)),
            );
        }
        for root in &roots {
            if paths::contains(entry, root) {
                return Err(WsError::protected(format!(
                    "refusing to remove protected root ({}) or its ancestor: ({})",
                    root.display(),
                    entry.display()
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Git inspection for removal.

// ---------------------------------------------------------------------------
// Plan construction (expansion, authorization, observation).

#[derive(Debug, Clone)]
struct Node {
    path: PathBuf,
    id: paths::Identity,
    kind: Kind,
    /// Inspected manifest snapshot for real directories; `None`
    /// for symlink nodes (never read through the alias).
    manifest: Option<manifest::Snapshot>,
    edges: Vec<ChildEntry>,
    disposable: bool,
    git: Option<git::CheckoutInspection>,
    deps: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
struct Authorizer {
    parent_key: PathBuf,
    parent_id: paths::Identity,
    snapshot: manifest::Snapshot,
    selected: ChildEntry,
    /// Whether this plan deletes the selected child (so at detach
    /// time the child entry must still be absent). Detach-only
    /// plans leave the child directory in place legitimately.
    expect_child_absent: bool,
}

/// One executable step of a plan, in execution order. Node actions
/// index into [`Plan::nodes`]; implicit edge detaches carry their
/// precomputed keys (computed at build, never re-derived from
/// post-deletion filesystem state). The ledger walks this list with
/// a cursor, and the preview projects the same list to effects.
#[derive(Debug, Clone)]
enum ExecutableAction {
    /// Remove the node at this index from `plan.nodes`.
    Node(usize),
    /// Record an implicit detach: an edge registration of node
    /// `parent` whose entry was not itself a plan node. Parent
    /// removal destroys the registration with the parent manifest,
    /// so execution is accounting only.
    DetachEdge {
        parent: usize,
        entry: PathBuf,
        raw_path: String,
    },
    /// Detach the authorizer's selected registration (final step).
    DetachSelected,
}

struct Plan {
    root_key: PathBuf,
    root_kind: Kind,
    nodes: Vec<Node>,
    authorizer: Option<Authorizer>,
    /// The selected child as observed at build (child plans only;
    /// `None` for whole-workspace plans).
    child_before: Option<Child>,
    /// Config snapshot taken at plan build. Revalidation protects against
    /// this snapshot, never a mid-removal reload: like node identity,
    /// manifest content, and git members, config is fixed when the plan is.
    cfg: Config,
    /// The single execution sequence, built once at plan
    /// finalization. Node indices refer to `nodes` in execution
    /// order (nodes are stored pre-ordered at build).
    actions: Vec<ExecutableAction>,
    /// Planned effects projected from `actions`, computed once at
    /// build and shared by the preview and the ledger.
    planned: Vec<Effect>,
}

/// Ownership-cycle decision over the recursion stack (pure): re-entering
/// a path already being collected is a cycle; the chain renders the loop.
fn cycle_check(stack: &[PathBuf], key: &Path) -> WsResult<()> {
    if stack.contains(&key.to_path_buf()) {
        let mut chain: Vec<String> = stack.iter().map(|p| p.display().to_string()).collect();
        chain.push(key.display().to_string());
        return Err(WsError::ownership(format!(
            "ownership cycle: ({})",
            chain.join(" -> ")
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_node(
    ctx: &Context,
    cfg: &Config,
    key: &Path,
    recursive: bool,
    stack: &mut Vec<PathBuf>,
    known: &mut Vec<Node>,
) -> WsResult<()> {
    cycle_check(stack, key)?;
    if known.iter().any(|n| n.path == key) {
        return Ok(());
    }
    protect(ctx, cfg, key)?;
    let Some(id) = paths::identity_of(key) else {
        return Err(WsError::not_found(format!(
            "workspace directory does not exist: ({})",
            key.display()
        )));
    };
    if id.ty != paths::EntryType::Dir && id.ty != paths::EntryType::Symlink {
        return Err(WsError::not_found(format!(
            "workspace directory does not exist: ({})",
            key.display()
        )));
    }
    let kind = if id.ty == paths::EntryType::Symlink {
        Kind::Symlink
    } else {
        let k = git::classify_checkout(ctx, key)?;
        if !git::dotgit_type_ok(key) {
            return Err(WsError::git_refused(format!(
                "unexpected .git entry at ({})",
                key.display()
            )));
        }
        k
    };
    let snapshot = if kind == Kind::Symlink {
        None
    } else {
        Some(manifest::Snapshot::take(key)?)
    };
    let edges = match &snapshot {
        Some(s) => s.children(ctx)?,
        None => Vec::new(),
    };
    let disposable = snapshot.as_ref().is_some_and(|s| s.disposable());
    if !recursive && !edges.is_empty() {
        return Err(WsError::has_children(
            format!(
                "workspace has {} child registrations; deal with children first or pass --recursive: ({})",
                edges.len(),
                key.display()
            ),
            key.to_string_lossy().into_owned(),
            edges.len(),
        ));
    }
    let git = git::inspect_checkout(ctx, key, kind)?;
    let node = Node {
        path: key.to_path_buf(),
        id,
        kind,
        manifest: snapshot,
        edges,
        disposable,
        git,
        deps: Vec::new(),
    };
    known.push(node);
    stack.push(key.to_path_buf());
    let owned_edges: Vec<ChildEntry> = known
        .iter()
        .find(|n| n.path == key)
        .map(|n| n.edges.iter().filter(|e| e.child.owned).cloned().collect())
        .unwrap_or_default();
    for edge in &owned_edges {
        assert_owned_at(ctx, key, &edge.child)?;
        let ekey = removal_key(&edge.entry)?;
        if paths::entry_exists(&ekey)? {
            collect_node(ctx, cfg, &ekey, recursive, stack, known)?;
        }
    }
    stack.pop();
    Ok(())
}

fn check_references(nodes: &[Node], edges: &[ChildEntry]) -> WsResult<()> {
    for c in edges.iter().filter(|e| !e.child.owned) {
        let dest = PathBuf::from(&c.child.path);
        let dest_is_dir = std::fs::metadata(&dest)
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if dest_is_dir {
            for n in nodes.iter().filter(|n| n.kind != Kind::Symlink) {
                if paths::contains(&n.path, &dest) {
                    return Err(WsError::ownership(format!(
                        "non-owned child would be destroyed: ({}) ({}); move it outside the removal footprint first",
                        c.child.raw_path, dest.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// One discovered workspace entry for nested-workspace protection:
/// the entry spelling selection picked, kept separate from the
/// canonical target it resolved to at enumeration time (`None` when
/// the entry dangles or its target is gone).
struct KnownEntry {
    entry: PathBuf,
    canonical: Option<PathBuf>,
}

/// Canonicalize for enumeration: `NotFound` (dangling) is `None`;
/// any other failure refuses — an entry that cannot be resolved
/// must never be silently treated as harmless.
fn enumeration_canonical(entry: &Path) -> WsResult<Option<PathBuf>> {
    match std::fs::canonicalize(entry) {
        Ok(p) => Ok(Some(p)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(WsError::io(format!(
            "cannot resolve known workspace entry ({}): {e}",
            entry.display()
        ))),
    }
}

/// Fallible removal-specific enumeration of every known workspace
/// entry: direct group entries plus every pin, aliases preserved
/// (never deduped by canonical target). Unlike discovery's lenient
/// enumeration, any enumeration or canonicalization error refuses —
/// callers must not plan a destructive removal over unknown entries.
fn known_workspace_entries(cfg: &Config) -> WsResult<Vec<KnownEntry>> {
    let mut out = Vec::new();
    for (_name, root) in &cfg.groups {
        let rd = match std::fs::read_dir(root) {
            Ok(rd) => rd,
            // An absent group root enumerates no entries.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(WsError::io(format!(
                    "cannot enumerate group root ({}): {e}",
                    root.display()
                )))
            }
        };
        for entry in rd {
            let entry = entry.map_err(|e| {
                WsError::io(format!(
                    "cannot enumerate group root ({}): {e}",
                    root.display()
                ))
            })?;
            let path = entry.path();
            match std::fs::symlink_metadata(&path) {
                Ok(md) => {
                    let ft = md.file_type();
                    if ft.is_dir() || ft.is_symlink() {
                        out.push(KnownEntry {
                            entry: path.clone(),
                            canonical: enumeration_canonical(&path)?,
                        });
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(WsError::io(format!(
                        "cannot inspect known workspace entry ({}): {e}",
                        path.display()
                    )))
                }
            }
        }
    }
    for pin in &cfg.pins {
        // Pins are explicit: a missing pin target is still a known
        // entry by spelling (the spelling containment check below
        // decides), never a skipped enumeration.
        let canonical = match std::fs::symlink_metadata(pin) {
            Ok(_) => enumeration_canonical(pin)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(WsError::io(format!(
                    "cannot inspect pinned workspace entry ({}): {e}",
                    pin.display()
                )))
            }
        };
        out.push(KnownEntry {
            entry: pin.clone(),
            canonical,
        });
    }
    Ok(out)
}

/// Refuse when a known workspace entry lies strictly inside a
/// physical footprint (a node whose effect consumes contents) and is
/// not itself an authorized node. Entry spelling is compared
/// against authorized entry removals and canonical target against
/// physical consumption, independently: an authorized unlink of an
/// alias never authorizes consuming its target, and an alias entry
/// inside a footprint pointing outside consumes nothing protected.
fn forbid_known_entries_in_footprints(cfg: &Config, nodes: &[Node]) -> WsResult<()> {
    let footprints: Vec<&Node> = nodes
        .iter()
        .filter(|n| node_effect(n).kind.consumes_contents())
        .collect();
    if footprints.is_empty() {
        return Ok(());
    }
    let authorized_spellings: std::collections::HashSet<&Path> =
        nodes.iter().map(|n| n.path.as_path()).collect();
    let mut authorized_canonicals: std::collections::HashSet<PathBuf> =
        std::collections::HashSet::new();
    for n in nodes {
        match n.kind {
            Kind::Symlink => {
                if let Ok(c) = std::fs::canonicalize(&n.path) {
                    authorized_canonicals.insert(c);
                }
            }
            _ => {
                authorized_canonicals.insert(n.path.clone());
            }
        }
    }
    for known in known_workspace_entries(cfg)? {
        if authorized_spellings.contains(known.entry.as_path()) {
            continue;
        }
        if let Some(c) = &known.canonical {
            if authorized_canonicals.contains(c) {
                continue;
            }
        }
        for fp in &footprints {
            let inside = match &known.canonical {
                Some(c) => paths::strictly_contains(&fp.path, c),
                None => paths::strictly_contains(&fp.path, &known.entry),
            };
            if inside {
                return Err(WsError::protected(format!(
                    "refusing to remove ({}) containing known workspace entry ({}); remove or unpin it first",
                    fp.path.display(),
                    known.entry.display()
                )));
            }
        }
    }
    Ok(())
}

fn order_nodes(nodes: &mut [Node], force: bool) -> WsResult<Vec<usize>> {
    let mut all_deps: Vec<Vec<usize>> = Vec::new();
    for i in 0..nodes.len() {
        let mut deps: Vec<usize> = Vec::new();
        for j in 0..nodes.len() {
            if i != j
                && paths::contains(&nodes[i].path, &nodes[j].path)
                && nodes[i].path != nodes[j].path
            {
                deps.push(j);
            }
        }
        if nodes[i].kind == Kind::Repo {
            if !force {
                return Err(WsError::git_refused(format!(
                    "refusing to remove git repository without --force: ({})",
                    nodes[i].path.display()
                )));
            }
            let members: Vec<git::WorktreeRegistration> = nodes[i]
                .git
                .as_ref()
                .map(|g| g.members.clone())
                .unwrap_or_default();
            for m in members.iter().filter(|m| m.path != nodes[i].path) {
                let found = nodes.iter().position(|x| {
                    x.kind == Kind::Worktree
                        && x.path == m.path
                        && x.git.as_ref().map(|g| &g.common)
                            == nodes[i].git.as_ref().map(|g| &g.common)
                });
                match found {
                    Some(idx) => {
                        if !deps.contains(&idx) {
                            deps.push(idx);
                        }
                    }
                    None => {
                        return Err(WsError::git_refused(format!(
                            "refusing to remove git repository with active linked worktree outside the plan: ({})",
                            m.path.display()
                        )))
                    }
                }
            }
        }
        all_deps.push(deps);
    }
    let dep_paths: Vec<Vec<PathBuf>> = all_deps
        .iter()
        .map(|deps| deps.iter().map(|&j| nodes[j].path.clone()).collect())
        .collect();
    for (i, node) in nodes.iter_mut().enumerate() {
        node.deps = dep_paths[i].clone();
    }
    let mut done: Vec<usize> = Vec::new();
    let mut ordered: Vec<usize> = Vec::new();
    let mut remaining: Vec<usize> = (0..nodes.len()).collect();
    while !remaining.is_empty() {
        let ready: Vec<usize> = remaining
            .iter()
            .cloned()
            .filter(|&i| all_deps[i].iter().all(|d| done.contains(d)))
            .collect();
        if ready.is_empty() {
            let paths: Vec<String> = remaining
                .iter()
                .map(|&i| nodes[i].path.display().to_string())
                .collect();
            return Err(WsError::ownership(format!(
                "unsatisfiable removal dependency cycle: ({})",
                paths.join(", ")
            )));
        }
        for &i in &ready {
            ordered.push(i);
            done.push(i);
        }
        remaining.retain(|i| !ready.contains(i));
    }
    Ok(ordered)
}

struct SelectedChild {
    entry: ChildEntry,
    snapshot: manifest::Snapshot,
}

fn find_child(
    ctx: &Context,
    parent_canonical: &Path,
    reference: &str,
    hint_entry: Option<&Path>,
    hint_canonical: Option<&Path>,
) -> WsResult<SelectedChild> {
    let snapshot = manifest::Snapshot::take(parent_canonical)?;
    if snapshot.entries().is_empty() {
        return Err(WsError::not_found(format!(
            "workspace has no children: ({})",
            parent_canonical.display()
        )));
    }
    if reference.trim().is_empty() {
        return Err(WsError::invalid_path("child reference must not be empty"));
    }
    let records: Vec<ChildEntry> = snapshot.children(ctx)?;
    let ref_entry = manifest::child_entry_path(parent_canonical, ctx.home(), reference);
    let ref_canonical = std::fs::canonicalize(&ref_entry)
        .ok()
        .or_else(|| hint_canonical.map(|p| p.to_path_buf()));
    let tiers: Vec<Vec<usize>> = vec![
        records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.child.raw_path == reference)
            .map(|(i, _)| i)
            .collect(),
        records
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.entry == ref_entry
                    || hint_entry
                        .map(|h| r.entry == paths::normalize_lexical(h))
                        .unwrap_or(false)
            })
            .map(|(i, _)| i)
            .collect(),
        records
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let base = r
                    .entry
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ref_canonical
                    .as_ref()
                    .map(|c| r.child.path == c.to_string_lossy())
                    .unwrap_or(false)
                    || r.child.name == reference
                    || base == reference
            })
            .map(|(i, _)| i)
            .collect(),
    ];
    for tier in &tiers {
        if tier.len() == 1 {
            let rec = records[tier[0]].clone();
            return Ok(SelectedChild {
                entry: rec,
                snapshot,
            });
        }
        if tier.len() > 1 {
            let candidates: Vec<Candidate> = tier
                .iter()
                .map(|&i| Candidate::child_path(records[i].child.path.clone()))
                .collect();
            let names: Vec<String> = tier
                .iter()
                .map(|&i| records[i].child.path.clone())
                .collect();
            return Err(WsError::ambiguous(
                format!(
                    "ambiguous child reference '{reference}': ({})",
                    names.join(", ")
                ),
                candidates,
            ));
        }
    }
    Err(WsError::not_found(format!(
        "child not found in ({}): ({reference})",
        parent_canonical.display()
    )))
}

fn build_child_plan(
    ctx: &Context,
    cfg: &Config,
    parent_target: Option<&str>,
    reference: &str,
    delete: bool,
    force: bool,
) -> WsResult<Plan> {
    let parent_sel = select_target(ctx, cfg, parent_target, false)?;
    let parent_entry = parent_sel.entry.clone();
    let parent_canonical = parent_sel.canonical_required()?;
    if delete && paths::is_symlink_entry(parent_entry.as_path()) {
        return Err(WsError::invalid_path(format!(
            "parent must be a real workspace directory: ({}); use the real path",
            parent_entry
        )));
    }
    let hint = select_target(ctx, cfg, Some(reference), true).ok();
    let hint_entry = hint.as_ref().map(|h| h.entry.to_path_buf());
    let hint_canonical = hint
        .as_ref()
        .and_then(|h| h.canonical.clone())
        .map(|c| c.into_path());
    let selected = find_child(
        ctx,
        parent_canonical.as_path(),
        reference,
        hint_entry.as_deref(),
        hint_canonical.as_deref(),
    )?;
    let child_before = selected.entry.child.clone();
    // The authorizer anchor, computed once for every branch: the
    // real parent path. Delete plans anchor at the canonical parent
    // identity; detach-only plans anchor identically.
    let parent_key = if delete {
        removal_key(parent_entry.as_path()).unwrap_or_else(|_| parent_canonical.to_path_buf())
    } else {
        parent_canonical.to_path_buf()
    };
    let parent_id = paths::identity_of(&parent_key).ok_or_else(|| {
        WsError::not_found(format!(
            "parent workspace directory does not exist: ({})",
            parent_key.display()
        ))
    })?;
    let authorizer = Authorizer {
        parent_key,
        parent_id,
        snapshot: selected.snapshot.clone(),
        selected: selected.entry.clone(),
        expect_child_absent: delete,
    };
    if !delete {
        return Ok(finalize_plan(
            cfg,
            selected.entry.entry.clone(),
            child_before.kind,
            Vec::new(),
            Some(authorizer),
            Some(child_before),
        ));
    }
    if !child_before.owned {
        return Err(WsError::ownership(format!(
            "refusing to delete non-owned child: ({})",
            child_before.path
        )));
    }
    manifest::assert_owned(ctx.home(), &parent_entry, &parent_canonical, &child_before)?;
    let entry_key = removal_key(&selected.entry.entry)?;
    let present = paths::entry_exists(&entry_key)?;
    let (nodes, gated) = if present {
        let mut nodes: Vec<Node> = Vec::new();
        collect_node(ctx, cfg, &entry_key, false, &mut Vec::new(), &mut nodes)?;
        let order = order_nodes(&mut nodes, force)?;
        let ordered: Vec<Node> = order.iter().map(|&i| nodes[i].clone()).collect();
        (ordered, true)
    } else {
        (Vec::new(), false)
    };
    let plan = finalize_plan(
        cfg,
        entry_key,
        child_before.kind,
        nodes,
        Some(authorizer),
        Some(child_before),
    );
    if gated {
        forbid_known_entries_in_footprints(&plan.cfg, &plan.nodes)?;
        gate(ctx, &plan, &[], force, GateOrder::RevalidateFirst, None)?;
    }
    Ok(plan)
}

fn build_rm_plan(
    ctx: &Context,
    cfg: &Config,
    target: Option<&str>,
    recursive: bool,
    force: bool,
    worktree_only: bool,
) -> WsResult<Plan> {
    let sel = select_target(ctx, cfg, target, true)?;
    let root_key = removal_key(sel.entry.as_path())?;
    if worktree_only && paths::is_symlink_entry(&root_key) {
        return Err(WsError::protected(format!(
            "refusing worktree removal through a symlink; use the real path: ({})",
            root_key.display()
        )));
    }
    if !paths::entry_exists(&root_key)? {
        return Err(WsError::not_found(format!(
            "workspace directory does not exist: ({})",
            root_key.display()
        )));
    }
    let mut nodes: Vec<Node> = Vec::new();
    collect_node(ctx, cfg, &root_key, recursive, &mut Vec::new(), &mut nodes)?;
    let root_kind = nodes
        .iter()
        .find(|n| n.path == root_key)
        .map(|n| n.kind)
        .unwrap_or(Kind::Default);
    if worktree_only && root_kind != Kind::Worktree {
        return Err(WsError::git_refused(format!(
            "refusing to remove (not a linked git worktree): ({})",
            root_key.display()
        )));
    }
    let order = order_nodes(&mut nodes, force)?;
    let ordered: Vec<Node> = order.iter().map(|&i| nodes[i].clone()).collect();
    let plan = finalize_plan(cfg, root_key.clone(), root_kind, ordered, None, None);
    forbid_known_entries_in_footprints(&plan.cfg, &plan.nodes)?;
    gate(ctx, &plan, &[], force, GateOrder::RevalidateFirst, None)?;
    Ok(plan)
}

// ---------------------------------------------------------------------------
// Verification: the pre-action gate.

/// Ownership assertion at a removal key. The key comes from
/// `removal_key`, which canonicalizes spellings that exist at plan
/// time, so one path honestly plays both typed roles here; the
/// canonical role remains a time-bound observation (revalidate
/// re-checks identity and manifest currency before every action).
fn assert_owned_at(ctx: &Context, key: &Path, child: &crate::types::Child) -> WsResult<()> {
    manifest::assert_owned(
        ctx.home(),
        &paths::EntryPath::new(key.to_path_buf()),
        &paths::CanonicalPath::new(key.to_path_buf()),
        child,
    )
}

fn revalidate(ctx: &Context, plan: &Plan, done: &[PathBuf]) -> WsResult<()> {
    if let Some(auth) = &plan.authorizer {
        paths::check_ancestors(&auth.parent_key)?;
        paths::writable_dir(&auth.parent_key)?;
        if paths::identity_of(&auth.parent_key).as_ref() != Some(&auth.parent_id)
            || !auth.snapshot.is_current()
        {
            return Err(WsError::stale(format!(
                "parent or registration changed during removal: ({})",
                auth.parent_key.display()
            )));
        }
        if !plan.nodes.is_empty() {
            assert_owned_at(ctx, &auth.parent_key, &auth.selected.child)?;
        }
        let fresh = auth.snapshot.children(ctx)?;
        check_references(&plan.nodes, &fresh)?;
    }
    for node in &plan.nodes {
        paths::check_ancestors(&node.path)?;
        if done.contains(&node.path) {
            if paths::entry_exists(&node.path)? {
                return Err(WsError::stale(format!(
                    "removed entry was replaced: ({})",
                    node.path.display()
                )));
            }
            continue;
        }
        protect(ctx, &plan.cfg, &node.path)?;
        if paths::identity_of(&node.path).as_ref() != Some(&node.id) {
            return Err(WsError::stale(format!(
                "removal target changed: ({})",
                node.path.display()
            )));
        }
        if node.kind == Kind::Symlink {
            continue;
        }
        let Some(snapshot) = &node.manifest else {
            continue;
        };
        if !snapshot.is_current() {
            return Err(WsError::stale(format!(
                "manifest changed during removal: ({})",
                node.path.display()
            )));
        }
        let fresh_edges = snapshot.children(ctx)?;
        check_references(&plan.nodes, &fresh_edges)?;
        for edge in fresh_edges.iter().filter(|e| e.child.owned) {
            let ekey = removal_key(&edge.entry)?;
            if done.contains(&ekey) {
                continue;
            }
            let spent_link = !done.is_empty()
                && paths::is_symlink_entry(&ekey)
                && std::fs::canonicalize(&ekey).is_err();
            if !spent_link {
                assert_owned_at(ctx, &node.path, &edge.child)?;
            }
            if paths::entry_exists(&ekey)? && !plan.nodes.iter().any(|n| n.path == ekey) {
                return Err(WsError::stale(format!(
                    "missing child appeared during removal: ({})",
                    ekey.display()
                )));
            }
        }
    }
    Ok(())
}

fn covered(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| paths::contains(r, path))
}

/// Refuse dirty worktrees (without `--force`), allowing untracked entries
/// only inside planned child actions, and protecting tracked files that a
/// child action would dirty. Returns whether the disposable manifest must
/// be moved aside for Git's own final check.
fn check_clean(ctx: &Context, dir: &Path, roots: &[PathBuf], disposable: bool) -> WsResult<bool> {
    for tracked in git::tracked_files(ctx, dir)? {
        if tracked.is_submodule() {
            return Err(WsError::git_refused(format!(
                "worktree contains a submodule; use --force: ({})",
                dir.display()
            )));
        }
        if covered(&tracked.path, roots) {
            return Err(WsError::git_refused(format!(
                "child removal would dirty tracked files in worktree: ({})",
                dir.display()
            )));
        }
    }
    let mut move_manifest = false;
    for entry in git::porcelain_status(ctx, dir)? {
        if entry.is_untracked() && entry.path == ".ws.toml" && disposable {
            move_manifest = true;
        } else if !(entry.is_untracked() && covered(&dir.join(&entry.path), roots)) {
            return Err(WsError::git_refused(format!(
                "refusing to remove dirty worktree without --force: ({}) ({})",
                dir.display(),
                entry.row()
            )));
        }
    }
    Ok(move_manifest)
}

fn check_action(ctx: &Context, node: &Node, done: &[PathBuf], force: bool) -> WsResult<bool> {
    if let Some(parent) = node.path.parent() {
        paths::writable_dir(parent)?;
    }
    if node.kind == Kind::Symlink {
        return Ok(false);
    }
    let now_kind = git::classify_checkout(ctx, &node.path)?;
    if now_kind != node.kind || !git::dotgit_type_ok(&node.path) {
        return Err(WsError::stale(format!(
            "workspace kind changed: ({})",
            node.path.display()
        )));
    }
    if let Some(stored) = &node.git {
        let fresh = git::inspect_checkout(ctx, &node.path, node.kind)?.ok_or_else(|| {
            WsError::stale(format!(
                "Git inspection vanished: ({})",
                node.path.display()
            ))
        })?;
        let expected: Vec<_> = stored
            .members
            .iter()
            .filter(|m| !done.contains(&m.path))
            .cloned()
            .collect();
        if fresh.common != stored.common
            || fresh.admin != stored.admin
            || !git::same_registrations(&fresh.members, &expected)
        {
            return Err(WsError::stale(format!(
                "Git worktree registration changed: ({})",
                node.path.display()
            )));
        }
        if node.kind == Kind::Worktree {
            if let Some(admin_parent) = fresh.admin.parent() {
                paths::writable_dir(admin_parent)?;
            }
        }
    }
    if node.kind == Kind::Worktree && !force {
        return check_clean(ctx, &node.path, &node.deps, node.disposable);
    }
    Ok(false)
}

/// Which half of the pre-action gate runs first. The order differs by
/// phase and is preserved deliberately: at plan build the whole plan
/// is revalidated before any per-action check; at execution the
/// imminent action is checked before the whole-plan revalidation.
#[derive(Debug, Clone, Copy, PartialEq)]
enum GateOrder {
    RevalidateFirst,
    CheckFirst,
}

/// The unified pre-action gate: per-action checks ([`check_action`])
/// and whole-plan revalidation ([`revalidate`]) behind one ordering
/// policy. `only` restricts the check half to one node (execution,
/// where a later node's failure must not abort the pass before
/// earlier actions run); `None` checks every node (build). Returns
/// each node's disposable-manifest verdict from the check half,
/// aligned with `plan.nodes`. The check half performs at most one
/// fresh `inspect_checkout` per checked node per pass; the plan's
/// stored build-time inspection is only the comparison baseline,
/// never reused as current state.
fn gate(
    ctx: &Context,
    plan: &Plan,
    done: &[PathBuf],
    force: bool,
    order: GateOrder,
    only: Option<usize>,
) -> WsResult<Vec<bool>> {
    let mut disposable = vec![false; plan.nodes.len()];
    let check_half = |disposable: &mut Vec<bool>| -> WsResult<()> {
        for (i, node) in plan.nodes.iter().enumerate() {
            if only.is_some_and(|o| o != i) {
                continue;
            }
            disposable[i] = check_action(ctx, node, done, force)?;
        }
        Ok(())
    };
    match order {
        GateOrder::RevalidateFirst => {
            revalidate(ctx, plan, done)?;
            check_half(&mut disposable)?;
        }
        GateOrder::CheckFirst => {
            check_half(&mut disposable)?;
            revalidate(ctx, plan, done)?;
        }
    }
    Ok(disposable)
}

// ---------------------------------------------------------------------------
// Execution: closed-effect dispatch with centralized accounting.

/// The diagnostic for a failed `git worktree remove` that had staged
/// the disposable manifest aside: it must say where the manifest
/// actually is — restored in place, or still held aside.
fn hold_failure_message(dir: &Path, failure: &str, hold_dir: &Path, restored: bool) -> String {
    if restored {
        format!(
            "git worktree remove failed for ({}): {failure}; original manifest restored",
            dir.display()
        )
    } else {
        format!(
            "git worktree remove failed for ({}): {failure}; original manifest preserved in ({})",
            dir.display(),
            hold_dir.display()
        )
    }
}

fn git_worktree_remove(
    ctx: &Context,
    dir: &Path,
    common: &Path,
    dir_id: &paths::Identity,
    move_manifest: bool,
    force: bool,
) -> WsResult<()> {
    let manifest_file = dir.join(".ws.toml");
    let mut hold: Option<PathBuf> = None;
    if move_manifest {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let hold_dir = dir
            .parent()
            .unwrap_or(Path::new("/"))
            .join(format!(".ws-manifest-{}-{n}", std::process::id()));
        std::fs::create_dir(&hold_dir)
            .map_err(|e| WsError::io(format!("could not stage manifest aside: {e}")))?;
        std::fs::rename(&manifest_file, hold_dir.join(".ws.toml")).map_err(|e| {
            let _ = std::fs::remove_dir(&hold_dir);
            WsError::io(format!("could not stage manifest aside: {e}"))
        })?;
        hold = Some(hold_dir);
    }
    if let Err(failure) = git::remove_registered_worktree(ctx, common, dir, force) {
        if let Some(hold_dir) = &hold {
            // An inspection error counts against both checks: only a
            // verified-absent manifest slot may be restored into,
            // and only its verified restoration releases the hold.
            let original_ok = paths::check_ancestors(dir).is_ok()
                && paths::identity_of(dir).as_ref() == Some(dir_id)
                && matches!(paths::entry_exists(&manifest_file), Ok(false));
            let mut restored = false;
            if original_ok {
                let _ = std::fs::rename(hold_dir.join(".ws.toml"), &manifest_file);
                restored = matches!(paths::entry_exists(&manifest_file), Ok(true));
                if matches!(paths::entry_exists(&manifest_file), Ok(false)) {
                    let _ = std::fs::remove_dir(hold_dir);
                }
            }
            return Err(WsError::git_failed(hold_failure_message(
                dir, &failure, hold_dir, restored,
            )));
        }
        return Err(WsError::git_failed(format!(
            "git worktree remove failed for ({}): {failure}",
            dir.display()
        )));
    }
    if let Some(hold_dir) = hold {
        let _ = std::fs::remove_file(hold_dir.join(".ws.toml"));
        let _ = std::fs::remove_dir(&hold_dir);
    }
    Ok(())
}

fn detach_selected(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    auth: &Authorizer,
) -> Result<(), manifest::StagedFailure> {
    let parent_key = auth.parent_key.clone();
    let parent_id = auth.parent_id.clone();
    let selected = auth.selected.clone();
    let expect_absent = auth.expect_child_absent;
    manifest::detach_registration_staged(
        ctx,
        guard,
        &auth.snapshot,
        &selected.child.raw_path.clone(),
        move || {
            // Detach revalidation, under the manifest lock (the
            // staged update has already verified the manifest bytes
            // still equal the authorizer snapshot): the parent
            // directory identity is unchanged, the selected
            // registration is intact and still resolves to the same
            // child, and a child this plan deleted has not
            // reappeared. Any failure refuses the detach — it is
            // never a silent proceed.
            if paths::identity_of(&parent_key).as_ref() != Some(&parent_id) {
                return Err(WsError::stale(format!(
                    "parent workspace changed during removal; detach refused: ({})",
                    parent_key.display()
                )));
            }
            let fresh = manifest::Snapshot::take(&parent_key)?;
            let intact = fresh.children(ctx)?.iter().any(|e| {
                e.child.raw_path == selected.child.raw_path
                    && e.child.owned == selected.child.owned
                    && e.child.path == selected.child.path
            });
            if !intact {
                return Err(WsError::stale(format!(
                    "selected child registration changed during removal; detach refused: ({})",
                    selected.child.raw_path
                )));
            }
            if expect_absent {
                let entry_key = removal_key(&selected.entry)?;
                if paths::entry_exists(&entry_key)? {
                    return Err(WsError::stale(format!(
                        "removed child reappeared during removal; detach refused: ({})",
                        entry_key.display()
                    )));
                }
            }
            Ok(())
        },
    )
}

/// Centralized partial-failure accounting for one execution pass.
///
/// Every stop path in [`execute_plan`] funnels through here, so the
/// completed/pending/uncertain classification exists in exactly one
/// place: `completed` is what the ledger recorded as it happened,
/// `pending` is the planned tail that never ran (including a
/// refused current effect), and `uncertain` names the effect that
/// was attempted but could not be verified complete. Nothing here
/// persists — the ledger lives and dies with the call (no journal,
/// receipt, or token).
struct EffectLedger<'a> {
    planned: &'a [Effect],
    completed: Vec<Effect>,
    /// Cursor into `planned`: the action currently being attempted
    /// (advanced by `record` after each confirmed effect).
    cursor: usize,
}

impl<'a> EffectLedger<'a> {
    fn new(planned: &'a [Effect]) -> Self {
        EffectLedger {
            planned,
            completed: Vec::new(),
            cursor: 0,
        }
    }

    fn record(&mut self, effect: Effect) {
        self.completed.push(effect);
        self.cursor += 1;
    }

    fn is_empty(&self) -> bool {
        self.completed.is_empty()
    }

    /// The current (cursor) effect was attempted and failed (or
    /// could not be verified): it is `uncertain`, everything after
    /// it is pending, and prior effects stand completed.
    fn fail_node(&self, cause: WsError) -> WsError {
        let effect = &self.planned[self.cursor];
        let pending: Vec<Effect> = self.planned.iter().skip(self.cursor + 1).cloned().collect();
        let message = format!(
            "removal stopped: {}; completed: {}; pending: {}",
            cause.message,
            effect_paths(&self.completed),
            effect_paths(&pending)
        );
        WsError::partial_with_message(
            cause,
            message,
            self.completed.clone(),
            pending,
            Some(effect.clone()),
        )
    }

    /// The current effect was refused before any attempt (stale,
    /// lock, validation): it returns to `pending` and nothing is
    /// uncertain. When nothing has completed either, the plain
    /// original error surfaces unwrapped.
    fn fail_refused(&self, cause: WsError) -> WsError {
        if self.is_empty() {
            return cause;
        }
        let pending: Vec<Effect> = self.planned.iter().skip(self.cursor).cloned().collect();
        let message = format!(
            "removal stopped: {}; completed: {}; pending: {}",
            cause.message,
            effect_paths(&self.completed),
            effect_paths(&pending)
        );
        WsError::partial_with_message(cause, message, self.completed.clone(), pending, None)
    }

    /// The detach publish was attempted but could not be verified:
    /// the detach itself is uncertain (it may have landed), and
    /// retrying the detach is the recovery.
    fn fail_detach(&self, auth: &Authorizer, detach_effect: &Effect, cause: WsError) -> WsError {
        let wrapped = WsError::with_details(
            cause.code,
            format!(
                "registration could not be detached: ({}); retry the detach: {}",
                auth.selected.child.raw_path, cause.message
            ),
            cause.details.clone(),
        );
        let message = format!(
            "registration could not be detached: ({}); retry: {}",
            auth.selected.child.raw_path,
            effect_paths(&self.completed)
        );
        WsError::partial_with_message(
            wrapped,
            message,
            self.completed.clone(),
            Vec::new(),
            Some(detach_effect.clone()),
        )
    }

    fn into_effects(self) -> Vec<Effect> {
        self.completed
    }
}

fn effect_paths(effects: &[Effect]) -> String {
    let paths: Vec<String> = effects.iter().map(|e| e.path.clone()).collect();
    format!("[{}]", paths.join(", "))
}

/// Execute one node's physical effect, dispatched exhaustively on
/// the closed [`EffectKind`] of its planned effect (not on the
/// node's cached kind): a new effect kind must be classified here
/// deliberately. `DetachChild` is never a node effect — detaches run
/// through [`detach_selected`] — so it is an internal error.
fn execute_effect(ctx: &Context, node: &Node, disposable: bool, force: bool) -> WsResult<()> {
    match node_effect(node).kind {
        EffectKind::RemoveWorktree => {
            let common = node
                .git
                .as_ref()
                .map(|g| g.common.clone())
                .unwrap_or_default();
            git_worktree_remove(ctx, &node.path, &common, &node.id, disposable, force)
        }
        EffectKind::UnlinkAlias => std::fs::remove_file(&node.path).map_err(WsError::from),
        EffectKind::RemoveDir => std::fs::remove_dir_all(&node.path).map_err(WsError::from),
        EffectKind::DetachChild => Err(WsError::io(format!(
            "internal error: detach is not a node effect: ({})",
            node.path.display()
        ))),
    }
}

fn execute_plan(
    ctx: &Context,
    guard: &crate::locking::WriterGuard,
    plan: &Plan,
    force: bool,
) -> WsResult<Vec<Effect>> {
    let mut ledger = EffectLedger::new(&plan.planned);
    let mut done: Vec<PathBuf> = Vec::new();
    for action in &plan.actions {
        match action {
            ExecutableAction::Node(idx) => {
                let node = &plan.nodes[*idx];
                // Verification immediately before mutation: the imminent
                // node's checks run first, then whole-plan revalidation
                // (GateOrder::CheckFirst), both against fresh disk state.
                let disposable =
                    match gate(ctx, plan, &done, force, GateOrder::CheckFirst, Some(*idx)) {
                        Ok(disposables) => disposables[*idx],
                        Err(e) => return Err(ledger.fail_node(e)),
                    };
                if let Err(e) = execute_effect(ctx, node, disposable, force) {
                    return Err(ledger.fail_node(e));
                }
                // Postcondition: only verified absence confirms the
                // effect. A remaining entry — or an inspection
                // failure that cannot prove absence — is uncertain.
                match paths::entry_exists(&node.path) {
                    Ok(false) => {}
                    Ok(true) => {
                        return Err(ledger.fail_node(WsError::io(format!(
                            "entry remains after removal: ({})",
                            node.path.display()
                        ))));
                    }
                    Err(e) => return Err(ledger.fail_node(e)),
                }
                ledger.record(node_effect(node));
                done.push(node.path.clone());
            }
            ExecutableAction::DetachEdge { .. } => {
                // Parent removal destroyed the registration with the
                // parent manifest; recording is the whole effect.
                ledger.record(action_effect(action, &plan.nodes, plan.authorizer.as_ref()));
            }
            ExecutableAction::DetachSelected => {
                let auth = plan
                    .authorizer
                    .as_ref()
                    .expect("DetachSelected action implies an authorizer");
                let detach_effect = action_effect(action, &plan.nodes, Some(auth));
                match detach_selected(ctx, guard, auth) {
                    Ok(()) => ledger.record(detach_effect),
                    Err(failure) => {
                        return Err(match failure.stage {
                            manifest::MutationStage::Refused => ledger.fail_refused(failure.error),
                            manifest::MutationStage::Uncertain => {
                                ledger.fail_detach(auth, &detach_effect, failure.error)
                            }
                        });
                    }
                }
            }
        }
    }
    Ok(ledger.into_effects())
}

// ---------------------------------------------------------------------------
// Preview projection (a preview authorizes nothing).

fn node_effect(node: &Node) -> Effect {
    match node.kind {
        Kind::Worktree => Effect::new(
            EffectKind::RemoveWorktree,
            node.path.to_string_lossy().into_owned(),
        ),
        Kind::Symlink => Effect::new(
            EffectKind::UnlinkAlias,
            node.path.to_string_lossy().into_owned(),
        ),
        _ => Effect::new(
            EffectKind::RemoveDir,
            node.path.to_string_lossy().into_owned(),
        ),
    }
}

fn preview_of(plan: &Plan) -> Preview {
    let actions = plan.planned.clone();
    let consumes = actions.iter().any(|e| e.kind.consumes_contents());
    Preview {
        target: plan.root_key.to_string_lossy().into_owned(),
        actions,
        consumes_contents: consumes,
    }
}

/// The canonical removal key of one edge entry.
fn edge_key(edge: &ChildEntry) -> PathBuf {
    removal_key(&edge.entry).unwrap_or_else(|_| edge.entry.clone())
}

/// Build the single execution sequence for a plan whose nodes are
/// already in execution order: each node action, followed by the
/// implicit detach of each of its edges that is not itself a node,
/// then the authorizer detach. Edge keys are computed here, at
/// build, never from post-deletion filesystem state.
fn build_actions(nodes: &[Node], authorizer: Option<&Authorizer>) -> Vec<ExecutableAction> {
    let node_paths: Vec<PathBuf> = nodes.iter().map(|n| n.path.clone()).collect();
    let mut out = Vec::new();
    for (idx, node) in nodes.iter().enumerate() {
        out.push(ExecutableAction::Node(idx));
        for edge in &node.edges {
            if !node_paths.contains(&edge_key(edge)) {
                out.push(ExecutableAction::DetachEdge {
                    parent: idx,
                    entry: edge.entry.clone(),
                    raw_path: edge.child.raw_path.clone(),
                });
            }
        }
    }
    if authorizer.is_some() {
        out.push(ExecutableAction::DetachSelected);
    }
    out
}

/// Project one action to its wire effect.
fn action_effect(
    action: &ExecutableAction,
    nodes: &[Node],
    authorizer: Option<&Authorizer>,
) -> Effect {
    match action {
        ExecutableAction::Node(idx) => node_effect(&nodes[*idx]),
        ExecutableAction::DetachEdge {
            parent,
            entry,
            raw_path,
        } => Effect::detach(
            entry.to_string_lossy().into_owned(),
            nodes[*parent].path.to_string_lossy().into_owned(),
            raw_path.clone(),
        ),
        ExecutableAction::DetachSelected => {
            let auth = authorizer.expect("DetachSelected action implies an authorizer");
            Effect::detach(
                auth.selected.entry.to_string_lossy().into_owned(),
                auth.parent_key.to_string_lossy().into_owned(),
                auth.selected.child.raw_path.clone(),
            )
        }
    }
}

/// The one plan finalizer: build the execution sequence and its
/// effect projection once, after nodes are ordered and the
/// authorizer (if any) is anchored.
fn finalize_plan(
    cfg: &Config,
    root_key: PathBuf,
    root_kind: Kind,
    nodes: Vec<Node>,
    authorizer: Option<Authorizer>,
    child_before: Option<Child>,
) -> Plan {
    let actions = build_actions(&nodes, authorizer.as_ref());
    let planned = actions
        .iter()
        .map(|a| action_effect(a, &nodes, authorizer.as_ref()))
        .collect();
    Plan {
        cfg: cfg.clone(),
        root_key,
        root_kind,
        nodes,
        authorizer,
        child_before,
        actions,
        planned,
    }
}

fn summaries(plan: &Plan, effects: &[Effect]) -> (Vec<String>, Vec<String>) {
    let root_node = plan.nodes.iter().find(|n| n.path == plan.root_key);
    let removed_node_paths: Vec<PathBuf> = effects
        .iter()
        .filter(|e| e.kind.removes_entry())
        .map(|e| PathBuf::from(&e.path))
        .collect();
    match root_node {
        Some(node) => {
            let mut removed_children = Vec::new();
            let mut detached_children = Vec::new();
            for edge in &node.edges {
                let ekey = edge_key(edge);
                if removed_node_paths.contains(&ekey) {
                    removed_children.push(edge.entry.to_string_lossy().into_owned());
                } else {
                    detached_children.push(edge.entry.to_string_lossy().into_owned());
                }
            }
            (removed_children, detached_children)
        }
        None => (Vec::new(), Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// Public operations.

enum RanPlan {
    Preview(Plan),
    Done(Plan, Vec<Effect>),
}

/// The one removal invocation shape: build (which preflights), preview
/// unlocked for `--dry-run`, otherwise take the writer lock, rebuild
/// the plan under it, and execute exactly once.
fn run_plan(
    ctx: &Context,
    dry_run: bool,
    force: bool,
    build: impl Fn() -> WsResult<Plan>,
) -> WsResult<RanPlan> {
    let plan = build()?;
    if dry_run {
        return Ok(RanPlan::Preview(plan));
    }
    let guard = crate::locking::acquire_writer(ctx)?;
    let plan = build()?;
    let effects = execute_plan(ctx, &guard, &plan, force)?;
    Ok(RanPlan::Done(plan, effects))
}

pub fn remove_workspace(ctx: &Context, args: &RmRequest) -> WsResult<RemovalOutcome> {
    // Unlike other commands, `rm` never defaults its target to PWD:
    // removing the ambient workspace implicitly would be destructive.
    let Some(target) = args.target.as_deref() else {
        return Err(WsError::usage("rm requires a target; name it explicitly"));
    };
    let cfg = load_config(ctx)?;
    let target = Some(target);
    let build = || build_rm_plan(ctx, &cfg, target, args.recursive, args.force, false);
    match run_plan(ctx, args.dry_run, args.force, build)? {
        RanPlan::Preview(plan) => Ok(RemovalOutcome::Preview(preview_of(&plan))),
        RanPlan::Done(plan, effects) => {
            let (removed_children, detached_children) = summaries(&plan, &effects);
            Ok(RemovalOutcome::Done(RemovalResult {
                path: plan.root_key.to_string_lossy().into_owned(),
                kind: plan.root_kind,
                removed: true,
                removed_children,
                detached_children,
                effects,
            }))
        }
    }
}

pub fn worktree_remove(ctx: &Context, args: &WorktreeRmRequest) -> WsResult<RemovalOutcome> {
    let cfg = load_config(ctx)?;
    let target = args.target.as_deref();
    let build = || build_rm_plan(ctx, &cfg, target, false, args.force, true);
    match run_plan(ctx, args.dry_run, args.force, build)? {
        RanPlan::Preview(plan) => Ok(RemovalOutcome::Preview(preview_of(&plan))),
        RanPlan::Done(plan, effects) => {
            let (removed_children, detached_children) = summaries(&plan, &effects);
            Ok(RemovalOutcome::Done(RemovalResult {
                path: plan.root_key.to_string_lossy().into_owned(),
                kind: plan.root_kind,
                removed: true,
                removed_children,
                detached_children,
                effects,
            }))
        }
    }
}

pub fn child_remove(ctx: &Context, args: &ChildRmRequest) -> WsResult<ChildRmOutcome> {
    let cfg = load_config(ctx)?;
    let parent_target = args.parent.as_deref();
    let reference = args.target.as_str();
    let build = || build_child_plan(ctx, &cfg, parent_target, reference, args.delete, args.force);
    match run_plan(ctx, args.dry_run, args.force, build)? {
        RanPlan::Preview(plan) => Ok(ChildRmOutcome::Preview(preview_of(&plan))),
        // Detach-only plans have no nodes; execute_plan handles the authorizer.
        RanPlan::Done(plan, effects) => {
            let deleted = args.delete && !plan.nodes.is_empty();
            Ok(ChildRmOutcome::Done(ChildRmResult {
                // Child plans always carry the selected child as
                // observed at build; never fabricate an empty one.
                child: plan
                    .child_before
                    .clone()
                    .expect("child removal plan carries its selected child"),
                deleted,
                effects,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct GateFixture {
        root: PathBuf,
        ctx: Context,
        node_dir: PathBuf,
    }

    #[test]
    fn remove_workspace_rejects_missing_target() {
        let f = fixture();
        let args = RmRequest {
            target: None,
            recursive: false,
            force: false,
            dry_run: false,
        };
        let e = remove_workspace(&f.ctx, &args).unwrap_err();
        assert_eq!(e.message, "rm requires a target; name it explicitly");
        assert_eq!(e.code.as_str(), "usage");
    }

    fn fixture() -> GateFixture {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("ws-removal-gate-test-{}-{n}", std::process::id()));
        let home = root.join("home");
        let cwd = root.join("cwd");
        let node_dir = root.join("ws1");
        for d in [&home, &cwd, &node_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let root = std::fs::canonicalize(&root).unwrap();
        let ctx = Context::from_env_pairs(
            root.join("cwd"),
            [(
                "HOME".to_string(),
                root.join("home").to_string_lossy().into_owned(),
            )],
        );
        GateFixture {
            root: root.clone(),
            ctx,
            node_dir: root.join("ws1"),
        }
    }

    fn node_at(dir: &Path, kind: Kind, manifest: Option<manifest::Snapshot>) -> Node {
        Node {
            path: dir.to_path_buf(),
            id: paths::identity_of(dir).unwrap(),
            kind,
            manifest,
            edges: Vec::new(),
            disposable: false,
            git: None,
            deps: Vec::new(),
        }
    }

    fn plan_with(nodes: Vec<Node>) -> Plan {
        let actions = build_actions(&nodes, None);
        let planned = actions
            .iter()
            .map(|a| action_effect(a, &nodes, None))
            .collect();
        Plan {
            cfg: Config::default(),
            root_key: nodes.first().map(|n| n.path.clone()).unwrap_or_default(),
            root_kind: Kind::Default,
            nodes,
            authorizer: None,
            child_before: None,
            actions,
            planned,
        }
    }

    fn clean_snapshot(dir: &Path) -> Option<manifest::Snapshot> {
        // Inspected-absent at call time; tests then write a manifest
        // to make the snapshot stale.
        Some(manifest::Snapshot::take(dir).unwrap())
    }

    /// Both gate halves would fail here — a kind mismatch (check half)
    /// and a stale manifest snapshot (revalidation) — so the surfaced
    /// error pins which half ran first in each phase's ordering.
    #[test]
    fn gate_order_decides_which_failure_surfaces_first() {
        let f = fixture();
        let snapshot = clean_snapshot(&f.node_dir);
        // The manifest appears after the snapshot was taken: stale.
        std::fs::write(f.node_dir.join(".ws.toml"), "[[children]]\npath = \"x\"\n").unwrap();
        let plan = plan_with(vec![node_at(&f.node_dir, Kind::Repo, snapshot)]);
        let err = gate(&f.ctx, &plan, &[], false, GateOrder::RevalidateFirst, None).unwrap_err();
        assert!(
            err.message.contains("manifest changed during removal"),
            "{}",
            err.message
        );
        let err = gate(&f.ctx, &plan, &[], false, GateOrder::CheckFirst, None).unwrap_err();
        assert!(
            err.message.contains("workspace kind changed"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn gate_only_restricts_the_check_half() {
        let f = fixture();
        let other_dir = f.root.join("ws2");
        std::fs::create_dir_all(&other_dir).unwrap();
        let good = node_at(&f.node_dir, Kind::Default, clean_snapshot(&f.node_dir));
        let bad = node_at(&other_dir, Kind::Repo, clean_snapshot(&other_dir));
        let plan = plan_with(vec![good, bad]);
        // Execution shape: checking only node 0 passes (revalidation
        // still covers the whole plan and is clean here).
        let disposables = gate(&f.ctx, &plan, &[], false, GateOrder::CheckFirst, Some(0)).unwrap();
        assert_eq!(disposables, vec![false, false]);
        // Checking everything surfaces node 1's kind mismatch in both orders.
        for order in [GateOrder::CheckFirst, GateOrder::RevalidateFirst] {
            let err = gate(&f.ctx, &plan, &[], false, order, None).unwrap_err();
            assert!(
                err.message.contains("workspace kind changed"),
                "{order:?}: {}",
                err.message
            );
        }
        // Restricting to the bad node fails even in build order.
        let err = gate(
            &f.ctx,
            &plan,
            &[],
            false,
            GateOrder::RevalidateFirst,
            Some(1),
        )
        .unwrap_err();
        assert!(
            err.message.contains("workspace kind changed"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn plan_actions_project_to_the_preview_effects() {
        let f = fixture();
        let mut node = node_at(&f.node_dir, Kind::Default, clean_snapshot(&f.node_dir));
        // An edge whose entry is not itself a plan node plans an
        // implicit detach action alongside the node's own removal.
        node.edges = vec![manifest::child_record(&f.node_dir, f.ctx.home(), "kid", false).unwrap()];
        let plan = plan_with(vec![node]);
        assert_eq!(plan.actions.len(), 2);
        let preview = preview_of(&plan);
        assert_eq!(preview.actions, plan.planned);
        assert_eq!(preview.actions.len(), 2);
        assert!(preview.consumes_contents);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn effect_ledger_classifies_completed_pending_uncertain() {
        let done = Effect::new(EffectKind::RemoveDir, "/a".to_string());
        let physical = Effect::new(EffectKind::RemoveDir, "/b".to_string());
        let tail = Effect::detach("/c".to_string(), "/b".to_string(), "c".to_string());
        let planned = vec![done.clone(), physical.clone(), tail.clone()];

        // Attempted effect failed: it is uncertain (any kind), the
        // tail is pending, completed holds only prior effects.
        let mut ledger = EffectLedger::new(&planned);
        ledger.record(done.clone());
        let err = ledger.fail_node(WsError::io("disk went away"));
        let details = err.partial_details().unwrap();
        assert_eq!(details.completed.len(), 1);
        assert_eq!(details.completed[0].path, "/a");
        assert_eq!(details.pending, vec![tail.clone()]);
        assert_eq!(details.uncertain.as_ref(), Some(&physical));
        assert!(err
            .message
            .contains("removal stopped: disk went away; completed: [/a]; pending: [/c]"));

        // A non-physical attempted effect is likewise uncertain.
        let mut ledger = EffectLedger::new(&planned);
        ledger.record(done.clone());
        ledger.record(physical.clone());
        let err = ledger.fail_node(WsError::io("nope"));
        let details = err.partial_details().unwrap();
        assert_eq!(details.uncertain.as_ref(), Some(&tail));
        assert!(details.pending.is_empty());

        // Refused before attempt: the current effect returns to
        // pending and nothing is uncertain.
        let mut ledger = EffectLedger::new(&planned);
        ledger.record(done.clone());
        let err = ledger.fail_refused(WsError::stale("manifest changed"));
        let details = err.partial_details().unwrap();
        assert_eq!(details.completed.len(), 1);
        assert_eq!(details.pending, vec![physical.clone(), tail.clone()]);
        assert!(details.uncertain.is_none());

        // Refused with nothing completed: the plain cause surfaces.
        let ledger = EffectLedger::new(&planned);
        let err = ledger.fail_refused(WsError::stale("manifest changed"));
        assert!(err.partial_details().is_none());
        assert_eq!(err.code.as_str(), "stale");
    }

    // -- Detach revalidation (under the manifest lock) --

    fn detach_setup() -> (GateFixture, PathBuf, PathBuf) {
        let f = fixture();
        let parent = f.node_dir.clone();
        let child = parent.join("kid");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"kid\"\nowned = true\n",
        )
        .unwrap();
        (f, parent, child)
    }

    fn detach_authorizer(f: &GateFixture, parent: &Path, expect_absent: bool) -> Authorizer {
        Authorizer {
            parent_key: parent.to_path_buf(),
            parent_id: paths::identity_of(parent).unwrap(),
            snapshot: manifest::Snapshot::take(parent).unwrap(),
            selected: manifest::child_record(parent, f.ctx.home(), "kid", true).unwrap(),
            expect_child_absent: expect_absent,
        }
    }

    #[test]
    fn detach_revalidation_happy_path_detaches() {
        let (f, parent, _child) = detach_setup();
        let auth = detach_authorizer(&f, &parent, false);
        let guard = crate::locking::acquire_writer(&f.ctx).unwrap();
        detach_selected(&f.ctx, &guard, &auth).unwrap();
        assert!(
            !parent.join(".ws.toml").exists(),
            "last registration removed the manifest"
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn detach_revalidation_refuses_when_parent_identity_changed() {
        let (f, parent, _child) = detach_setup();
        let auth = detach_authorizer(&f, &parent, false);
        // Replace the parent directory wholesale (same manifest
        // bytes, new identity) between authorization and detach.
        let moved = f.root.join("ws1-moved");
        std::fs::rename(&parent, &moved).unwrap();
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"kid\"\nowned = true\n",
        )
        .unwrap();
        let guard = crate::locking::acquire_writer(&f.ctx).unwrap();
        let failure = detach_selected(&f.ctx, &guard, &auth).unwrap_err();
        assert_eq!(failure.stage, manifest::MutationStage::Refused);
        assert!(
            failure.error.message.contains("parent workspace changed"),
            "{}",
            failure.error.message
        );
        assert!(parent.join(".ws.toml").exists(), "registration untouched");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn detach_revalidation_refuses_when_registration_retargeted() {
        let (f, parent, child) = detach_setup();
        let auth = detach_authorizer(&f, &parent, true);
        // Same manifest bytes and parent identity, but the entry
        // now resolves to a different directory.
        let elsewhere = f.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::remove_dir_all(&child).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, &child).unwrap();
        let guard = crate::locking::acquire_writer(&f.ctx).unwrap();
        let failure = detach_selected(&f.ctx, &guard, &auth).unwrap_err();
        assert_eq!(failure.stage, manifest::MutationStage::Refused);
        assert!(
            failure.error.message.contains("registration changed"),
            "{}",
            failure.error.message
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn detach_revalidation_refuses_when_deleted_child_reappears() {
        let (f, parent, child) = detach_setup();
        let auth = detach_authorizer(&f, &parent, true);
        std::fs::remove_dir_all(&child).unwrap();
        // Absent as expected: detach proceeds.
        let guard = crate::locking::acquire_writer(&f.ctx).unwrap();
        detach_selected(&f.ctx, &guard, &auth).unwrap();
        assert!(!parent.join(".ws.toml").exists());

        // Rebuild, delete again, then recreate before detach.
        let (f, parent, child) = detach_setup();
        let _ = f.root.join("unused");
        std::fs::write(
            parent.join(".ws.toml"),
            "[[children]]\npath = \"kid\"\nowned = true\n",
        )
        .unwrap();
        let auth = detach_authorizer(&f, &parent, true);
        std::fs::remove_dir_all(&child).unwrap();
        std::fs::create_dir_all(&child).unwrap();
        let guard = crate::locking::acquire_writer(&f.ctx).unwrap();
        let failure = detach_selected(&f.ctx, &guard, &auth).unwrap_err();
        assert_eq!(failure.stage, manifest::MutationStage::Refused);
        assert!(
            failure.error.message.contains("reappeared"),
            "{}",
            failure.error.message
        );
        assert!(parent.join(".ws.toml").exists(), "registration untouched");
    }

    #[test]
    fn hold_failure_message_reports_restored_vs_preserved() {
        assert_eq!(
            hold_failure_message(Path::new("/x"), "boom", Path::new("/h"), true),
            "git worktree remove failed for (/x): boom; original manifest restored"
        );
        assert_eq!(
            hold_failure_message(Path::new("/x"), "boom", Path::new("/h"), false),
            "git worktree remove failed for (/x): boom; original manifest preserved in (/h)"
        );
    }

    // -- Planning decisions over synthetic nodes (no git/fs reads) --

    fn snode(path: &str, kind: Kind, git: Option<git::CheckoutInspection>) -> Node {
        Node {
            path: PathBuf::from(path),
            id: paths::Identity {
                dev: 0,
                ino: 0,
                ty: paths::EntryType::Dir,
                link_target: None,
            },
            kind,
            manifest: None,
            edges: Vec::new(),
            disposable: false,
            git,
            deps: Vec::new(),
        }
    }

    fn inspection(common: &str, members: &[&str]) -> git::CheckoutInspection {
        git::CheckoutInspection {
            common: PathBuf::from(common),
            admin: PathBuf::new(),
            members: members
                .iter()
                .map(|p| git::WorktreeRegistration {
                    path: PathBuf::from(p),
                    head: None,
                    branch_ref: None,
                    detached: false,
                    locked: false,
                    prunable: false,
                })
                .collect(),
        }
    }

    fn paths_of(nodes: &[Node], order: &[usize]) -> Vec<PathBuf> {
        order.iter().map(|&i| nodes[i].path.clone()).collect()
    }

    #[test]
    fn cycle_check_reports_the_chain() {
        let stack = vec![PathBuf::from("/a"), PathBuf::from("/a/b")];
        let err = cycle_check(&stack, Path::new("/a")).unwrap_err();
        assert_eq!(err.message, "ownership cycle: (/a -> /a/b -> /a)");
        assert!(cycle_check(&stack, Path::new("/a/c")).is_ok());
        assert!(cycle_check(&[], Path::new("/a")).is_ok());
    }

    #[test]
    fn order_nodes_puts_contained_children_first() {
        let mut nodes = vec![
            snode("/ws/a", Kind::Default, None),
            snode("/ws/a/b", Kind::Default, None),
            snode("/ws/z", Kind::Default, None),
        ];
        let order = order_nodes(&mut nodes, false).unwrap();
        assert_eq!(
            paths_of(&nodes, &order),
            vec![
                PathBuf::from("/ws/a/b"),
                PathBuf::from("/ws/z"),
                PathBuf::from("/ws/a")
            ]
        );
        assert_eq!(nodes[0].deps, vec![PathBuf::from("/ws/a/b")]);
    }

    #[test]
    fn order_nodes_repo_requires_force() {
        let mut nodes = vec![snode(
            "/ws/r",
            Kind::Repo,
            Some(inspection("/ws/r/.git", &[])),
        )];
        let err = order_nodes(&mut nodes, false).unwrap_err();
        assert!(
            err.message
                .contains("refusing to remove git repository without --force: (/ws/r)"),
            "{}",
            err.message
        );
        assert!(order_nodes(&mut nodes, true).is_ok());
    }

    #[test]
    fn order_nodes_linked_worktree_member_first() {
        let mut nodes = vec![
            snode(
                "/ws/r",
                Kind::Repo,
                Some(inspection("/ws/r/.git", &["/ws/r-wt"])),
            ),
            snode(
                "/ws/r-wt",
                Kind::Worktree,
                Some(inspection("/ws/r/.git", &[])),
            ),
        ];
        let order = order_nodes(&mut nodes, true).unwrap();
        assert_eq!(paths_of(&nodes, &order)[0], PathBuf::from("/ws/r-wt"));
        assert!(nodes[0].deps.contains(&PathBuf::from("/ws/r-wt")));
    }

    #[test]
    fn order_nodes_member_outside_plan_refused() {
        let mut nodes = vec![snode(
            "/ws/r",
            Kind::Repo,
            Some(inspection("/ws/r/.git", &["/ws/ghost"])),
        )];
        let err = order_nodes(&mut nodes, true).unwrap_err();
        assert!(
            err.message
                .contains("active linked worktree outside the plan: (/ws/ghost)"),
            "{}",
            err.message
        );
    }

    #[test]
    fn order_nodes_member_common_mismatch_refused() {
        // A same-path worktree registered against a *different* common
        // dir does not satisfy the repo's membership dependency.
        let mut nodes = vec![
            snode(
                "/ws/r",
                Kind::Repo,
                Some(inspection("/ws/r/.git", &["/ws/r-wt"])),
            ),
            snode(
                "/ws/r-wt",
                Kind::Worktree,
                Some(inspection("/elsewhere/.git", &[])),
            ),
        ];
        let err = order_nodes(&mut nodes, true).unwrap_err();
        assert!(
            err.message.contains("outside the plan: (/ws/r-wt)"),
            "{}",
            err.message
        );
    }

    #[test]
    fn check_references_refuses_nonowned_child_in_footprint() {
        let f = fixture();
        let inner = f.node_dir.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("file.txt"), "x").unwrap();
        let outside = f.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let node = snode(&f.node_dir.to_string_lossy(), Kind::Default, None);
        let entry = |path: &Path, raw: &str| manifest::ChildEntry {
            child: crate::types::Child {
                name: "kid".to_string(),
                path: path.to_string_lossy().into_owned(),
                raw_path: raw.to_string(),
                owned: false,
                kind: Kind::Default,
                missing: false,
            },
            entry: path.to_path_buf(),
        };
        // Non-owned child directory inside the footprint: refused.
        let err =
            check_references(std::slice::from_ref(&node), &[entry(&inner, "inner")]).unwrap_err();
        assert!(
            err.message.contains("non-owned child would be destroyed"),
            "{}",
            err.message
        );
        // Outside the footprint, or a plain file inside it: fine.
        assert!(
            check_references(std::slice::from_ref(&node), &[entry(&outside, "outside")]).is_ok()
        );
        assert!(check_references(&[node], &[entry(&inner.join("file.txt"), "file.txt")]).is_ok());
        let _ = std::fs::remove_dir_all(&f.root);
    }

    /// Pins the snapshot contract: manifest bytes are a snapshot, but
    /// resolved child filesystem state must stay live at revalidation.
    /// A non-owned reference retargeted into the footprint after the
    /// plan was built — with `.ws.toml` bytes untouched, so the
    /// snapshot is still current — must still refuse removal.
    #[test]
    fn revalidation_refuses_retargeted_nonowned_reference() {
        let f = fixture();
        let outside = f.root.join("outside");
        let inner = f.node_dir.join("inner");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(
            f.node_dir.join(".ws.toml"),
            "[[children]]\npath = \"ref\"\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, f.node_dir.join("ref")).unwrap();

        let cfg = Config::default();
        let mut known: Vec<Node> = Vec::new();
        collect_node(&f.ctx, &cfg, &f.node_dir, true, &mut Vec::new(), &mut known).unwrap();
        assert_eq!(known.len(), 1);
        assert_eq!(
            known[0].edges[0].child.path,
            outside.to_string_lossy().into_owned()
        );
        let plan = plan_with(known);
        revalidate(&f.ctx, &plan, &[]).unwrap();

        // Retarget the reference into the footprint; bytes unchanged.
        std::fs::remove_file(f.node_dir.join("ref")).unwrap();
        std::os::unix::fs::symlink(&inner, f.node_dir.join("ref")).unwrap();
        assert!(plan.nodes[0]
            .manifest
            .as_ref()
            .is_some_and(|s| s.is_current()));

        let err = revalidate(&f.ctx, &plan, &[]).unwrap_err();
        assert!(
            err.message.contains("non-owned child would be destroyed"),
            "{}",
            err.message
        );
        let err = gate(&f.ctx, &plan, &[], false, GateOrder::RevalidateFirst, None).unwrap_err();
        assert!(
            err.message.contains("non-owned child would be destroyed"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
