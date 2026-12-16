//! Generated shell surfaces, derived from the command registry.
//!
//! The mechanical `mod.nu` wrappers and the Rex Lua adapter's `ws` argv
//! table are emitted from `SIGMETAS` (the same metadata the plugin builds
//! signatures from) by these functions. `cargo run -p ws-gen` regenerates
//! the checked-in marked regions; the tests below pin them byte-for-byte.

use crate::command_spec::{nu_return_for, COMMANDS, PLUGIN_PREFIX, SIGMETAS};
use nu_bridge::{SigMeta, SigShape};

/// `shell_owned` is a `ws` assembly policy (see `CommandSpec`), joined
/// onto signature metadata by CLI name for wrapper generation.
fn is_shell_owned(meta: &SigMeta) -> bool {
    COMMANDS
        .iter()
        .find(|s| s.cli_name == meta.cli_name)
        .is_some_and(|s| s.shell_owned)
}

/// Full plugin command name for a wrapper call: registry prefix +
/// canonical slug (the same rule the bridge applies at registration).
fn plugin_name(meta: &SigMeta) -> String {
    format!("{PLUGIN_PREFIX}{}", meta.name)
}

/// The generated region of `nu/ws/mod.nu`: pass-through wrappers for every
/// registered command except shell-owned ones (`path` — handwritten, it
/// owns `--pick`) and `complete` (Nu-internal, no public wrapper).
pub fn mod_nu_region() -> String {
    let mut out = format!("const WS_VERSION = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    for meta in SIGMETAS
        .iter()
        .filter(|m| !m.cli_name.is_empty() && !is_shell_owned(m))
    {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&wrapper(meta));
    }
    out
}

fn shape_type(shape: SigShape) -> &'static str {
    match shape {
        SigShape::Path => "path",
        SigShape::Str => "string",
    }
}

fn completion_suffix(completion: Option<&'static str>) -> String {
    match completion {
        Some(kind) => format!("@complete-{kind}"),
        None => String::new(),
    }
}

fn wrapper(meta: &SigMeta) -> String {
    let name = if meta.cli_name.contains(' ') {
        format!("\"{}\"", meta.cli_name)
    } else {
        meta.cli_name.to_string()
    };
    let mut params: Vec<(String, &str)> = Vec::new();
    let mut call_args: Vec<String> = Vec::new();
    for p in meta.positionals {
        let ty = shape_type(p.shape);
        let comp = completion_suffix(p.completion);
        let head = if p.required {
            format!("{}: {ty}{comp}", p.name)
        } else {
            format!("{}?: {ty}{comp}", p.name)
        };
        params.push((head, p.description));
        call_args.push(format!("${}", p.name));
    }
    for f in meta.flags {
        let var = f.long.replace('-', "_");
        let short = match f.short {
            Some(c) => format!(" (-{c})"),
            None => String::new(),
        };
        let comp = completion_suffix(f.completion);
        let head = if f.takes_value {
            format!("--{}{short}: {}{comp}", f.long, shape_type(f.shape))
        } else {
            format!("--{}{short}", f.long)
        };
        params.push((head, f.description));
        call_args.push(format!("--{}=${var}", f.long));
    }
    let target = plugin_name(meta);
    let call = if call_args.is_empty() {
        target
    } else {
        format!("{} {}", target, call_args.join(" "))
    };
    let mut out = format!("# {}\n", meta.description);
    if params.is_empty() {
        out.push_str(&format!(
            "export def {name} []: nothing -> {} {{\n    {call}\n}}",
            nu_return_for(meta.cli_name, meta.output)
        ));
        return out;
    }
    let width = params.iter().map(|(t, _)| t.len()).max().unwrap_or(0);
    out.push_str(&format!("export def {name} [\n"));
    for (text, comment) in &params {
        if comment.is_empty() {
            out.push_str(&format!("    {text}\n"));
        } else {
            out.push_str(&format!("    {text:<width$}  # {comment}\n"));
        }
    }
    out.push_str(&format!(
        "]: nothing -> {} {{\n    {call}\n}}",
        nu_return_for(meta.cli_name, meta.output)
    ));
    out
}

/// The generated region of `integrations/rex/ws.lua`: argv prefixes and
/// flag spellings for every CLI command, keyed as the Lua call sites use
/// them (`worktree_add`, `dry_run`, ...).
pub fn rex_lua_region() -> String {
    let mut cmds = String::from("local WS_COMMANDS = {\n");
    let mut flags = String::from("local WS_FLAGS = {\n");
    for meta in SIGMETAS.iter().filter(|m| !m.cli_name.is_empty()) {
        let key = meta.cli_name.replace(' ', "_");
        let argv: Vec<String> = meta
            .cli_name
            .split(' ')
            .map(|part| format!("\"{part}\""))
            .collect();
        cmds.push_str(&format!("    {key} = {{ {} }},\n", argv.join(", ")));
        if meta.flags.is_empty() {
            flags.push_str(&format!("    {key} = {{}},\n"));
        } else {
            let entries: Vec<String> = meta
                .flags
                .iter()
                .map(|f| format!("{} = \"--{}\"", f.long.replace('-', "_"), f.long))
                .collect();
            flags.push_str(&format!("    {key} = {{ {} }},\n", entries.join(", ")));
        }
    }
    cmds.push_str("}\n\n");
    flags.push_str("}\n\n");
    flags.push_str(
        "local function argv_for(key)\n    local argv = {}\n    for _, a in ipairs(WS_COMMANDS[key]) do\n        table.insert(argv, a)\n    end\n    return argv\nend",
    );
    format!("{cmds}{flags}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(ws_path: &str, begin: &str, end: &str) -> String {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let text = std::fs::read_to_string(format!("{root}/{ws_path}"))
            .unwrap_or_else(|e| panic!("read {ws_path}: {e}"));
        let a = text
            .find(begin)
            .unwrap_or_else(|| panic!("begin marker in {ws_path}"));
        let a = text[a..].find('\n').unwrap() + a + 1;
        let b = text[a..]
            .find(end)
            .unwrap_or_else(|| panic!("end marker in {ws_path}"))
            + a;
        text[a..b].trim_end_matches('\n').to_string()
    }

    #[test]
    fn generated_mod_nu_region_matches() {
        let file = extract("nu/ws/mod.nu", "# GENERATED-BEGIN", "# GENERATED-END");
        assert_eq!(file, mod_nu_region());
    }

    #[test]
    fn generated_rex_lua_region_matches() {
        let file = extract(
            "integrations/rex/ws.lua",
            "-- GENERATED-BEGIN",
            "-- GENERATED-END",
        );
        assert_eq!(file, rex_lua_region());
    }
}
