//! Rex integration installation: entry-file selection, the embedded
//! canonical Lua template, deterministic binding render/parse-back
//! with artifact metadata, helper location, and the
//! setup/status/unlink lifecycle.
//!
//! The CLI binary owns argv, rendering, and machine locations: it
//! threads an [`InstallPaths`] value (its own exe directory and
//! absolute exe path) into [`execute`]. This module never calls
//! `current_exe`, so the whole lifecycle is unit-testable without a
//! Rex server or a real installation layout.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use ws_commands::command_spec::suggest_from;
use ws_core::context::Context;
use ws_core::error::{WsError, WsResult};
use ws_core::paths;

/// The canonical Lua adapter source, embedded at packaging time.
///
/// The installed module is a deterministic rendering of this exact
/// text (plus the binding literals and artifact header below), so
/// `ws rex status` can verify an installation byte-for-byte instead
/// of searching the filesystem for a template that may or may not
/// be the one this binary shipped with. `WS_REX_LUA` remains as an
/// explicit developer override (see `template_source`).
const CANONICAL_LUA: &str = include_str!("../../../integrations/rex/ws.lua");

/// Machine locations supplied by the calling binary.
#[derive(Debug, Clone)]
pub struct InstallPaths {
    /// Directory containing the ws binary (template/helper search base).
    pub exe_dir: Option<PathBuf>,
    /// Absolute path of the ws binary, bound into the rendered module.
    pub ws_bin: Option<PathBuf>,
}

/// The `ws rex` lifecycle action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RexAction {
    Setup,
    Status,
    Unlink,
}

impl RexAction {
    /// Parse the subcommand token (the first token after `rex`).
    pub fn from_token(token: Option<&str>) -> WsResult<Self> {
        let Some(sub) = token else {
            return Err(WsError::usage(
                "usage: ws rex setup|status|unlink [--config PATH] [--force] [--json]",
            ));
        };
        match sub {
            "setup" => Ok(Self::Setup),
            "status" => Ok(Self::Status),
            "unlink" => Ok(Self::Unlink),
            _ => {
                let suggestion = suggest_from(sub, &["setup", "status", "unlink"])
                    .map(|s| format!(" (did you mean '{s}'?)"))
                    .unwrap_or_default();
                Err(WsError::usage(format!(
                    "unknown rex command: {sub} (expected setup, status, or unlink){suggestion}"
                )))
            }
        }
    }
}

/// `--force` is meaningful only for setup. The front door parses
/// the full RexArgs spec for every leaf, then applies this
/// structured validation — no error-message string matching.
pub fn validate_force(action: RexAction, force: bool) -> WsResult<()> {
    if force && action != RexAction::Setup {
        return Err(WsError::usage("unexpected --force"));
    }
    Ok(())
}

/// Structured result of a [`execute`] call; front doors render it.
#[derive(Debug, Clone, PartialEq)]
pub enum RexOutcome {
    Setup {
        already_linked: bool,
        /// Whether setup rewrote the module file this run (the
        /// rendered bytes differed from the installed module).
        /// Independent of `already_linked`: a correct link can
        /// still carry a stale module, and a missing link can
        /// point at an already-current module.
        updated: bool,
        link: PathBuf,
        module: PathBuf,
        entry_file: PathBuf,
    },
    Status {
        link: PathBuf,
        module: PathBuf,
        entry_file: PathBuf,
        ws_bin: Option<String>,
        store_bin: Option<String>,
        ws_ok: bool,
        store_ok: bool,
        /// Provenance of the installed module (legacy/current/stale/
        /// locally modified), verified against artifact metadata.
        artifact: ArtifactInfo,
        /// Protocol the bound helper reports via `probe`, when it
        /// answers; the installed adapter requires nothing here —
        /// it probe-gates coordinator operations at runtime — but
        /// status surfaces a helper too old for them. A modified
        /// or unrecognized artifact is never executed, so this is
        /// `None` until the installation verifies intact.
        helper_protocol: Option<i64>,
        /// Whether the probed helper advertises coordinator
        /// support (protocol >= 3 with both capability markers);
        /// `None` whenever no probe ran.
        helper_coordinator: Option<bool>,
    },
    Unlink {
        removed: bool,
        link: PathBuf,
        entry_file: PathBuf,
    },
}

/// The Rex entry file: explicit `--config` override, else `$REX_CONFIG`,
/// else `$XDG_CONFIG_HOME/rex/init.lua`, else `~/.config/rex/init.lua`.
pub fn entry_file(ctx: &Context, config_override: Option<&str>) -> PathBuf {
    if let Some(c) = config_override {
        return paths::absolutize_lexical(&paths::expand_tilde(c, ctx.home()), &ctx.cwd);
    }
    if let Some(rc) = ctx.env_value("REX_CONFIG").filter(|v| !v.trim().is_empty()) {
        return paths::absolutize_lexical(&paths::expand_tilde(rc, ctx.home()), &ctx.cwd);
    }
    if let Some(xdg) = ctx
        .env_value("XDG_CONFIG_HOME")
        .filter(|v| !v.trim().is_empty())
    {
        let base = paths::absolutize_lexical(&paths::expand_tilde(xdg, ctx.home()), &ctx.cwd);
        return base.join("rex").join("init.lua");
    }
    ctx.home().join(".config").join("rex").join("init.lua")
}

fn data_home(ctx: &Context) -> PathBuf {
    ctx.data_dir().to_path_buf()
}

fn module_path(ctx: &Context) -> PathBuf {
    data_home(ctx).join("ws").join("rex").join("ws.lua")
}

/// The Lua template text setup renders from: the embedded canonical
/// asset, unless the explicit `WS_REX_LUA` developer override names
/// a file (read in full; a missing/unreadable override is an error,
/// never a silent fall-through to some other copy on disk).
fn template_source(ctx: &Context) -> WsResult<String> {
    if let Some(v) = ctx.env_value("WS_REX_LUA") {
        let path = PathBuf::from(v);
        return std::fs::read_to_string(&path).map_err(|e| {
            WsError::io(format!("could not read WS_REX_LUA {}: {e}", path.display()))
        });
    }
    Ok(CANONICAL_LUA.to_string())
}

/// Like [`template_source`], but an unreadable dev override falls
/// back to the embedded canonical asset instead of failing. Used by
/// status verification, which reports on the installation rather
/// than refusing to run because a developer variable is stale.
fn template_source_lenient(ctx: &Context) -> String {
    template_source(ctx).unwrap_or_else(|_| CANONICAL_LUA.to_string())
}

// SHA-256 (FIPS 180-4), hand-rolled to keep the CLI dependency set
// closed: the artifact digests only need to detect modification and
// staleness of files this installer itself wrote. Test vectors in
// this module's tests pin the implementation.

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for v in h {
        out.push_str(&format!("{v:08x}"));
    }
    out
}

