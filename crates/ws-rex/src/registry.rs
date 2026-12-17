//! SQLite session registry: scopes, claims, and mappings.
//!
//! Transaction boundaries and revision discipline (the invariants
//! the protocol rests on):
//! - `scopes.rev` is the per-(adapter, server) generation clock. It
//!   advances *only* through triggers on `claims`/`mappings` writes
//!   (insert/update/delete); scope creation and lineage backfill do
//!   not advance it.
//! - Every mutating method first ensures its scope row exists
//!   (`scoped`), then performs its mutation as a single
//!   revision-guarded statement where the protocol requires one:
//!   snapshot applies its whole restore/tombstone delta under one
//!   `rev = :rev` guard; reserve inserts its claim under the same
//!   guard; record inserts only under token evidence.
//! - A claim whose age leaves the freshness window (`0..15`s) is
//!   reported `uncertain` — never deleted, never reported failed:
//!   expiry is not proof about the creation it may represent.
//! - `record` consumes its claim through the mappings trigger
//!   (`finished_token`), so a successful record and its claim
//!   consumption are one statement's work.
//!
//! Time enters through a [`Clock`] seam: claim creation stamps and
//! age classification read `now_unix()` from it, so tests can age a
//! claim deterministically without sleeping or raw SQL edits.

use crate::protocol::Mapping;
use crate::{RexError, RexResult};
use rusqlite::{named_params, Connection};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

const ADAPTER: &str = "rex";

/// SQL fragment (params `:generation`, `:adapter`, `:server`): true
/// when the generation exists, belongs to this server, and has not
/// been superseded by a newer generation carrying the same lineage.
/// Folded into authorized writes so the fence check and the write
/// are one statement.
const GENERATION_FENCE: &str = "EXISTS (
    SELECT 1 FROM scopes g
    WHERE g.generation=:generation AND g.adapter=:adapter AND g.server=:server
    AND NOT EXISTS (
        SELECT 1 FROM scopes newer
        WHERE newer.adapter=:adapter AND newer.lineage IS NOT NULL
          AND newer.lineage=g.lineage AND newer.generation>g.generation))";

/// The storage schema version this build can open. Protocol version
/// ([`crate::protocol::PROTOCOL_VERSION`]) is independent: protocol 3
/// uses storage schema 1 unchanged (generation fencing needs no new
/// columns — claims/mappings stay keyed by server), so existing
/// registries open as-is; a newer storage schema refuses explicitly
/// instead of being half-read.
const SUPPORTED_SCHEMA_VERSION: i64 = 1;

/// Seconds a claim stays in the `wait` freshness window. At or past
/// it (or before creation, on clock skew), reserve reports
/// `uncertain` and the claim is left exactly as found.
const CLAIM_FRESH_WINDOW_SECS: i64 = 15;

/// Wall-clock source for claim stamps. Abstracted so registry tests
/// control time instead of sleeping through the freshness window.
pub trait Clock: Send + Sync {
    fn now_unix(&self) -> i64;
}

/// The production clock: system time in whole unix seconds.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}

/// A clock frozen at one instant (tests, deterministic aging).
pub struct FixedClock(pub i64);

impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

fn init_schema(conn: &Connection) -> RexResult<()> {
    conn.execute("CREATE TABLE schema_version (version INTEGER NOT NULL)", [])
        .map_err(RexError::from)?;
    conn.execute("INSERT INTO schema_version (version) VALUES (1)", [])
        .map_err(RexError::from)?;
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
        conn.execute(sql, []).map_err(RexError::from)?;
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
        .map_err(RexError::from)?;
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
        .map_err(RexError::from)?;
    }
    Ok(())
}

/// Refuse registries whose storage schema this build cannot open.
/// Missing/corrupt schema metadata surfaces as a database error;
/// a newer schema is an explicit unsupported-protocol refusal so a
/// mixed-version install fails before any mutation, never mid-way.
fn check_schema(conn: &Connection) -> RexResult<()> {
    let version: i64 = conn
        .query_row("SELECT version FROM schema_version LIMIT 1", [], |r| {
            r.get(0)
        })
        .map_err(|e| {
            RexError::database(format!(
                "registry schema unreadable ({e}); refusing to open"
            ))
        })?;
    if version != SUPPORTED_SCHEMA_VERSION {
        return Err(RexError::unsupported_protocol(format!(
            "registry schema version {version} is not supported by this helper \
             (supported: {SUPPORTED_SCHEMA_VERSION}); upgrade ws-rex-helper"
        )));
    }
    Ok(())
}

