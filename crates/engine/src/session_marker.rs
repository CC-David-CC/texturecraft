//! A running app's marker in its autosave folder. The app holds a lock on its own marker and deletes it when it quits
//! normally, so a marker nobody holds was left by a run that ended some other way

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A marker is its session's id with this extension
const MARKER_EXT: &str = "running";
/// What a marker holds once its owner has locked it
const MARKER_TEXT: &[u8] = b"running\n";

/// How long an empty marker may wait for its owner to lock and fill it before it counts as left by a failed start
const UNFINISHED_AFTER: Duration = Duration::from_secs(60);

/// One run's marker, locked for as long as this value lives. Dropping it leaves the file, as an unexpected exit would
pub struct SessionMarker {
    file: File,
    path: PathBuf,
    id: String,
}

impl SessionMarker {
    /// Mark this run in `folder`, making the folder if needed
    pub fn start(folder: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);

        std::fs::create_dir_all(folder)?;
        let started = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let id = format!("{:x}-{started:x}-{:x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = folder.join(format!("{id}.{MARKER_EXT}"));
        let file = File::create_new(&path)?;

        Self { file, path, id }.initialize()
    }

    fn initialize(mut self) -> io::Result<Self> {
        // An empty marker is invisible to claimers until its owner takes the lock
        let ready = self.file.try_lock().map_err(io::Error::from).and_then(|()| self.file.write_all(MARKER_TEXT)).and_then(|()| self.file.sync_all());
        if let Err(error) = ready {
            // Each retry creates a different file, so this attempt must remove its own
            if let Err(cleanup) = self.retire() {
                log::warn!("could not remove an unfinished session marker: {cleanup}");
            }

            return Err(error);
        }

        Ok(self)
    }

    /// Take the markers in `folder` that no running app holds. Each stays locked while the returned value lives, so a
    /// second app starting now leaves it alone
    pub fn claim_interrupted(folder: &Path) -> io::Result<Vec<Self>> {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };

        // Every entry matters because copies can outnumber markers
        let mut claimed = Vec::new();
        for entry in entries {
            if let Some(marker) = Self::claim(entry?.path())? {
                claimed.push(marker);
            }
        }

        Ok(claimed)
    }

    fn claim(path: PathBuf) -> io::Result<Option<Self>> {
        if path.extension().is_none_or(|extension| extension != MARKER_EXT) {
            return Ok(None);
        }

        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()).filter(|id| valid_id(id)) else {
            return Ok(None);
        };

        // Never take the lock ahead of the owner of a newly created marker
        let unfinished = match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() > 0 => false,
            // A start that was killed before it wrote leaves an empty file that no owner will ever fill
            Ok(metadata) if metadata.is_file() && metadata.modified().is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= UNFINISHED_AFTER)) => true,
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };

        let file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };

        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }

        // A normal quit may have removed the marker after we opened it
        if !path.try_exists()? {
            return Ok(None);
        }

        // Still empty under our lock: it is nobody's run, so it needs no attention and can go
        if unfinished && file.metadata()?.len() == 0 {
            if let Err(error) = std::fs::remove_file(&path) {
                log::warn!("could not remove an unfinished session marker: {error}");
            }

            return Ok(None);
        }

        Ok(Some(Self { file, id: id.to_owned(), path }))
    }

    /// Whether the run `id` still has its marker in `folder`: it is running, or it ended unexpectedly and is not
    /// finished with
    pub fn remains(folder: &Path, id: &str) -> bool {
        valid_id(id) && folder.join(format!("{id}.{MARKER_EXT}")).is_file()
    }

    /// Take one interrupted run's marker if it is still present and available.
    pub fn claim_run(folder: &Path, id: &str) -> io::Result<Option<Self>> {
        if !valid_id(id) {
            return Ok(None);
        }

        Self::claim(folder.join(format!("{id}.{MARKER_EXT}")))
    }

    /// The id this run's autosave records carry
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Delete the marker: its run needs no more attention
    pub fn retire(self) -> io::Result<()> {
        // Removed while still locked, so no other run can claim it in between
        let removed = std::fs::remove_file(&self.path);
        drop(self.file);
        removed
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    // Only session identifiers can name a marker
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_marker_is_removed_only_once_it_is_clearly_abandoned() {
        let folder = tempfile::tempdir().unwrap();
        let fresh = folder.path().join(format!("ab.{MARKER_EXT}"));
        let abandoned = folder.path().join(format!("cd.{MARKER_EXT}"));
        std::fs::write(&fresh, []).unwrap();
        std::fs::write(&abandoned, []).unwrap();
        File::options().write(true).open(&abandoned).unwrap().set_modified(std::time::SystemTime::now() - UNFINISHED_AFTER * 2).unwrap();

        assert!(SessionMarker::claim_interrupted(folder.path()).unwrap().is_empty());
        assert!(fresh.exists(), "its owner may still be starting");
        assert!(!abandoned.exists());
    }

    #[test]
    fn failed_marker_writes_leave_nothing_for_the_next_attempt() {
        let folder = tempfile::tempdir().unwrap();
        let running = SessionMarker::start(folder.path()).unwrap();

        for id in ["ab", "cd"] {
            let path = folder.path().join(format!("{id}.{MARKER_EXT}"));
            std::fs::write(&path, []).unwrap();

            // A read-only handle makes the write fail after creation
            let marker = SessionMarker { file: File::open(&path).unwrap(), path: path.clone(), id: id.to_owned() };
            assert!(marker.initialize().is_err());
            assert!(!path.exists());
        }

        running.retire().unwrap();
    }
}