/// Encode a string as a Lua double-quoted literal. Every character
/// that could disturb the literal (quote, backslash, controls) is
/// escaped, so any absolute path round-trips through Lua unchanged —
/// unlike the historical `[[...]]` long-string rendering, which had
/// to refuse paths containing `]]` or newlines.
fn lua_string_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Decode one Lua double-quoted literal (the inverse of
/// [`lua_string_literal`], following Lua escape semantics including
/// decimal escapes of up to three digits). Returns `None` on any
/// malformed literal. Trailing content after the closing quote is
/// the caller's concern (binding lines may carry none).
fn decode_lua_string_literal(lit: &str) -> Option<String> {
    let bytes = lit.as_bytes();
    if bytes.first()? != &b'"' {
        return None;
    }
    let mut out = String::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some(out),
            b'\\' => {
                i += 1;
                match *bytes.get(i)? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'a' => out.push('\x07'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'v' => out.push('\x0b'),
                    d @ b'0'..=b'9' => {
                        let mut val = (d - b'0') as u32;
                        let mut digits = 1;
                        while digits < 3 {
                            match bytes.get(i + 1) {
                                Some(n @ b'0'..=b'9') => {
                                    val = val * 10 + (n - b'0') as u32;
                                    digits += 1;
                                    i += 1;
                                }
                                _ => break,
                            }
                        }
                        if val > 0xff {
                            return None;
                        }
                        out.push(char::from_u32(val)?);
                    }
                    _ => return None,
                }
                i += 1;
            }
            _ => {
                // Copy one UTF-8 char verbatim.
                let ch_len = utf8_len(bytes[i]);
                let end = i.checked_add(ch_len)?;
                out.push_str(lit.get(i..end)?);
                i = end;
            }
        }
    }
    None
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >= 0xf0 {
        4
    } else if first >= 0xe0 {
        3
    } else {
        2
    }
}

fn find_helper(ctx: &Context, exe_dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(v) = ctx.env_value("WS_REX_HELPER") {
        candidates.push(PathBuf::from(v));
    }
    candidates.push(exe_dir.join("ws-rex-helper"));
    candidates.push(exe_dir.join("../libexec/ws-rex-helper"));
    candidates.push(exe_dir.join("../../target/debug/ws-rex-helper"));
    candidates.push(exe_dir.join("../../target/release/ws-rex-helper"));
    candidates.into_iter().find(|p| p.is_file())
}

/// Canonicalize when possible, else keep the spelling as given.
pub fn absolute(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Render one absolute path as a Lua string literal for binding.
/// Bindings must be absolute: the module is loaded by Rex from an
/// arbitrary working directory, so a relative spelling would be
/// meaningless. Special characters are the encoder's job, not a
/// refusal reason.
fn bind_literal(path: &Path) -> WsResult<String> {
    let s = path.to_string_lossy();
    if !s.starts_with('/') {
        return Err(WsError::io(format!(
            "cannot bind non-absolute module path: {s}"
        )));
    }
    Ok(lua_string_literal(&s))
}

// Artifact metadata ----------------------------------------------------
//
// Every rendered module starts with a four-line preamble:
//
//   -- ws-rex managed module: generated by `ws rex setup`; do not edit by hand.
//   -- ws-rex-artifact: ws.lua format=2 protocol=3 template-sha256=<hex> body-sha256=<hex>
//   local PACKAGED_WS_BIN = "<absolute ws path>"
//   local PACKAGED_STORE_BIN = "<absolute helper path>"
//   ...template body (placeholder lines removed)...
//
// Format v2 moves the binding assignments into the preamble and
// `body-sha256` covers everything after the metadata line —
// binding lines included — so a binding-only edit breaks
// integrity exactly like a body edit. Format v1 (written by older
// builds) interpolated the bindings into the template body; v1
// files are still verified under v1 digest rules and migrated.
//
// Header parsing is strict and anchored at file start: exact
// banner line, exact ordered metadata tokens (unique keys, 64-hex
// digests, declared protocol recorded), then whole-line quoted
// binding literals holding absolute paths. Anything else is not a
// recognized header at all.

/// Metadata format version written by this build.
const ARTIFACT_FORMAT: u32 = 2;
/// Metadata format version written by previous builds; verified
/// under v1 rules and migrated, never written.
const ARTIFACT_FORMAT_V1: u32 = 1;
/// The ws-rex-helper protocol version this adapter generation
/// targets (coordinator operations included). A v2 artifact is
/// only `current` when it declares this protocol.
const ARTIFACT_PROTOCOL: i64 = 3;
/// Probe capability markers (mirror `PROTOCOL_VERSION` semantics
/// in the ws-rex-helper): the coordinator is usable only when the
/// helper reports both.
const CAPABILITY_REVISION_BOUND_PREPARE: &str = "revision_bound_prepare";
const CAPABILITY_GENERATION_SETTLEMENT: &str = "generation_settlement";
const ARTIFACT_HEADER_PREFIX: &str = "-- ws-rex-artifact: ws.lua ";
const ARTIFACT_BANNER: &str =
    "-- ws-rex managed module: generated by `ws rex setup`; do not edit by hand.";
const ARTIFACT_BANNER_LINE: &str =
    "-- ws-rex managed module: generated by `ws rex setup`; do not edit by hand.\n";

/// How setup may treat the existing module file, and what status
/// reports. `Current`/`Stale`/`Legacy` are intact or migratable
/// (setup may overwrite); `Modified`/`Unknown` require `--force`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactClass {
    /// v2, digest-verified, current template + protocol.
    Current,
    /// v2, digest-verified, but an older template or protocol.
    Stale,
    /// Migratable: intact v1, a pre-metadata module whose bindings
    /// parse to absolute executable paths, or the raw template.
    Legacy,
    /// Recognizable header whose digest does not verify (locally
    /// edited body, bindings, or header values).
    #[default]
    Modified,
    /// Corrupt header, future format, or anything unrecognized.
    Unknown,
}

impl ArtifactClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            ArtifactClass::Current => "current",
            ArtifactClass::Stale => "stale",
            ArtifactClass::Legacy => "legacy",
            ArtifactClass::Modified => "modified",
            ArtifactClass::Unknown => "unknown",
        }
    }

    /// Setup may overwrite the file without `--force`.
    pub(crate) fn overwritable(&self) -> bool {
        matches!(
            self,
            ArtifactClass::Current | ArtifactClass::Stale | ArtifactClass::Legacy
        )
    }
}

/// Whether `status` executes the bound helper's `probe`: only an
/// executable helper bound by an intact artifact runs. Module
/// read failures are errors before this gate is reached, so a
/// `false` here always means "not probed by policy", never
/// "probe failed" — the renderer keys its `not probed` /
/// `unavailable` wording off this single predicate.
pub(crate) fn probe_attempted(store_ok: bool, classification: ArtifactClass) -> bool {
    store_ok && classification.overwritable()
}

/// What status learned about the installed module's provenance.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ArtifactInfo {
    /// No recognized metadata header (pre-metadata installation).
    pub legacy: bool,
    pub format: Option<u32>,
    pub protocol: Option<i64>,
    pub template_sha256: Option<String>,
    /// Digest verified under the rules of its declared format.
    pub intact: bool,
    /// Intact AND rendered from the template + protocol this
    /// binary ships.
    pub current: bool,
    /// Full provenance classification (JSON `artifact.classification`).
    pub classification: ArtifactClass,
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The first four lines of `text` with the byte offset just past
/// the fourth line's newline. `None` when fewer than four lines.
fn first_four_lines(text: &str) -> Option<([&str; 4], usize)> {
    let mut lines = ["", "", "", ""];
    let mut rest = text;
    let mut count = 0;
    while count < 4 {
        let nl = rest.find('\n')?;
        lines[count] = &rest[..nl];
        count += 1;
        rest = &rest[nl + 1..];
    }
    Some((lines, text.len() - rest.len()))
}