/// Outcome of a snapshot call: the confirmed mappings at the new
/// revision, or `Retry` when the revision guard lost a race (the
/// caller re-reads the revision and retries with the fresh value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotOutcome {
    Ok {
        revision: i64,
        mappings: Vec<Mapping>,
    },
    Retry,
}

/// Outcome of a reserve call. `Uncertain` carries the pending claim
/// token: the claim exists but its creator's fate is unknown, and
/// no transition may treat it as available or proven-failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReserveOutcome {
    Create { token: String },
    Wait,
    Uncertain { token: String },
    Retry,
}

/// The opened registry. One connection per helper invocation (the
/// binary is one-shot); all methods go through `run_sql`'s
/// lock-contention retry.
pub struct Registry {
    conn: Connection,
    clock: Arc<dyn Clock>,
}

impl Registry {
    /// Open the registry at `path` with the system clock, creating
    /// a complete schema via hard-link publication on first use
    /// (link(2) never overwrites a concurrent initializer's DB).
    pub fn open(path: &Path) -> RexResult<Self> {
        Self::open_with_clock(path, Arc::new(SystemClock))
    }

    /// Open with an explicit clock (deterministic tests).
    pub fn open_with_clock(path: &Path, clock: Arc<dyn Clock>) -> RexResult<Self> {
        if !path.exists() {
            let dir = path.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(dir).map_err(|e| RexError::io(e.to_string()))?;
            let tmp = dir.join(format!(
                ".init.{}-{}",
                std::process::id(),
                crate::new_token()
            ));
            let init = (|| -> RexResult<()> {
                let conn = Connection::open(&tmp).map_err(RexError::from)?;
                init_schema(&conn)
            })();
            if let Err(e) = init {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            match std::fs::hard_link(&tmp, path) {
                Ok(()) => {}
                Err(e) => {
                    if !path.exists() {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(RexError::io(e.to_string()));
                    }
                }
            }
            let _ = std::fs::remove_file(&tmp);
        }
        let conn = Connection::open(path).map_err(RexError::from)?;
        check_schema(&conn)?;
        Ok(Registry { conn, clock })
    }

    /// Only retry SQLite lock contention; never retry a write with an
    /// unknown outcome for other errors.
    fn run_sql<T>(&self, mut f: impl FnMut() -> RexResult<T>) -> RexResult<T> {
        let mut attempt = 0;
        loop {
            match f() {
                Ok(v) => return Ok(v),
                Err(e) => {
                    let locked = e.message.contains("database is locked")
                        || e.message.contains("database table is locked")
                        || e.message.contains("database is busy");
                    if !locked || attempt >= 50 {
                        return Err(e);
                    }
                    attempt += 1;
                    // Small deterministic-ish backoff in the legacy 5..40ms band.
                    let ms = 5 + ((std::process::id() as u64 + (attempt as u64) * 7) % 35);
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
            }
        }
    }

    fn scoped(&self, server: &str) -> RexResult<()> {
        if server.is_empty() {
            return Err(RexError::invalid_request("server must be nonempty"));
        }
        // Read-mostly guard: only write when the scope row is absent,
        // so routine operations never take a writer lock (or stall
        // behind a reader at commit) merely to re-assert existence.
        // The INSERT keeps ON CONFLICT DO NOTHING for the race where
        // two first-time scopes appear concurrently.
        let exists: bool = self.run_sql(|| {
            self.conn
                .query_row(
                    "SELECT 1 FROM scopes WHERE adapter=:adapter AND server=:server",
                    named_params! {":adapter": ADAPTER, ":server": server},
                    |r| r.get::<_, i64>(0),
                )
                .map(|_| true)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(false),
                    other => Err(RexError::from(other)),
                })
        })?;
        if exists {
            return Ok(());
        }
        self.run_sql(|| {
            self.conn
                .execute(
                    "INSERT INTO scopes (adapter,server) VALUES (:adapter,:server) ON CONFLICT DO NOTHING",
                    named_params! {":adapter": ADAPTER, ":server": server},
                )
                .map(|_| ())
                .map_err(RexError::from)
        })
    }

