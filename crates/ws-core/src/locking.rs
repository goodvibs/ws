//! Exclusive advisory filesystem locks for workspace mutation.
//!
//! One implementation, two scopes with stated failure policies:
//! - manifest locks (per-manifest files under `state_dir/locks/`): blocking
//!   acquire; failure is a `busy`/`io` error. Acquiring one requires a
//!   [`WriterGuard`] (writer authority) and returns a [`ManifestGuard`]
//!   bound to the exact manifest path it protects.
//! - the writer lock (`state_dir/writer.lock`): blocking acquire; any
//!   failure propagates as an error — mutation never proceeds unlocked.
//!
//! Nesting order: acquire the writer lock before manifest locks (removal
//! takes the writer lock, then detaches children under manifest locks).
//! When several manifest locks are taken at once they are acquired in
//! deterministic (sorted-path) order via [`manifest_locks`], so lock
//! ordering cannot deadlock across processes. Raw acquisition
//! ([`FileLock::acquire`]) is private: every lock enters through a
//! scoped constructor. Locks are released by the OS on process death.

use crate::context::Context;
use crate::error::{WsError, WsResult};
use std::path::{Path, PathBuf};

pub struct FileLock {
    // Held only for the lock's lifetime: dropping it (close) releases.
    _file: std::fs::File,
}

impl FileLock {
    /// Blocking exclusive acquire; creates parent directories and the lock
    /// file as needed. A failed lock is reported as `busy`. The lock is
    /// released when the [`FileLock`] (and its file) is dropped.
    ///
    /// Private: callers enter through the scoped constructors
    /// ([`writer_lock`], [`manifest_locks`]) so authority and ordering
    /// rules cannot be bypassed by acquiring a raw lock file.
    fn acquire(path: &Path) -> WsResult<FileLock> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.lock()
            .map_err(|e| WsError::busy(format!("cannot lock {}: {e}", path.display())))?;
        Ok(FileLock { _file: file })
    }
}

/// The global writer lock serializing workspace mutations. Fails closed:
/// any error acquiring it aborts the mutation.
pub fn writer_lock(ctx: &Context) -> WsResult<FileLock> {
    FileLock::acquire(&ctx.state_dir().join("writer.lock"))
}

/// A held manifest lock, bound to the exact manifest path it
/// protects and borrowing the [`WriterGuard`] it was minted under.
/// The guard is the only proof of manifest authority a mutation may
/// act on, and it names the file it covers — a guard minted for one
/// manifest cannot be passed off as another's, and it cannot outlive
/// (or be detached from) the writer authority it nests inside.
pub struct ManifestGuard<'a> {
    _writer: &'a WriterGuard,
    _lock: FileLock,
    manifest_path: std::path::PathBuf,
}

impl ManifestGuard<'_> {
    /// The exact manifest path this guard protects.
    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }
}

fn manifest_lock_file(ctx: &Context, manifest_path: &Path) -> WsResult<FileLock> {
    let name = format!(
        "manifest-{}.lock",
        crate::paths::fnv1a_hex(&manifest_path.to_string_lossy())
    );
    FileLock::acquire(&ctx.state_dir().join("locks").join(name))
}

/// Exclusive advisory locks for the given manifests (released by the
/// OS on process death), each returned as a [`ManifestGuard`] bound
/// to its manifest path. Requires writer authority (`guard`): manifest
/// locks always nest inside the writer lock. Paths are deduplicated
/// and acquired in sorted order, so multi-manifest acquisition is
/// deterministic across processes and can never self-deadlock on a
/// repeated path. Lock files live in the state directory, never in
/// the repo; each name is a hash of the manifest path so distinct
/// manifests never contend.
pub(crate) fn manifest_locks<'a>(
    ctx: &Context,
    guard: &'a WriterGuard,
    manifest_paths: &[&Path],
) -> WsResult<Vec<ManifestGuard<'a>>> {
    // The writer guard must belong to this context's lock namespace:
    // a guard acquired against another state directory proves
    // nothing here, however it was obtained.
    let expected = ctx.state_dir().join("writer.lock");
    if guard.lock_path != expected {
        return Err(WsError::ownership(format!(
            "writer guard belongs to a different state directory ({}); refusing manifest lock",
            guard.lock_path.display()
        )));
    }
    let mut sorted: Vec<PathBuf> = manifest_paths.iter().map(|p| p.to_path_buf()).collect();
    sorted.sort();
    sorted.dedup();
    let mut out = Vec::with_capacity(sorted.len());
    for path in sorted {
        let lock = manifest_lock_file(ctx, &path)?;
        out.push(ManifestGuard {
            _writer: guard,
            _lock: lock,
            manifest_path: path,
        });
    }
    Ok(out)
}

