//! The one way to change project.json, for the app and the command line alike:
//! lock `<project>/.lock`, reload, apply, validate, save atomically with revision + 1, unlock.
//! No ffmpeg ever runs while the lock is held.

use crate::project;
use crate::types::{Clip, Project};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

pub const LOCK_FILE: &str = ".lock";
pub const EXPORT_LOCK_FILE: &str = ".export.lock";
const DEFAULT_WAIT_MS: u64 = 5000;

/// How long to wait for the project lock. `CLIPTAGGER_LOCK_WAIT_MS` overrides it (for tests).
pub fn lock_wait() -> Duration {
    let ms = std::env::var("CLIPTAGGER_LOCK_WAIT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_WAIT_MS);
    Duration::from_millis(ms)
}

/// An exclusive OS lock, released when dropped (or when the process dies).
#[derive(Debug)]
pub struct FileLock {
    file: File,
}

impl Drop for FileLock {
    /// Closing the file is not enough: a process being started right now (an ffmpeg, say) holds a
    /// copy of it for a moment, and with it the lock. Unlocking frees it for every copy.
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn open_lock_file(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("Could not open the lock file {}: {e}", path.display()))
}

/// Take the lock, retrying until `wait` has passed.
pub fn lock_file(path: &Path, wait: Duration, busy: &str) -> Result<FileLock, String> {
    let file = open_lock_file(path)?;
    let end = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(FileLock { file }),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= end {
                    return Err(busy.to_owned());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::Error(e)) => return Err(format!("Could not lock {}: {e}", path.display())),
        }
    }
}

pub struct Mutated<T> {
    /// The revision found on disk before this change.
    pub before_revision: u64,
    /// The project as it is on disk now.
    pub project: Project,
    pub value: T,
}

/// Reload the project under the lock, apply `f`, validate the result, save it. If `f` changes
/// nothing, nothing is written and the revision stays. `expect_id` guards against writing into
/// a different project than the caller meant.
pub fn mutate<T>(
    dir: &Path,
    expect_id: Option<&str>,
    f: impl FnOnce(&mut Project) -> Result<T, String>,
) -> Result<Mutated<T>, String> {
    let _lock = lock_file(
        &dir.join(LOCK_FILE),
        lock_wait(),
        "The project is being changed by another program (the lock did not free up within 5 seconds). Try again.",
    )?;
    let loaded = project::load(dir)?;
    if let Some(id) = expect_id
        && loaded.id != id
    {
        return Err("The project folder now holds a different project than the one that was open. Nothing was saved.".into());
    }
    let mut next = loaded.clone();
    let value = f(&mut next)?;
    project::validate_clips(&next.clips, &next.videos)?;
    if next == loaded {
        return Ok(Mutated { before_revision: loaded.revision, project: loaded, value });
    }
    next.revision = loaded.revision + 1;
    project::save(dir, &next)?;
    Ok(Mutated { before_revision: loaded.revision, project: next, value })
}

/// Apply the person's (or agent's) clip changes: upserts keep their list position, new clips
/// append, deleting an unknown id is fine, an upsert for a video that is gone is an error.
pub fn apply_clip_changes(p: &mut Project, upserts: &[Clip], deletes: &[String]) -> Result<(), String> {
    p.clips.retain(|c| !deletes.contains(&c.id));
    for u in upserts {
        if !p.videos.iter().any(|v| v.id == u.video_id) {
            return Err(format!(
                "A clip refers to a video that is no longer in the project (clip \"{}\"). Nothing was saved.",
                u.description
            ));
        }
        match p.clips.iter_mut().find(|c| c.id == u.id) {
            Some(slot) => *slot = u.clone(),
            None => p.clips.push(u.clone()),
        }
    }
    Ok(())
}
