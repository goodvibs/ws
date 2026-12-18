//! Deterministic projection of the command registry into the
//! checked-in generated regions:
//!   ws-gen mod-nu    print the `nu/ws/mod.nu` wrapper region
//!   ws-gen rex-lua   print the Rex Lua argv region
//!   ws-gen check     exit nonzero if any checked-in region/file is stale
//!   ws-gen write     splice fresh regions and rewrite generated files
//!
//! Whole generated files (the bash/zsh/fish completion scripts under
//! `completions/`) are pinned byte-for-byte the same way regions are.
//!
//! Regions are distributed artifacts (interpreters consume them
//! without a Cargo build), so they stay checked in and byte-pinned;
//! `check` is the CI freshness gate and `write` must be idempotent.

use std::path::PathBuf;

const MOD_NU_PATH: &str = "nu/ws/mod.nu";
const MOD_NU_BEGIN: &str = "# GENERATED-BEGIN";
const MOD_NU_END: &str = "# GENERATED-END";
const REX_LUA_PATH: &str = "integrations/rex/ws.lua";
const REX_LUA_BEGIN: &str = "-- GENERATED-BEGIN";
const REX_LUA_END: &str = "-- GENERATED-END";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn spliced(text: &str, begin: &str, end: &str, region: &str) -> String {
    let a = text.find(begin).expect("begin marker");
    let a = text[a..].find('\n').expect("begin marker line") + a + 1;
    let b = text[a..].find(end).expect("end marker") + a;
    let mut out = String::with_capacity(text.len() + region.len());
    out.push_str(&text[..a]);
    out.push_str(region);
    out.push('\n');
    out.push_str(&text[b..]);
    out
}

fn regions() -> [(&'static str, &'static str, &'static str, String); 2] {
    [
        (
            MOD_NU_PATH,
            MOD_NU_BEGIN,
            MOD_NU_END,
            ws_commands::codegen::mod_nu_region(),
        ),
        (
            REX_LUA_PATH,
            REX_LUA_BEGIN,
            REX_LUA_END,
            ws_commands::codegen::rex_lua_region(),
        ),
    ]
}

fn generated_files() -> [(&'static str, String); 4] {
    [
        (
            "completions/ws.bash",
            ws_commands::codegen::bash_completions(),
        ),
        ("completions/_ws", ws_commands::codegen::zsh_completions()),
        (
            "completions/ws.fish",
            ws_commands::codegen::fish_completions(),
        ),
        (
            "crates/ws-commands/src/cli_tree.gen.rs",
            ws_commands::codegen::cli_tree_source(),
        ),
    ]
}

fn check() -> i32 {
    let mut stale = 0;
    for (path, begin, end, region) in regions() {
        let file = root().join(path);
        let text = std::fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        // Byte-exact: the fully spliced output must equal the
        // checked-in file, so check and write always agree (no
        // extracted-region trimming can hide a stale newline).
        if spliced(&text, begin, end, &region) != text {
            eprintln!("stale generated region in {path} (run: cargo run -p ws-gen -- write)");
            stale += 1;
        }
    }
    for (path, generated) in generated_files() {
        let file = root().join(path);
        match std::fs::read_to_string(&file) {
            Ok(text) if text == generated => {}
            _ => {
                eprintln!("stale generated file {path} (run: cargo run -p ws-gen -- write)");
                stale += 1;
            }
        }
    }
    if stale == 0 {
        println!("generated regions are fresh");
        0
    } else {
        1
    }
}

fn write() {
    for (path, begin, end, region) in regions() {
        let file = root().join(path);
        let text = std::fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        let out = spliced(&text, begin, end, &region);
        if out != text {
            std::fs::write(&file, out).unwrap_or_else(|e| panic!("write {}: {e}", file.display()));
            println!("updated {path}");
        } else {
            println!("fresh {path}");
        }
    }
    for (path, generated) in generated_files() {
        let file = root().join(path);
        let current = std::fs::read_to_string(&file).unwrap_or_default();
        if current != generated {
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)
                    .unwrap_or_else(|e| panic!("create {}: {e}", parent.display()));
            }
            std::fs::write(&file, &generated)
                .unwrap_or_else(|e| panic!("write {}: {e}", file.display()));
            println!("updated {path}");
        } else {
            println!("fresh {path}");
        }
    }
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "mod-nu" => println!("{}", ws_commands::codegen::mod_nu_region()),
        "rex-lua" => println!("{}", ws_commands::codegen::rex_lua_region()),
        "check" => std::process::exit(check()),
        "write" => write(),
        other => {
            eprintln!("usage: ws-gen <mod-nu|rex-lua|check|write> (got '{other}')");
            std::process::exit(2);
        }
    }
}
