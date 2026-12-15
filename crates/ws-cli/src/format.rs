//! The CLI's single human-text formatter: pure renderers returning
//! `String`. Layout conventions (indents, alignment) live here and
//! nowhere else; `--json` output bypasses this module entirely.

use nu_bridge::CmdFlag;
use ws_core::command_spec::{tree_children, tree_node, CommandNode, CommandSpec, COMMAND_TREE};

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
    let lines: Vec<String> = COMMAND_TREE.iter().map(usage_line).collect();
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
    use ws_core::command_spec::COMMANDS;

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
}