/// A strictly parsed v2 preamble.
struct V2Header {
    protocol: i64,
    template_sha256: String,
    body_sha256: String,
    /// Byte offset where the digest-covered region starts (the
    /// first binding line).
    covered_start: usize,
}

/// Parse the v2 preamble anchored at file start. Whole-line
/// canonical literals only (re-encoding the decoded value must
/// reproduce the line), absolute binding paths only.
fn parse_v2_header(text: &str) -> Option<V2Header> {
    let (lines, _) = first_four_lines(text)?;
    if lines[0] != ARTIFACT_BANNER {
        return None;
    }
    let meta = lines[1].strip_prefix(ARTIFACT_HEADER_PREFIX)?;
    let tokens: Vec<&str> = meta.split_whitespace().collect();
    if tokens.len() != 4 || tokens[0] != "format=2" {
        return None;
    }
    let protocol_raw = tokens[1].strip_prefix("protocol=")?;
    let protocol: i64 = protocol_raw.parse().ok()?;
    if protocol_raw != protocol.to_string() {
        return None;
    }
    let template_sha256 = tokens[2].strip_prefix("template-sha256=")?;
    let body_sha256 = tokens[3].strip_prefix("body-sha256=")?;
    if !is_sha256_hex(template_sha256) || !is_sha256_hex(body_sha256) {
        return None;
    }
    for (line, binding) in [(&lines[2], WS_BINDING), (&lines[3], STORE_BINDING)] {
        let literal = line.strip_prefix(binding)?;
        let value = decode_lua_string_literal(literal)?;
        if lua_string_literal(&value) != literal || !value.starts_with('/') {
            return None;
        }
    }
    // Byte offset just past the metadata line: the
    // digest-covered region (bindings + body) starts here.
    let covered_start = lines[0].len() + 1 + lines[1].len() + 1;
    Some(V2Header {
        protocol,
        template_sha256: template_sha256.to_string(),
        body_sha256: body_sha256.to_string(),
        covered_start,
    })
}

/// Verify a v1 header under v1 rules: banner + metadata on the
/// first two lines, body = everything after the metadata line
/// (bindings interpolated in the body were digest-covered).
/// Returns `(protocol, template_sha256, intact)` when a v1 header
/// is structurally present.
fn verify_v1_header(text: &str) -> Option<(Option<i64>, Option<String>, bool)> {
    let mut lines = text.splitn(3, '\n');
    if lines.next()? != ARTIFACT_BANNER {
        return None;
    }
    let meta = lines.next()?.strip_prefix(ARTIFACT_HEADER_PREFIX)?;
    let mut protocol = None;
    let mut template_sha256 = None;
    let mut body_sha256 = None;
    let mut format: Option<u32> = None;
    for token in meta.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "format" => format = value.parse().ok(),
            "protocol" => protocol = value.parse().ok(),
            "template-sha256" => template_sha256 = Some(value.to_string()),
            "body-sha256" => body_sha256 = Some(value.to_string()),
            _ => {}
        }
    }
    if format != Some(ARTIFACT_FORMAT_V1) {
        return None;
    }
    let body_start = ARTIFACT_BANNER.len() + 1 + ARTIFACT_HEADER_PREFIX.len() + meta.len() + 1;
    let intact = body_sha256.as_deref().is_some_and(|declared| {
        sha256_hex(&text.as_bytes()[body_start.min(text.len())..]) == declared
    });
    Some((protocol, template_sha256, intact))
}

/// Inspect installed module text against the current template
/// source. Never fails: any anomaly is reported structurally in
/// the returned [`ArtifactInfo`].
fn inspect_artifact(installed: &str, template: &str) -> ArtifactInfo {
    let mut info = ArtifactInfo::default();
    if let Some(header) = parse_v2_header(installed) {
        info.format = Some(ARTIFACT_FORMAT);
        info.protocol = Some(header.protocol);
        info.template_sha256 = Some(header.template_sha256.clone());
        info.intact =
            sha256_hex(&installed.as_bytes()[header.covered_start..]) == header.body_sha256;
        info.classification = if !info.intact {
            ArtifactClass::Modified
        } else if header.protocol != ARTIFACT_PROTOCOL
            || header.template_sha256 != sha256_hex(template.as_bytes())
        {
            ArtifactClass::Stale
        } else {
            ArtifactClass::Current
        };
        info.current = info.classification == ArtifactClass::Current;
        return info;
    }
    if let Some((protocol, template_sha256, intact)) = verify_v1_header(installed) {
        info.format = Some(ARTIFACT_FORMAT_V1);
        info.protocol = protocol;
        info.template_sha256 = template_sha256;
        info.intact = intact;
        // An intact v1 module is migratable; a digest mismatch
        // means local edits — force territory, not migration.
        info.classification = if intact {
            ArtifactClass::Legacy
        } else {
            ArtifactClass::Modified
        };
        return info;
    }
    info.legacy = true;
    // A banner with a corrupt/unrecognized header is not a
    // pre-metadata installation; it is simply unknown.
    if installed.starts_with(ARTIFACT_BANNER) {
        info.classification = ArtifactClass::Unknown;
        return info;
    }
    // Pre-metadata recognition is strict: the raw canonical
    // template (the old installer's copy) qualifies, as does a
    // module whose two bindings parse to absolute, executable
    // paths. Anything else is unknown.
    let bindings = bound_paths_text(installed);
    let bindings_ok = ["PACKAGED_WS_BIN", "PACKAGED_STORE_BIN"].iter().all(|key| {
        bindings
            .get(*key)
            .is_some_and(|v| v.starts_with('/') && is_executable(Path::new(v)))
    });
    info.classification = if installed == template || bindings_ok {
        ArtifactClass::Legacy
    } else {
        ArtifactClass::Unknown
    };
    info
}

// Binding convention: one prefix per binding. Rendering emits
// each assignment as a quoted Lua literal in the artifact
// preamble (v2) and removes the template's `nil` placeholder
// lines; parsing reads the literal back from any line carrying
// the prefix (and still understands the historical `[[...]]`
// long-string form, so legacy installations report their
// bindings until setup migrates them).
const WS_BINDING: &str = "local PACKAGED_WS_BIN = ";
const STORE_BINDING: &str = "local PACKAGED_STORE_BIN = ";

/// Remove the template's placeholder binding lines (each binding
/// prefix must appear at least once). The rendered module carries
/// the real assignments in its preamble instead, under the
/// artifact header.
fn strip_placeholder_lines(text: &str) -> WsResult<String> {
    let mut found_ws = false;
    let mut found_store = false;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with(WS_BINDING) {
            found_ws = true;
            continue;
        }
        if trimmed.starts_with(STORE_BINDING) {
            found_store = true;
            continue;
        }
        out.push_str(line);
    }
    if !found_ws {
        return Err(WsError::io(
            "Rex module template is missing its ws binding point",
        ));
    }
    if !found_store {
        return Err(WsError::io(
            "Rex module template is missing its store binding point",
        ));
    }
    Ok(out)
}

