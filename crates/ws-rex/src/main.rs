//! Private Rex storage helper binary: a thin adapter over the
//! `ws-rex` library (protocol + registry). Input is a JSON object on
//! stdin; the sole argument names an operation. JSON result on
//! stdout; on failure one JSON error line
//! (`{"category": ..., "message": ...}`) on stderr and exit 1.
//!
//! `token` and `probe` answer without touching the registry:
//! `token` (the legacy installation check) drains stdin leniently
//! and needs no `HOME`; `probe` is the explicit capability check.
//! Every other operation opens the registry under the state home
//! and dispatches through [`ws_rex::handle_op`].

use std::io::Read;
use ws_rex::protocol::{probe_response, StoreOp, TokenResponse, PROTOCOL_VERSION};
use ws_rex::{RexError, RexResult};

fn main() {
    std::process::exit(match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", e.to_json_line());
            1
        }
    });
}

fn run() -> RexResult<()> {
    // Parse the operation once, before touching stdin: an unknown op
    // fails with the historical diagnostic and no input is consumed.
    let op: StoreOp = std::env::args()
        .nth(1)
        .ok_or_else(|| RexError::invalid_request("missing operation argument"))?
        .parse()
        .map_err(RexError::invalid_request)?;
    if op == StoreOp::Token {
        // Drain stdin without requiring valid JSON, like the legacy
        // check: callers only rely on the token; be lenient and
        // ignore malformed/empty stdin here.
        let mut sink = String::new();
        let _ = std::io::stdin().read_to_string(&mut sink);
        println!(
            "{}",
            serde_json::to_string(&TokenResponse {
                protocol: PROTOCOL_VERSION,
                token: ws_rex::new_token(),
            })
            .map_err(RexError::from)?
        );
        return Ok(());
    }
    if op == StoreOp::Probe {
        // Side-effect-free capability check: drain stdin leniently,
        // never open/create the registry, never require HOME.
        let mut sink = String::new();
        let _ = std::io::stdin().read_to_string(&mut sink);
        println!(
            "{}",
            serde_json::to_string(&probe_response()).map_err(RexError::from)?
        );
        return Ok(());
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let req: serde_json::Value = serde_json::from_str(&input)
        .map_err(|e| RexError::invalid_request(format!("invalid JSON request: {e}")))?;
    if !req.is_object() {
        return Err(RexError::invalid_request("request must be a JSON object"));
    }
    let registry = ws_rex::registry::Registry::open(&ws_rex::default_registry_path()?)?;
    let out = ws_rex::handle_op(&registry, op, &req)?;
    println!("{}", serde_json::to_string(&out).map_err(RexError::from)?);
    Ok(())
}
