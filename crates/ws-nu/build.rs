//! Compile-time clap → Nushell bridge: inspect the built
//! `ws_commands::cli::Cli` command tree (via `ws-surface`) and
//! emit the const `COMMANDS` table (signature metadata +
//! argument plans) the plugin registers. Any clap construct the
//! bridge cannot represent in Nushell fails this build with the
//! inspector's message.

use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");

    let tree = ws_surface::tree_spec().map_err(|e| format!("nu-bridge-build: {e}"))?;
    let mut source = ws_surface::plugin_prefix_source();
    source.push_str(&ws_surface::emit_rust(&tree));

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR set by cargo"));
    std::fs::write(out_dir.join("nu_commands.rs"), source)?;
    Ok(())
}