/// Render a module template to absolute paths: banner, metadata,
/// binding preamble, then the template body with the placeholder
/// lines removed. `body-sha256` covers the binding preamble and the
/// body (everything after the metadata line). The result is a
/// pure function of (template, ws_bin, helper): re-running setup
/// over an up-to-date installation renders byte-identical text
/// and writes nothing.
pub fn render_module_text(text: &str, ws_bin: &Path, helper: &Path) -> WsResult<String> {
    let body = strip_placeholder_lines(text)?;
    let bindings = format!(
        "{WS_BINDING}{}\n{STORE_BINDING}{}\n",
        bind_literal(ws_bin)?,
        bind_literal(helper)?
    );
    let covered = format!("{bindings}{body}");
    let meta = format!(
        "{ARTIFACT_HEADER_PREFIX}format={ARTIFACT_FORMAT} \
         protocol={ARTIFACT_PROTOCOL} template-sha256={} body-sha256={}",
        sha256_hex(text.as_bytes()),
        sha256_hex(covered.as_bytes()),
    );
    Ok(format!("{ARTIFACT_BANNER_LINE}{meta}\n{covered}"))
}

/// Parse bound paths back from rendered module text, by binding
/// name. Understands both the current quoted-literal form and the
/// legacy `[[...]]` form (pre-metadata installations).
pub fn bound_paths_text(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (key, binding) in [
        ("PACKAGED_WS_BIN", WS_BINDING),
        ("PACKAGED_STORE_BIN", STORE_BINDING),
    ] {
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix(binding) else {
                continue;
            };
            let value = if let Some(inner) = rest.strip_prefix("[[") {
                inner.find("]]").map(|end| inner[..end].to_string())
            } else {
                decode_lua_string_literal(rest)
            };
            if let Some(value) = value {
                out.insert(key.to_string(), value);
            }
        }
    }
    out
}

/// Probe a bound helper binary for its protocol version and
/// coordinator capability (the side-effect-free `probe`
/// operation: no registry, no HOME). `None` when the helper
/// cannot be run or predates `probe`. The coordinator boolean
/// requires protocol >= 3 and both capability markers — the same
/// gate the Lua adapter applies before using coordinator ops.
fn probe_helper(store_bin: &str) -> Option<(i64, bool)> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(store_bin)
        .arg("probe")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(b"{}").ok()?;
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let protocol = value.get("protocol")?.as_i64()?;
    let has = |marker: &str| {
        value
            .get("capabilities")
            .and_then(|c| c.as_array())
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(marker)))
    };
    let coordinator = protocol >= 3
        && has(CAPABILITY_REVISION_BOUND_PREPARE)
        && has(CAPABILITY_GENERATION_SETTLEMENT);
    Some((protocol, coordinator))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

fn path_exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Machine locations resolved once per invocation and shared by
/// the three lifecycle actions.
struct Resolved {
    entry_file: PathBuf,
    entry_dir: PathBuf,
    link_path: PathBuf,
    module: PathBuf,
}

fn resolve(ctx: &Context, config_override: Option<&str>) -> Resolved {
    let entry_file = entry_file(ctx, config_override);
    let entry_dir = entry_file.parent().unwrap_or(Path::new("/")).to_path_buf();
    let link_path = entry_dir.join("ws_rex.lua");
    let module = module_path(ctx);
    Resolved {
        entry_file,
        entry_dir,
        link_path,
        module,
    }
}

/// Run one Rex lifecycle action. `force` is meaningful only for
/// setup; [`validate_force`] rejects it for other actions before
/// anything is read or written.
pub fn execute(
    ctx: &Context,
    paths: &InstallPaths,
    action: RexAction,
    config_override: Option<&str>,
    force: bool,
) -> WsResult<RexOutcome> {
    validate_force(action, force)?;
    let resolved = resolve(ctx, config_override);
    match action {
        RexAction::Setup => setup(ctx, paths, &resolved, force),
        RexAction::Status => status(ctx, &resolved),
        RexAction::Unlink => unlink(&resolved),
    }
}

static STAGING_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A staging path unique to this invocation (pid + a process-wide
/// counter). Nothing is created here; callers create it with
/// `create_new` / the symlink call itself, so a collision simply
/// retries with the next counter value.
fn staging_path(dest: &Path) -> PathBuf {
    let n = STAGING_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = dest
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ws-rex".to_string());
    let parent = dest.parent().unwrap_or(Path::new("."));
    parent.join(format!(".{name}.tmp{}-{n}", std::process::id()))
}

/// Fingerprint of a destination at classification time, used to
/// detect a change landing between classification and rename.
enum DestSnapshot {
    Absent,
    /// Regular file: SHA-256 of its bytes.
    File(String),
    /// Symlink: its raw target (dangling links included).
    Symlink(PathBuf),
    /// Anything else (directory, unreadable): refused outright.
    Other,
}

fn snapshot_dest(dest: &Path) -> WsResult<DestSnapshot> {
    match std::fs::symlink_metadata(dest) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DestSnapshot::Absent),
        Err(e) => Err(WsError::io(format!(
            "could not inspect {}: {e}",
            dest.display()
        ))),
        Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(dest) {
            Ok(target) => Ok(DestSnapshot::Symlink(target)),
            Err(e) => Err(WsError::io(format!(
                "could not inspect {}: {e}",
                dest.display()
            ))),
        },
        Ok(meta) if meta.is_file() => match std::fs::read(dest) {
            Ok(bytes) => Ok(DestSnapshot::File(sha256_hex(&bytes))),
            Err(e) => Err(WsError::io(format!(
                "could not inspect {}: {e}",
                dest.display()
            ))),
        },
        Ok(_) => Ok(DestSnapshot::Other),
    }
}

fn snapshots_match(a: &DestSnapshot, b: &DestSnapshot) -> bool {
    match (a, b) {
        (DestSnapshot::Absent, DestSnapshot::Absent) => true,
        (DestSnapshot::File(x), DestSnapshot::File(y)) => x == y,
        (DestSnapshot::Symlink(x), DestSnapshot::Symlink(y)) => x == y,
        _ => false,
    }
}

/// Re-inspect `dest` and compare against the classification-time
/// snapshot. A mismatch means someone else changed the
/// destination mid-setup: report busy rather than clobbering.
fn revalidate_dest(dest: &Path, snapshot: &DestSnapshot) -> WsResult<()> {
    let now = snapshot_dest(dest)?;
    if snapshots_match(snapshot, &now) {
        Ok(())
    } else {
        Err(WsError::busy(format!(
            "{} changed during setup; retry",
            dest.display()
        )))
    }
}

