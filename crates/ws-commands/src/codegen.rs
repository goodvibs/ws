//! Generated shell surfaces, derived from the structural descriptors.
//!
//! The mechanical `mod.nu` wrappers and the Rex Lua adapter's `ws` argv
//! table are emitted from each descriptor's signature metadata (the
//! same metadata the plugin builds signatures from) by these
//! functions. `cargo run -p ws-gen` regenerates the checked-in marked
//! regions; the tests below pin them byte-for-byte.

use crate::args::DESCRIPTORS;
use crate::command_spec::{CommandDescriptor, PLUGIN_PREFIX};
use nu_bridge::{SigMeta, SigShape};

/// Full plugin command name for a wrapper call: registry prefix +
/// canonical slug (the same rule the bridge applies at registration).
fn plugin_name(desc: &CommandDescriptor) -> String {
    format!("{PLUGIN_PREFIX}{}", desc.spec.slug)
}

/// The generated region of `nu/ws/mod.nu`: pass-through wrappers for every
/// registered command except `complete` (Nu-internal, no public wrapper).
/// Shell-owned commands (`path`, which owns `--pick` in the shell)
/// contribute their *noninteractive* surface here as a private helper
/// (`ws-core-path-value`, derived from the signature metadata — the
/// transport-only `pick`/`lenient` flags are `nu = false`, so they are
/// absent); the hand-written shell section composes the interactive
/// override on that helper instead of duplicating flags. Everything
/// generation needs — exposure, shell ownership, return shape — is
/// read structurally from each descriptor; no table is joined by name.
pub fn mod_nu_region() -> String {
    let mut out = format!("const WS_VERSION = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    for desc in DESCRIPTORS.iter().filter(|d| d.spec.cli) {
        if !out.is_empty() {
            out.push('\n');
        }
        let meta = desc.sigmeta.expect("registered commands carry sigmeta");
        if desc.spec.shell_owned {
            let head = format!("def {PLUGIN_PREFIX}{}-value", desc.spec.slug);
            let comment = format!(
                "{} (noninteractive surface; the shell composes interactive overrides on it)",
                meta.description
            );
            out.push_str(&wrapper_as(desc, meta, &head, &comment));
        } else {
            out.push_str(&wrapper(desc, meta));
        }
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
        // Resolve the bridge tag through the one shared
        // projection; an undeclared vocabulary value fails
        // generation (and therefore `ws-gen check`) loudly.
        Some(key) => {
            let kind: ws_core::types::CompletionKind = key.parse().unwrap_or_else(|_| {
                panic!("undeclared completion key '{key}' in argument metadata")
            });
            format!("@complete-{}", crate::command_spec::completion_tag(kind))
        }
        None => String::new(),
    }
}

fn wrapper(desc: &CommandDescriptor, meta: &SigMeta) -> String {
    let name = if meta.cli_name.contains(' ') {
        format!("\"{}\"", meta.cli_name)
    } else {
        meta.cli_name.to_string()
    };
    wrapper_as(desc, meta, &format!("export def {name}"), meta.description)
}

fn wrapper_as(desc: &CommandDescriptor, meta: &SigMeta, head: &str, comment: &str) -> String {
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
    let target = plugin_name(desc);
    let call = if call_args.is_empty() {
        target
    } else {
        format!("{} {}", target, call_args.join(" "))
    };
    let mut out = format!("# {comment}\n");
    if params.is_empty() {
        out.push_str(&format!(
            "{head} []: nothing -> {} {{\n    {call}\n}}",
            desc.nu_return
        ));
        return out;
    }
    let width = params.iter().map(|(t, _)| t.len()).max().unwrap_or(0);
    out.push_str(&format!("{head} [\n"));
    for (text, comment) in &params {
        if comment.is_empty() {
            out.push_str(&format!("    {text}\n"));
        } else {
            out.push_str(&format!("    {text:<width$}  # {comment}\n"));
        }
    }
    out.push_str(&format!(
        "]: nothing -> {} {{\n    {call}\n}}",
        desc.nu_return
    ));
    out
}

/// The generated region of `integrations/rex/ws.lua`: argv prefixes and
/// flag spellings for every CLI command, keyed as the Lua call sites use
/// them (`worktree_add`, `dry_run`, ...).
pub fn rex_lua_region() -> String {
    let mut cmds = String::from("local WS_COMMANDS = {\n");
    let mut flags = String::from("local WS_FLAGS = {\n");
    for desc in DESCRIPTORS.iter().filter(|d| d.spec.cli) {
        let meta = desc.sigmeta.expect("registered commands carry sigmeta");
        let key = desc.spec.cli_name.replace(' ', "_");
        let argv: Vec<String> = desc
            .spec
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

    /// Splice `region` between the markers exactly as `ws-gen
    /// write` does; the checked-in file must already equal the
    /// spliced output byte-for-byte (no trimming), so this test,
    /// `ws-gen check`, and `ws-gen write` all agree.
    fn assert_region_fresh(ws_path: &str, begin: &str, end: &str, region: &str) {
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
        let mut spliced = String::with_capacity(text.len() + region.len());
        spliced.push_str(&text[..a]);
        spliced.push_str(region);
        spliced.push('\n');
        spliced.push_str(&text[b..]);
        assert_eq!(spliced, text, "{ws_path} generated region is stale");
    }

    #[test]
    fn generated_mod_nu_region_matches() {
        assert_region_fresh(
            "nu/ws/mod.nu",
            "# GENERATED-BEGIN",
            "# GENERATED-END",
            &mod_nu_region(),
        );
    }

    #[test]
    fn generated_rex_lua_region_matches() {
        assert_region_fresh(
            "integrations/rex/ws.lua",
            "-- GENERATED-BEGIN",
            "-- GENERATED-END",
            &rex_lua_region(),
        );
    }
}
