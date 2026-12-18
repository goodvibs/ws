//! Handler adapters: transport arguments in, core requests across,
//! erased dispatch outcomes out.
//!
//! Each function converts one transport args struct into the core
//! operation's typed request and lifts the concrete result into
//! [`Outcome`]. Conversion is explicit and field-by-field; adapter
//! behaviors that are not domain inputs (the `path --pick` terminal
//! UI) never reach this layer.

use crate::args::{
    ChildAddArgs, ChildRmArgs, CompleteArgs, CreateArgs, DoctorArgs, InfoArgs, ListArgs, PathArgs,
    RmArgs, StatusArgs, WorktreeAddArgs, WorktreeRmArgs,
};
use crate::command_spec::RexAction;
use crate::Outcome;
use std::path::PathBuf;
use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::requests::{
    ChildAddRequest, ChildRmRequest, CompleteRequest, CreateRequest, ListRequest, RmRequest,
    TargetRequest, WorktreeAddRequest, WorktreeDest, WorktreeRmRequest,
};

pub fn list_workspaces(ctx: &Context, args: &ListArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspaces(ws_core::ops::list_workspaces(
        ctx,
        &ListRequest {
            group: args.group.clone(),
            kind: args.kind.map(|k| k.0),
        },
    )?))
}

pub fn info(ctx: &Context, args: &InfoArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(ws_core::ops::info(
        ctx,
        &TargetRequest {
            target: args.target.clone(),
        },
    )?))
}

pub fn resolve_path(ctx: &Context, args: &PathArgs) -> WsResult<Outcome> {
    let request = TargetRequest {
        target: args.target.clone(),
    };
    // The transport `lenient` flag selects a differently-named core
    // operation (absent-workspace identity resolution); it is not a
    // mode of strict resolution and never enters the domain request.
    let text = if args.lenient {
        ws_core::ops::resolve_absent_workspace_identity(ctx, &request)?
    } else {
        ws_core::ops::resolve_path(ctx, &request)?
    };
    Ok(Outcome::Text(text))
}

pub fn create_workspace(ctx: &Context, args: &CreateArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(ws_core::ops::create_workspace(
        ctx,
        &CreateRequest {
            name_or_path: args.name_or_path.clone(),
            group: args.group.clone(),
            git: args.git,
        },
    )?))
}

pub fn child_add(ctx: &Context, args: &ChildAddArgs) -> WsResult<Outcome> {
    Ok(Outcome::Child(ws_core::ops::child_add(
        ctx,
        &ChildAddRequest {
            target: args.target.clone(),
            parent: args.parent.clone(),
            owned: args.owned,
        },
    )?))
}

pub fn child_remove(ctx: &Context, args: &ChildRmArgs) -> WsResult<Outcome> {
    Ok(Outcome::ChildRm(ws_core::removal::child_remove(
        ctx,
        &ChildRmRequest {
            target: args.target.clone(),
            parent: args.parent.clone(),
            delete: args.delete,
            force: args.force,
            dry_run: args.dry_run,
        },
    )?))
}

pub fn worktree_add(ctx: &Context, args: &WorktreeAddArgs) -> WsResult<Outcome> {
    Ok(Outcome::Workspace(ws_core::worktree::worktree_add(
        ctx,
        &WorktreeAddRequest {
            branch: args.branch.clone(),
            repo: args.repo.clone(),
            base: args.base.clone(),
            dest: match (&args.dest, &args.parent) {
                (Some(d), _) => WorktreeDest::Path(d.clone()),
                (_, Some(p)) => WorktreeDest::Parent(p.clone()),
                _ => WorktreeDest::Default,
            },
        },
    )?))
}

pub fn worktree_remove(ctx: &Context, args: &WorktreeRmArgs) -> WsResult<Outcome> {
    Ok(Outcome::Removal(ws_core::removal::worktree_remove(
        ctx,
        &WorktreeRmRequest {
            target: args.target.clone(),
            force: args.force,
            dry_run: args.dry_run,
        },
    )?))
}

pub fn remove_workspace(ctx: &Context, args: &RmArgs) -> WsResult<Outcome> {
    Ok(Outcome::Removal(ws_core::removal::remove_workspace(
        ctx,
        &RmRequest {
            target: args.target.clone(),
            recursive: args.recursive,
            force: args.force,
            dry_run: args.dry_run,
        },
    )?))
}

pub fn workspace_status(ctx: &Context, args: &StatusArgs) -> WsResult<Outcome> {
    Ok(Outcome::Statuses(ws_core::ops::workspace_status(
        ctx,
        &TargetRequest {
            target: args.target.clone(),
        },
    )?))
}

pub fn doctor(ctx: &Context, _args: &DoctorArgs) -> WsResult<Outcome> {
    Ok(Outcome::Checks(ws_core::ops::doctor(ctx)?))
}

