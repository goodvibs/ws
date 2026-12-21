//! `worktree add`: validate, reserve missing directories, create branch if
//! needed, register/checkout via Git, copy includes, and publish the owned
//! child registration last. Every acquired resource is recorded with its
//! ownership evidence in an [`AcquisitionLedger`] at acquisition time;
//! failures compensate centrally, in dependency-safe order, only the
//! resources the ledger proves this run owns — and registration
//! publication is the commit boundary compensation must reconcile.

use crate::context::Context;
use crate::discovery::{make_record, resolve_target, select_target};
use crate::error::{Candidate, Details, ErrorCode, RetainedResourcesDetails, WsError, WsResult};
use crate::git;
use crate::includes;
use crate::manifest;
use crate::paths;
use crate::requests::{WorktreeAddRequest, WorktreeDest};
use crate::types::{Kind, Workspace};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

fn slugify(branch: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in branch.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
            out.push(c);
            last_dash = c == '-';
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.starts_with('-') {
        out.remove(0);
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(unix)]
fn dir_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(p).ok()?;
    if !md.is_dir() || std::fs::canonicalize(p).ok()? != p {
        return None;
    }
    Some((md.dev(), md.ino()))
}
#[cfg(not(unix))]
fn dir_id(p: &Path) -> Option<(u64, u64)> {
    if std::fs::canonicalize(p).ok()? != p {
        return None;
    }
    Some((0, 0))
}

struct Reserved {
    path: PathBuf,
    id: Option<(u64, u64)>,
}

/// Evidence for the branch this run created (name is known to the
/// caller; the OID is the deletion authority — restore/delete only
/// ever touch the exact ref this run created at this OID).
struct CreatedBranch {
    oid: String,
}

/// Evidence recorded for the checkout attempt: the reserved target
/// identity at acquisition, plus (once confirmed) the registration
/// fingerprint a confirmed checkout must still match at
/// compensation time.
struct CheckoutEvidence {
    target_id: Option<(u64, u64)>,
    /// Confirmed fingerprint: the registration HEAD at confirmation.
    head: Option<String>,
    /// Confirmed fingerprint: the registration branch ref.
    branch_ref: Option<String>,
}

/// How far the Git checkout got during this run. Compensation
/// authority differs per state (see
/// [`AcquisitionLedger::compensate`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CheckoutState {
    /// `git worktree add` was never attempted: never remove a Git
    /// registration — clean only provably owned reservations/refs.
    #[default]
    None,
    /// `git worktree add` was attempted and returned failure: the
    /// checkout may or may not have landed. Reconcile against
    /// pre-attempt absence, expected branch OID, reserved identity,
    /// and a fresh inspection before removing anything.
    Attempted,
    /// `git worktree add` succeeded and its fingerprint was
    /// captured: remove only if fresh evidence still matches it.
    Confirmed,
}

/// Everything one `worktree add` attempt acquired, recorded at the
/// moment of acquisition with its ownership evidence. Compensation
/// is centralized in [`AcquisitionLedger::compensate`]: a single
/// dependency-safe teardown (reconcile publication → remove our
/// worktree → delete our branch → remove our reserved directories)
/// that touches only resources the ledger proves this run owns.
/// Fallible cleanup is explicit here, never inferred from `Drop`.
#[derive(Default)]
struct AcquisitionLedger {
    reserved: Vec<Reserved>,
    branch_created: Option<CreatedBranch>,
    /// The OID the branch pointed at when this run acquired it
    /// (created at this OID, or the existing branch's tip): the
    /// expected-registration authority for reconciliation.
    expected_branch_oid: Option<String>,
    checkout_state: CheckoutState,
    checkout: Option<CheckoutEvidence>,
    /// Set just before the registration publication is attempted:
    /// from here on, compensation must first reconcile whether the
    /// publication landed before removing anything it may reference.
    registration_attempted: bool,
}

/// Inputs for reconciling an attempted registration publication
/// during compensation: the canonical parent and the snapshot taken
/// before the attempt began.
struct RegistrationReconcile<'a> {
    parent: &'a paths::CanonicalPath,
    prior: &'a manifest::Snapshot,
}