    /// Current revision for `server`, backfilling its lineage the
    /// first time one is presented (lineage assignment never
    /// advances the revision).
    pub fn revision(&self, server: &str, lineage: Option<&str>) -> RexResult<i64> {
        Ok(self.scope_info(server, lineage)?.1)
    }

    /// `(generation, revision)` for `server`'s current scope row,
    /// backfilling lineage exactly like [`Registry::revision`].
    /// The generation identifies this server-instance scope: a
    /// restart (new instance id, same lineage) mints a new one.
    pub fn scope_info(&self, server: &str, lineage: Option<&str>) -> RexResult<(i64, i64)> {
        self.scoped(server)?;
        if let Some(lineage) = lineage.filter(|s| !s.is_empty()) {
            self.run_sql(|| {
                self.conn
                    .execute(
                        "UPDATE scopes SET lineage=:lineage WHERE adapter=:adapter AND server=:server AND lineage IS NULL",
                        named_params! {":adapter": ADAPTER, ":server": server, ":lineage": lineage},
                    )
                    .map(|_| ())
                    .map_err(RexError::from)
            })?;
        }
        self.run_sql(|| {
            self.conn
                .query_row(
                    "SELECT generation,rev FROM scopes WHERE adapter=:adapter AND server=:server",
                    named_params! {":adapter": ADAPTER, ":server": server},
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )
                .map_err(RexError::from)
        })
    }

    /// Generation fence predicate (SQL fragment, params `:generation`,
    /// `:adapter`, `:server`): the generation exists, belongs to this
    /// server, and is not superseded by a newer generation carrying
    /// the same lineage. A settle/reconcile authorized under an
    /// older generation (the server instance restarted mid-flight)
    /// is fenced off — its claim and mapping writes must not land.
    fn generation_current(&self, generation: i64, server: &str) -> RexResult<bool> {
        self.run_sql(|| {
            self.conn
                .query_row(
                    &format!("SELECT {GENERATION_FENCE}"),
                    named_params! {":generation": generation, ":adapter": ADAPTER, ":server": server},
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .map_err(RexError::from)
        })
    }

    /// Validate + apply the snapshot delta under one revision guard
    /// and return the confirmed mappings at the resulting revision.
    /// `live` is the raw request value: validation of every row
    /// happens before any destructive prune (see protocol docs).
    pub fn snapshot(&self, server: &str, rev: i64, live: &Value) -> RexResult<SnapshotOutcome> {
        let labels = parse_live(live)?;
        self.scoped(server)?;
        let ids_json = serde_json::to_string(&labels.iter().map(|(id, _)| id).collect::<Vec<_>>())
            .map_err(RexError::from)?;
        // Restore only the newest association (or tombstone) for each live ID on
        // this lineage. A row in the current instance always wins over history.
        // Apply the complete delta under ONE revision guard, including tombstones.
        let changed: Vec<String> = self.run_sql(|| -> RexResult<Vec<String>> {
            let mut stmt = self
                .conn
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
                .map_err(RexError::from)?;
            let mut rows = stmt
                .query(named_params! {":adapter": ADAPTER, ":server": server, ":rev": rev, ":ids": ids_json})
                .map_err(RexError::from)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(RexError::from)? {
                out.push(row.get::<_, String>(0).map_err(RexError::from)?);
            }
            Ok(out)
        })?;

        // Each delta row increments rev exactly once. If a separate connection
        // changed anything in the interim, do not mix its mappings with this list.
        let current = rev + changed.len() as i64;
        let rows: Vec<(Option<String>, Option<String>)> = self.run_sql(|| {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT m.session_id,m.path FROM scopes s LEFT JOIN mappings m
                    ON m.adapter=s.adapter AND m.server=s.server AND m.path IS NOT NULL
                    WHERE s.adapter=:adapter AND s.server=:server AND s.rev=:rev ORDER BY m.session_id",
                )
                .map_err(RexError::from)?;
            let mut rows = stmt
                .query(named_params! {":adapter": ADAPTER, ":server": server, ":rev": current})
                .map_err(RexError::from)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(RexError::from)? {
                out.push((
                    row.get::<_, Option<String>>(0).map_err(RexError::from)?,
                    row.get::<_, Option<String>>(1).map_err(RexError::from)?,
                ));
            }
            Ok(out)
        })?;
        // Zero rows means the revision guard failed (another connection changed
        // state). One null row means "no mappings", which is a valid ok result.
        if rows.is_empty() {
            return Ok(SnapshotOutcome::Retry);
        }
        let label_of: std::collections::HashMap<&str, &str> = labels
            .iter()
            .map(|(id, l)| (id.as_str(), l.as_str()))
            .collect();
        let mappings: Vec<Mapping> = rows
            .iter()
            .filter_map(|(sid, path)| match (sid, path) {
                (Some(sid), Some(path)) => label_of.get(sid.as_str()).map(|label| Mapping {
                    session_id: sid.clone(),
                    path: path.clone(),
                    label: label.to_string(),
                }),
                _ => None,
            })
            .collect();
        Ok(SnapshotOutcome::Ok {
            revision: current,
            mappings,
        })
    }

