//! Private Rex storage helper. Input is a JSON object on stdin; the sole
//! argument names an operation. JSON result on stdout; errors on stderr
//! with exit 1. This is a faithful port of the legacy Nushell store
//! (`libexec/store.nu` in the sibling project), including its SQL.
//!
//! `token` does not open (or create) the registry, mirroring the legacy
//! `--help` installation check.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{named_params, Connection};
use serde_json::{json, Map, Value};

type Res<T> = Result<T, String>;

const ADAPTER: &str = "rex";

/// Store operations accepted on argv, shared with the Lua adapter
/// (`integrations/rex/ws.lua`). The enum is the single vocabulary:
/// argv is parsed into it once in `run()`, dispatch matches it
/// exhaustively, and `as_str()` is the only spelling source.
/// `tests/helper.rs` pins the wire behavior against independently
/// hardcoded strings, so renaming a spelling breaks a test instead
/// of a session at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOp {
    Token,
    Revision,
    Snapshot,
    Reserve,
    Record,
    Release,
    Forget,
}

impl StoreOp {
    /// Every operation, for pinning tests.
    pub const ALL: [StoreOp; 7] = [
        StoreOp::Token,
        StoreOp::Revision,
        StoreOp::Snapshot,
        StoreOp::Reserve,
        StoreOp::Record,
        StoreOp::Release,
        StoreOp::Forget,
    ];

    /// The stable argv spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            StoreOp::Token => "token",
            StoreOp::Revision => "revision",
            StoreOp::Snapshot => "snapshot",
            StoreOp::Reserve => "reserve",
            StoreOp::Record => "record",
            StoreOp::Release => "release",
            StoreOp::Forget => "forget",
        }
    }
}

impl std::str::FromStr for StoreOp {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "token" => Ok(StoreOp::Token),
            "revision" => Ok(StoreOp::Revision),
            "snapshot" => Ok(StoreOp::Snapshot),
            "reserve" => Ok(StoreOp::Reserve),
            "record" => Ok(StoreOp::Record),
            "release" => Ok(StoreOp::Release),
            "forget" => Ok(StoreOp::Forget),
            _ => Err(format!("unknown storage operation: {s}")),
        }
    }
}

impl std::fmt::Display for StoreOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Status strings returned in JSON, shared with the Lua adapter.
/// Emitted only via `as_str()` at the response sites, so a misspelled
/// status cannot be coined as a fresh literal; the exhaustive
/// `as_str()` match is the single spelling source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreStatus {
    Ok,
    Retry,
    Create,
    Wait,
    Uncertain,
}

impl StoreStatus {
    /// Every status, for pinning tests.
    pub const ALL: [StoreStatus; 5] = [
        StoreStatus::Ok,
        StoreStatus::Retry,
        StoreStatus::Create,
        StoreStatus::Wait,
        StoreStatus::Uncertain,
    ];

    /// The stable JSON spelling. `uncertain` is deliberately distinct
    /// from `retry`: the Lua adapter treats retry as loopable and
    /// uncertain as a recover-by-hand outcome.
    pub fn as_str(&self) -> &'static str {
        match self {
            StoreStatus::Ok => "ok",
            StoreStatus::Retry => "retry",
            StoreStatus::Create => "create",
            StoreStatus::Wait => "wait",
            StoreStatus::Uncertain => "uncertain",
        }
    }
}

impl std::fmt::Display for StoreStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

fn main() {
    std::process::exit(match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    });
}

fn run() -> Res<i32> {
    // Parse the operation once, before touching stdin: an unknown op
    // fails with the historical diagnostic and no input is consumed.
    let op: StoreOp = std::env::args()
        .nth(1)
        .ok_or("missing operation argument")?
        .parse()?;
    if op == StoreOp::Token {
        // Drain stdin without requiring valid JSON, like the legacy check:
        // the legacy script parsed stdin first, but callers only rely on the
        // token; be lenient and ignore malformed/empty stdin here.
        let mut sink = String::new();
        let _ = std::io::stdin().read_to_string(&mut sink);
        println!("{}", json!({"token": new_token()}));
        return Ok(0);
    }
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let req: Value =
        serde_json::from_str(&input).map_err(|e| format!("invalid JSON request: {e}"))?;
    let req = req
        .as_object()
        .ok_or("request must be a JSON object")?
        .clone();
    let out = dispatch(op, &req)?;
    println!(
        "{}",
        serde_json::to_string(&out).map_err(|e| e.to_string())?
    );
    Ok(0)
}

