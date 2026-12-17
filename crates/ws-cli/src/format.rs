//! The CLI's single human-text formatter: pure renderers returning
//! `String`. Layout conventions (indents, alignment) live here and
//! nowhere else; `--json` output bypasses this module entirely.

use nu_bridge::CmdFlag;
use ws_commands::command_spec::{tree_children, tree_node, CommandNode, CommandSpec, COMMAND_TREE};
use ws_commands::Outcome;
use ws_core::error::WsError;
use ws_core::types::{ChildRmOutcome, Preview, RemovalOutcome, Workspace};

/// Aligned column table: widths sized to the widest cell (header
/// included), two-space gutters, last column unpadded.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let render_row = |cells: &[String]| {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if i + 1 == cells.len() {
                    c.clone()
                } else {
                    format!("{:<width$}", c, width = widths[i])
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    let header_row: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
    let mut lines = vec![render_row(&header_row)];
    lines.extend(rows.iter().map(|r| render_row(r)));
    lines.join("\n")
}

/// `label: value` lines with labels padded to the widest label.
pub fn fields(pairs: &[(&str, String)]) -> String {
    let width = pairs
        .iter()
        .map(|(label, _)| label.chars().count())
        .max()
        .unwrap_or(0);
    pairs
        .iter()
        .map(|(label, value)| format!("{label:<width$}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Plain lines, joined.
pub fn items(lines: &[String]) -> String {
    lines.join("\n")
}

/// A titled block: `title:` followed by the body indented two spaces.
pub fn section(title: &str, body: &str) -> String {
    let indented = body
        .lines()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{title}:\n{indented}")
}

/// One diagnostic: `error: <message>` plus an optional hint line.
pub fn error(e: &WsError, hint: Option<&str>) -> String {
    let mut out = format!("error: {}", e.message);
    if let Some(hint) = hint {
        out.push_str(&format!("\nhint: {hint}"));
    }
    out
}

fn preview(p: &Preview) -> String {
    let mut chunks = vec![format!("dry-run: {}", p.target)];
    if !p.actions.is_empty() {
        let lines: Vec<String> = p
            .actions
            .iter()
            .map(|a| format!("{} {}", a.kind, a.path))
            .collect();
        chunks.push(items(&lines));
    }
    if p.consumes_contents {
        chunks.push("(consumes directory contents)".to_string());
    }
    chunks.join("\n")
}

/// Human text for one erased handler outcome.
pub fn outcome(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Workspaces(rows) => {
            // Column choice is CLI presentation.
            let cells: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    vec![
                        r.name.clone(),
                        r.group.clone().unwrap_or_else(|| "-".to_string()),
                        r.kind.as_str().to_string(),
                        r.path.clone(),
                    ]
                })
                .collect();
            table(&["NAME", "GROUP", "KIND", "PATH"], &cells)
        }
        Outcome::Workspace(rec) => {
            // Destructured without `..`: a new `Workspace` field
            // fails compilation here until it is rendered.
            let Workspace {
                name,
                entry,
                path,
                group,
                kind,
                modified,
                children,
                manifest_error,
            } = rec;
            let mut flat: Vec<(&'static str, String)> = vec![
                ("name", name.clone()),
                ("entry", entry.clone()),
                ("path", path.clone()),
                ("group", group.clone().unwrap_or_else(|| "-".to_string())),
                ("kind", kind.as_str().to_string()),
            ];
            if let Some(m) = modified {
                flat.push(("modified", m.to_rfc3339()));
            }
            // Malformed manifest (`children: None`): the diagnostic
            // rides in place of the children block. When children
            // are present, `manifest_error` stays hidden.
            let children_section = match children {
                Some(list) if list.is_empty() => {
                    flat.push(("children", "(none)".to_string()));
                    None
                }
                Some(list) => {
                    let lines: Vec<String> = list
                        .iter()
                        .map(|c| {
                            format!(
                                "- {} ({}{}) {}",
                                c.name,
                                c.kind,
                                if c.owned { ", owned" } else { "" },
                                c.path
                            )
                        })
                        .collect();
                    Some(section("children", &items(&lines)))
                }
                None => {
                    if let Some(e) = manifest_error {
                        flat.push(("manifest_error", e.clone()));
                    }
                    None
                }
            };
            let mut chunks = vec![fields(&flat)];
            if let Some(section_text) = children_section {
                chunks.push(section_text);
            }
            chunks.join("\n")
        }
        Outcome::Child(child) => child.path.clone(),
        Outcome::Text(text) => text.clone(),
        Outcome::Statuses(rows) => {
            let cells: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    let dirty = match r.dirty {
                        Some(true) => "dirty",
                        Some(false) => "clean",
                        None => "unknown",
                    };
                    vec![
                        r.role.to_string(),
                        r.name.clone(),
                        r.kind.as_str().to_string(),
                        dirty.to_string(),
                        if r.missing {
                            format!("{} (missing)", r.path)
                        } else {
                            r.path.clone()
                        },
                    ]
                })
                .collect();
            let mut chunks = vec![table(&["ROLE", "NAME", "KIND", "STATE", "PATH"], &cells)];
            let errors: Vec<String> = rows
                .iter()
                .filter_map(|r| r.error.as_ref().map(|e| format!("  error: {e}")))
                .collect();
            if !errors.is_empty() {
                chunks.push(items(&errors));
            }
            chunks.join("\n")
        }
        Outcome::Checks(checks) => {
            let cells: Vec<Vec<String>> = checks
                .iter()
                .map(|c| {
                    vec![
                        c.check.clone(),
                        c.target.clone(),
                        if c.ok { "ok" } else { "FAIL" }.to_string(),
                        c.message.clone(),
                    ]
                })
                .collect();
            table(&["CHECK", "TARGET", "STATUS", "MESSAGE"], &cells)
        }
        Outcome::Removal(outcome) => match outcome {
            RemovalOutcome::Preview(p) => preview(p),
            RemovalOutcome::Done(r) => {
                if r.effects.is_empty() {
                    format!("removed {}", r.path)
                } else {
                    let lines: Vec<String> = r
                        .effects
                        .iter()
                        .map(|e| format!("{} {}", e.kind, e.path))
                        .collect();
                    items(&lines)
                }
            }
        },
        Outcome::ChildRm(outcome) => match outcome {
            ChildRmOutcome::Preview(p) => preview(p),
            ChildRmOutcome::Done(r) => fields(&[
                ("path", r.child.path.clone()),
                ("deleted", r.deleted.to_string()),
            ]),
        },
        Outcome::Completions(_) => String::new(),
    }
}