    /// Claim `path` for a new session creation at revision `rev`.
    /// Exactly one racer creates; a fresh pending claim waits; an
    /// aged pending claim is uncertain (its token is returned for
    /// recovery flows); a moved revision or an existing mapping
    /// retries with a fresh revision.
    pub fn reserve(&self, server: &str, path: &str, rev: i64) -> RexResult<ReserveOutcome> {
        let path = absolute(path)?;
        self.scoped(server)?;
        let token = crate::new_token();
        let now = self.clock.now_unix();
        // Completion-checked write: `execute` steps to SQLITE_DONE,
        // so a commit failure (e.g. a reader blocking the EXCLUSIVE
        // upgrade) surfaces as an error instead of a phantom token.
        // A RETURNING row consumed lazily would report success
        // before the commit outcome is known.
        let claimed: Option<String> = self.run_sql(|| -> RexResult<Option<String>> {
            let mut stmt = self
                .conn
                .prepare(
                    "INSERT INTO claims SELECT :adapter,:server,:path,:token,:now
                WHERE (SELECT rev FROM scopes WHERE adapter=:adapter AND server=:server)=:rev
                AND NOT EXISTS (SELECT 1 FROM mappings WHERE adapter=:adapter AND server=:server AND path=:path)
                ON CONFLICT DO NOTHING",
                )
                .map_err(RexError::from)?;
            let changed = stmt
                .execute(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":rev": rev, ":token": token, ":now": now})
                .map_err(RexError::from)?;
            Ok((changed > 0).then(|| token.clone()))
        })?;
        if claimed.is_some() {
            return Ok(ReserveOutcome::Create { token });
        }
        let pending: Option<(String, i64)> = self.run_sql(|| -> RexResult<Option<(String, i64)>> {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT token,created FROM claims JOIN scopes USING(adapter,server)
                    WHERE adapter=:adapter AND server=:server AND path=:path AND rev=:rev",
                )
                .map_err(RexError::from)?;
            let mut rows = stmt
                .query(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":rev": rev})
                .map_err(RexError::from)?;
            match rows.next().map_err(RexError::from)? {
                Some(row) => Ok(Some((
                    row.get::<_, String>(0).map_err(RexError::from)?,
                    row.get::<_, i64>(1).map_err(RexError::from)?,
                ))),
                None => Ok(None),
            }
        })?;
        let Some((pending_token, created)) = pending else {
            return Ok(ReserveOutcome::Retry);
        };
        // Age affects only what we report. A crashed creator never loses its claim:
        // an aged or not-yet-dated claim is uncertain, never wait/retry.
        let age = now - created;
        if !(0..CLAIM_FRESH_WINDOW_SECS).contains(&age) {
            return Ok(ReserveOutcome::Uncertain {
                token: pending_token,
            });
        }
        Ok(ReserveOutcome::Wait)
    }

    /// Record a created session for `path`, consuming the claim
    /// identified by `token` (when given) via the mappings trigger.
    /// A token mismatch, or a session already mapped to a different
    /// path, is a conflict — the primary refusal of the protocol.
    pub fn record(
        &self,
        server: &str,
        path: &str,
        sid: &str,
        token: Option<&str>,
    ) -> RexResult<()> {
        if sid.is_empty() {
            return Err(RexError::invalid_request("empty session ID"));
        }
        let path = absolute(path)?;
        self.scoped(server)?;
        let inserted: bool = self.run_sql(|| -> RexResult<bool> {
            let mut stmt = self
                .conn
                .prepare(
                    "INSERT INTO mappings (adapter,server,session_id,path,finished_token)
                SELECT :adapter,:server,:sid,:path,:token WHERE :token IS NULL OR EXISTS (
                    SELECT 1 FROM claims WHERE adapter=:adapter AND server=:server AND path=:path AND token=:token)
                OR EXISTS (SELECT 1 FROM mappings WHERE adapter=:adapter AND server=:server
                    AND path=:path AND session_id=:sid AND finished_token=:token)
                ON CONFLICT(adapter,server,session_id) DO UPDATE SET path=excluded.path,finished_token=excluded.finished_token
                    WHERE mappings.path IS NULL OR mappings.path=excluded.path",
                )
                .map_err(RexError::from)?;
            // execute() runs to completion (commit included); the
            // change count carries the same inserted/updated signal
            // the RETURNING row used to.
            let changed = stmt
                .execute(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":sid": sid, ":token": token})
                .map_err(RexError::from)?;
            Ok(changed > 0)
        })?;
        if !inserted {
            return Err(RexError::conflict(
                "reservation token mismatch or session already mapped to a different path",
            ));
        }
        Ok(())
    }

    /// Settlement under a coordinator authorization: `generation`
    /// must still be current for `server` (see
    /// [`Registry::generation_current`]), the claim token must
    /// match, and an identical replay (this session already mapped
    /// under this token) is a no-op success that writes nothing.
    /// A superseded generation is a conflict. The fence is checked
    /// in Rust first (clean error) and folded into the INSERT's
    /// WHERE clause (atomic with the write).
    pub fn record_authorized(
        &self,
        generation: i64,
        server: &str,
        path: &str,
        sid: &str,
        token: &str,
    ) -> RexResult<()> {
        if sid.is_empty() {
            return Err(RexError::invalid_request("empty session ID"));
        }
        let path = absolute(path)?;
        self.scoped(server)?;
        if !self.generation_current(generation, server)? {
            return Err(RexError::conflict(
                "stale generation: settlement authorization superseded by a newer server instance",
            ));
        }
        // Identical replay (ack-loss settle repeated): already recorded.
        let existing = self.run_sql(|| {
            self.conn
                .query_row(
                    "SELECT path, finished_token FROM mappings
                     WHERE adapter=:adapter AND server=:server AND session_id=:sid",
                    named_params! {":adapter": ADAPTER, ":server": server, ":sid": sid},
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
                .map(Some)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(RexError::from(other)),
                })
        })?;
        if let Some((existing_path, finished)) = existing {
            if existing_path.as_deref() == Some(path.as_str()) && finished.as_deref() == Some(token)
            {
                return Ok(());
            }
        }
        let inserted: bool = self.run_sql(|| -> RexResult<bool> {
            let mut stmt = self
                .conn
                .prepare(&format!(
                    "INSERT INTO mappings (adapter,server,session_id,path,finished_token)
                SELECT :adapter,:server,:sid,:path,:token
                WHERE {GENERATION_FENCE}
                  AND (EXISTS (
                    SELECT 1 FROM claims WHERE adapter=:adapter AND server=:server AND path=:path AND token=:token)
                OR EXISTS (SELECT 1 FROM mappings WHERE adapter=:adapter AND server=:server
                    AND path=:path AND session_id=:sid AND finished_token=:token))
                ON CONFLICT(adapter,server,session_id) DO UPDATE SET path=excluded.path,finished_token=excluded.finished_token
                    WHERE mappings.path IS NULL OR mappings.path=excluded.path",
                ))
                .map_err(RexError::from)?;
            let changed = stmt
                .execute(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":sid": sid, ":token": token, ":generation": generation})
                .map_err(RexError::from)?;
            Ok(changed > 0)
        })?;
        if !inserted {
            // The fence check above passed, so this is the token /
            // path mismatch refusal (or the fence closed mid-flight).
            return Err(RexError::conflict(
                "reservation token mismatch or session already mapped to a different path",
            ));
        }
        Ok(())
    }

    /// Release the claim at `path` identified by `token`. Returns
    /// whether a claim row was deleted. Idempotent by token: a
    /// wrong or already-consumed token releases nothing.
    pub fn release(&self, server: &str, path: &str, token: &str) -> RexResult<bool> {
        let path = absolute(path)?;
        self.scoped(server)?;
        self.run_sql(|| -> RexResult<bool> {
            let mut stmt = self
                .conn
                .prepare(
                    "DELETE FROM claims WHERE adapter=:adapter AND server=:server AND path=:path AND token=:token",
                )
                .map_err(RexError::from)?;
            let changed = stmt
                .execute(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":token": token})
                .map_err(RexError::from)?;
            Ok(changed > 0)
        })
    }

    /// Release a claim under a coordinator authorization: the
    /// generation fence is folded into the DELETE, so a superseded
    /// generation releases nothing (reported as `false`, like a
    /// token mismatch).
    pub fn release_in_generation(
        &self,
        generation: i64,
        server: &str,
        path: &str,
        token: &str,
    ) -> RexResult<bool> {
        let path = absolute(path)?;
        self.scoped(server)?;
        self.run_sql(|| -> RexResult<bool> {
            let mut stmt = self
                .conn
                .prepare(&format!(
                    "DELETE FROM claims WHERE adapter=:adapter AND server=:server AND path=:path AND token=:token
                     AND {GENERATION_FENCE}",
                ))
                .map_err(RexError::from)?;
            let changed = stmt
                .execute(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":token": token, ":generation": generation})
                .map_err(RexError::from)?;
            Ok(changed > 0)
        })
    }

    /// Tombstone the mapping (`path`, `sid`): the session keeps its
    /// row with a NULL path so a later snapshot cannot resurrect
    /// the association. Returns whether a live mapping was forgotten.
    pub fn forget(&self, server: &str, path: &str, sid: &str) -> RexResult<bool> {
        let path = absolute(path)?;
        self.scoped(server)?;
        self.run_sql(|| -> RexResult<bool> {
            let mut stmt = self
                .conn
                .prepare(
                    "UPDATE mappings SET path=NULL,finished_token=NULL WHERE adapter=:adapter AND server=:server AND path=:path AND session_id=:sid",
                )
                .map_err(RexError::from)?;
            let changed = stmt
                .execute(named_params! {":adapter": ADAPTER, ":server": server, ":path": path, ":sid": sid})
                .map_err(RexError::from)?;
            Ok(changed > 0)
        })
    }
}

