//! Deterministic projection of the command registry into the
//! checked-in generated regions:
//!   ws-gen mod-nu    print the `nu/ws/mod.nu` wrapper region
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

mod codegen;

/// Inspect the built clap tree with the ws Nushell overlay applied.
/// Shared by every generated surface; overlay entries that no
/// longer match the tree fail here, before any file is touched.
pub fn tree_spec() -> nu_bridge_build::TreeSpec {
    use clap::CommandFactory;
    let data = &ws_commands::cli::NU_OVERLAYS;
    let overlays = nu_bridge_build::Overlays {
        exclude_global_flags: data
            .exclude_global_flags
            .iter()
            .map(|s| s.to_string())
            .collect(),
        exclude_flags: data
            .exclude_flags
            .iter()
            .map(|(p, i)| (p.to_string(), i.to_string()))
            .collect(),
        exclude_commands: data
            .exclude_commands
            .iter()
            .map(|s| s.to_string())
            .collect(),
        completions: data
            .completions
            .iter()
            .map(|(p, i, t)| (p.to_string(), i.to_string(), t.to_string()))
            .collect(),
        output_kinds: data
            .output_kinds
            .iter()
            .map(|(p, text)| {
                (
                    p.to_string(),
                    if *text {
                        nu_bridge_build::OutputKind::Text
                    } else {
                        nu_bridge_build::OutputKind::Any
                    },
                )
            })
            .collect(),
    };
    let mut cmd = ws_commands::cli::Cli::command();
    nu_bridge_build::inspect(&mut cmd, &overlays).expect("clap tree must be Nu-representable")
}

const MOD_NU_PATH: &str = "nu/ws/mod.nu";
const MOD_NU_BEGIN: &str = "# GENERATED-BEGIN";
const MOD_NU_END: &str = "# GENERATED-END";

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

fn regions() -> [(&'static str, &'static str, &'static str, String); 1] {
    [(
        MOD_NU_PATH,
        MOD_NU_BEGIN,
        MOD_NU_END,
        codegen::mod_nu_region(&tree_spec()),
    )]
}

fn generated_files() -> [(&'static str, String); 3] {
    [
        (
            "completions/ws.bash",
            codegen::bash_completions(&tree_spec()),
        ),
        ("completions/_ws", codegen::zsh_completions(&tree_spec())),
        (
            "completions/ws.fish",
            codegen::fish_completions(&tree_spec()),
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
        "mod-nu" => println!("{}", codegen::mod_nu_region(&tree_spec())),
        "check" => std::process::exit(check()),
        "write" => write(),
        other => {
            eprintln!("usage: ws-gen <mod-nu|check|write> (got '{other}')");
            std::process::exit(2);
        }
    }
}