/// Generate a random UUID (v4) claim token.
fn new_token() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn state_home() -> Res<PathBuf> {
    // Unlike core Context (which falls back to "/"), the helper requires
    // HOME: its registry must never silently land in a shared location.
    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
    let mut env = std::collections::HashMap::new();
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME") {
        env.insert("XDG_STATE_HOME".to_string(), xdg);
    }
    Ok(ws_core::context::state_home_for(&env, &PathBuf::from(home)))
}

fn absolute(path: &str) -> Res<String> {
    if !path.starts_with('/') {
        return Err("expected an absolute workspace path".into());
    }
    Ok(path.to_string())
}

fn init_schema(conn: &Connection) -> Res<()> {
    conn.execute("CREATE TABLE schema_version (version INTEGER NOT NULL)", [])
        .map_err(|e| e.to_string())?;
    conn.execute("INSERT INTO schema_version (version) VALUES (1)", [])
        .map_err(|e| e.to_string())?;
    for sql in [
        "CREATE TABLE scopes (
            generation INTEGER PRIMARY KEY, adapter TEXT NOT NULL, server TEXT NOT NULL,
            lineage TEXT, rev INTEGER NOT NULL DEFAULT 0, UNIQUE (adapter, server))",
        "CREATE TABLE claims (
            adapter TEXT NOT NULL, server TEXT NOT NULL, path TEXT NOT NULL,
            token TEXT NOT NULL, created INTEGER NOT NULL,
            PRIMARY KEY (adapter, server, path)) WITHOUT ROWID",
        // A NULL path prevents a restart from restoring an older association.
        // finished_token allows a successful record to consume only its own claim.
        "CREATE TABLE mappings (
            adapter TEXT NOT NULL, server TEXT NOT NULL, session_id TEXT NOT NULL,
            path TEXT, finished_token TEXT,
            PRIMARY KEY (adapter, server, session_id)) WITHOUT ROWID",
        "CREATE INDEX workspace_path ON mappings (adapter, server, path)",
    ] {
        conn.execute(sql, []).map_err(|e| e.to_string())?;
    }
    for event in ["INSERT", "UPDATE"] {
        conn.execute(
            &format!(
                "CREATE TRIGGER mapping_{event} AFTER {event} ON mappings BEGIN
                    UPDATE scopes SET rev=rev+1 WHERE adapter=NEW.adapter AND server=NEW.server;
                    DELETE FROM claims WHERE adapter=NEW.adapter AND server=NEW.server
                        AND path=NEW.path AND token=NEW.finished_token;
                END"
            ),
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    for (name, when, row) in [
        ("claim_insert", "INSERT", "NEW"),
        ("claim_update", "UPDATE", "NEW"),
        ("claim_delete", "DELETE", "OLD"),
    ] {
        conn.execute(
            &format!(
                "CREATE TRIGGER {name} AFTER {when} ON claims BEGIN
                    UPDATE scopes SET rev=rev+1 WHERE adapter={row}.adapter AND server={row}.server;
                END"
            ),
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn registry_file() -> Res<PathBuf> {
    Ok(state_home()?
        .join("workspace-sessions")
        .join("registry.sqlite3"))
}

fn open_registry() -> Res<Connection> {
    let file = registry_file()?;
    if !file.exists() {
        let dir = file.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // Publish a *complete* schema with link(2), which never overwrites a
        // concurrent initializer's DB.
        let tmp = dir.join(format!(".init.{}-{}", std::process::id(), new_token()));
        let init = (|| -> Res<()> {
            let conn = Connection::open(&tmp).map_err(|e| e.to_string())?;
            init_schema(&conn)
        })();
        if let Err(e) = init {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        match std::fs::hard_link(&tmp, &file) {
            Ok(()) => {}
            Err(e) => {
                if !file.exists() {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e.to_string());
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }
    Connection::open(&file).map_err(|e| e.to_string())
}

/// Only retry SQLite lock contention; never retry a write with an unknown
/// outcome for other errors.
fn run_sql<T>(mut f: impl FnMut() -> Res<T>) -> Res<T> {
    let mut attempt = 0;
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                let locked = e.contains("database is locked")
                    || e.contains("database table is locked")
                    || e.contains("database is busy");
                if !locked || attempt >= 50 {
                    return Err(e);
                }
                attempt += 1;
                // Small deterministic-ish backoff in the legacy 5..40ms band.
                let ms = 5 + ((std::process::id() as u64 + (attempt as u64) * 7) % 35);
                std::thread::sleep(Duration::from_millis(ms));
            }
        }
    }
}

fn scoped(conn: &Connection, server: &str) -> Res<()> {
    if server.is_empty() {
        return Err("server must be nonempty".into());
    }
    run_sql(|| {
        conn.execute(
            "INSERT INTO scopes (adapter,server) VALUES (:adapter,:server) ON CONFLICT DO NOTHING",
            named_params! {":adapter": ADAPTER, ":server": server},
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })
}

fn req_str<'a>(req: &'a Map<String, Value>, key: &str) -> Res<&'a str> {
    req.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("request field {key} must be a string"))
}

fn req_i64(req: &Map<String, Value>, key: &str) -> Res<i64> {
    req.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("request field {key} must be an integer"))
}

fn dispatch(op: StoreOp, req: &Map<String, Value>) -> Res<Value> {
    // Exhaustive over the typed op: no wildcard, no string matching.
    // `Token` is handled in `run()` before stdin is read as JSON, so
    // it never reaches dispatch; the arm errors defensively instead
    // of being silently callable.
    match op {
        StoreOp::Token => Err("token operation handled before dispatch".into()),
        StoreOp::Revision => {
            let server = req_str(req, "server")?.to_string();
            let lineage = req
                .get("lineage")
                .and_then(Value::as_str)
                .map(str::to_string);
            let conn = open_registry()?;
            scoped(&conn, &server)?;
            if let Some(lineage) = lineage.as_deref().filter(|s| !s.is_empty()) {
                run_sql(|| {
                    conn.execute(
                        "UPDATE scopes SET lineage=:lineage WHERE adapter=:adapter AND server=:server AND lineage IS NULL",
                        named_params! {":adapter": ADAPTER, ":server": server, ":lineage": lineage},
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
                })?;
            }
            let rev: i64 = run_sql(|| {
                conn.query_row(
                    "SELECT rev FROM scopes WHERE adapter=:adapter AND server=:server",
                    named_params! {":adapter": ADAPTER, ":server": server},
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())
            })?;
            Ok(json!({"revision": rev}))
        }
        StoreOp::Snapshot => {
            let server = req_str(req, "server")?.to_string();
            let rev = req_i64(req, "revision")?;
            let live = live_list(req.get("live"))?;
            snapshot(&server, rev, &live)
        }
        StoreOp::Reserve => {
            let server = req_str(req, "server")?.to_string();
            let path = absolute(req_str(req, "path")?)?;
            let rev = req_i64(req, "revision")?;
            reserve(&server, &path, rev)
        }
        StoreOp::Record => {
            let server = req_str(req, "server")?.to_string();
            let path = absolute(req_str(req, "path")?)?;
            let sid = req_str(req, "session_id")?.to_string();
            let token = req.get("token").and_then(Value::as_str).map(str::to_string);
            record(&server, &path, &sid, token.as_deref())
        }
        StoreOp::Release => {
            let server = req_str(req, "server")?.to_string();
            let path = absolute(req_str(req, "path")?)?;
            let token = req_str(req, "token")?.to_string();
            let conn = open_registry()?;
            scoped(&conn, &server)?;
            let released = run_sql(|| -> Res<bool> {
                let mut stmt = conn
                    .prepare(
                        "DELETE FROM claims WHERE adapter=:adapter AND server=:server AND path=:path AND token=:token RETURNING token",
                    )
                    .map_err(|e| e.to_string())?;
                let mut rows = stmt
                    .query(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":token": token})
                    .map_err(|e| e.to_string())?;
                Ok(rows.next().map_err(|e| e.to_string())?.is_some())
            })?;
            Ok(json!({"status": StoreStatus::Ok.as_str(), "released": released}))
        }
        StoreOp::Forget => {
            let server = req_str(req, "server")?.to_string();
            let path = absolute(req_str(req, "path")?)?;
            let sid = req_str(req, "session_id")?.to_string();
            let conn = open_registry()?;
            scoped(&conn, &server)?;
            let forgotten = run_sql(|| -> Res<bool> {
                let mut stmt = conn
                    .prepare(
                        "UPDATE mappings SET path=NULL,finished_token=NULL WHERE adapter=:adapter AND server=:server AND path=:path AND session_id=:sid RETURNING session_id",
                    )
                    .map_err(|e| e.to_string())?;
                let mut rows = stmt
                    .query(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":sid": sid})
                    .map_err(|e| e.to_string())?;
                Ok(rows.next().map_err(|e| e.to_string())?.is_some())
            })?;
            Ok(json!({"status": StoreStatus::Ok.as_str(), "forgotten": forgotten}))
        }
    }
}