/// Quote a path for copy-paste into a shell command line: bare
/// when it consists only of unremarkable path characters,
/// single-quoted otherwise.
fn shell_quote(path: &str) -> String {
    let bare = !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'));
    if bare {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// Human text for one `ws rex` lifecycle outcome.
pub fn rex(outcome: &crate::rex_install::RexOutcome) -> String {
    use crate::rex_install::{probe_attempted, ArtifactClass, RexOutcome};
    match outcome {
        RexOutcome::Setup {
            already_linked,
            updated,
            link,
            module,
            entry_file,
        } => {
            let head = if !already_linked {
                "Rex module linked."
            } else if *updated {
                "Rex module updated."
            } else {
                "Rex module already linked."
            };
            let mut out = format!(
                "{head}\n\n{}",
                fields(&[
                    ("Link", link.display().to_string()),
                    ("Module", module.display().to_string()),
                    ("Config", entry_file.display().to_string()),
                ])
            );
            if !already_linked {
                out.push_str(
                    "\n\nNext steps:\n  1. Add this line to the config file (not modified by ws):\n     require(\"ws_rex\").setup()\n  2. Check and reload Rex:\n     rex config check\n     rex config reload",
                );
            } else {
                out.push_str(
                    "\n\nEnsure the config contains require(\"ws_rex\").setup().\nIf needed, run rex config check and rex config reload.",
                );
            }
            out
        }
        RexOutcome::Status {
            link,
            module,
            entry_file,
            ws_bin,
            store_bin,
            ws_ok,
            store_ok,
            artifact,
            helper_protocol,
            helper_coordinator,
        } => {
            let binding = |bin: &Option<String>, ok: bool| match bin {
                None => "not configured".to_string(),
                Some(p) => format!("{}  {p}", if ok { "ok" } else { "unavailable" }),
            };
            let (protocol, coordinator) = match helper_protocol {
                Some(p) => (
                    p.to_string(),
                    match helper_coordinator {
                        Some(true) => "supported".to_string(),
                        Some(false) => "not supported".to_string(),
                        None => "unknown".to_string(),
                    },
                ),
                None if probe_attempted(*store_ok, artifact.classification) => {
                    ("unavailable".to_string(), "unknown".to_string())
                }
                None => ("not probed".to_string(), "not probed".to_string()),
            };
            let mut chunks = vec![
                "Rex module linked.".to_string(),
                fields(&[
                    ("Artifact", artifact.classification.as_str().to_string()),
                    ("Link", link.display().to_string()),
                    ("Module", module.display().to_string()),
                    ("Config", entry_file.display().to_string()),
                ]),
                section(
                    "Bindings",
                    &fields(&[
                        ("ws", binding(ws_bin, *ws_ok)),
                        ("ws-rex-helper", binding(store_bin, *store_ok)),
                    ]),
                ),
                section(
                    "Helper",
                    &fields(&[("Protocol", protocol), ("Coordinator", coordinator)]),
                ),
            ];
            let config_arg = shell_quote(&entry_file.display().to_string());
            let bindings_broken = !ws_ok || !store_ok;
            let hint = match artifact.classification {
                ArtifactClass::Modified | ArtifactClass::Unknown => {
                    let what = if artifact.classification == ArtifactClass::Modified {
                        "locally modified module"
                    } else {
                        "unrecognized module file"
                    };
                    if bindings_broken {
                        format!(
                            "hint: run `ws rex setup --force --config {config_arg}` to replace the {what} and restore the bindings."
                        )
                    } else {
                        format!(
                            "hint: run `ws rex setup --force --config {config_arg}` to replace the {what}."
                        )
                    }
                }
                ArtifactClass::Legacy | ArtifactClass::Stale => {
                    let action = if artifact.classification == ArtifactClass::Legacy {
                        "to migrate the legacy installation"
                    } else {
                        "to update the stale template"
                    };
                    if bindings_broken {
                        format!(
                            "hint: run `ws rex setup --config {config_arg}` {action} and restore the bindings."
                        )
                    } else {
                        format!("hint: run `ws rex setup --config {config_arg}` {action}.")
                    }
                }
                ArtifactClass::Current => {
                    if bindings_broken {
                        format!(
                            "hint: run `ws rex setup --config {config_arg}` to restore the missing bindings."
                        )
                    } else {
                        String::new()
                    }
                }
            };
            if !hint.is_empty() {
                chunks.push(hint);
            }
            chunks.join("\n\n")
        }
        RexOutcome::Unlink {
            removed,
            link,
            entry_file,
        } => {
            if *removed {
                format!(
                    "Rex module unlinked.\n\n{}\n\nNext step:\n  Remove any require(\"ws_rex\") calls from the config file.",
                    fields(&[
                        ("Link", link.display().to_string()),
                        ("Config", entry_file.display().to_string()),
                    ])
                )
            } else {
                format!(
                    "Rex module already unlinked.\n\n{}",
                    fields(&[("Link", link.display().to_string())])
                )
            }
        }
    }
}

/// Indent for note continuation lines under a usage line.
const NOTE_INDENT: &str = "    ";

fn usage_flags(spec: &CommandSpec, allowed: Option<&[&str]>) -> String {
    fn one(f: &CmdFlag) -> String {
        let short = f.short.map(|c| format!("/-{c}")).unwrap_or_default();
        if f.takes_value {
            format!("[--{}{} {}]", f.long, short, f.value_name)
        } else {
            format!("[--{}{}]", f.long, short)
        }
    }
    let flags: Vec<&CmdFlag> = spec
        .flags
        .iter()
        .filter(|f| allowed.is_none_or(|a| a.contains(&f.long)))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    let mut seen_groups: Vec<&str> = Vec::new();
    for f in &flags {
        match f.group {
            Some(g) => {
                if seen_groups.contains(&g) {
                    continue;
                }
                seen_groups.push(g);
                let alts: Vec<String> = flags
                    .iter()
                    .filter(|x| x.group == Some(g))
                    .map(|x| one(x))
                    .collect();
                let inner: Vec<&str> = alts.iter().map(|a| &a[1..a.len() - 1]).collect();
                parts.push(format!("[{}]", inner.join(" | ")));
            }
            None => parts.push(one(f)),
        }
    }
    if spec.json {
        parts.push("[--json]".to_string());
    }
    parts.join(" ")
}

fn usage_line_named(spec: &CommandSpec, display: &str, allowed: Option<&[&str]>) -> String {
    let mut line = format!("  ws {display}");
    if !spec.arg_usage.is_empty() {
        line.push(' ');
        line.push_str(spec.arg_usage);
    }
    let flags = usage_flags(spec, allowed);
    if !flags.is_empty() {
        line.push(' ');
        line.push_str(&flags);
    }
    line
}

/// One usage line for a tree leaf, with the spec's note (if any) on
/// indented continuation lines.
fn usage_line(node: &CommandNode) -> String {
    let mut line = usage_line_named(node.spec, &node.display_name(), node.flags);
    if let Some(note) = node.spec.note {
        for text in note.lines() {
            line.push('\n');
            line.push_str(NOTE_INDENT);
            line.push_str(text);
        }
    }
    line
}

/// The full usage text, generated from the command inventory.
pub fn usage() -> String {
    let mut out = String::from("ws — workspace manager\n\nUSAGE:\n");
    let lines: Vec<String> = COMMAND_TREE
        .iter()
        .filter(|n| !n.hidden)
        .map(usage_line)
        .collect();
    out.push_str(&lines.join("\n"));
    out.push_str("\n  ws help");
    out
}

/// Help for a resolved tree path: a leaf renders its spec (with the
/// node's flag filter applied), a group prefix lists its children.
pub fn help_for_path(path: &[&str]) -> Option<String> {
    if let Some(node) = tree_node(path) {
        let spec = node.spec;
        let display = node.display_name();
        let mut out = if spec.description.is_empty() {
            format!("ws {display}\n")
        } else {
            format!("ws {display} — {}\n", spec.description)
        };
        out.push_str("\nUSAGE\n");
        out.push_str(&usage_line(node));
        out.push('\n');
        if !spec.positionals.is_empty() {
            out.push_str("\nARGUMENTS\n");
            for p in spec.positionals {
                let shown = if p.required {
                    p.name.to_uppercase()
                } else {
                    format!("[{}]", p.name.to_uppercase())
                };
                out.push_str(&format!("  {shown}  {}\n", p.description));
            }
        }
        let mut option_lines: Vec<String> = spec
            .flags
            .iter()
            .filter(|f| node.allows_flag(f.long))
            .map(|f| {
                let short = f.short.map(|c| format!("/-{c}")).unwrap_or_default();
                let value = if f.takes_value {
                    format!(" {}", f.value_name)
                } else {
                    String::new()
                };
                format!("  --{}{}{}  {}", f.long, short, value, f.description)
            })
            .collect();
        if spec.json {
            option_lines.push("  --json  Emit one JSON value on stdout".to_string());
        }
        if !option_lines.is_empty() {
            out.push_str("\nOPTIONS\n");
            out.push_str(&option_lines.join("\n"));
            out.push('\n');
        }
        return Some(out.trim_end().to_string());
    }
    let children = tree_children(path);
    if children.is_empty() {
        return None;
    }
    let joined = path.join(" ");
    let shared_desc = if children
        .iter()
        .all(|c| c.spec.slug == children[0].spec.slug)
    {
        children[0].spec.description
    } else {
        ""
    };
    let mut out = if shared_desc.is_empty() {
        format!("ws {joined}\n")
    } else {
        format!("ws {joined} — {shared_desc}\n")
    };
    out.push_str("\nUSAGE\n");
    for child in &children {
        out.push_str(&usage_line(child));
        out.push('\n');
    }
    Some(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_commands::command_spec::COMMANDS;
    use ws_core::types::{Child, Timestamp};

    #[test]
    fn usage_matches_golden() {
        let expected = "\
ws — workspace manager

USAGE:
  ws list [--group/-g GROUP] [--kind/-k KIND] [--json]
  ws info [TARGET] [--json]
  ws path [TARGET] [--pick/-p] [--lenient]
  ws create NAME_OR_PATH [--group/-g GROUP] [--git] [--json]
  ws child add TARGET [--parent/-p PARENT] [--owned] [--json]
  ws child rm CHILD [--parent/-p PARENT] [--delete] [--force/-f] [--dry-run] [--json]
  ws worktree add BRANCH [--repo/-r REPO] [--base/-b REF] [--dest/-d PATH | --parent/-p PARENT] [--json]
  ws worktree rm [TARGET] [--force/-f] [--dry-run] [--json]
  ws rm TARGET [--recursive/-r] [--force/-f] [--dry-run] [--json]
    Removing a workspace consumes its ordinary contents, including
    unregistered directories inside it; registered children are checked.
  ws status [TARGET] [--json]
  ws doctor [--json]
  ws rex setup [--config PATH] [--force] [--json]
  ws rex status [--config PATH] [--json]
  ws rex unlink [--config PATH] [--json]
  ws help";
        assert_eq!(usage(), expected);
    }

    #[test]
    fn help_renders_from_the_inventory() {
        assert_eq!(
            help_for_path(&["list"]).unwrap(),
            "ws list — List discovered workspaces\n\
             \n\
             USAGE\n\
             \x20 ws list [--group/-g GROUP] [--kind/-k KIND] [--json]\n\
             \n\
             OPTIONS\n\
             \x20 --group/-g GROUP  Filter by configured group name\n\
             \x20 --kind/-k KIND  Filter by kind (default, repo, worktree)\n\
             \x20 --json  Emit one JSON value on stdout"
        );
        let wt = help_for_path(&["worktree"]).unwrap();
        assert!(wt.contains("ws worktree add") && wt.contains("ws worktree rm"));
        let child = help_for_path(&["child"]).unwrap();
        assert!(child.contains("ws child add") && child.contains("ws child rm"));
        for c in COMMANDS.iter().filter(|c| c.cli) {
            let segments: Vec<&str> = c.cli_name.split(' ').collect();
            assert!(
                help_for_path(&segments).is_some(),
                "help for {}",
                c.cli_name
            );
        }
        assert!(help_for_path(&["frobnicate"]).is_none());
        // rm spells out the target and the consumption note. The
        // ARGUMENTS list brackets it (parser-optional; the handler
        // rejects a missing target), the USAGE line does not.
        let rm = help_for_path(&["rm"]).unwrap();
        assert!(rm.contains("ws rm TARGET "));
        assert!(rm.contains("[TARGET]  Workspace target (required; name it explicitly)"));
        assert!(rm.contains("consumes its ordinary contents"));
    }

    #[test]
    fn rex_help_renders_per_leaf() {
        let group = help_for_path(&["rex"]).unwrap();
        assert!(
            group.contains("ws rex setup [--config PATH] [--force] [--json]"),
            "{group}"
        );
        assert!(
            group.contains("ws rex status [--config PATH] [--json]"),
            "{group}"
        );
        let setup = help_for_path(&["rex", "setup"]).unwrap();
        assert!(setup.starts_with("ws rex setup —"), "{setup}");
        assert!(setup.contains("--force"), "{setup}");
        let status = help_for_path(&["rex", "status"]).unwrap();
        assert!(!status.contains("--force  "), "{status}");
    }

    #[test]
    fn table_sizes_to_content() {
        assert_eq!(
            table(
                &["A", "BB"],
                &[
                    vec!["x".to_string(), "yy".to_string()],
                    vec!["zzz".to_string(), "w".to_string()]
                ]
            ),
            "A    BB\nx    yy\nzzz  w"
        );
    }

    #[test]
    fn fields_pad_labels_to_widest() {
        assert_eq!(
            fields(&[("a", "1".to_string()), ("long", "2".to_string())]),
            "a   : 1\nlong: 2"
        );
    }

    #[test]
    fn checks_render_as_table() {
        let outcome = Outcome::Checks(vec![ws_core::types::Check {
            check: "config".to_string(),
            target: "t".to_string(),
            ok: true,
            message: "m".to_string(),
        }]);
        assert_eq!(
            super::outcome(&outcome),
            "CHECK   TARGET  STATUS  MESSAGE\nconfig  t       ok      m"
        );
    }

    #[test]
    fn status_missing_keeps_path() {
        let row = ws_core::types::StatusRow {
            role: ws_core::types::StatusRole::Workspace,
            name: "w".to_string(),
            path: "/gone".to_string(),
            kind: ws_core::types::Kind::Repo,
            owned: false,
            missing: true,
            branch: None,
            dirty: None,
            changes: None,
            ahead: None,
            behind: None,
            error: None,
        };
        let text = super::outcome(&Outcome::Statuses(vec![row]));
        assert!(text.contains("/gone (missing)"), "{text}");
        assert!(text.contains("unknown"), "{text}");
    }

    #[test]
    fn preview_renders_dry_run_block() {
        let p = Preview {
            target: "work/x".to_string(),
            actions: vec![ws_core::types::Effect::new(
                ws_core::types::EffectKind::RemoveDir,
                "/p".to_string(),
            )],
            consumes_contents: true,
        };
        assert_eq!(
            super::outcome(&Outcome::Removal(RemovalOutcome::Preview(p))),
            "dry-run: work/x\nremove_dir /p\n(consumes directory contents)"
        );
    }

    #[test]
    fn error_renders_with_hint() {
        let e = WsError::usage("unknown command: lst");
        assert_eq!(
            super::error(&e, Some("did you mean 'list'?")),
            "error: unknown command: lst\nhint: did you mean 'list'?"
        );
        assert_eq!(super::error(&e, None), "error: unknown command: lst");
    }

    fn demo_workspace() -> Workspace {
        Workspace {
            name: "demo-name".into(),
            entry: "/entry/demo".into(),
            path: "/tmp/demo".into(),
            group: Some("work".into()),
            kind: ws_core::types::Kind::Repo,
            modified: Some(Timestamp(time::OffsetDateTime::UNIX_EPOCH)),
            children: Some(vec![Child {
                name: "kid".into(),
                path: "/tmp/demo/kid".into(),
                raw_path: "kid".into(),
                owned: true,
                kind: ws_core::types::Kind::Default,
                missing: false,
            }]),
            manifest_error: Some("bad manifest".into()),
        }
    }

    fn rex_path(suffix: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("/tmp/demo/{suffix}"))
    }

    fn rex_artifact(
        classification: crate::rex_install::ArtifactClass,
    ) -> crate::rex_install::ArtifactInfo {
        use crate::rex_install::ArtifactClass;
        crate::rex_install::ArtifactInfo {
            legacy: classification == ArtifactClass::Legacy,
            format: Some(2),
            protocol: Some(3),
            template_sha256: Some("0e16".to_string()),
            intact: classification != ArtifactClass::Modified,
            current: classification == ArtifactClass::Current,
            classification,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rex_status(
        classification: crate::rex_install::ArtifactClass,
        ws_bin: Option<String>,
        store_bin: Option<String>,
        ws_ok: bool,
        store_ok: bool,
        helper_protocol: Option<i64>,
        helper_coordinator: Option<bool>,
    ) -> crate::rex_install::RexOutcome {
        crate::rex_install::RexOutcome::Status {
            link: rex_path("cfg/rex/ws_rex.lua"),
            module: rex_path("data/ws/rex/ws.lua"),
            entry_file: rex_path("cfg/rex/init.lua"),
            ws_bin,
            store_bin,
            ws_ok,
            store_ok,
            artifact: rex_artifact(classification),
            helper_protocol,
            helper_coordinator,
        }
    }

    #[test]
    fn rex_setup_goldens() {
        use crate::rex_install::RexOutcome;
        let fields_text = "Link  : /tmp/demo/cfg/rex/ws_rex.lua\nModule: /tmp/demo/data/ws/rex/ws.lua\nConfig: /tmp/demo/cfg/rex/init.lua";
        let setup = |already_linked: bool, updated: bool| RexOutcome::Setup {
            already_linked,
            updated,
            link: rex_path("cfg/rex/ws_rex.lua"),
            module: rex_path("data/ws/rex/ws.lua"),
            entry_file: rex_path("cfg/rex/init.lua"),
        };
        let linked = format!(
            "Rex module linked.\n\n{fields_text}\n\nNext steps:\n  1. Add this line to the config file (not modified by ws):\n     require(\"ws_rex\").setup()\n  2. Check and reload Rex:\n     rex config check\n     rex config reload"
        );
        // Fresh link (module written) and re-link of an already
        // current module render identically: both are first links
        // from the user's point of view.
        assert_eq!(super::rex(&setup(false, true)), linked);
        assert_eq!(super::rex(&setup(false, false)), linked);
        let ensure = "Ensure the config contains require(\"ws_rex\").setup().\nIf needed, run rex config check and rex config reload.";
        assert_eq!(
            super::rex(&setup(true, false)),
            format!("Rex module already linked.\n\n{fields_text}\n\n{ensure}")
        );
        assert_eq!(
            super::rex(&setup(true, true)),
            format!("Rex module updated.\n\n{fields_text}\n\n{ensure}")
        );
    }

    #[test]
    fn rex_status_goldens() {
        use crate::rex_install::ArtifactClass;
        let (link, module, entry) = (
            "/tmp/demo/cfg/rex/ws_rex.lua",
            "/tmp/demo/data/ws/rex/ws.lua",
            "/tmp/demo/cfg/rex/init.lua",
        );
        let (ws, store) = ("/tmp/demo/bin/ws", "/tmp/demo/bin/ws-rex-helper");
        let top = |word: &str| {
            format!(
                "Rex module linked.\n\nArtifact: {word}\nLink    : {link}\nModule  : {module}\nConfig  : {entry}"
            )
        };
        let bindings_ok =
            format!("Bindings:\n  ws           : ok  {ws}\n  ws-rex-helper: ok  {store}");
        // Healthy: probed helper, no remediation.
        assert_eq!(
            super::rex(&rex_status(
                ArtifactClass::Current,
                Some(ws.to_string()),
                Some(store.to_string()),
                true,
                true,
                Some(3),
                Some(true),
            )),
            format!(
                "{}\n\n{bindings_ok}\n\nHelper:\n  Protocol   : 3\n  Coordinator: supported",
                top("current")
            )
        );
        // Broken helper binding: report stays on the success path;
        // the probe was never attempted (helper not executable).
        assert_eq!(
            super::rex(&rex_status(
                ArtifactClass::Current,
                Some(ws.to_string()),
                Some(store.to_string()),
                true,
                false,
                None,
                None,
            )),
            format!(
                "{}\n\nBindings:\n  ws           : ok  {ws}\n  ws-rex-helper: unavailable  {store}\n\nHelper:\n  Protocol   : not probed\n  Coordinator: not probed\n\nhint: run `ws rex setup --config {entry}` to restore the missing bindings.",
                top("current")
            )
        );
        // Modified artifact: never probed, --force remediation.
        assert_eq!(
            super::rex(&rex_status(
                ArtifactClass::Modified,
                Some(ws.to_string()),
                Some(store.to_string()),
                true,
                true,
                None,
                None,
            )),
            format!(
                "{}\n\n{bindings_ok}\n\nHelper:\n  Protocol   : not probed\n  Coordinator: not probed\n\nhint: run `ws rex setup --force --config {entry}` to replace the locally modified module.",
                top("modified")
            )
        );
        // Probe attempted (executable helper, intact artifact) but
        // unanswered: `unavailable`/`unknown`, no hint.
        assert_eq!(
            super::rex(&rex_status(
                ArtifactClass::Current,
                Some(ws.to_string()),
                Some(store.to_string()),
                true,
                true,
                None,
                None,
            )),
            format!(
                "{}\n\n{bindings_ok}\n\nHelper:\n  Protocol   : unavailable\n  Coordinator: unknown",
                top("current")
            )
        );
        // Unconfigured bindings.
        assert_eq!(
            super::rex(&rex_status(
                ArtifactClass::Current,
                None,
                None,
                false,
                false,
                None,
                None,
            )),
            format!(
                "{}\n\nBindings:\n  ws           : not configured\n  ws-rex-helper: not configured\n\nHelper:\n  Protocol   : not probed\n  Coordinator: not probed\n\nhint: run `ws rex setup --config {entry}` to restore the missing bindings.",
                top("current")
            )
        );
        // Combined modified artifact + missing helper binding: one
        // coherent --force remediation.
        assert_eq!(
            super::rex(&rex_status(
                ArtifactClass::Modified,
                Some(ws.to_string()),
                None,
                true,
                false,
                None,
                None,
            )),
            format!(
                "{}\n\nBindings:\n  ws           : ok  {ws}\n  ws-rex-helper: not configured\n\nHelper:\n  Protocol   : not probed\n  Coordinator: not probed\n\nhint: run `ws rex setup --force --config {entry}` to replace the locally modified module and restore the bindings.",
                top("modified")
            )
        );
    }

    #[test]
    fn rex_unlink_goldens() {
        use crate::rex_install::RexOutcome;
        let unlink = |removed: bool| RexOutcome::Unlink {
            removed,
            link: rex_path("cfg/rex/ws_rex.lua"),
            entry_file: rex_path("cfg/rex/init.lua"),
        };
        assert_eq!(
            super::rex(&unlink(true)),
            "Rex module unlinked.\n\nLink  : /tmp/demo/cfg/rex/ws_rex.lua\nConfig: /tmp/demo/cfg/rex/init.lua\n\nNext step:\n  Remove any require(\"ws_rex\") calls from the config file."
        );
        assert_eq!(
            super::rex(&unlink(false)),
            "Rex module already unlinked.\n\nLink: /tmp/demo/cfg/rex/ws_rex.lua"
        );
    }

    /// Byte-exact pins for the `Workspace` detail rendering,
    /// captured from the pre-refactor field-table implementation.
    /// `demo_workspace` deliberately carries both children and a
    /// manifest error: the error stays hidden while children render.
    #[test]
    fn workspace_detail_goldens() {
        let demo = demo_workspace();
        assert_eq!(
            super::outcome(&Outcome::Workspace(demo.clone())),
            "name    : demo-name\nentry   : /entry/demo\npath    : /tmp/demo\ngroup   : work\nkind    : repo\nmodified: 1970-01-01T00:00:00Z\nchildren:\n  - kid (default, owned) /tmp/demo/kid"
        );
        let malformed = Workspace {
            children: None,
            manifest_error: Some("bad manifest".into()),
            group: None,
            modified: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspace(malformed)),
            "name          : demo-name\nentry         : /entry/demo\npath          : /tmp/demo\ngroup         : -\nkind          : repo\nmanifest_error: bad manifest"
        );
        let both_none = Workspace {
            children: None,
            manifest_error: None,
            group: None,
            modified: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspace(both_none)),
            "name : demo-name\nentry: /entry/demo\npath : /tmp/demo\ngroup: -\nkind : repo"
        );
        let empty_children = Workspace {
            children: Some(vec![]),
            manifest_error: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspace(empty_children)),
            "name    : demo-name\nentry   : /entry/demo\npath    : /tmp/demo\ngroup   : work\nkind    : repo\nmodified: 1970-01-01T00:00:00Z\nchildren: (none)"
        );
    }

    #[test]
    fn workspaces_table_golden() {
        let demo = demo_workspace();
        let bare = Workspace {
            name: "bare".into(),
            path: "/tmp/bare".into(),
            group: None,
            ..demo.clone()
        };
        assert_eq!(
            super::outcome(&Outcome::Workspaces(vec![demo, bare])),
            "NAME       GROUP  KIND  PATH\ndemo-name  work   repo  /tmp/demo\nbare       -      repo  /tmp/bare"
        );
    }
}
