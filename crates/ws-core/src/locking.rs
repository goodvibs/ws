//! Exclusive advisory filesystem locks for workspace mutation.
//!
//! One implementation, two scopes with stated failure policies:
//! - manifest locks (per-manifest files under `state_dir/locks/`): blocking
//!   acquire; failure is a `busy`/`io` error.
//! - the writer lock (`state_dir/writer.lock`): blocking acquire; any
//!   failure propagates as an error — mutation never proceeds unlocked.
//!
//! Nesting order: acquire the writer lock before manifest locks (removal
//! takes the writer lock, then detaches children under manifest locks).
//! Locks are released by the OS on process death.

use crate::context::Context;
use crate::error::{WsError, WsResult};
use std::path::Path;

pub struct FileLock {
    // Held only for the lock's lifetime: dropping it (close) releases.
    _file: std::fs::File,
}

impl FileLock {
    /// Blocking exclusive acquire; creates parent directories and the lock
    /// file as needed. A failed lock is reported as `busy`. The lock is
    /// released when the [`FileLock`] (and its file) is dropped.
    pub fn acquire(path: &Path) -> WsResult<FileLock> {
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
    FileLock::acquire(&ctx.state_dir.join("writer.lock"))
}

/// Exclusive advisory lock for one manifest (released by the OS on process
/// death). The lock file lives in the state directory, never in the repo;
/// its name is a hash of the manifest path so distinct manifests never
/// contend. The caller computes the manifest path.
pub fn manifest_lock(ctx: &Context, manifest_path: &Path) -> WsResult<FileLock> {
    let name = format!(
        "manifest-{}.lock",
        crate::paths::fnv1a_hex(&manifest_path.to_string_lossy())
    );
    FileLock::acquire(&ctx.state_dir.join("locks").join(name))
}

/// Proof that the caller holds the writer lock. Manifest mutation
/// requires one: manifest locks nest inside the writer lock, in that
/// order, with no exceptions at call sites — the ordering rule is
/// encoded by this token, not by convention.
pub struct WriterGuard {
    _lock: FileLock,
}

/// Acquire the writer lock as a [`WriterGuard`].
pub fn acquire_writer(ctx: &Context) -> WsResult<WriterGuard> {
    Ok(WriterGuard {
        _lock: writer_lock(ctx)?,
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