/// Proof that the caller holds the writer lock. Manifest mutation
/// requires one: manifest locks nest inside the writer lock, in that
/// order, with no exceptions at call sites — the ordering rule is
/// encoded by this token, not by convention.
pub struct WriterGuard {
    _lock: FileLock,
    /// The lock file this guard holds, naming its lock namespace so
    /// [`manifest_locks`] can reject guards minted elsewhere.
    lock_path: std::path::PathBuf,
}

/// Acquire the writer lock as a [`WriterGuard`].
pub fn acquire_writer(ctx: &Context) -> WsResult<WriterGuard> {
    let lock_path = ctx.state_dir().join("writer.lock");
    Ok(WriterGuard {
        _lock: FileLock::acquire(&lock_path)?,
        lock_path,
    })
}

/// Run `f` under the writer lock, handing it the guard manifest
/// mutation requires.
pub fn with_writer_lock<R>(
    ctx: &Context,
    f: impl FnOnce(&WriterGuard) -> WsResult<R>,
) -> WsResult<R> {
    let guard = acquire_writer(ctx)?;
    f(&guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn ctx_for(label: &str) -> (Context, PathBuf) {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ws-lock-test-{}-{n}-{label}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Context::from_env_pairs(
            dir.clone(),
            [("HOME".to_string(), dir.to_string_lossy().into_owned())],
        );
        (ctx, dir)
    }

    #[test]
    fn with_writer_lock_runs_and_releases() {
        let (ctx, dir) = ctx_for("runs");
        let value = with_writer_lock(&ctx, |_guard| Ok(41)).unwrap();
        assert_eq!(value, 41);
        // Released: a second acquisition succeeds immediately.
        let guard = acquire_writer(&ctx).unwrap();
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_locks_are_bound_sorted_and_deduplicated() {
        let (ctx, dir) = ctx_for("multi");
        let guard = acquire_writer(&ctx).unwrap();
        let b = dir.join("b").join(".ws.toml");
        let a = dir.join("a").join(".ws.toml");
        // Out-of-order input with a duplicate: guards come back in
        // sorted path order, one per distinct manifest, each bound
        // to the exact path it protects.
        let guards = manifest_locks(&ctx, &guard, &[&b, &a, &b]).unwrap();
        assert_eq!(guards.len(), 2);
        assert_eq!(guards[0].manifest_path(), a.as_path());
        assert_eq!(guards[1].manifest_path(), b.as_path());
        drop(guards);
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_locks_reject_a_guard_from_another_namespace() {
        let (ctx_a, dir_a) = ctx_for("ns-a");
        let (ctx_b, dir_b) = ctx_for("ns-b");
        let guard_a = acquire_writer(&ctx_a).unwrap();
        let manifest = dir_b.join("ws").join(".ws.toml");
        // A writer guard minted under ctx_a's state directory proves
        // no authority over ctx_b's manifests.
        let err = match manifest_locks(&ctx_b, &guard_a, &[&manifest]) {
            Ok(_) => panic!("cross-namespace manifest locks must fail"),
            Err(e) => e,
        };
        assert_eq!(err.code.as_str(), "ownership");
        assert!(
            err.message.contains("different state directory"),
            "{}",
            err.message
        );
        // The matching guard works.
        let guard_b = acquire_writer(&ctx_b).unwrap();
        let guards = manifest_locks(&ctx_b, &guard_b, &[&manifest]).unwrap();
        assert_eq!(guards.len(), 1);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn writer_lock_blocks_until_released() {
        let (ctx, dir) = ctx_for("blocks");
        let guard = acquire_writer(&ctx).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let attempt = acquire_writer(&ctx2);
            let _ = tx.send(attempt.is_ok());
        });
        // Still blocked while the guard is held.
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(250))
            .is_err());
        drop(guard);
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