pub(crate) fn absolute(path: &str) -> RexResult<String> {
    if !path.starts_with('/') {
        return Err(RexError::invalid_request(
            "expected an absolute workspace path",
        ));
    }
    Ok(path.to_string())
}

/// Validate the raw `live` request value into `(session_id, label)`
/// pairs. An empty Lua table may serialize as `{}`; missing/null
/// never implicitly means "no live sessions" — that would tombstone
/// every tracked ID. Every row is validated before any prune.
fn parse_live(value: &Value) -> RexResult<Vec<(String, String)>> {
    let rows: Vec<Value> = match value {
        Value::Object(m) if m.is_empty() => Vec::new(),
        Value::Array(a) => a.clone(),
        _ => return Err(RexError::invalid_request("live must be a list")),
    };
    let mut labels: Vec<(String, String)> = Vec::with_capacity(rows.len());
    for row in &rows {
        let sid = match row.get("session_id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => {
                return Err(RexError::invalid_request(
                    "expected a nonempty string live session ID",
                ))
            }
        };
        let label = match row.get("label") {
            Some(Value::String(s)) => s.clone(),
            _ => {
                return Err(RexError::invalid_request(
                    "expected a string live session label",
                ))
            }
        };
        labels.push((sid, label));
    }
    let mut dedup: Vec<&str> = labels.iter().map(|(id, _)| id.as_str()).collect();
    dedup.sort_unstable();
    dedup.dedup();
    if dedup.len() != labels.len() {
        return Err(RexError::invalid_request("duplicate live session ID"));
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn temp_registry(clock: Arc<dyn Clock>) -> (Registry, PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ws-rex-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("registry.sqlite3");
        (Registry::open_with_clock(&path, clock).unwrap(), path)
    }

    /// A reader holding a SHARED lock (rollback-journal mode) lets a
    /// writer step its INSERT but blocks the commit (which needs
    /// EXCLUSIVE). Reserve/record must surface that failure — a
    /// RETURNING row consumed before completion would falsely
    /// report a durable claim/mapping.
    #[test]
    fn writes_surface_commit_contention() {
        let (reg, path) = temp_registry(Arc::new(FixedClock(1000)));
        // Zero busy timeout: contention must surface immediately per
        // attempt (run_sql's 50 retries then bound the test at ~2s
        // instead of amplifying the default 5s busy timeout).
        reg.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        let rev = reg.revision("srv", None).unwrap();

        let hold_reader = |reg_path: &PathBuf| {
            let reader = Connection::open(reg_path).unwrap();
            reader.execute_batch("BEGIN").unwrap();
            let _: i64 = reader
                .query_row(
                    "SELECT rev FROM scopes WHERE adapter=:adapter AND server='srv'",
                    named_params! {":adapter": ADAPTER},
                    |r| r.get(0),
                )
                .unwrap();
            reader
        };

        let reader = hold_reader(&path);
        let blocked = reg.reserve("srv", "/ws/a", rev);
        assert!(
            blocked.is_err(),
            "reserve reported success under commit contention: {blocked:?}"
        );
        reader.execute_batch("ROLLBACK").unwrap();
        let check = Connection::open(&path).unwrap();
        let claims: i64 = check
            .query_row("SELECT COUNT(*) FROM claims", [], |r| r.get(0))
            .unwrap();
        assert_eq!(claims, 0, "blocked reserve persisted a claim");

        let rev = reg.revision("srv", None).unwrap();
        let ReserveOutcome::Create { token } = reg.reserve("srv", "/ws/a", rev).unwrap() else {
            panic!("expected create after reader released");
        };

        let reader = hold_reader(&path);
        let blocked_record = reg.record("srv", "/ws/a", "s1", Some(&token));
        assert!(
            blocked_record.is_err(),
            "record reported success under commit contention: {blocked_record:?}"
        );
        reader.execute_batch("ROLLBACK").unwrap();
        let mappings: i64 = check
            .query_row(
                "SELECT COUNT(*) FROM mappings WHERE path='/ws/a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(mappings, 0, "blocked record persisted a mapping");

        reg.record("srv", "/ws/a", "s1", Some(&token)).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn fixed_clock_ages_claims_into_uncertain() {
        // Claim created at t=1000 classifies `wait` inside the
        // freshness window and `uncertain` beyond it — deterministically,
        // with no sleeping and no raw SQL aging.
        let (reg, _path) = temp_registry(Arc::new(FixedClock(1000)));
        let rev = reg.revision("srv", None).unwrap();
        let first = reg.reserve("srv", "/ws/a", rev).unwrap();
        let ReserveOutcome::Create { token } = first else {
            panic!("expected create, got {first:?}");
        };
        let rev = reg.revision("srv", None).unwrap();
        assert_eq!(
            reg.reserve("srv", "/ws/a", rev).unwrap(),
            ReserveOutcome::Wait
        );
        // Advance time past the window inside the same registry by
        // reopening with a later fixed clock at the same path.
        let path = _path.clone();
        let reg2 = Registry::open_with_clock(&path, Arc::new(FixedClock(1000 + 16))).unwrap();
        let rev = reg2.revision("srv", None).unwrap();
        assert_eq!(
            reg2.reserve("srv", "/ws/a", rev).unwrap(),
            ReserveOutcome::Uncertain { token }
        );
    }

    #[test]
    fn live_validation_preserves_historical_diagnostics() {
        assert_eq!(
            parse_live(&json!({})).unwrap(),
            Vec::<(String, String)>::new()
        );
        let err = parse_live(&Value::Null).unwrap_err();
        assert_eq!(err.category, crate::ErrorCategory::InvalidRequest);
        assert!(err.message.contains("live must be a list"));
        let err = parse_live(&json!([{"session_id": "", "label": "x"}])).unwrap_err();
        assert!(err.message.contains("nonempty string live session ID"));
        let err = parse_live(&json!([{"session_id": "a"}])).unwrap_err();
        assert!(err.message.contains("string live session label"));
        let err = parse_live(&json!([
            {"session_id": "a", "label": "x"},
            {"session_id": "a", "label": "y"},
        ]))
        .unwrap_err();
        assert!(err.message.contains("duplicate live session ID"));
    }

    #[test]
    fn newer_schema_version_refuses_to_open() {
        let (reg, path) = temp_registry(Arc::new(FixedClock(0)));
        drop(reg);
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE schema_version SET version = 99", [])
            .unwrap();
        drop(conn);
        let err = Registry::open(&path).err().unwrap();
        assert_eq!(err.category, crate::ErrorCategory::UnsupportedProtocol);
        assert!(err.message.contains("99"), "{}", err.message);
    }
}