/// An empty Lua table may serialize as {}. Missing/null never implicitly
/// means "no live sessions"; that would tombstone every tracked ID.
fn live_list(value: Option<&Value>) -> Res<Vec<Value>> {
    match value {
        Some(Value::Object(m)) if m.is_empty() => Ok(Vec::new()),
        Some(Value::Array(a)) => Ok(a.clone()),
        _ => Err("live must be a list".into()),
    }
}

fn snapshot(server: &str, rev: i64, live: &[Value]) -> Res<Value> {
    // Validate the entire RPC result before allowing any destructive prune.
    let mut labels: Vec<(String, String)> = Vec::with_capacity(live.len());
    for row in live {
        let sid = row.get("session_id");
        let sid = match sid {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => return Err("expected a nonempty string live session ID".into()),
        };
        let label = match row.get("label") {
            Some(Value::String(s)) => s.clone(),
            _ => return Err("expected a string live session label".into()),
        };
        labels.push((sid, label));
    }
    let mut ids: Vec<&str> = labels.iter().map(|(id, _)| id.as_str()).collect();
    let mut dedup = ids.clone();
    dedup.sort_unstable();
    dedup.dedup();
    if dedup.len() != ids.len() {
        return Err("duplicate live session ID".into());
    }
    ids.dedup();
    let conn = open_registry()?;
    scoped(&conn, server)?;
    let ids_json = serde_json::to_string(&labels.iter().map(|(id, _)| id).collect::<Vec<_>>())
        .map_err(|e| e.to_string())?;

    // Restore only the newest association (or tombstone) for each live ID on
    // this lineage. A row in the current instance always wins over history.
    // Apply the complete delta under ONE revision guard, including tombstones.
    let changed: Vec<String> = run_sql(|| -> Res<Vec<String>> {
        let mut stmt = conn
            .prepare(
                "WITH live(id) AS MATERIALIZED (SELECT value FROM json_each(:ids)),
                history AS (
                    SELECT m.session_id,m.path,row_number() OVER (
                        PARTITION BY m.session_id ORDER BY prev.generation DESC) AS priority
                    FROM scopes cur JOIN scopes prev ON prev.adapter=cur.adapter AND prev.lineage=cur.lineage
                        AND prev.generation<cur.generation
                    JOIN mappings m ON m.adapter=prev.adapter AND m.server=prev.server
                    WHERE cur.adapter=:adapter AND cur.server=:server AND m.session_id IN (SELECT id FROM live)),
                delta(id,path) AS MATERIALIZED (
                    SELECT h.session_id,h.path FROM history h WHERE h.priority=1 AND NOT EXISTS (
                        SELECT 1 FROM mappings m WHERE m.adapter=:adapter AND m.server=:server AND m.session_id=h.session_id)
                    UNION ALL
                    SELECT m.session_id,NULL FROM mappings m WHERE m.adapter=:adapter AND m.server=:server
                        AND m.path IS NOT NULL AND m.session_id NOT IN (SELECT id FROM live))
                INSERT INTO mappings (adapter,server,session_id,path)
                SELECT :adapter,:server,id,path FROM delta WHERE
                    (SELECT rev FROM scopes WHERE adapter=:adapter AND server=:server)=:rev
                ON CONFLICT(adapter,server,session_id) DO UPDATE SET path=excluded.path,finished_token=NULL
                RETURNING session_id",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(named_params! {":adapter": ADAPTER, ":server": server, ":rev": rev, ":ids": ids_json})
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            out.push(row.get::<_, String>(0).map_err(|e| e.to_string())?);
        }
        Ok(out)
    })?;

    // Each delta row increments rev exactly once. If a separate connection
    // changed anything in the interim, do not mix its mappings with this list.
    let current = rev + changed.len() as i64;
    let rows: Vec<(Option<String>, Option<String>)> = run_sql(
        || -> Res<Vec<(Option<String>, Option<String>)>> {
            let mut stmt = conn
                .prepare(
                    "SELECT m.session_id,m.path FROM scopes s LEFT JOIN mappings m
                    ON m.adapter=s.adapter AND m.server=s.server AND m.path IS NOT NULL
                    WHERE s.adapter=:adapter AND s.server=:server AND s.rev=:rev ORDER BY m.session_id",
                )
                .map_err(|e| e.to_string())?;
            let mut rows = stmt
                .query(named_params! {":adapter": ADAPTER, ":server": server, ":rev": current})
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                out.push((
                    row.get::<_, Option<String>>(0).map_err(|e| e.to_string())?,
                    row.get::<_, Option<String>>(1).map_err(|e| e.to_string())?,
                ));
            }
            Ok(out)
        },
    )?;
    // Zero rows means the revision guard failed (another connection changed
    // state). One null row means "no mappings", which is a valid ok result.
    if rows.is_empty() {
        return Ok(json!({"status": StoreStatus::Retry.as_str()}));
    }
    let label_of: std::collections::HashMap<&str, &str> = labels
        .iter()
        .map(|(id, l)| (id.as_str(), l.as_str()))
        .collect();
    let mappings: Vec<Value> = rows
        .iter()
        .filter_map(|(sid, path)| match (sid, path) {
            (Some(sid), Some(path)) => label_of
                .get(sid.as_str())
                .map(|label| json!({"session_id": sid, "path": path, "label": label})),
            _ => None,
        })
        .collect();
    Ok(json!({"status": StoreStatus::Ok.as_str(), "revision": current, "mappings": mappings}))
}

