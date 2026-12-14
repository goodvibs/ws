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
    file: std::fs::File,
}

impl FileLock {
    /// Blocking exclusive acquire; creates parent directories and the lock
    /// file as needed. A failed `flock` is reported as `busy`.
    pub fn acquire(path: &Path) -> WsResult<FileLock> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if r != 0 {
                return Err(WsError::busy(format!(
                    "cannot lock {}: {}",
                    path.display(),
                    std::io::Error::last_os_error()
                )));
            }
        }
        Ok(FileLock { file })
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

/// The global writer lock serializing workspace mutations. Fails closed:
/// any error acquiring it aborts the mutation.
pub fn writer_lock(ctx: &Context) -> WsResult<FileLock> {
    FileLock::acquire(&ctx.state_dir.join("writer.lock"))
}