/// Publish `bytes` at `dest` via a uniquely staged sibling file:
/// `create_new` staging (never pre-existing files), the caller's
/// revalidation immediately before rename, and cleanup that only
/// ever removes staging entries this call created.
fn publish_file<F>(dest: &Path, bytes: &[u8], revalidate: F) -> WsResult<()>
where
    F: FnOnce() -> WsResult<()>,
{
    for _ in 0..16 {
        let tmp = staging_path(dest);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(mut file) => {
                use std::io::Write;
                let staged = file
                    .write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(|e| WsError::io(format!("could not write {}: {e}", dest.display())));
                drop(file);
                if let Err(e) = staged {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
                if let Err(e) = revalidate() {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
                return match std::fs::rename(&tmp, dest) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        let _ = std::fs::remove_file(&tmp);
                        Err(WsError::io(format!(
                            "could not install {}: {e}",
                            dest.display()
                        )))
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(WsError::io(format!(
                    "could not write {}: {e}",
                    dest.display()
                )))
            }
        }
    }
    Err(WsError::busy(format!(
        "could not stage {}: too many collisions",
        dest.display()
    )))
}

/// Publish the symlink `dest -> target` with the same staging
/// discipline as [`publish_file`]. The staging link is created by
/// the symlink call itself, never pre-created.
#[cfg(unix)]
fn publish_symlink<F>(dest: &Path, target: &Path, revalidate: F) -> WsResult<()>
where
    F: FnOnce() -> WsResult<()>,
{
    for _ in 0..16 {
        let tmp = staging_path(dest);
        match std::os::unix::fs::symlink(target, &tmp) {
            Ok(()) => {
                if let Err(e) = revalidate() {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
                return match std::fs::rename(&tmp, dest) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        let _ = std::fs::remove_file(&tmp);
                        Err(WsError::io(format!(
                            "could not link {}: {e}",
                            dest.display()
                        )))
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(WsError::io(format!(
                    "could not link {}: {e}",
                    dest.display()
                )))
            }
        }
    }
    Err(WsError::busy(format!(
        "could not stage link {}: too many collisions",
        dest.display()
    )))
}

fn setup(
    ctx: &Context,
    paths: &InstallPaths,
    resolved: &Resolved,
    force: bool,
) -> WsResult<RexOutcome> {
    let Resolved {
        entry_file,
        entry_dir,
        link_path,
        module,
    } = resolved;
    let exe_dir = paths.exe_dir.clone().unwrap_or_else(|| PathBuf::from("."));
    let template_text = template_source(ctx)?;
    let helper = find_helper(ctx, &exe_dir).ok_or_else(|| {
        WsError::io("could not locate ws-rex-helper; build the ws-rex crate or set WS_REX_HELPER")
    })?;
    let ws_bin = paths
        .ws_bin
        .clone()
        .ok_or_else(|| WsError::io("could not locate the ws executable"))?;
    if std::fs::symlink_metadata(link_path)
        .map(|m| m.is_dir())
        .unwrap_or(false)
    {
        return Err(WsError::protected(format!(
            "refusing to replace directory: {}",
            link_path.display()
        )));
    }
    let already = std::fs::read_link(link_path)
        .map(|t| absolute(&entry_dir.join(&t)) == absolute(module))
        .unwrap_or(false);
    // Refuse a foreign link/file BEFORE rewriting the module:
    // a refused setup must leave the previous installation intact.
    if path_exists(link_path) && !already && !force {
        return Err(WsError::busy(format!(
            "refusing to overwrite {} (use --force to replace it)",
            link_path.display()
        )));
    }
    // Classify the existing module before writing anything.
    // Reading it is part of the contract: anything but absence
    // from the filesystem is a hard error, never a silent
    // overwrite of something we could not inspect.
    let module_snapshot = snapshot_dest(module)?;
    let existing = match std::fs::read_to_string(module) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(WsError::io(format!(
                "could not read {}: {e}",
                module.display()
            )))
        }
    };
    if let Some(installed) = &existing {
        let info = inspect_artifact(installed, &template_text);
        if !force && !info.classification.overwritable() {
            return Err(WsError::busy(format!(
                "refusing to overwrite {}: {} (use --force to replace it)",
                module.display(),
                match info.classification {
                    ArtifactClass::Modified => "locally modified module",
                    _ => "unrecognized module file",
                }
            )));
        }
    }
    let link_snapshot = snapshot_dest(link_path)?;
    let rendered = render_module_text(&template_text, &ws_bin, &helper)?;
    if let Some(parent) = module.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| WsError::io(format!("could not create {}: {e}", parent.display())))?;
    }
    let current = existing.unwrap_or_default();
    let updated = current != rendered;
    if updated {
        publish_file(module, rendered.as_bytes(), || {
            revalidate_dest(module, &module_snapshot)
        })?;
    }
    if !already {
        std::fs::create_dir_all(entry_dir)
            .map_err(|e| WsError::io(format!("could not create {}: {e}", entry_dir.display())))?;
        #[cfg(unix)]
        publish_symlink(link_path, module, || {
            revalidate_dest(link_path, &link_snapshot)
        })?;
        #[cfg(not(unix))]
        {
            let _ = &link_snapshot;
            return Err(WsError::io(
                "Rex module linking unsupported on this platform",
            ));
        }
    }
    Ok(RexOutcome::Setup {
        already_linked: already,
        updated,
        link: link_path.clone(),
        module: module.clone(),
        entry_file: entry_file.clone(),
    })
}