/// Decision for an attempted-publication reconciliation, from the
/// observed registration facts alone. `Absent` is distinct from
/// `Remove`: provenance-absent means the attempt never landed
/// (success, nothing to inspect or remove), while `Remove` still
/// owes the caller its fresh-inspection confirmation.
enum AttemptedVerdict {
    Absent,
    Remove,
    Retain(&'static str),
}

/// Pure attempted-registration decision: `registration` is the
/// found registration's `(branch_ref, head)` facts, if any.
fn attempted_registration_verdict(
    expected_ref: &str,
    expected_oid: &str,
    registration: Option<(Option<&str>, Option<&str>)>,
) -> AttemptedVerdict {
    match registration {
        None => AttemptedVerdict::Absent,
        Some((branch_ref, head))
            if branch_ref == Some(expected_ref) && head == Some(expected_oid) =>
        {
            AttemptedVerdict::Remove
        }
        Some(_) => AttemptedVerdict::Retain("registration does not match the expected branch/OID"),
    }
}

/// Decision for a confirmed-authority reconciliation, from the
/// observed registration facts alone.
enum ConfirmedVerdict {
    Remove,
    Retain(&'static str),
}

/// Pure confirmed-fingerprint decision: evidence fields and the
/// found registration's `(branch_ref, head)` facts are compared as
/// optionals, exactly as captured at confirmation.
fn confirmed_registration_verdict(
    evidence_branch_ref: Option<&str>,
    evidence_head: Option<&str>,
    registration: Option<(Option<&str>, Option<&str>)>,
) -> ConfirmedVerdict {
    match registration {
        None => ConfirmedVerdict::Retain("confirmed registration vanished"),
        Some((branch_ref, head)) if branch_ref == evidence_branch_ref && head == evidence_head => {
            ConfirmedVerdict::Remove
        }
        Some(_) => ConfirmedVerdict::Retain("registration fingerprint changed since confirmation"),
    }
}

impl AcquisitionLedger {
    fn new() -> Self {
        Self::default()
    }

    /// Create one missing directory and record it — with its
    /// identity evidence — immediately, before anything else runs.
    fn reserve_dir(&mut self, path: &Path) -> WsResult<()> {
        std::fs::create_dir(path)
            .map_err(|e| WsError::io(format!("could not create {}: {e}", path.display())))?;
        self.reserved.push(Reserved {
            path: path.to_path_buf(),
            id: dir_id(path),
        });
        Ok(())
    }

    fn record_branch_created(&mut self, oid: String) {
        self.expected_branch_oid = Some(oid.clone());
        self.branch_created = Some(CreatedBranch { oid });
    }

    /// Record the OID an existing (reused) branch pointed at when
    /// this run acquired it — the same authority a created branch
    /// carries. Captured immediately before the checkout attempt.
    fn expect_branch_oid(&mut self, oid: String) {
        self.expected_branch_oid = Some(oid);
    }

    /// Mark the checkout attempt begun, BEFORE the Git call.
    /// Verifies the destination is still unregistered (the
    /// pre-flight check may have raced), captures the reserved
    /// target identity, and arms Attempted authority.
    fn begin_checkout(&mut self, ctx: &Context, main: &Path, target: &Path) -> WsResult<()> {
        if git::worktree_list(ctx, main)?
            .iter()
            .any(|w| w.path == target)
        {
            return Err(WsError::already_exists(format!(
                "worktree already registered: {}",
                target.display()
            )));
        }
        self.checkout_state = CheckoutState::Attempted;
        self.checkout = Some(CheckoutEvidence {
            target_id: dir_id(target),
            head: None,
            branch_ref: None,
        });
        Ok(())
    }

    /// Verify the checkout target is still the directory this run
    /// reserved, capture its registration fingerprint, and confirm.
    /// Identity drift is a stale error and records nothing.
    fn record_checkout(&mut self, ctx: &Context, main: &Path, target: &Path) -> WsResult<()> {
        let target_id = dir_id(target);
        if self
            .reserved
            .last()
            .map(|r| r.id != target_id)
            .unwrap_or(false)
        {
            return Err(WsError::stale(format!(
                "worktree identity changed: {}",
                target.display()
            )));
        }
        let registered = git::worktree_list(ctx, main)?;
        let Some(reg) = registered.iter().find(|w| w.path == target) else {
            return Err(WsError::stale(format!(
                "checkout vanished after creation: {}",
                target.display()
            )));
        };
        self.checkout_state = CheckoutState::Confirmed;
        self.checkout = Some(CheckoutEvidence {
            target_id,
            head: reg.head.clone(),
            branch_ref: reg.branch_ref.clone(),
        });
        Ok(())
    }

    fn begin_registration(&mut self) {
        self.registration_attempted = true;
    }

    /// Retention error for the worktree+branch pair: cleanup
    /// stopped with both kept, and the typed details name them
    /// plus the recovery action.
    fn retained(&self, target: &Path, branch: &str, reason: &str) -> WsError {
        WsError::with_details(
            ErrorCode::Io,
            format!(
                "cleanup incomplete; kept ({}) and branch ({branch}): {reason}",
                target.display()
            ),
            Details::RetainedResources(Box::new(RetainedResourcesDetails {
                paths: vec![target.to_string_lossy().into_owned()],
                branch: Some(branch.to_string()),
                action: format!(
                    "inspect the retained worktree and branch, then remove them manually if they are yours: git worktree remove --force {} && git branch -D {}",
                    target.display(),
                    branch
                ),
            })),
        )
    }

    /// Retention error for a lone path (reserved-directory cleanup).
    fn retained_path(&self, path: &Path, reason: &str) -> WsError {
        WsError::with_details(
            ErrorCode::Io,
            format!("cleanup incomplete; kept ({}): {reason}", path.display()),
            Details::RetainedResources(Box::new(RetainedResourcesDetails {
                paths: vec![path.to_string_lossy().into_owned()],
                branch: None,
                action: format!(
                    "inspect the retained directory and remove it manually if it is yours: {}",
                    path.display()
                ),
            })),
        )
    }