fn reserve(server: &str, path: &str, rev: i64) -> Res<Value> {
    let conn = open_registry()?;
    scoped(&conn, server)?;
    let token = new_token();
    let claimed: Option<String> = run_sql(|| -> Res<Option<String>> {
        let mut stmt = conn
            .prepare(
                "INSERT INTO claims SELECT :adapter,:server,:path,:token,unixepoch()
                WHERE (SELECT rev FROM scopes WHERE adapter=:adapter AND server=:server)=:rev
                AND NOT EXISTS (SELECT 1 FROM mappings WHERE adapter=:adapter AND server=:server AND path=:path)
                ON CONFLICT DO NOTHING RETURNING token",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":rev": rev, ":token": token})
            .map_err(|e| e.to_string())?;
        match rows.next().map_err(|e| e.to_string())? {
            Some(row) => row.get::<_, String>(0).map(Some).map_err(|e| e.to_string()),
            None => Ok(None),
        }
    })?;
    if claimed.is_some() {
        return Ok(json!({"status": StoreStatus::Create.as_str(), "token": token}));
    }
    let pending: Option<(String, i64)> = run_sql(|| -> Res<Option<(String, i64)>> {
        let mut stmt = conn
            .prepare(
                "SELECT token,unixepoch()-created AS age FROM claims JOIN scopes USING(adapter,server)
                    WHERE adapter=:adapter AND server=:server AND path=:path AND rev=:rev",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(
                named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":rev": rev},
            )
            .map_err(|e| e.to_string())?;
        match rows.next().map_err(|e| e.to_string())? {
            Some(row) => Ok(Some((
                row.get::<_, String>(0).map_err(|e| e.to_string())?,
                row.get::<_, i64>(1).map_err(|e| e.to_string())?,
            ))),
            None => Ok(None),
        }
    })?;
    let Some((pending_token, age)) = pending else {
        return Ok(json!({"status": StoreStatus::Retry.as_str()}));
    };
    // Age affects only what we report. A crashed creator never loses its claim.
    if !(0..15).contains(&age) {
        return Ok(json!({"status": StoreStatus::Uncertain.as_str(), "token": pending_token}));
    }
    Ok(json!({"status": StoreStatus::Wait.as_str()}))
}

