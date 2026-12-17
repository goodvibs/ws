//! Rex integration installation: entry-file selection, the embedded
//! canonical Lua template, deterministic binding render/parse-back
//! with artifact metadata, and the setup/status/unlink lifecycle.
//!
//! Callers (front doors) own argv, rendering, and machine
//! locations: they thread an [`InstallPaths`] value (the absolute
//! ws exe path) into [`execute`]. This module
//! never calls `current_exe`, so the whole lifecycle is
//! unit-testable without a Rex server or a real installation
//! layout. Transport concerns (subcommand-token diagnostics,
//! flag-applicability validation) deliberately stay caller-side:
//! this crate must not depend on `ws-commands`.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
    /// Absolute path of the ws binary, bound into the rendered module.
    pub ws_bin: Option<PathBuf>,
}

/// One `ws rex` lifecycle operation, as a typed request. The
/// action is part of the type, so flags that only apply to one
/// action (`--force` on setup) cannot be expressed for the others;
/// front doors validate flag applicability before constructing
/// this value.
#[derive(Debug, Clone, PartialEq)]
pub enum RexInstallRequest {
    Setup { config: Option<String>, force: bool },
    Status { config: Option<String> },
    Unlink { config: Option<String> },
}

impl RexInstallRequest {
    /// The `--config` override carried by every variant.
    pub fn config(&self) -> Option<&str> {
        match self {
            RexInstallRequest::Setup { config, .. }
            | RexInstallRequest::Status { config }
            | RexInstallRequest::Unlink { config } => config.as_deref(),
        }
    }
}

/// Structured result of a [`execute`] call; front doors render it.
#[derive(Debug, Clone, PartialEq)]
pub enum InstallOutcome {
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
        ws_ok: bool,
        /// Provenance of the installed module (legacy/current/stale/
        /// locally modified), verified against artifact metadata.
        artifact: ArtifactInfo,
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

// SHA-256 (FIPS 180-4) via the `sha2` crate: the artifact digests
// only need
// to detect modification and staleness of files this installer
// itself wrote. Test vectors in this module's tests pin the
// digests, so swapping implementations cannot change the format.

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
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
// Every rendered module starts with a three-line preamble:
//
//   -- ws-rex managed module: generated by `ws rex setup`; do not edit by hand.
//   -- ws-rex-artifact: ws.lua format=3 template-sha256=<hex> body-sha256=<hex>
//   local PACKAGED_WS_BIN = "<absolute ws path>"
//   ...template body (placeholder line removed)...
//
// `body-sha256` covers everything after the metadata line — the
// binding line included — so a binding-only edit breaks integrity
// exactly like a body edit. Older formats are verify-and-migrate
// only, never written: v2 (preamble bindings for ws + the former
// store helper, with a helper `protocol=` token) and v1 (bindings
// interpolated into the template body, digest over the body).
// An intact v2 module classifies Stale and upgrades without
// `--force` — including when the helper binary it names no
// longer exists, because nothing here resolves or runs it.
//
// Header parsing is strict and anchored at file start: exact
// banner line, exact ordered metadata tokens (unique keys, 64-hex
// digests), then whole-line quoted binding literals holding
// absolute paths. Anything else is not a recognized header.

/// Metadata format version written by this build.
const ARTIFACT_FORMAT: u32 = 3;
/// Metadata format versions written by previous builds; verified
/// under their own digest rules and migrated, never written.
const ARTIFACT_FORMAT_V2: u32 = 2;
const ARTIFACT_FORMAT_V1: u32 = 1;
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
    /// v3, digest-verified, current template.
    Current,
    /// Digest-verified but not current: an older v3 template, or
    /// an intact v2 module (migrated by setup, helper or not).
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

/// What status learned about the installed module's provenance.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ArtifactInfo {
    /// No recognized metadata header (pre-metadata installation).
    pub legacy: bool,
    pub format: Option<u32>,
    pub template_sha256: Option<String>,
    /// Digest verified under the rules of its declared format.
    pub intact: bool,
    /// Intact AND rendered from the template this binary ships.
    pub current: bool,
    /// Full provenance classification (JSON `artifact.classification`).
    pub classification: ArtifactClass,
}