    /// Retention error for the branch alone.
    fn retained_branch(&self, branch: &str, kept_path: Option<&Path>, reason: &str) -> WsError {
        WsError::with_details(
            ErrorCode::Io,
            format!("cleanup incomplete; kept branch ({branch}): {reason}"),
            Details::RetainedResources(Box::new(RetainedResourcesDetails {
                paths: kept_path
                    .map(|p| vec![p.to_string_lossy().into_owned()])
                    .unwrap_or_default(),
                branch: Some(branch.to_string()),
                action: format!(
                    "inspect the retained branch, then delete it manually if it is yours: git branch -D {branch}"
                ),
            })),
        )
    }

    /// Reserved-directory identity must still describe `target`.
    fn reserved_identity_intact(&self, target: &Path) -> bool {
        let own_id = self
            .reserved
            .iter()
            .find(|r| r.path == target)
            .and_then(|r| r.id);
        matches!((own_id, dir_id(target)), (Some(a), Some(b)) if a == b)
    }

    /// The branch ref must still be a plain ref at the expected OID
    /// (a symbolic-ref substitution counts as drift). `Ok(())` only
    /// on an exact match.
    fn branch_ref_at_expected(
        &self,
        ctx: &Context,
        main: &Path,
        branch: &str,
        expected_oid: &str,
    ) -> Result<(), String> {
        let reference = format!("refs/heads/{branch}");
        if git::symbolic_ref_exists(ctx, main, &reference) {
            return Err("branch ref became a symbolic ref".to_string());
        }
        match git::rev_parse_commit(ctx, main, &reference) {
            Ok(oid) if oid == expected_oid => Ok(()),
            Ok(_) => Err("branch ref moved since acquisition".to_string()),
            Err(e) => Err(format!("cannot read branch ref: {}", e.message)),
        }
    }

    /// Fresh inspection must confirm `target` as a linked worktree
    /// of `main`'s repository (common/admin/backlink sound, not
    /// locked/prunable — all inside `inspect_checkout`).
    fn fresh_inspection_confirms(
        &self,
        ctx: &Context,
        main: &Path,
        target: &Path,
        failure: &str,
    ) -> Result<(), String> {
        let expected_common = git::git_path(ctx, main, "--git-common-dir")
            .map_err(|e| format!("cannot resolve git common dir: {}", e.message))?;
        match git::inspect_checkout(ctx, target, Kind::Worktree) {
            Ok(Some(insp)) if insp.common == expected_common => Ok(()),
            Ok(_) => Err(failure.to_string()),
            Err(e) => Err(format!("inspection refused: {}", e.message)),
        }
    }

    /// Attempted-authority reconciliation: the checkout may have
    /// landed despite the Git failure (e.g. a post-checkout hook).
    /// Remove the registration only when every proof is complete:
    /// expected branch OID (refname + OID, non-symbolic), reserved
    /// identity, pre-attempt absence (rechecked live: a registration
    /// bearing our branch and the expected head at our reserved
    /// directory), and fresh inspection. No force: a checkout this
    /// run dirtied is retained with a diagnostic. Proven absence is
    /// success — the attempt never landed.
    fn reconcile_attempted(
        &self,
        ctx: &Context,
        main: &Path,
        target: &Path,
        branch: &str,
    ) -> WsResult<()> {
        let retain = |reason: String| self.retained(target, branch, &reason);
        let Some(expected_oid) = &self.expected_branch_oid else {
            return Err(retain("no expected branch OID recorded".to_string()));
        };
        if !self.reserved_identity_intact(target) {
            return Err(retain(
                "reserved directory identity missing or changed".to_string(),
            ));
        }
        self.branch_ref_at_expected(ctx, main, branch, expected_oid)
            .map_err(retain)?;
        let reference = format!("refs/heads/{branch}");
        let registered = git::worktree_list(ctx, main)
            .map_err(|e| retain(format!("cannot list worktrees: {}", e.message)))?;
        let reg = registered.iter().find(|w| w.path == target);
        match attempted_registration_verdict(
            &reference,
            expected_oid,
            reg.map(|r| (r.branch_ref.as_deref(), r.head.as_deref())),
        ) {
            AttemptedVerdict::Absent => return Ok(()),
            AttemptedVerdict::Retain(reason) => return Err(retain(reason.to_string())),
            AttemptedVerdict::Remove => {}
        }
        self.fresh_inspection_confirms(
            ctx,
            main,
            target,
            "inspection does not confirm this checkout",
        )
        .map_err(retain)?;
        git::remove_created_worktree(ctx, main, target, false)
            .map_err(|e| retain(format!("git worktree remove refused: {e}")))?;
        Ok(())
    }