pub fn complete(ctx: &Context, args: &CompleteArgs) -> WsResult<Outcome> {
    Ok(Outcome::Completions(ws_core::ops::complete(
        ctx,
        &CompleteRequest { kind: args.kind.0 },
    )?))
}

// ---------------------------------------------------------------------------
// CLI execution boundary
//
// Shared inventory commands dispatch through their `HandleArgs`
// impls with a plain `&Context` (the same impls the Nushell plugin
// uses; see `crate::cli_parse::execute`). The rex leaves
// additionally need the calling binary's own executable location —
// only the CLI front door knows it — so CLI execution takes a
// `CliContext` and returns a `CliOutcome`: shared targets receive
// `core`, rex targets receive the install paths derived from `exe`.
// Installer execution is gated on the `rex-install` feature.

/// Inputs only a CLI front door can supply: the domain `Context`
/// plus the absolute path of the calling `ws` binary (`None` when
/// it cannot be located, exactly like a failed `current_exe`).
pub struct CliContext<'a> {
    pub core: &'a Context,
    pub exe: Option<PathBuf>,
}

/// The result of CLI execution: the shared erased [`Outcome`] for
/// inventory commands, or the installer's own typed outcome for
/// `rex`. Kept separate from `Outcome` so the Nushell surface —
/// which has no rex commands — never matches a variant it cannot
/// produce.
#[derive(Debug)]
pub enum CliOutcome {
    Standard(Outcome),
    #[cfg(feature = "rex-install")]
    Rex(ws_rex::install::InstallOutcome),
}

/// Execute one `rex` lifecycle action from typed parts. `force` is
/// read only for `Setup` (the other actions' clap payloads have no
/// such field, so `--force` there is a parse error). Installer
/// execution is gated on the `rex-install` feature; without it this
/// is the not-compiled-in usage error.
#[cfg(feature = "rex-install")]
pub fn execute_rex(
    cli: &CliContext,
    action: RexAction,
    config: Option<String>,
    force: bool,
) -> WsResult<CliOutcome> {
    let paths = ws_rex::install::InstallPaths {
        ws_bin: cli.exe.as_ref().map(|e| ws_rex::install::absolute(e)),
    };
    let request = match action {
        RexAction::Setup => ws_rex::install::RexInstallRequest::Setup { config, force },
        RexAction::Status => ws_rex::install::RexInstallRequest::Status { config },
        RexAction::Unlink => ws_rex::install::RexInstallRequest::Unlink { config },
    };
    Ok(CliOutcome::Rex(ws_rex::install::execute(
        cli.core, &paths, request,
    )?))
}

#[cfg(not(feature = "rex-install"))]
pub fn execute_rex(
    _cli: &CliContext,
    _action: RexAction,
    _config: Option<String>,
    _force: bool,
) -> WsResult<CliOutcome> {
    Err(WsError::usage(
        "rex install support is not compiled into this binary (rex-install feature)",
    ))
}

/// The single JSON projection for a successful `ws rex` outcome:
/// one `"status":"ok"` envelope per variant.
#[cfg(feature = "rex-install")]
pub fn rex_json_value(outcome: &ws_rex::install::InstallOutcome) -> serde_json::Value {
    use ws_rex::install::InstallOutcome;
    match outcome {
        InstallOutcome::Setup {
            already_linked,
            updated,
            link,
            module,
            entry_file,
        } => serde_json::json!({
            "status": "ok",
            "already_linked": already_linked,
            "updated": updated,
            "link": link.to_string_lossy(),
            "module": module.to_string_lossy(),
            "entry_file": entry_file.to_string_lossy(),
        }),
        InstallOutcome::Status {
            link,
            module,
            entry_file,
            ws_bin,
            ws_ok,
        } => {
            serde_json::json!({
                "status": "ok",
                "link": link.to_string_lossy(),
                "module": module.to_string_lossy(),
                "entry_file": entry_file.to_string_lossy(),
                "ws_bin": ws_bin,
                "ws_ok": ws_ok,
            })
        }
        InstallOutcome::Unlink {
            removed,
            link,
            entry_file,
        } => serde_json::json!({
            "status": "ok",
            "link": link.to_string_lossy(),
            "removed": removed,
            "entry_file": entry_file.to_string_lossy(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Domain-error channel (CLI front doors)
//
// Parse failures never reach this type: they are
// `crate::cli_parse::CliFailure` (raw clap render, or its JSON
// diagnostic projection) handled by the front door directly.
// `CliError` carries only post-parse domain/transport errors,
// whose JSON-ness comes from the parsed root `--json` flag.

/// The CLI failure channel for domain errors: the diagnostic plus
/// whether `--json` was requested (JSON diagnostic on stderr).
#[derive(Debug)]
pub struct CliError {
    pub error: WsError,
    pub json: bool,
}

impl CliError {
    pub fn from_error(error: WsError, json: bool) -> Self {
        CliError { error, json }
    }
}
