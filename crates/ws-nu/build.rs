//! Compile-time clap → Nushell bridge: inspect the built
//! `ws_commands::cli::Cli` command tree and emit the const
//! `COMMANDS` table (signature metadata + argument plans) the
//! plugin registers. Any clap construct the bridge cannot represent
//! in Nushell fails this build with the inspector's message.

use clap::CommandFactory;
use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");

    let data = &ws_commands::cli::NU_OVERLAYS;
    let overlays = nu_bridge_build::Overlays::from_static(
        data.exclude_global_flags,
        data.exclude_flags,
        data.exclude_commands,
        data.completions,
        data.output_kinds,
    );

    let mut cmd = ws_commands::cli::Cli::command();
    let tree = nu_bridge_build::inspect(&mut cmd, &overlays)
        .map_err(|e| format!("nu-bridge-build: {e}"))?;
    let source = nu_bridge_build::emit_rust(&tree);

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR set by cargo"));
    std::fs::write(out_dir.join("nu_commands.rs"), source)?;
    Ok(())
}
