//! A running app's hold on an autosave copy name. Two apps with one project open would otherwise pick the same name
//! before either had written its record

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// A copy's claim is its file name with this extension. It stays on disk: only the lock on it means anything
const CLAIM_EXT: &str = "claim";

/// How often a claim file removed under our hands is made again before the name counts as busy
const MAX_ATTEMPTS: usize = 8;

/// Whether the open `file` is the one now at `path`
fn is_file_at(file: &File, path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        match std::fs::metadata(path) {
            Ok(on_disk) => {
                let held = file.metadata()?;
                Ok((held.dev(), held.ino()) == (on_disk.dev(), on_disk.ino()))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        path.try_exists()
    }
}

/// The lock on one copy name, held for as long as this value lives
pub struct CopyClaim {
    file: File,
    copy: PathBuf,
}

impl CopyClaim {
    /// Check for a writer without creating a claim file for a historical copy.
    pub fn is_available(copy: &Path) -> io::Result<bool> {
        let path = copy.with_extension(CLAIM_EXT);

        // Only ordinary files can serve as writable claims
        match path.symlink_metadata() {
            Ok(metadata) if !metadata.is_file() => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
            Ok(_) => {}
        }

        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };

        match file.try_lock_shared() {
            Ok(()) => Ok(true),
            Err(TryLockError::WouldBlock) => Ok(false),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Claim the name of `copy`, making its folder if needed; None while another holder has it
    pub fn take(copy: &Path) -> io::Result<Option<Self>> {
        if let Some(folder) = copy.parent() {
            std::fs::create_dir_all(folder)?;
        }

        let path = copy.with_extension(CLAIM_EXT);
        for _ in 0..MAX_ATTEMPTS {
            let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(error),
            }

            // A holder that removed its file may have done so after we opened it: that lock means nothing
            if is_file_at(&file, &path)? {
                return Ok(Some(Self { file, copy: copy.to_path_buf() }));
            }
        }

        Ok(None)
    }

    /// Release the name and delete its claim file, which nothing else needs once the copy is gone
    pub fn remove(self) -> io::Result<()> {
        // Removed while still locked, so no other writer can lock the file in between
        match std::fs::remove_file(self.copy.with_extension(CLAIM_EXT)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// The copy protected by this claim
    pub fn path(&self) -> &Path {
        &self.copy
    }
}

impl Drop for CopyClaim {
    fn drop(&mut self) {
        // A descriptor inherited during process startup can keep the lock alive after close
        if let Err(error) = self.file.unlock() {
            log::warn!("could not release an autosave copy name: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inherited_handle_does_not_keep_a_finished_writers_claim() {
        let folder = tempfile::tempdir().unwrap();
        let copy = folder.path().join("work.tcraft");
        let claim = CopyClaim::take(&copy).unwrap().unwrap();
        let inherited = claim.file.try_clone().unwrap();

        drop(claim);

        assert!(CopyClaim::take(&copy).unwrap().is_some());
        drop(inherited);
    }
}