    /// Confirmed-authority reconciliation: remove the checkout only
    /// if fresh evidence still matches the fingerprint captured at
    /// confirmation (registration head + branch ref, expected OID,
    /// reserved identity, fresh inspection). No force.
    fn reconcile_confirmed(
        &self,
        ctx: &Context,
        main: &Path,
        target: &Path,
        branch: &str,
    ) -> WsResult<()> {
        let retain = |reason: String| self.retained(target, branch, &reason);
        let Some(evidence) = &self.checkout else {
            return Err(retain("checkout evidence missing".to_string()));
        };
        let Some(expected_oid) = &self.expected_branch_oid else {
            return Err(retain("no expected branch OID recorded".to_string()));
        };
        if !self.reserved_identity_intact(target)
            || !matches!(
                (evidence.target_id, dir_id(target)),
                (Some(a), Some(b)) if a == b
            )
        {
            return Err(retain(
                "reserved directory identity missing or changed".to_string(),
            ));
        }
        self.branch_ref_at_expected(ctx, main, branch, expected_oid)
            .map_err(retain)?;
        let registered = git::worktree_list(ctx, main)
            .map_err(|e| retain(format!("cannot list worktrees: {}", e.message)))?;
        let reg = registered.iter().find(|w| w.path == target);
        match confirmed_registration_verdict(
            evidence.branch_ref.as_deref(),
            evidence.head.as_deref(),
            reg.map(|r| (r.branch_ref.as_deref(), r.head.as_deref())),
        ) {
            ConfirmedVerdict::Retain(reason) => return Err(retain(reason.to_string())),
            ConfirmedVerdict::Remove => {}
        }
        self.fresh_inspection_confirms(
            ctx,
            main,
            target,
            "inspection does not confirm this checkout",
        )
        .map_err(retain)?;
        git::remove_created_worktree(ctx, main, target, false)
            .map_err(|e| retain(format!("git worktree remove refused: {e}")))?;
        Ok(())
    }