fn record(server: &str, path: &str, sid: &str, token: Option<&str>) -> Res<Value> {
    if sid.is_empty() {
        return Err("empty session ID".into());
    }
    let conn = open_registry()?;
    scoped(&conn, server)?;
    let inserted: bool = run_sql(|| -> Res<bool> {
        let mut stmt = conn
            .prepare(
                "INSERT INTO mappings (adapter,server,session_id,path,finished_token)
                SELECT :adapter,:server,:sid,:path,:token WHERE :token IS NULL OR EXISTS (
                    SELECT 1 FROM claims WHERE adapter=:adapter AND server=:server AND path=:path AND token=:token)
                OR EXISTS (SELECT 1 FROM mappings WHERE adapter=:adapter AND server=:server
                    AND path=:path AND session_id=:sid AND finished_token=:token)
                ON CONFLICT(adapter,server,session_id) DO UPDATE SET path=excluded.path,finished_token=excluded.finished_token
                    WHERE mappings.path IS NULL OR mappings.path=excluded.path
                RETURNING session_id",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":sid": sid, ":token": token})
            .map_err(|e| e.to_string())?;
        Ok(rows.next().map_err(|e| e.to_string())?.is_some())
    })?;
    if !inserted {
        return Err(
            "reservation token mismatch or session already mapped to a different path".into(),
        );
    }
    Ok(json!({"status": StoreStatus::Ok.as_str()}))
}