/// One inspection of the installed module: provenance plus the
/// bindings parsed in the same pass. Callers never re-scan the
/// module text with a second, permissive parser just to recover
/// the binding paths the strict parse already decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectedArtifact {
    pub info: ArtifactInfo,
    /// Binding paths by binding name (`PACKAGED_WS_BIN`, plus
    /// `PACKAGED_STORE_BIN` for v1/v2/legacy modules that still
    /// carry the former helper binding, reported for provenance
    /// only). Empty when no bindings parse. For malformed/unknown
    /// artifacts this still carries whatever the permissive
    /// compatibility scan finds, matching the paths `status` has
    /// always reported.
    pub bindings: HashMap<String, String>,
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The first `n` lines of `text`. `None` when fewer than `n` lines.
fn first_n_lines(text: &str, n: usize) -> Option<Vec<&str>> {
    let mut lines = Vec::with_capacity(n);
    let mut rest = text;
    for _ in 0..n {
        let nl = rest.find('\n')?;
        lines.push(&rest[..nl]);
        rest = &rest[nl + 1..];
    }
    Some(lines)
}

/// A strictly parsed v2/v3 preamble.
struct ParsedHeader {
    template_sha256: String,
    body_sha256: String,
    /// Byte offset where the digest-covered region starts (the
    /// first binding line).
    covered_start: usize,
    /// Binding paths decoded during the strict parse, keyed by
    /// binding name.
    bindings: HashMap<String, String>,
}

/// Decode one whole-line quoted binding literal: canonical
/// encoding only (re-encoding the decoded value must reproduce
/// the literal), absolute paths only.
fn decode_binding_line(line: &str, binding: &str) -> Option<String> {
    let literal = line.strip_prefix(binding)?;
    let value = decode_lua_string_literal(literal)?;
    if lua_string_literal(&value) != literal || !value.starts_with('/') {
        return None;
    }
    Some(value)
}

/// Parse the v3 preamble (banner, metadata, ws binding) anchored
/// at file start.
fn parse_v3_header(text: &str) -> Option<ParsedHeader> {
    let lines = first_n_lines(text, 3)?;
    if lines[0] != ARTIFACT_BANNER {
        return None;
    }
    let meta = lines[1].strip_prefix(ARTIFACT_HEADER_PREFIX)?;
    let tokens: Vec<&str> = meta.split_whitespace().collect();
    if tokens.len() != 3 || tokens[0] != "format=3" {
        return None;
    }
    let template_sha256 = tokens[1].strip_prefix("template-sha256=")?;
    let body_sha256 = tokens[2].strip_prefix("body-sha256=")?;
    if !is_sha256_hex(template_sha256) || !is_sha256_hex(body_sha256) {
        return None;
    }
    let mut bindings = HashMap::new();
    let value = decode_binding_line(lines[2], WS_BINDING)?;
    bindings.insert("PACKAGED_WS_BIN".to_string(), value);
    let covered_start = lines[0].len() + 1 + lines[1].len() + 1;
    Some(ParsedHeader {
        template_sha256: template_sha256.to_string(),
        body_sha256: body_sha256.to_string(),
        covered_start,
        bindings,
    })
}

/// Parse the v2 preamble (banner, metadata with the former helper
/// `protocol=` token, ws + store bindings) anchored at file
/// start. Migration-only: v2 modules classify Stale when intact.
fn parse_v2_header(text: &str) -> Option<ParsedHeader> {
    let lines = first_n_lines(text, 4)?;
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
    let mut bindings = HashMap::new();
    for (line, binding, key) in [
        (lines[2], WS_BINDING, "PACKAGED_WS_BIN"),
        (lines[3], STORE_BINDING, "PACKAGED_STORE_BIN"),
    ] {
        let value = decode_binding_line(line, binding)?;
        bindings.insert(key.to_string(), value);
    }
    let covered_start = lines[0].len() + 1 + lines[1].len() + 1;
    Some(ParsedHeader {
        template_sha256: template_sha256.to_string(),
        body_sha256: body_sha256.to_string(),
        covered_start,
        bindings,
    })
}