fn status(ctx: &Context, resolved: &Resolved) -> WsResult<RexOutcome> {
    let Resolved {
        entry_file,
        entry_dir,
        link_path,
        module,
    } = resolved;
    let linked = std::fs::read_link(link_path)
        .map(|t| absolute(&entry_dir.join(&t)) == absolute(module))
        .unwrap_or(false);
    if !linked {
        return Err(WsError::io(
            "module not linked to this installation (run ws rex setup)",
        ));
    }
    // A module that cannot be read (missing behind a correct
    // link, unreadable, invalid UTF-8) is a failed inspection,
    // never an invented empty module. The lenient template
    // fallback below is only for verification against the
    // shipped template.
    let installed = std::fs::read_to_string(module)
        .map_err(|e| WsError::io(format!("could not read {}: {e}", module.display())))?;
    let artifact = inspect_artifact(&installed, &template_source_lenient(ctx));
    let bindings = bound_paths_text(&installed);
    let ws_bin = bindings.get("PACKAGED_WS_BIN").cloned();
    let store_bin = bindings.get("PACKAGED_STORE_BIN").cloned();
    let ws_ok = ws_bin
        .as_deref()
        .map(|s| is_executable(Path::new(s)))
        .unwrap_or(false);
    let store_ok = store_bin
        .as_deref()
        .map(|s| is_executable(Path::new(s)))
        .unwrap_or(false);
    // Probe trust policy: the bound helper is executed only when
    // the artifact that binds it verified intact (current, stale,
    // or recognized legacy). A modified or unrecognized module
    // never gets its helper run.
    let (helper_protocol, helper_coordinator) =
        if probe_attempted(store_ok, artifact.classification) {
            match store_bin.as_deref().and_then(probe_helper) {
                Some((protocol, coordinator)) => (Some(protocol), Some(coordinator)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
    Ok(RexOutcome::Status {
        link: link_path.clone(),
        module: module.clone(),
        entry_file: entry_file.clone(),
        ws_bin,
        store_bin,
        ws_ok,
        store_ok,
        artifact,
        helper_protocol,
        helper_coordinator,
    })
}

fn unlink(resolved: &Resolved) -> WsResult<RexOutcome> {
    let Resolved {
        entry_file,
        entry_dir,
        link_path,
        module,
    } = resolved;
    let mut removed = false;
    match std::fs::read_link(link_path) {
        Ok(target) => {
            if absolute(&entry_dir.join(&target)) != absolute(module) {
                return Err(WsError::protected(format!(
                    "{} points to an unrelated module; leaving it untouched",
                    link_path.display()
                )));
            }
            std::fs::remove_file(link_path).map_err(|e| {
                WsError::io(format!("could not remove {}: {e}", link_path.display()))
            })?;
            removed = true;
        }
        Err(_) => {
            if path_exists(link_path) {
                return Err(WsError::protected(format!(
                    "{} is not a symlink; leaving it untouched",
                    link_path.display()
                )));
            }
        }
    }
    Ok(RexOutcome::Unlink {
        removed,
        link: link_path.clone(),
        entry_file: entry_file.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ws-rex-install-test-{}-{n}-{label}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    fn make_executable(p: &Path) {
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    const TEMPLATE: &str =
        "local PACKAGED_WS_BIN = nil\nlocal PACKAGED_STORE_BIN = nil\nreturn {}\n";

    #[test]
    fn render_then_parse_round_trips_both_bindings() {
        let rendered = render_module_text(
            TEMPLATE,
            Path::new("/opt/ws/bin/ws"),
            Path::new("/opt/ws/ws-rex-helper"),
        )
        .unwrap();
        let bound = bound_paths_text(&rendered);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/opt/ws/bin/ws");
        assert_eq!(
            bound.get("PACKAGED_STORE_BIN").unwrap(),
            "/opt/ws/ws-rex-helper"
        );
        // The placeholder lines are gone: the bindings live in the
        // preamble under the artifact header.
        assert!(!rendered.contains("= nil"), "{rendered}");
        let mut lines = rendered.lines();
        assert_eq!(lines.next(), Some(ARTIFACT_BANNER));
        assert!(lines.next().unwrap().starts_with(ARTIFACT_HEADER_PREFIX));
        assert_eq!(
            lines.next(),
            Some("local PACKAGED_WS_BIN = \"/opt/ws/bin/ws\"")
        );
        assert_eq!(
            lines.next(),
            Some("local PACKAGED_STORE_BIN = \"/opt/ws/ws-rex-helper\"")
        );
        assert_eq!(lines.next(), Some("return {}"));
        // Unrendered placeholders parse as unbound.
        assert!(bound_paths_text(TEMPLATE).is_empty());
    }

    #[test]
    fn render_refuses_missing_binding_points_and_relative_paths() {
        let err = render_module_text(
            "local PACKAGED_WS_BIN = nil\n",
            Path::new("/opt/ws"),
            Path::new("/opt/helper"),
        )
        .unwrap_err();
        assert!(
            err.message.contains("store binding point"),
            "{}",
            err.message
        );
        let err = render_module_text(TEMPLATE, Path::new("relative/ws"), Path::new("/opt/h"))
            .unwrap_err();
        assert!(err.message.contains("non-absolute"), "{}", err.message);
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 56-byte FIPS example: padding spills into a second block.
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn lua_literal_codec_round_trips_hostile_paths() {
        for raw in [
            "/opt/ws/bin/ws",
            "/opt/w]]s",
            "/opt/we \"ird\"/ws",
            "/opt/back\\slash/ws",
            "/opt/new\nline/ws",
            "/opt/tab\tand\x01control/ws",
            "/opt/utf8-café/ws",
        ] {
            let lit = lua_string_literal(raw);
            assert_eq!(
                decode_lua_string_literal(&lit).as_deref(),
                Some(raw),
                "literal {lit}"
            );
        }
        // Decimal escapes follow Lua semantics (up to three digits).
        assert_eq!(
            decode_lua_string_literal("\"\\065\\066x\"").as_deref(),
            Some("ABx")
        );
        assert_eq!(decode_lua_string_literal("\"unterminated"), None);
        assert_eq!(decode_lua_string_literal("\"bad\\qescape\""), None);
        assert_eq!(decode_lua_string_literal("not-a-literal"), None);
    }

    #[test]
    fn render_handles_paths_the_old_long_string_form_refused() {
        let rendered = render_module_text(
            TEMPLATE,
            Path::new("/opt/w]]s/ws"),
            Path::new("/opt/h\n/helper"),
        )
        .unwrap();
        let bound = bound_paths_text(&rendered);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/opt/w]]s/ws");
        assert_eq!(bound.get("PACKAGED_STORE_BIN").unwrap(), "/opt/h\n/helper");
    }

    /// Render a format-v1 module the way previous builds did:
    /// bindings interpolated into the template body, digest over
    /// everything after the metadata line.
    fn v1_module(template: &str, ws: &Path, helper: &Path) -> String {
        let body = template
            .replace(
                "local PACKAGED_WS_BIN = nil",
                &format!("local PACKAGED_WS_BIN = \"{}\"", ws.display()),
            )
            .replace(
                "local PACKAGED_STORE_BIN = nil",
                &format!("local PACKAGED_STORE_BIN = \"{}\"", helper.display()),
            );
        format!(
            "{ARTIFACT_BANNER_LINE}{ARTIFACT_HEADER_PREFIX}format=1 protocol=2 \
             template-sha256={} body-sha256={}\n{body}",
            sha256_hex(template.as_bytes()),
            sha256_hex(body.as_bytes()),
        )
    }

    #[test]
    fn artifact_inspection_distinguishes_current_stale_modified_legacy() {
        let rendered =
            render_module_text(TEMPLATE, Path::new("/opt/ws"), Path::new("/opt/helper")).unwrap();
        // The header is rendered and the module is current + intact.
        assert!(rendered.starts_with("-- ws-rex managed module:"));
        assert!(rendered.contains(ARTIFACT_HEADER_PREFIX));
        let info = inspect_artifact(&rendered, TEMPLATE);
        assert!(!info.legacy && info.intact && info.current, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Current);
        assert_eq!(info.format, Some(ARTIFACT_FORMAT));
        assert_eq!(info.protocol, Some(ARTIFACT_PROTOCOL));

        // Byte-level rendering is deterministic: re-rendering the
        // same inputs reproduces the file exactly (idempotent setup).
        let again =
            render_module_text(TEMPLATE, Path::new("/opt/ws"), Path::new("/opt/helper")).unwrap();
        assert_eq!(again, rendered);

        // A hand edit to the body breaks the body digest.
        let modified = rendered.replace("return {}", "return { -- edited\n}");
        let info = inspect_artifact(&modified, TEMPLATE);
        assert!(!info.legacy && !info.intact && !info.current, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Modified);

        // A binding-only edit breaks integrity too: the v2 digest
        // covers the preamble binding lines.
        let rebound = rendered.replace("/opt/helper", "/opt/other-helper");
        let info = inspect_artifact(&rebound, TEMPLATE);
        assert_eq!(info.classification, ArtifactClass::Modified, "{info:?}");
        assert!(!info.intact);

        // A newer template makes the intact install stale, not modified.
        let newer = format!("{TEMPLATE}-- one more line\n");
        let info = inspect_artifact(&rendered, &newer);
        assert!(!info.legacy && info.intact && !info.current, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Stale);

        // Pre-metadata installations (long-string bindings, no
        // header) are legacy when both bindings parse to absolute
        // executable paths, and their bindings still parse. (The
        // paths here do not exist, so executability fails and the
        // strict recognizer reports Unknown instead.)
        let legacy = "local PACKAGED_WS_BIN = [[/old/ws]]\n\
                      local PACKAGED_STORE_BIN = [[/old/helper]]\nreturn {}\n";
        let info = inspect_artifact(legacy, TEMPLATE);
        assert!(info.legacy && !info.intact && !info.current, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Unknown);
        let bound = bound_paths_text(legacy);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/old/ws");
        assert_eq!(bound.get("PACKAGED_STORE_BIN").unwrap(), "/old/helper");

        // The raw canonical template (the old installer's copy) is
        // recognized as migratable legacy.
        let info = inspect_artifact(TEMPLATE, TEMPLATE);
        assert_eq!(info.classification, ArtifactClass::Legacy, "{info:?}");

        // Intact v1 verifies under v1 rules and classifies legacy;
        // a body edit makes it modified (force territory).
        let v1 = v1_module(TEMPLATE, Path::new("/opt/ws"), Path::new("/opt/helper"));
        let info = inspect_artifact(&v1, TEMPLATE);
        assert!(info.intact && !info.current, "{info:?}");
        assert_eq!(info.format, Some(ARTIFACT_FORMAT_V1));
        assert_eq!(info.protocol, Some(2));
        assert_eq!(info.classification, ArtifactClass::Legacy);
        let v1_edited = v1.replace("return {}", "return { -- edited\n}");
        let info = inspect_artifact(&v1_edited, TEMPLATE);
        assert!(!info.intact, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Modified);

        // Strict header parse: trailing text after a binding
        // literal, a future format, and a corrupt header are all
        // unknown — never silently legacy.
        let trailing = rendered.replace(
            "local PACKAGED_WS_BIN = \"/opt/ws\"",
            "local PACKAGED_WS_BIN = \"/opt/ws\" -- trailing",
        );
        assert_eq!(
            inspect_artifact(&trailing, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
        let future = rendered.replace("format=2", "format=9");
        assert_eq!(
            inspect_artifact(&future, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
        let corrupt = format!("{ARTIFACT_BANNER_LINE}-- ws-rex-artifact: ws.lua nonsense\n");
        assert_eq!(
            inspect_artifact(&corrupt, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
        // Duplicate metadata keys break the ordered 4-token shape.
        let dup = rendered.replace("body-sha256=", "protocol=3 body-sha256=");
        assert_eq!(
            inspect_artifact(&dup, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
    }

    #[test]
    fn validate_force_is_setup_only() {
        assert!(validate_force(RexAction::Setup, true).is_ok());
        assert!(validate_force(RexAction::Setup, false).is_ok());
        for action in [RexAction::Status, RexAction::Unlink] {
            let err = validate_force(action, true).unwrap_err();
            assert_eq!(err.code.as_str(), "usage", "{}", err.message);
            assert_eq!(err.message, "unexpected --force");
            assert!(validate_force(action, false).is_ok());
        }
    }

    #[test]
    fn entry_file_precedence_override_env_xdg_home() {
        let root = temp_root("entry");
        let home = root.join("home");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let ctx_with = |extra: &[(&str, &str)]| {
            let mut pairs: Vec<(String, String)> =
                vec![("HOME".to_string(), home.to_string_lossy().into_owned())];
            pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            Context::from_env_pairs(cwd.clone(), pairs)
        };
        // Explicit override beats everything, with tilde expansion.
        let ctx = ctx_with(&[("REX_CONFIG", "/env.lua"), ("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(
            entry_file(&ctx, Some("~/custom/init.lua")),
            home.join("custom").join("init.lua")
        );
        // REX_CONFIG beats XDG; relative values absolutize against cwd.
        assert_eq!(entry_file(&ctx, None), PathBuf::from("/env.lua"));
        let ctx = ctx_with(&[("REX_CONFIG", "rel.lua")]);
        assert_eq!(entry_file(&ctx, None), cwd.join("rel.lua"));
        // Blank REX_CONFIG falls through to XDG_CONFIG_HOME.
        let ctx = ctx_with(&[("REX_CONFIG", "  "), ("XDG_CONFIG_HOME", "/xdg")]);
        assert_eq!(entry_file(&ctx, None), PathBuf::from("/xdg/rex/init.lua"));
        // Nothing set: ~/.config/rex/init.lua.
        let ctx = ctx_with(&[]);
        assert_eq!(
            entry_file(&ctx, None),
            home.join(".config").join("rex").join("init.lua")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    struct InstallFixture {
        root: PathBuf,
        ctx: Context,
        paths: InstallPaths,
        entry_dir: PathBuf,
        link_path: PathBuf,
    }

    fn install_fixture(label: &str) -> InstallFixture {
        let root = temp_root(label);
        let home = root.join("home");
        let xdg_config = root.join("xdg-config");
        let xdg_data = root.join("xdg-data");
        let cwd = root.join("cwd");
        let bin_dir = root.join("bin");
        for d in [&home, &xdg_config, &xdg_data, &cwd, &bin_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let ws_bin = bin_dir.join("ws");
        let helper = bin_dir.join("ws-rex-helper");
        make_executable(&ws_bin);
        make_executable(&helper);
        let template = bin_dir.join("ws.lua");
        std::fs::write(&template, TEMPLATE).unwrap();
        let ctx = Context::from_env_pairs(
            cwd,
            [
                ("HOME".to_string(), home.to_string_lossy().into_owned()),
                (
                    "XDG_CONFIG_HOME".to_string(),
                    xdg_config.to_string_lossy().into_owned(),
                ),
                (
                    "XDG_DATA_HOME".to_string(),
                    xdg_data.to_string_lossy().into_owned(),
                ),
                (
                    "WS_REX_LUA".to_string(),
                    template.to_string_lossy().into_owned(),
                ),
                (
                    "WS_REX_HELPER".to_string(),
                    helper.to_string_lossy().into_owned(),
                ),
            ],
        );
        let entry_dir = xdg_config.join("rex");
        InstallFixture {
            link_path: entry_dir.join("ws_rex.lua"),
            entry_dir,
            paths: InstallPaths {
                exe_dir: Some(bin_dir),
                ws_bin: Some(ws_bin),
            },
            ctx,
            root,
        }
    }

    #[test]
    fn setup_refuses_foreign_link_before_rewriting_the_module() {
        let f = install_fixture("foreign");
        std::fs::create_dir_all(&f.entry_dir).unwrap();
        std::fs::write(&f.link_path, "-- somebody else's module\n").unwrap();
        let module = module_path(&f.ctx);
        let err = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        // The refusal happens before any module rewrite.
        assert!(!module.exists(), "module must not be written on refusal");
        assert_eq!(
            std::fs::read_to_string(&f.link_path).unwrap(),
            "-- somebody else's module\n"
        );
        // With force, setup proceeds and links to the rendered module.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, true).unwrap();
        match outcome {
            RexOutcome::Setup {
                already_linked,
                ref module,
                ..
            } => {
                assert!(!already_linked);
                assert!(module.exists());
                let bound = bound_paths_text(&std::fs::read_to_string(module).unwrap());
                assert!(bound.contains_key("PACKAGED_WS_BIN"));
            }
            other => panic!("expected setup outcome, got {other:?}"),
        }
        assert!(std::fs::symlink_metadata(&f.link_path)
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_status_unlink_round_trip() {
        let f = install_fixture("roundtrip");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        assert!(matches!(
            outcome,
            RexOutcome::Setup {
                already_linked: false,
                updated: true,
                ..
            }
        ));
        // Second setup is a no-op link and does not rewrite the module.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        assert!(matches!(
            outcome,
            RexOutcome::Setup {
                already_linked: true,
                updated: false,
                ..
            }
        ));
        // A changed template makes the next setup rewrite the module
        // even though the link is already correct.
        let template_path = f.paths.exe_dir.as_ref().unwrap().join("ws.lua");
        std::fs::write(&template_path, format!("{TEMPLATE}-- v2\n")).unwrap();
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        assert!(matches!(
            outcome,
            RexOutcome::Setup {
                already_linked: true,
                updated: true,
                ..
            }
        ));
        // Status reads the bindings back through the same convention.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap();
        match &outcome {
            RexOutcome::Status {
                ws_bin,
                store_bin,
                ws_ok,
                store_ok,
                artifact,
                ..
            } => {
                assert_eq!(
                    ws_bin.as_deref(),
                    Some(f.paths.ws_bin.as_ref().unwrap().to_str().unwrap())
                );
                assert!(store_bin.is_some());
                assert!(*ws_ok && *store_ok);
                // Freshly rendered from the fixture template: the
                // artifact verifies as current (and migrates a
                // legacy file the same way, via re-render).
                assert!(
                    artifact.intact && artifact.current && !artifact.legacy,
                    "{artifact:?}"
                );
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        // Unlink removes only our link.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Unlink, None, false).unwrap();
        assert!(matches!(outcome, RexOutcome::Unlink { removed: true, .. }));
        assert!(!f.link_path.exists());
        let outcome = execute(&f.ctx, &f.paths, RexAction::Unlink, None, false).unwrap();
        assert!(matches!(outcome, RexOutcome::Unlink { removed: false, .. }));
        // Status now reports not-linked.
        let err = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap_err();
        assert!(err.message.contains("module not linked"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_a_legacy_module_installation() {
        let f = install_fixture("legacy");
        // A pre-metadata installation: long-string bindings, no
        // header, linked correctly so status can inspect it.
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let module = match outcome {
            RexOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        let ws_path = f.paths.ws_bin.as_ref().unwrap().to_string_lossy();
        let helper_path = f.entry_dir.join("ws-rex-helper");
        make_executable(&helper_path);
        std::fs::write(
            &module,
            format!(
                "local PACKAGED_WS_BIN = [[{ws_path}]]\n\
                 local PACKAGED_STORE_BIN = [[{}]]\nreturn {{}}\n",
                helper_path.display()
            ),
        )
        .unwrap();
        // Status recognizes the legacy install and still reads its
        // bindings (executable checks pass; the helper is a stub
        // script, so scripted probe output won't parse — protocol
        // stays None, which is exactly the reported degradation).
        let outcome = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap();
        match &outcome {
            RexOutcome::Status {
                artifact, ws_ok, ..
            } => {
                assert!(artifact.legacy, "{artifact:?}");
                assert!(*ws_ok);
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        // Setup re-renders with metadata; status now verifies current.
        execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let installed = std::fs::read_to_string(&module).unwrap();
        assert!(installed.contains(ARTIFACT_HEADER_PREFIX), "{installed}");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap();
        match &outcome {
            RexOutcome::Status { artifact, .. } => {
                assert!(
                    !artifact.legacy && artifact.intact && artifact.current,
                    "{artifact:?}"
                );
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_refuses_modified_module_without_force() {
        let f = install_fixture("modified");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let module = match outcome {
            RexOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        // Hand-edit the installed module body: setup must refuse
        // without --force and leave the file untouched.
        let edited = std::fs::read_to_string(&module)
            .unwrap()
            .replace("return {}", "return { -- hand edited\n}");
        std::fs::write(&module, &edited).unwrap();
        let err = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        assert!(err.message.contains("locally modified"), "{}", err.message);
        assert_eq!(std::fs::read_to_string(&module).unwrap(), edited);
        // --force replaces it, and status verifies current again.
        execute(&f.ctx, &f.paths, RexAction::Setup, None, true).unwrap();
        let outcome = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap();
        match &outcome {
            RexOutcome::Status {
                artifact,
                helper_protocol,
                ..
            } => {
                assert_eq!(artifact.classification, ArtifactClass::Current);
                // The fixture helper is a stub script that answers
                // no probe JSON: protocol stays None.
                assert_eq!(*helper_protocol, None);
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_refuses_binding_only_edit_without_force() {
        let f = install_fixture("bindingedit");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let module = match outcome {
            RexOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        // Repoint only the helper binding: the v2 digest covers
        // the binding lines, so this is a modification, and
        // status must not execute the edited binding's target.
        let helper = f.paths.exe_dir.as_ref().unwrap().join("ws-rex-helper");
        let edited = std::fs::read_to_string(&module)
            .unwrap()
            .replace(&helper.to_string_lossy().into_owned(), "/bin/true");
        std::fs::write(&module, &edited).unwrap();
        let err = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        assert_eq!(std::fs::read_to_string(&module).unwrap(), edited);
        execute(&f.ctx, &f.paths, RexAction::Setup, None, true).unwrap();
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_intact_v1_and_refuses_modified_v1() {
        let f = install_fixture("v1");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let module = match outcome {
            RexOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        let ws_bin = f.paths.ws_bin.clone().unwrap();
        let helper = f.paths.exe_dir.as_ref().unwrap().join("ws-rex-helper");
        // Intact v1 migrates without force.
        let v1 = v1_module(TEMPLATE, &ws_bin, &helper);
        std::fs::write(&module, &v1).unwrap();
        execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let installed = std::fs::read_to_string(&module).unwrap();
        assert!(installed.contains("format=2"), "{installed}");
        // Modified v1 requires force.
        let v1_edited = v1.replace("return {}", "return { -- edited\n}");
        std::fs::write(&module, &v1_edited).unwrap();
        let err = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        assert_eq!(std::fs::read_to_string(&module).unwrap(), v1_edited);
        execute(&f.ctx, &f.paths, RexAction::Setup, None, true).unwrap();
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_raw_template_without_force() {
        let f = install_fixture("rawtemplate");
        let outcome = execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let module = match outcome {
            RexOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        // The old installer's copy: byte-identical raw template.
        std::fs::write(&module, TEMPLATE).unwrap();
        execute(&f.ctx, &f.paths, RexAction::Setup, None, false).unwrap();
        let outcome = execute(&f.ctx, &f.paths, RexAction::Status, None, false).unwrap();
        match &outcome {
            RexOutcome::Status { artifact, .. } => {
                assert!(artifact.current, "{artifact:?}");
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn unlink_leaves_foreign_files_untouched() {
        let f = install_fixture("unlinkforeign");
        std::fs::create_dir_all(&f.entry_dir).unwrap();
        std::fs::write(&f.link_path, "-- foreign\n").unwrap();
        let err = execute(&f.ctx, &f.paths, RexAction::Unlink, None, false).unwrap_err();
        assert_eq!(err.code.as_str(), "protected", "{}", err.message);
        assert!(f.link_path.exists());
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
