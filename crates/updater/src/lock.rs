//! The update lock: `update.lock` next to the staging file (`<data dir>/update.lock`), held
//! exclusively ([`File::try_lock`]) for the whole of [`crate::build_update`] and, after a
//! successful run, for as long as its staging file waits for [`crate::swap_in`].
//!
//! Every app window uses the same fixed paths (`update-work/*`, `dict.db.new`), and a build
//! starts by deleting them. Without the lock a second window would delete the first one's
//! downloads mid-run, or its finished staging file while it waits for "Retry swap".
//!
//! The held lock lives in a process-wide table, not in [`crate::UpdateOutcome`]: the outcome
//! is a plain value the app clones and builds itself. So the lock is released by
//! [`crate::swap_in`] (the staging file is gone), by [`crate::discard`], by a failed or
//! cancelled build, and at the latest when the process exits (the OS drops it). A second build
//! in the same process reuses a lock it still holds; two at the same time are refused.
//! The lock file itself is never deleted (deleting a lock file races with its next user).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::Error;

/// The lock file's name, next to the staging file.
pub(crate) const LOCK_FILE_NAME: &str = "update.lock";

/// Locks this process holds.
static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

struct Held {
    path: PathBuf,
    /// Keeps the OS lock (released when the file is closed).
    _file: Option<File>,
    /// A build is running under it.
    busy: bool,
}

/// `<dir of staging>/update.lock`.
pub(crate) fn lock_path(staging: &Path) -> PathBuf {
    staging.with_file_name(LOCK_FILE_NAME)
}

/// The lock of a running build. Dropped as is, it releases the lock (the run failed and
/// removed its staging file); after [`Running::keep`] the lock stays held for the staging file.
pub(crate) struct Running {
    path: PathBuf,
    keep: bool,
}

impl Running {
    pub(crate) fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        if self.keep {
            if let Some(h) = held.iter_mut().find(|h| h.path == self.path) {
                h.busy = false;
            }
        } else {
            held.retain(|h| h.path != self.path);
        }
    }
}

/// Takes the lock for a build writing to `staging`. [`Error::Busy`] if another process (or
/// another build in this one) holds it; nothing is touched then.
pub(crate) fn acquire(staging: &Path) -> Result<Running, Error> {
    let path = lock_path(staging);
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(h) = held.iter_mut().find(|h| h.path == path) {
        if h.busy {
            return Err(Error::Busy);
        }
        h.busy = true;
        return Ok(Running { path, keep: false });
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Error::io(&path, e))?;
    let file = match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock) => return Err(Error::Busy),
        // A file system without locks: run unguarded rather than never.
        Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => None,
        Err(TryLockError::Error(e)) => return Err(Error::io(&path, e)),
    };
    held.push(Held {
        path: path.clone(),
        _file: file,
        busy: true,
    });
    Ok(Running { path, keep: false })
}

/// Releases the lock kept for `staging` (after it was swapped in or discarded). A no-op if
/// none is held, or while a build is running under it.
pub(crate) fn release(staging: &Path) {
    let path = lock_path(staging);
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    held.retain(|h| h.path != path || h.busy);
}