/// Verify a v1 header under v1 rules: banner + metadata on the
/// first two lines, body = everything after the metadata line
/// (bindings interpolated in the body were digest-covered).
/// Returns `(template_sha256, intact)` when a v1 header is
/// structurally present.
fn verify_v1_header(text: &str) -> Option<(Option<String>, bool)> {
    let mut lines = text.splitn(3, '\n');
    if lines.next()? != ARTIFACT_BANNER {
        return None;
    }
    let meta = lines.next()?.strip_prefix(ARTIFACT_HEADER_PREFIX)?;
    let mut template_sha256 = None;
    let mut body_sha256 = None;
    let mut format: Option<u32> = None;
    for token in meta.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "format" => format = value.parse().ok(),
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
    Some((template_sha256, intact))
}

/// Inspect installed module text against the current template
/// source, returning provenance and bindings from a single pass.
/// Never fails: any anomaly is reported structurally in the
/// returned [`InspectedArtifact`].
fn inspect_installed(installed: &str, template: &str) -> InspectedArtifact {
    let mut info = ArtifactInfo::default();
    if let Some(header) = parse_v3_header(installed) {
        info.format = Some(ARTIFACT_FORMAT);
        info.template_sha256 = Some(header.template_sha256.clone());
        info.intact =
            sha256_hex(&installed.as_bytes()[header.covered_start..]) == header.body_sha256;
        info.classification = if !info.intact {
            ArtifactClass::Modified
        } else if header.template_sha256 != sha256_hex(template.as_bytes()) {
            ArtifactClass::Stale
        } else {
            ArtifactClass::Current
        };
        info.current = info.classification == ArtifactClass::Current;
        return InspectedArtifact {
            info,
            bindings: header.bindings,
        };
    }
    if let Some(header) = parse_v2_header(installed) {
        // Migration-only: an intact v2 module is Stale (setup may
        // overwrite it without `--force`) whatever template it was
        // rendered from; its store binding is reported for
        // provenance but never resolved or executed.
        info.format = Some(ARTIFACT_FORMAT_V2);
        info.template_sha256 = Some(header.template_sha256.clone());
        info.intact =
            sha256_hex(&installed.as_bytes()[header.covered_start..]) == header.body_sha256;
        info.classification = if info.intact {
            ArtifactClass::Stale
        } else {
            ArtifactClass::Modified
        };
        return InspectedArtifact {
            info,
            bindings: header.bindings,
        };
    }
    if let Some((template_sha256, intact)) = verify_v1_header(installed) {
        info.format = Some(ARTIFACT_FORMAT_V1);
        info.template_sha256 = template_sha256;
        info.intact = intact;
        // An intact v1 module is migratable; a digest mismatch
        // means local edits — force territory, not migration.
        info.classification = if intact {
            ArtifactClass::Legacy
        } else {
            ArtifactClass::Modified
        };
        // V1 bindings are interpolated into the digest-covered
        // body; the compatibility scan recovers them for reporting.
        let bindings = bound_paths_text(installed);
        return InspectedArtifact { info, bindings };
    }
    info.legacy = true;
    // A banner with a corrupt/unrecognized header is not a
    // pre-metadata installation; it is simply unknown.
    if installed.starts_with(ARTIFACT_BANNER) {
        info.classification = ArtifactClass::Unknown;
        let bindings = bound_paths_text(installed);
        return InspectedArtifact { info, bindings };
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
    InspectedArtifact { info, bindings }
}

/// Classification-only inspection (setup's overwrite gate and the
/// unit tests). `status` uses [`inspect_installed`] directly so
/// bindings come from the same single parse.
fn inspect_artifact(installed: &str, template: &str) -> ArtifactInfo {
    inspect_installed(installed, template).info
}

// Binding convention: one prefix per binding. Rendering emits
// the ws assignment as a quoted Lua literal in the artifact
// preamble (v3) and removes the template's `nil` placeholder
// line; parsing reads literals back from any line carrying a
// prefix (and still understands the historical `[[...]]`
// long-string form, so legacy installations report their
// bindings until setup migrates them). The store binding prefix
// survives only so v1/v2/legacy modules report their former
// helper path; nothing renders or resolves it any more.
const WS_BINDING: &str = "local PACKAGED_WS_BIN = ";
const STORE_BINDING: &str = "local PACKAGED_STORE_BIN = ";

/// Remove the template's ws placeholder line (it must appear at
/// least once). The rendered module carries the real assignment
/// in its preamble instead, under the artifact header. A legacy
/// template still carrying the store placeholder is rejected
/// outright: publishing it would install an adapter that binds a
/// helper which no longer exists.
fn strip_placeholder_lines(text: &str) -> WsResult<String> {
    let mut found_ws = false;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with(STORE_BINDING) {
            return Err(WsError::io(
                "Rex module template still carries the PACKAGED_STORE_BIN binding point \
                 (legacy template from before the store helper was removed); \
                 drop that line or unset WS_REX_LUA to use the embedded template",
            ));
        }
        if trimmed.starts_with(WS_BINDING) {
            found_ws = true;
            continue;
        }
        out.push_str(line);
    }
    if !found_ws {
        return Err(WsError::io(
            "Rex module template is missing its ws binding point",
        ));
    }
    Ok(out)
}