    /// Centralized compensation, dependency-safe order:
    /// 1. Reconcile an attempted registration publication — if the
    ///    parent's registration for `target` changed since the
    ///    pre-attempt snapshot, the publication may have landed (or
    ///    a third party changed it); either way the worktree may now
    ///    be referenced, so keep everything and report.
    /// 2. Remove this run's worktree per checkout authority:
    ///    `None` never touches a registration; `Attempted` removes
    ///    only on complete reconciliation proof; `Confirmed` only
    ///    on a still-matching fingerprint. Never with force.
    /// 3. Delete the branch this run created (revalidated: plain
    ///    refname at the created OID, not symbolic, not in use),
    ///    then restore-if-unchanged the tracking keys this run
    ///    changed.
    /// 4. Remove reserved directories deepest-first, empty only,
    ///    identity-checked.
    ///
    /// The first failure stops compensation and is reported to the
    /// caller, whose primary error it amends — cleanup never
    /// silently swallows a failure, and never removes a resource the
    /// ledger cannot prove this run owns. Retentions carry a typed
    /// retained-resources diagnostic.
    fn compensate(
        self,
        ctx: &Context,
        main: &Path,
        target: &Path,
        branch: &str,
        tracking: Option<&git::TrackingSnapshot>,
        registration: Option<&RegistrationReconcile<'_>>,
    ) -> WsResult<()> {
        if self.registration_attempted {
            if let Some(reg) = registration {
                let current = manifest::Snapshot::take(reg.parent.as_path())?;
                if current.fingerprint(ctx.home(), target)
                    != reg.prior.fingerprint(ctx.home(), target)
                {
                    return Err(self.retained(target, branch, "parent registration changed"));
                }
            }
        }
        match self.checkout_state {
            CheckoutState::None => {}
            CheckoutState::Attempted => self.reconcile_attempted(ctx, main, target, branch)?,
            CheckoutState::Confirmed => self.reconcile_confirmed(ctx, main, target, branch)?,
        }
        if let Some(created) = &self.branch_created {
            let reference = format!("refs/heads/{branch}");
            if let Err(reason) = self.branch_ref_at_expected(ctx, main, branch, &created.oid) {
                return Err(self.retained_branch(branch, None, &reason));
            }
            let mut in_use_path: Option<PathBuf> = None;
            for w in git::worktree_list(ctx, main)? {
                if w.branch_ref.as_deref() == Some(reference.as_str()) {
                    in_use_path = Some(w.path.clone());
                    break;
                }
            }
            if let Some(p) = &in_use_path {
                return Err(self.retained_branch(branch, Some(p), "branch is in use"));
            }
            git::delete_ref(ctx, main, &reference, &created.oid)
                .map_err(|e| self.retained_branch(branch, None, &e.message))?;
            // Restore tracking keys this run changed (only if still as we left them).
            if let Some(tracking) = tracking {
                tracking.restore_if_unchanged(ctx, main)?;
            }
        }
        for d in self.reserved.iter().rev() {
            // An inspection error stops compensation: the directory
            // may exist, and guessing either way risks removing (or
            // abandoning) state this run cannot prove it owns.
            if !paths::entry_exists(&d.path)? {
                continue;
            }
            if d.id != dir_id(&d.path) {
                return Err(self.retained_path(&d.path, "directory identity changed"));
            }
            // Empty directories only: never recursively clean up unknown files.
            std::fs::remove_dir(&d.path)
                .map_err(|e| self.retained_path(&d.path, &format!("could not remove: {e}")))?;
        }
        Ok(())
    }
}

/// Missing directories on the way to `dest` (lexical), resolved against the
/// canonical existing ancestor.
fn missing_directories(dest_lexical: &Path) -> WsResult<Vec<PathBuf>> {
    if paths::entry_exists(dest_lexical)? {
        return Err(WsError::already_exists(format!(
            "target path already exists: {}",
            dest_lexical.display()
        )));
    }
    let mut suffix: Vec<OsString> = Vec::new();
    let mut cursor = dest_lexical.to_path_buf();
    while !paths::entry_exists(&cursor)? {
        match cursor.file_name() {
            Some(n) => suffix.push(n.to_os_string()),
            None => break,
        }
        match cursor.parent() {
            Some(p) => cursor = p.to_path_buf(),
            None => break,
        }
    }
    let ancestor = std::fs::canonicalize(&cursor).map_err(|_| {
        WsError::invalid_path(format!("not a destination directory: {}", cursor.display()))
    })?;
    if !ancestor.is_dir() {
        return Err(WsError::invalid_path(format!(
            "not a destination directory: {}",
            cursor.display()
        )));
    }
    let mut paths_out = Vec::new();
    let mut dir = ancestor;
    for comp in suffix.iter().rev() {
        dir = dir.join(comp);
        paths_out.push(dir.clone());
    }
    if paths_out
        .iter()
        .next_back()
        .map(|t| {
            t.components()
                .any(|c| c.as_os_str().to_string_lossy().to_lowercase() == ".git")
        })
        .unwrap_or(false)
    {
        return Err(WsError::protected(format!(
            "refusing destination inside Git metadata: {}",
            paths_out.last().unwrap().display()
        )));
    }
    Ok(paths_out)
}

/// Pre-flight argument validation (pure): branch/base shape, before
/// any resolution or Git. (`--dest`/`--parent` mutual exclusion is
/// generated from their `group` declaration into the parser.)
fn validate_add_args(args: &WorktreeAddRequest) -> WsResult<()> {
    let branch = &args.branch;
    if branch.trim().is_empty() {
        return Err(WsError::invalid_path("branch name cannot be empty"));
    }
    if branch.starts_with('-') {
        return Err(WsError::invalid_path(format!(
            "invalid git branch name: {branch}"
        )));
    }
    if let Some(b) = &args.base {
        if b.trim().is_empty() || b.starts_with('-') {
            return Err(WsError::invalid_path(format!("invalid git base: {b}")));
        }
    }
    Ok(())
}

/// Where a new branch starts from (pure decision over branch-state facts).
#[derive(Debug, PartialEq)]
enum StartPoint {
    ExistingLocal,
    Base(String),
    Remote(String),
    Head,
}

fn start_point(
    local: bool,
    on_remote: bool,
    base: Option<&str>,
    remote_ref: Option<&str>,
    branch: &str,
) -> WsResult<StartPoint> {
    if base.is_some() && (local || on_remote) {
        return Err(WsError::already_exists(format!(
            "cannot use --base when branch '{branch}' already exists"
        )));
    }
    Ok(if local {
        StartPoint::ExistingLocal
    } else if let Some(b) = base {
        StartPoint::Base(b.to_string())
    } else if on_remote {
        StartPoint::Remote(
            remote_ref
                .expect("on_remote implies a remote ref")
                .to_string(),
        )
    } else {
        StartPoint::Head
    })
}

/// Destination derivation (pure): explicit `--dest`, else inside the
/// `--parent` workspace, else a sibling named `<main><sep><slug>`.
fn candidate_path(
    args: &WorktreeAddRequest,
    parent_canonical: Option<&Path>,
    main_name: &str,
    separator: &str,
    home: &Path,
    cwd: &Path,
    sibling_root: &Path,
) -> WsResult<PathBuf> {
    match &args.dest {
        WorktreeDest::Path(d) => {
            return Ok(paths::absolutize_lexical(
                &paths::expand_tilde(d, home),
                cwd,
            ));
        }
        WorktreeDest::Parent(_) => {
            let parent = parent_canonical.expect("parent destination resolves a parent");
            return Ok(parent.join(main_name));
        }
        WorktreeDest::Default => {}
    }
    let slug = slugify(&args.branch);
    if slug.is_empty() {
        return Err(WsError::invalid_path(format!(
            "could not derive a directory name for branch: {}",
            args.branch
        )));
    }
    Ok(sibling_root.join(format!("{main_name}{separator}{slug}")))
}

pub fn worktree_add(ctx: &Context, args: &WorktreeAddRequest) -> WsResult<Workspace> {
    let branch = args.branch.clone();
    validate_add_args(args)?;

    let (cfg, repo_sel) = resolve_target(ctx, args.repo.as_deref(), false)?;
    let repo_selected = repo_sel.canonical_required()?;
    let main = git::resolve_main_repo(ctx, repo_selected.as_path())?;

    // Validate the branch name with Git itself.
    if !git::check_ref_format(ctx, &main, &branch) {
        return Err(WsError::invalid_path(format!(
            "invalid git branch name: {branch}"
        )));
    }

    let remote = git::remote_name(ctx, &main)?;
    let local_ref = format!("refs/heads/{branch}");
    let local = git::has_ref(ctx, &main, &local_ref)?;
    if !local && git::symbolic_ref_exists(ctx, &main, &local_ref) {
        return Err(WsError::git_refused(format!(
            "refusing to overwrite an existing symbolic branch ref: ({branch})"
        )));
    }
    let remote_ref = remote
        .as_ref()
        .map(|r| format!("refs/remotes/{r}/{branch}"));
    let on_remote = match &remote_ref {
        Some(r) => git::has_ref(ctx, &main, r)?,
        None => false,
    };
    // Start commit for a new branch: explicit base, else the same-name
    // remote branch, else the selected checkout's HEAD (the amended rule;
    // resolved in the selected checkout, not the main one).
    let start_oid: Option<String> = match start_point(
        local,
        on_remote,
        args.base.as_deref(),
        remote_ref.as_deref(),
        &branch,
    )? {
        StartPoint::ExistingLocal => None,
        StartPoint::Base(b) => Some(git::rev_parse_commit(ctx, &main, &b)?),
        StartPoint::Remote(r) => Some(git::rev_parse_commit(ctx, &main, &r)?),
        StartPoint::Head => Some(git::rev_parse_commit(ctx, repo_selected.as_path(), "HEAD")?),
    };

    let main_name = paths::base_name(&main)?;
    let parent_canonical: Option<paths::CanonicalPath> = match &args.dest {
        WorktreeDest::Parent(p) => {
            let sel = select_target(ctx, &cfg, Some(p), false)?;
            Some(sel.canonical_required()?)
        }
        _ => None,
    };
    let candidate_lexical = candidate_path(
        args,
        parent_canonical.as_ref().map(|c| c.as_path()),
        &main_name,
        &cfg.separator,
        ctx.home(),
        &ctx.cwd,
        main.parent().unwrap_or(Path::new("/")),
    )?;
    let dirs = missing_directories(&candidate_lexical)?;
    let target = dirs.last().cloned().unwrap();
    let common = git::git_path(ctx, &main, "--git-common-dir")?;
    if paths::contains(&common, &target) {
        return Err(WsError::protected(format!(
            "refusing destination inside Git metadata: {}",
            target.display()
        )));
    }
    if git::worktree_list(ctx, &main)?
        .iter()
        .any(|w| w.path == target)
    {
        return Err(WsError::already_exists(format!(
            "worktree already registered: {}",
            target.display()
        )));
    }
    let prior: Option<manifest::Snapshot> = match &parent_canonical {
        Some(parent) => Some(manifest::Snapshot::take(parent.as_path())?),
        None => None,
    };
    if let Some(prior_snap) = &prior {
        if prior_snap.matching(ctx.home(), &target).len() > 1 {
            return Err(WsError::ambiguous(
                format!("ambiguous existing child entry: {}", target.display()),
                vec![Candidate::entry(target.to_string_lossy().into_owned())],
            ));
        }
        if let Some(parent) = &parent_canonical {
            if let Some(prior_reg) = prior_snap.registration_for(ctx.home(), &target)? {
                let rec = manifest::child_record(
                    parent.as_path(),
                    ctx.home(),
                    &prior_reg.raw_path,
                    true,
                )?;
                manifest::assert_owned(
                    ctx.home(),
                    &paths::EntryPath::new(parent.to_path_buf()),
                    parent,
                    &rec.child,
                )?;
            }
        }
    }

    let mut tracking = if local {
        None
    } else {
        Some(git::TrackingSnapshot::capture(ctx, &main, &branch)?)
    };
    let writer = crate::locking::acquire_writer(ctx)?;
    // Every resource this attempt acquires is recorded in the ledger
    // immediately after acquisition, with its ownership evidence;
    // failure compensation (below) touches only ledger-proven
    // resources, in dependency-safe order.
    let mut ledger = AcquisitionLedger::new();

    let attempt = (|| -> WsResult<Workspace> {
        for d in &dirs {
            ledger.reserve_dir(d)?;
        }
        if !local {
            let oid = start_oid.clone().unwrap();
            git::create_branch(ctx, &main, &branch, &oid)?;
            ledger.record_branch_created(oid);
            if let Some(tracking) = tracking.as_mut() {
                tracking.record_after(ctx, &main)?;
            }
        } else {
            // Reused branch: capture its tip as the expected OID
            // authority before the checkout attempt.
            let oid = git::rev_parse_commit(ctx, &main, &local_ref)?;
            ledger.expect_branch_oid(oid);
        }
        ledger.begin_checkout(ctx, &main, &target)?;
        git::add_worktree(ctx, &main, &target, &branch)?;
        ledger.record_checkout(ctx, &main, &target)?;
        includes::copy_includes(&main, &target, &cfg.include_file)?;
        let rec = make_record(ctx, &cfg, &target, None, None, false)?;
        if let (Some(parent), Some(prior_snap)) = (&parent_canonical, &prior) {
            // Registration publication is the commit boundary: from
            // `begin_registration` on, compensation must reconcile
            // whether it landed before removing anything it may
            // reference (see `compensate` step 1).
            ledger.begin_registration();
            let current = manifest::Snapshot::take(parent.as_path())?;
            if current.fingerprint(ctx.home(), &target)
                != prior_snap.fingerprint(ctx.home(), &target)
            {
                return Err(WsError::stale(format!(
                    "child registration changed during add: {}; retry",
                    target.display()
                )));
            }
            manifest::register_owned_child(ctx, &writer, &current, &target)?;
        }
        Ok(rec)
    })();

    match attempt {
        Ok(rec) => Ok(rec),
        Err(err) => {
            // Primary error preserved; compensation failures amend it.
            let reconcile = match (&parent_canonical, &prior) {
                (Some(parent), Some(prior_snap)) => Some(RegistrationReconcile {
                    parent,
                    prior: prior_snap,
                }),
                _ => None,
            };
            let cleanup_result = ledger.compensate(
                ctx,
                &main,
                &target,
                &branch,
                tracking.as_ref(),
                reconcile.as_ref(),
            );
            match cleanup_result {
                Ok(()) => Err(err),
                Err(cleanup_err) => {
                    // The retained-resources payload, when cleanup
                    // produced one, rides along; the primary code
                    // and message are preserved either way.
                    let details = match &cleanup_err.details {
                        Details::RetainedResources(_) => cleanup_err.details.clone(),
                        _ => err.details.clone(),
                    };
                    Err(WsError::with_details(
                        err.code,
                        format!(
                            "{}; cleanup incomplete for ({}), branch ({branch}): {}",
                            err.message,
                            target.display(),
                            cleanup_err.message
                        ),
                        details,
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn add_args(
        branch: &str,
        base: Option<&str>,
        dest: Option<&str>,
        parent: Option<&str>,
    ) -> WorktreeAddRequest {
        WorktreeAddRequest {
            branch: branch.to_string(),
            repo: None,
            base: base.map(str::to_string),
            dest: match (dest, parent) {
                (Some(d), None) => WorktreeDest::Path(d.to_string()),
                (None, Some(p)) => WorktreeDest::Parent(p.to_string()),
                (None, None) => WorktreeDest::Default,
                (Some(_), Some(_)) => {
                    panic!("test helper: dest and parent are mutually exclusive")
                }
            },
        }
    }

    #[test]
    fn slugify_table() {
        assert_eq!(slugify("feat/x"), "feat-x");
        assert_eq!(slugify("a//b"), "a-b");
        assert_eq!(slugify("-x-"), "x");
        assert_eq!(slugify("a.b_c-d"), "a.b_c-d");
        assert_eq!(slugify("///"), "");
        assert_eq!(slugify(""), "");
        assert_eq!(slugify("ünïcödé"), "n-c-d");
    }

    #[test]
    fn validate_add_args_table() {
        assert!(validate_add_args(&add_args("feat", None, None, None)).is_ok());
        assert!(validate_add_args(&add_args("feat", Some("main"), Some("/d"), None)).is_ok());
        for (args, needle) in [
            (add_args("", None, None, None), "cannot be empty"),
            (add_args("  ", None, None, None), "cannot be empty"),
            (add_args("-x", None, None, None), "invalid git branch name"),
            (add_args("feat", Some(""), None, None), "invalid git base"),
            (
                add_args("feat", Some("-main"), None, None),
                "invalid git base",
            ),
        ] {
            let err = validate_add_args(&args).unwrap_err();
            assert!(err.message.contains(needle), "{} -> {err:?}", err.message);
        }
    }

    #[test]
    fn start_point_table() {
        assert_eq!(
            start_point(true, false, None, None, "x").unwrap(),
            StartPoint::ExistingLocal
        );
        assert_eq!(
            start_point(false, false, Some("dev"), None, "x").unwrap(),
            StartPoint::Base("dev".to_string())
        );
        assert_eq!(
            start_point(false, true, None, Some("refs/remotes/origin/x"), "x").unwrap(),
            StartPoint::Remote("refs/remotes/origin/x".to_string())
        );
        assert_eq!(
            start_point(false, false, None, None, "x").unwrap(),
            StartPoint::Head
        );
        for (local, on_remote) in [(true, false), (false, true), (true, true)] {
            let err = start_point(local, on_remote, Some("dev"), Some("r"), "x").unwrap_err();
            assert!(
                err.message
                    .contains("cannot use --base when branch 'x' already exists"),
                "{}",
                err.message
            );
        }
    }

    #[test]
    fn candidate_path_table() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        // Explicit dest: relative absolutized, tilde expanded.
        let a = add_args("feat", None, Some("rel/path"), None);
        assert_eq!(
            candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap(),
            PathBuf::from("/work/rel/path")
        );
        let a = add_args("feat", None, Some("~/x"), None);
        assert_eq!(
            candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap(),
            PathBuf::from("/home/u/x")
        );
        // Parent: inside the parent workspace under the main repo name.
        let a = add_args("feat", None, None, Some("/parent/ws"));
        assert_eq!(
            candidate_path(
                &a,
                Some(Path::new("/parent/ws")),
                "repo",
                "--",
                home,
                cwd,
                Path::new("/srv")
            )
            .unwrap(),
            PathBuf::from("/parent/ws/repo")
        );
        // Default: sibling `<main><sep><slug>`.
        let a = add_args("feat/x", None, None, None);
        assert_eq!(
            candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap(),
            PathBuf::from("/srv/repo--feat-x")
        );
        // Unslugifiable branch is an error.
        let a = add_args("///", None, None, None);
        let err = candidate_path(&a, None, "repo", "--", home, cwd, Path::new("/srv")).unwrap_err();
        assert!(err.message.contains("could not derive a directory name"));
    }

    fn temp_root(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ws-worktree-test-{}-{n}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn ledger_records_ownership_evidence_at_acquisition() {
        let root = temp_root("ledger");
        let outer = root.join("outer");
        let inner = outer.join("inner");
        let mut ledger = AcquisitionLedger::new();
        // Each directory is recorded immediately after creation,
        // with its identity evidence captured at that moment.
        ledger.reserve_dir(&outer).unwrap();
        ledger.reserve_dir(&inner).unwrap();
        assert_eq!(ledger.reserved.len(), 2);
        assert_eq!(ledger.reserved[0].id, dir_id(&outer));
        assert_eq!(ledger.reserved[1].id, dir_id(&inner));
        assert_eq!(ledger.checkout_state, CheckoutState::None);
        // A created branch also records the expected-OID authority;
        // a reused branch records it via expect_branch_oid.
        ledger.record_branch_created("abc123".to_string());
        assert!(ledger.branch_created.is_some());
        assert_eq!(ledger.expected_branch_oid.as_deref(), Some("abc123"));
        assert!(!ledger.registration_attempted);
        ledger.begin_registration();
        assert!(ledger.registration_attempted);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_directories_table() {
        let root = temp_root("missing");
        std::fs::create_dir_all(root.join("a")).unwrap();
        assert_eq!(
            missing_directories(&root.join("a/b/c")).unwrap(),
            vec![root.join("a/b"), root.join("a/b/c")]
        );
        let err = missing_directories(&root.join("a")).unwrap_err();
        assert!(err.message.contains("target path already exists"));
        let err = missing_directories(&root.join("new/.git/wt")).unwrap_err();
        assert!(
            err.message.contains("inside Git metadata"),
            "{}",
            err.message
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn attempted_verdict_absent_remove_retain() {
        let oid = "abc123";
        let reference = "refs/heads/feat";
        // Proven absence: the attempt never landed.
        assert!(matches!(
            attempted_registration_verdict(reference, oid, None),
            AttemptedVerdict::Absent
        ));
        // Exact branch + head match: proceed to inspection/removal.
        assert!(matches!(
            attempted_registration_verdict(reference, oid, Some((Some(reference), Some(oid)))),
            AttemptedVerdict::Remove
        ));
        // Head moved since acquisition: retain.
        assert!(matches!(
            attempted_registration_verdict(reference, oid, Some((Some(reference), Some("other")))),
            AttemptedVerdict::Retain("registration does not match the expected branch/OID")
        ));
        // Wrong branch ref, and detached (no ref): retain.
        for branch_ref in [Some("refs/heads/main"), None] {
            assert!(matches!(
                attempted_registration_verdict(reference, oid, Some((branch_ref, Some(oid)))),
                AttemptedVerdict::Retain(_)
            ));
        }
    }

    #[test]
    fn confirmed_verdict_absent_remove_retain() {
        // Vanished registration after confirmation: retain.
        assert!(matches!(
            confirmed_registration_verdict(Some("refs/heads/feat"), Some("abc"), None),
            ConfirmedVerdict::Retain("confirmed registration vanished")
        ));
        // Fingerprint still exact: remove.
        assert!(matches!(
            confirmed_registration_verdict(
                Some("refs/heads/feat"),
                Some("abc"),
                Some((Some("refs/heads/feat"), Some("abc")))
            ),
            ConfirmedVerdict::Remove
        ));
        // Detached-at-confirmation evidence matches a detached
        // registration (both optionals None): remove.
        assert!(matches!(
            confirmed_registration_verdict(None, Some("abc"), Some((None, Some("abc")))),
            ConfirmedVerdict::Remove
        ));
        // Head or ref drift since confirmation: retain.
        for (evidence_ref, evidence_head, reg) in [
            (
                Some("refs/heads/feat"),
                Some("abc"),
                Some((Some("refs/heads/feat"), Some("xyz"))),
            ),
            (
                Some("refs/heads/feat"),
                Some("abc"),
                Some((None, Some("abc"))),
            ),
            (
                None,
                Some("abc"),
                Some((Some("refs/heads/feat"), Some("abc"))),
            ),
        ] {
            assert!(matches!(
                confirmed_registration_verdict(evidence_ref, evidence_head, reg),
                ConfirmedVerdict::Retain("registration fingerprint changed since confirmation")
            ));
        }
    }
}
