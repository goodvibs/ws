//! Print a generated region to stdout for splicing into its checked-in
//! file between the GENERATED-BEGIN/END markers:
//!   ws-gen mod-nu   (nu/ws/mod.nu wrappers, from the ws-core registry)
//!   ws-gen rex-lua  (integrations/rex/ws.lua argv table)

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "mod-nu" => println!("{}", ws_core::codegen::mod_nu_region()),
        "rex-lua" => println!("{}", ws_core::codegen::rex_lua_region()),
        other => {
            eprintln!("usage: ws-gen <mod-nu|rex-lua> (got '{other}')");
            std::process::exit(2);
        }
    }
}