/// Render a module template to an absolute ws path: banner,
/// metadata, binding preamble, then the template body with the
/// placeholder line removed. `body-sha256` covers the binding
/// preamble and the body (everything after the metadata line).
/// The result is a pure function of (template, ws_bin):
/// re-running setup over an up-to-date installation renders
/// byte-identical text and writes nothing.
pub fn render_module_text(text: &str, ws_bin: &Path) -> WsResult<String> {
    let body = strip_placeholder_lines(text)?;
    let bindings = format!("{WS_BINDING}{}\n", bind_literal(ws_bin)?);
    let covered = format!("{bindings}{body}");
    let meta = format!(
        "{ARTIFACT_HEADER_PREFIX}format={ARTIFACT_FORMAT} \
         template-sha256={} body-sha256={}",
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

/// Run one Rex lifecycle operation. Flag applicability (`--force`
/// is setup-only) is enforced by callers before constructing the
/// typed [`RexInstallRequest`]; nothing is read or written here
/// until the request resolves.
pub fn execute(
    ctx: &Context,
    paths: &InstallPaths,
    request: RexInstallRequest,
) -> WsResult<InstallOutcome> {
    let resolved = resolve(ctx, request.config());
    match request {
        RexInstallRequest::Setup { force, .. } => setup(ctx, paths, &resolved, force),
        RexInstallRequest::Status { .. } => status(ctx, &resolved),
        RexInstallRequest::Unlink { .. } => unlink(&resolved),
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
) -> WsResult<InstallOutcome> {
    let Resolved {
        entry_file,
        entry_dir,
        link_path,
        module,
    } = resolved;
    let template_text = template_source(ctx)?;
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
    let rendered = render_module_text(&template_text, &ws_bin)?;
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
    Ok(InstallOutcome::Setup {
        already_linked: already,
        updated,
        link: link_path.clone(),
        module: module.clone(),
        entry_file: entry_file.clone(),
    })
}

fn status(ctx: &Context, resolved: &Resolved) -> WsResult<InstallOutcome> {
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
    let inspected = inspect_installed(&installed, &template_source_lenient(ctx));
    let artifact = inspected.info;
    let bindings = inspected.bindings;
    let ws_bin = bindings.get("PACKAGED_WS_BIN").cloned();
    let ws_ok = ws_bin
        .as_deref()
        .map(|s| is_executable(Path::new(s)))
        .unwrap_or(false);
    Ok(InstallOutcome::Status {
        link: link_path.clone(),
        module: module.clone(),
        entry_file: entry_file.clone(),
        ws_bin,
        ws_ok,
        artifact,
    })
}

fn unlink(resolved: &Resolved) -> WsResult<InstallOutcome> {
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
    Ok(InstallOutcome::Unlink {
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

    fn setup_req(force: bool) -> RexInstallRequest {
        RexInstallRequest::Setup {
            config: None,
            force,
        }
    }

    fn status_req() -> RexInstallRequest {
        RexInstallRequest::Status { config: None }
    }

    fn unlink_req() -> RexInstallRequest {
        RexInstallRequest::Unlink { config: None }
    }

    fn make_executable(p: &Path) {
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    const TEMPLATE: &str = "local PACKAGED_WS_BIN = nil\nreturn {}\n";
    /// The pre-v3 template shape (both placeholder lines), used to
    /// build authentic v1/v2 fixtures and to prove legacy templates
    /// are rejected.
    const V1_TEMPLATE: &str =
        "local PACKAGED_WS_BIN = nil\nlocal PACKAGED_STORE_BIN = nil\nreturn {}\n";

    #[test]
    fn render_then_parse_round_trips_ws_binding() {
        let rendered = render_module_text(TEMPLATE, Path::new("/opt/ws/bin/ws")).unwrap();
        let bound = bound_paths_text(&rendered);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/opt/ws/bin/ws");
        assert!(!bound.contains_key("PACKAGED_STORE_BIN"));
        // The placeholder line is gone: the binding lives in the
        // preamble under the artifact header (format v3).
        assert!(!rendered.contains("= nil"), "{rendered}");
        assert!(rendered.contains("format=3"), "{rendered}");
        let mut lines = rendered.lines();
        assert_eq!(lines.next(), Some(ARTIFACT_BANNER));
        assert!(lines.next().unwrap().starts_with(ARTIFACT_HEADER_PREFIX));
        assert_eq!(
            lines.next(),
            Some("local PACKAGED_WS_BIN = \"/opt/ws/bin/ws\"")
        );
        assert_eq!(lines.next(), Some("return {}"));
        // Unrendered placeholders parse as unbound.
        assert!(bound_paths_text(TEMPLATE).is_empty());
    }

    #[test]
    fn render_refuses_missing_binding_point_legacy_template_and_relative_paths() {
        let err = render_module_text("return {}\n", Path::new("/opt/ws")).unwrap_err();
        assert!(err.message.contains("ws binding point"), "{}", err.message);
        // A pre-v3 template still carrying the store placeholder is
        // rejected actionably instead of publishing a module that
        // binds a nonexistent helper.
        let err = render_module_text(V1_TEMPLATE, Path::new("/opt/ws")).unwrap_err();
        assert!(
            err.message.contains("PACKAGED_STORE_BIN"),
            "{}",
            err.message
        );
        let err = render_module_text(TEMPLATE, Path::new("relative/ws")).unwrap_err();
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
        let rendered = render_module_text(TEMPLATE, Path::new("/opt/w]]s/ws")).unwrap();
        let bound = bound_paths_text(&rendered);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/opt/w]]s/ws");
        let rendered = render_module_text(TEMPLATE, Path::new("/opt/h\n/helper")).unwrap();
        let bound = bound_paths_text(&rendered);
        assert_eq!(bound.get("PACKAGED_WS_BIN").unwrap(), "/opt/h\n/helper");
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

    /// Render an authentic format-v2 module the way the previous
    /// build did: two preamble bindings (ws + store helper) under
    /// a `protocol=`-carrying header, digest over the covered
    /// region (bindings + body).
    fn v2_module(ws: &Path, helper: &Path) -> String {
        let body = "return {}\n";
        let bindings = format!(
            "local PACKAGED_WS_BIN = \"{}\"\nlocal PACKAGED_STORE_BIN = \"{}\"\n",
            ws.display(),
            helper.display()
        );
        let covered = format!("{bindings}{body}");
        format!(
            "{ARTIFACT_BANNER_LINE}{ARTIFACT_HEADER_PREFIX}format=2 protocol=3 \
             template-sha256={} body-sha256={}\n{covered}",
            sha256_hex(V1_TEMPLATE.as_bytes()),
            sha256_hex(covered.as_bytes()),
        )
    }

    #[test]
    fn artifact_inspection_distinguishes_current_stale_modified_legacy() {
        let rendered = render_module_text(TEMPLATE, Path::new("/opt/ws")).unwrap();
        // The header is rendered and the module is current + intact.
        assert!(rendered.starts_with("-- ws-rex managed module:"));
        assert!(rendered.contains(ARTIFACT_HEADER_PREFIX));
        let info = inspect_artifact(&rendered, TEMPLATE);
        assert!(!info.legacy && info.intact && info.current, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Current);
        assert_eq!(info.format, Some(ARTIFACT_FORMAT));

        // Byte-level rendering is deterministic: re-rendering the
        // same inputs reproduces the file exactly (idempotent setup).
        let again = render_module_text(TEMPLATE, Path::new("/opt/ws")).unwrap();
        assert_eq!(again, rendered);

        // A hand edit to the body breaks the body digest.
        let modified = rendered.replace("return {}", "return { -- edited\n}");
        let info = inspect_artifact(&modified, TEMPLATE);
        assert!(!info.legacy && !info.intact && !info.current, "{info:?}");
        assert_eq!(info.classification, ArtifactClass::Modified);

        // A binding-only edit breaks integrity too: the v3 digest
        // covers the preamble binding line.
        let rebound = rendered.replace("\"/opt/ws\"", "\"/opt/other-ws\"");
        let info = inspect_artifact(&rebound, TEMPLATE);
        assert_eq!(info.classification, ArtifactClass::Modified, "{info:?}");
        assert!(!info.intact);

        // An authentic intact v2 module is Stale (migratable
        // without force, helper existence irrelevant); a v2 body
        // edit is Modified.
        let v2 = v2_module(Path::new("/opt/ws"), Path::new("/opt/ws-rex-helper"));
        let info = inspect_artifact(&v2, TEMPLATE);
        assert!(info.intact && !info.current, "{info:?}");
        assert_eq!(info.format, Some(ARTIFACT_FORMAT_V2));
        assert_eq!(info.classification, ArtifactClass::Stale, "{info:?}");
        let v2_edited = v2.replace("return {}", "return { -- edited\n}");
        assert_eq!(
            inspect_artifact(&v2_edited, TEMPLATE).classification,
            ArtifactClass::Modified
        );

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
        let v1 = v1_module(V1_TEMPLATE, Path::new("/opt/ws"), Path::new("/opt/helper"));
        let info = inspect_artifact(&v1, TEMPLATE);
        assert!(info.intact && !info.current, "{info:?}");
        assert_eq!(info.format, Some(ARTIFACT_FORMAT_V1));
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
        let future = rendered.replace("format=3", "format=9");
        assert_eq!(
            inspect_artifact(&future, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
        let corrupt = format!("{ARTIFACT_BANNER_LINE}-- ws-rex-artifact: ws.lua nonsense\n");
        assert_eq!(
            inspect_artifact(&corrupt, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
        // Duplicate metadata keys break the ordered 3-token shape.
        let dup = rendered.replace("body-sha256=", "format=3 body-sha256=");
        assert_eq!(
            inspect_artifact(&dup, TEMPLATE).classification,
            ArtifactClass::Unknown
        );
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
        make_executable(&ws_bin);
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
            ],
        );
        let entry_dir = xdg_config.join("rex");
        InstallFixture {
            link_path: entry_dir.join("ws_rex.lua"),
            entry_dir,
            paths: InstallPaths {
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
        let err = execute(&f.ctx, &f.paths, setup_req(false)).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        // The refusal happens before any module rewrite.
        assert!(!module.exists(), "module must not be written on refusal");
        assert_eq!(
            std::fs::read_to_string(&f.link_path).unwrap(),
            "-- somebody else's module\n"
        );
        // With force, setup proceeds and links to the rendered module.
        let outcome = execute(&f.ctx, &f.paths, setup_req(true)).unwrap();
        match outcome {
            InstallOutcome::Setup {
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
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        assert!(matches!(
            outcome,
            InstallOutcome::Setup {
                already_linked: false,
                updated: true,
                ..
            }
        ));
        // Second setup is a no-op link and does not rewrite the module.
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        assert!(matches!(
            outcome,
            InstallOutcome::Setup {
                already_linked: true,
                updated: false,
                ..
            }
        ));
        // A changed template makes the next setup rewrite the module
        // even though the link is already correct.
        let template_path = f.root.join("bin").join("ws.lua");
        std::fs::write(&template_path, format!("{TEMPLATE}-- v2\n")).unwrap();
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        assert!(matches!(
            outcome,
            InstallOutcome::Setup {
                already_linked: true,
                updated: true,
                ..
            }
        ));
        // Status reads the bindings back through the same convention.
        let outcome = execute(&f.ctx, &f.paths, status_req()).unwrap();
        match &outcome {
            InstallOutcome::Status {
                ws_bin,
                ws_ok,
                artifact,
                ..
            } => {
                assert_eq!(
                    ws_bin.as_deref(),
                    Some(f.paths.ws_bin.as_ref().unwrap().to_str().unwrap())
                );
                assert!(*ws_ok);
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
        let outcome = execute(&f.ctx, &f.paths, unlink_req()).unwrap();
        assert!(matches!(
            outcome,
            InstallOutcome::Unlink { removed: true, .. }
        ));
        assert!(!f.link_path.exists());
        let outcome = execute(&f.ctx, &f.paths, unlink_req()).unwrap();
        assert!(matches!(
            outcome,
            InstallOutcome::Unlink { removed: false, .. }
        ));
        // Status now reports not-linked.
        let err = execute(&f.ctx, &f.paths, status_req()).unwrap_err();
        assert!(err.message.contains("module not linked"), "{}", err.message);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_a_legacy_module_installation() {
        let f = install_fixture("legacy");
        // A pre-metadata installation: long-string bindings, no
        // header, linked correctly so status can inspect it.
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let module = match outcome {
            InstallOutcome::Setup { module, .. } => module,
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
        // bindings (both bound paths exist and are executable, as
        // strict pre-metadata recognition requires). The former
        // helper binding is reported for provenance only.
        let outcome = execute(&f.ctx, &f.paths, status_req()).unwrap();
        match &outcome {
            InstallOutcome::Status {
                artifact, ws_ok, ..
            } => {
                assert!(artifact.legacy, "{artifact:?}");
                assert!(*ws_ok);
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        // Setup re-renders with metadata; status now verifies current.
        execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let installed = std::fs::read_to_string(&module).unwrap();
        assert!(installed.contains(ARTIFACT_HEADER_PREFIX), "{installed}");
        let outcome = execute(&f.ctx, &f.paths, status_req()).unwrap();
        match &outcome {
            InstallOutcome::Status { artifact, .. } => {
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
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let module = match outcome {
            InstallOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        // Hand-edit the installed module body: setup must refuse
        // without --force and leave the file untouched.
        let edited = std::fs::read_to_string(&module)
            .unwrap()
            .replace("return {}", "return { -- hand edited\n}");
        std::fs::write(&module, &edited).unwrap();
        let err = execute(&f.ctx, &f.paths, setup_req(false)).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        assert!(err.message.contains("locally modified"), "{}", err.message);
        assert_eq!(std::fs::read_to_string(&module).unwrap(), edited);
        // --force replaces it, and status verifies current again.
        execute(&f.ctx, &f.paths, setup_req(true)).unwrap();
        let outcome = execute(&f.ctx, &f.paths, status_req()).unwrap();
        match &outcome {
            InstallOutcome::Status { artifact, .. } => {
                assert_eq!(artifact.classification, ArtifactClass::Current);
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_refuses_binding_only_edit_without_force() {
        let f = install_fixture("bindingedit");
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let module = match outcome {
            InstallOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        // Repoint only the ws binding: the v3 digest covers the
        // preamble binding line, so this is a modification.
        let ws_bin = f.paths.ws_bin.clone().unwrap();
        let edited = std::fs::read_to_string(&module)
            .unwrap()
            .replace(&ws_bin.to_string_lossy().into_owned(), "/bin/true");
        std::fs::write(&module, &edited).unwrap();
        let err = execute(&f.ctx, &f.paths, setup_req(false)).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        assert_eq!(std::fs::read_to_string(&module).unwrap(), edited);
        execute(&f.ctx, &f.paths, setup_req(true)).unwrap();
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_intact_v1_and_refuses_modified_v1() {
        let f = install_fixture("v1");
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let module = match outcome {
            InstallOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        let ws_bin = f.paths.ws_bin.clone().unwrap();
        let helper = f.root.join("bin").join("ws-rex-helper");
        // Intact v1 migrates without force.
        let v1 = v1_module(V1_TEMPLATE, &ws_bin, &helper);
        std::fs::write(&module, &v1).unwrap();
        execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let installed = std::fs::read_to_string(&module).unwrap();
        assert!(installed.contains("format=3"), "{installed}");
        // Modified v1 requires force.
        let v1_edited = v1.replace("return {}", "return { -- edited\n}");
        std::fs::write(&module, &v1_edited).unwrap();
        let err = execute(&f.ctx, &f.paths, setup_req(false)).unwrap_err();
        assert_eq!(err.code.as_str(), "busy", "{}", err.message);
        assert_eq!(std::fs::read_to_string(&module).unwrap(), v1_edited);
        execute(&f.ctx, &f.paths, setup_req(true)).unwrap();
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_intact_v2_without_force_even_without_the_helper() {
        let f = install_fixture("v2");
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let module = match outcome {
            InstallOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        let ws_bin = f.paths.ws_bin.clone().unwrap();
        // The v2 module names a helper path that does not exist:
        // migration must not resolve or require it.
        let missing_helper = f.root.join("bin").join("ws-rex-helper");
        assert!(!missing_helper.exists());
        let v2 = v2_module(&ws_bin, &missing_helper);
        std::fs::write(&module, &v2).unwrap();
        execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let installed = std::fs::read_to_string(&module).unwrap();
        assert!(installed.contains("format=3"), "{installed}");
        assert!(!installed.contains("PACKAGED_STORE_BIN"), "{installed}");
        let outcome = execute(&f.ctx, &f.paths, status_req()).unwrap();
        match &outcome {
            InstallOutcome::Status { artifact, .. } => {
                assert_eq!(artifact.classification, ArtifactClass::Current);
            }
            other => panic!("expected status outcome, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn setup_migrates_raw_template_without_force() {
        let f = install_fixture("rawtemplate");
        let outcome = execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let module = match outcome {
            InstallOutcome::Setup { module, .. } => module,
            other => panic!("expected setup outcome, got {other:?}"),
        };
        // The old installer's copy: byte-identical raw template.
        std::fs::write(&module, TEMPLATE).unwrap();
        execute(&f.ctx, &f.paths, setup_req(false)).unwrap();
        let outcome = execute(&f.ctx, &f.paths, status_req()).unwrap();
        match &outcome {
            InstallOutcome::Status { artifact, .. } => {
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
        let err = execute(&f.ctx, &f.paths, unlink_req()).unwrap_err();
        assert_eq!(err.code.as_str(), "protected", "{}", err.message);
        assert!(f.link_path.exists());
        let _ = std::fs::remove_dir_all(&f.root);
    }
}
