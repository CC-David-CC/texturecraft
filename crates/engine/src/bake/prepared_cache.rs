//! Save preprocessed scene files: prepared high-poly ray trees on disk, keyed by file contents, checked on read, oldest evicted first

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use texturecraft_core::{fingerprint, fingerprint_words};
use texturecraft_geom::{Bvh, Mesh};

use super::BakeMesh;
use super::prepared_cache_suppression::PreparedCacheSuppression;

/// The folder in use; None: off (the default until the app or CLI turns it on)
static FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Start of every entry: the entry format, changed with it
const MAGIC: &[u8; 8] = b"TCPREP01";

/// Largest total size of the entries kept
const CAP_BYTES: u64 = 2 << 30;

/// A temporary file left this long by a writer that stopped is removed
const STALE_TEMPORARY: Duration = Duration::from_secs(60 * 60);

const CACHE_FILE_PREFIX: &str = "texturecraft-bvh-";
const ENTRY_EXTENSION: &str = "bvh";
const TEMPORARY_SUFFIX: &str = ".tmp";

/// Keep prepared high polys in `folder` (made when first needed), or keep none (`None`)
pub fn set_prepared_cache(folder: Option<PathBuf>) {
    *FOLDER.lock().unwrap_or_else(PoisonError::into_inner) = folder;
}

/// Run a synchronous request without accessing the desktop's prepared cache.
pub fn without_prepared_cache<T>(operation: impl FnOnce() -> T) -> T {
    PreparedCacheSuppression::during(operation)
}

/// The ray tree of `mesh` (the high polys `high` merged): from the cache when it holds one, else built and stored
pub(crate) fn bvh_for(high: &[BakeMesh], mesh: &Mesh) -> Bvh {
    if PreparedCacheSuppression::active() {
        return Bvh::new(mesh);
    }

    let folder = FOLDER.lock().unwrap_or_else(PoisonError::into_inner).clone();
    match folder {
        Some(folder) => PreparedCache { folder, cap: CAP_BYTES }.bvh(key(high, mesh), mesh).0,
        None => Bvh::new(mesh),
    }
}

/// A prepared tree's key: the high-poly files' contents in order, the merged mesh's size and the app version
fn key(high: &[BakeMesh], mesh: &Mesh) -> u64 {
    let header = [fingerprint(env!("CARGO_PKG_VERSION").as_bytes()), high.len() as u64, mesh.positions.len() as u64, mesh.triangle_count() as u64];
    let files = high.iter().flat_map(|source| [source.fingerprint, source.bytes.len() as u64]);
    fingerprint_words(header.into_iter().chain(files))
}

struct PreparedCache {
    folder: PathBuf,
    cap: u64,
}

impl PreparedCache {
    /// The tree for `mesh` stored under `key`, or a new one stored there; true when it was read
    fn bvh(&self, key: u64, mesh: &Mesh) -> (Bvh, bool) {
        if mesh.triangle_count() == 0 {
            return (Bvh::new(mesh), false);
        }

        if let Some(bvh) = self.load(key, mesh) {
            return (bvh, true);
        }

        let bvh = Bvh::new(mesh);
        self.store(key, &bvh);

        (bvh, false)
    }

    fn entry(&self, key: u64) -> PathBuf {
        self.folder.join(format!("{CACHE_FILE_PREFIX}{key:016x}.{ENTRY_EXTENSION}"))
    }

    /// The tree stored under `key` when it is there and fits `mesh`; an entry that does not is deleted
    fn load(&self, key: u64, mesh: &Mesh) -> Option<Bvh> {
        let path = self.entry(key);
        if !fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }

        // A substituted pipe must not block the open
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, open};

            File::from(open(&path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).ok()?)
        };
        #[cfg(not(unix))]
        let file = File::open(&path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }

        let read = (|| {
            let mut input = BufReader::new(&file);
            let mut magic = [0; MAGIC.len()];
            input.read_exact(&mut magic)?;
            if &magic != MAGIC {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "another entry format"));
            }

            Bvh::read_for(mesh, &mut input, metadata.len().saturating_sub(MAGIC.len() as u64))
        })();

        match read {
            Ok(bvh) => {
                // On Unix the read handle can update recency without another open
                #[cfg(unix)]
                let _ = file.set_modified(SystemTime::now());
                #[cfg(not(unix))]
                let _ = File::options().write(true).open(&path).and_then(|file| file.set_modified(SystemTime::now()));
                Some(bvh)
            }
            Err(_) => {
                drop(file);
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    /// Store `bvh` under `key` through a temporary file (a reader never sees half an entry), unless it takes over half the cap
    fn store(&self, key: u64, bvh: &Bvh) {
        let size = MAGIC.len() as u64 + bvh.stored_len();
        if size > self.cap / 2 || fs::create_dir_all(&self.folder).is_err() {
            return;
        }

        let Ok(mut temporary) = tempfile::Builder::new().prefix(CACHE_FILE_PREFIX).suffix(TEMPORARY_SUFFIX).tempfile_in(&self.folder) else { return };

        let written = (|| {
            let mut out = BufWriter::new(temporary.as_file_mut());
            out.write_all(MAGIC)?;
            bvh.write_to(&mut out)?;
            out.flush()
        })();

        // Concurrent writers use separate temporary files and a failed persist cleans up its own file
        if written.is_ok() {
            let _ = temporary.persist(self.entry(key));
        }

        self.trim();
    }

    /// Delete the least recently used entries until they fit the cap, and temporary files left behind
    fn trim(&self) {
        let Ok(listing) = fs::read_dir(&self.folder) else { return };
        let now = SystemTime::now();
        let mut entries = Vec::new();

        for item in listing.flatten() {
            let name = item.file_name();
            let Some(name) = name.to_str().filter(|name| name.starts_with(CACHE_FILE_PREFIX)) else { continue };
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }

            let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if path.extension().is_some_and(|extension| extension == ENTRY_EXTENSION) {
                entries.push((used, meta.len(), path));
            } else if name.ends_with(TEMPORARY_SUFFIX) && now.duration_since(used).is_ok_and(|age| age > STALE_TEMPORARY) {
                let _ = fs::remove_file(&path);
            }
        }

        entries.sort_by(|(used, _, path), (other_used, _, other_path)| used.cmp(other_used).then_with(|| path.cmp(other_path)));
        let mut total: u64 = entries.iter().map(|(_, len, _)| len).sum();
        for (_, len, path) in entries {
            if total <= self.cap {
                break;
            }

            if fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use texturecraft_geom::glam::Vec3;
    use texturecraft_geom::primitives;

    /// The entries in `folder`
    fn entries(folder: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(folder)
            .map(|listing| {
                listing
                    .flatten()
                    .filter(|item| item.file_name().to_str().is_some_and(|name| name.starts_with(CACHE_FILE_PREFIX)))
                    .map(|item| item.path())
                    .filter(|path| path.extension().is_some_and(|extension| extension == ENTRY_EXTENSION))
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        found
    }

    fn cache(folder: &Path) -> PreparedCache {
        PreparedCache { folder: folder.join("prepared"), cap: CAP_BYTES }
    }

    #[test]
    fn a_second_prepare_of_the_same_mesh_reads_the_stored_tree() {
        let root = tempfile::tempdir().unwrap();
        let mesh = primitives::material_ball().unwrap();

        let (built, first_read) = cache(root.path()).bvh(7, &mesh);
        let (read, second_read) = cache(root.path()).bvh(7, &mesh);

        assert!(!first_read && second_read);
        let origin = Vec3::new(0.3, 0.8, 6.0);
        assert_eq!(read.closest(origin, Vec3::NEG_Z, 100.0), built.closest(origin, Vec3::NEG_Z, 100.0));
    }

    #[test]
    fn changed_files_or_a_damaged_entry_prepare_again() {
        let root = tempfile::tempdir().unwrap();
        let mesh = primitives::material_ball().unwrap();
        let cache = cache(root.path());
        cache.bvh(7, &mesh);

        // A different key must miss even when the mesh matches
        assert!(!cache.bvh(8, &mesh).1);

        // A matching key still requires a valid tree for this geometry
        let mut moved = mesh.clone();
        moved.positions[0] += Vec3::splat(50.0);
        assert!(!cache.bvh(7, &moved).1);

        let entry = cache.entry(8);
        let bytes = fs::read(&entry).unwrap();
        fs::write(&entry, &bytes[..bytes.len() / 2]).unwrap();
        assert!(!cache.bvh(8, &mesh).1);

        fs::write(&entry, [b"TCPREP00".as_slice(), &bytes[MAGIC.len()..]].concat()).unwrap();
        assert!(!cache.bvh(8, &mesh).1);
        assert!(cache.bvh(8, &mesh).1, "the rebuilt entry is stored again");
    }

    #[test]
    fn a_directory_at_the_cache_entry_leaves_mesh_preparation_usable() {
        let root = tempfile::tempdir().unwrap();
        let cache = cache(root.path());
        let entry = cache.entry(7);
        fs::create_dir_all(&entry).unwrap();
        let mesh = primitives::material_ball().unwrap();

        let (rebuilt, hit) = cache.bvh(7, &mesh);

        let origin = Vec3::new(0.3, 0.8, 6.0);
        assert!(!hit);
        assert_eq!(rebuilt.closest(origin, Vec3::NEG_Z, 100.0), Bvh::new(&mesh).closest(origin, Vec3::NEG_Z, 100.0));
        assert!(entry.is_dir());
        assert_eq!(fs::read_dir(&cache.folder).unwrap().count(), 1, "the failed store leaves no temporary file");

        fs::remove_dir(&entry).unwrap();
        assert!(!cache.bvh(7, &mesh).1);
        assert!(cache.bvh(7, &mesh).1, "a later preparation can use the cache again");
    }

    #[test]
    fn the_cap_drops_the_least_recently_used_entries() {
        let root = tempfile::tempdir().unwrap();
        let mesh = primitives::material_ball().unwrap();
        let entry_bytes = Bvh::new(&mesh).stored_len() + MAGIC.len() as u64;
        let cache = PreparedCache { folder: root.path().join("prepared"), cap: entry_bytes * 2 + entry_bytes / 2 };

        cache.bvh(1, &mesh);
        cache.bvh(2, &mesh);
        let old = SystemTime::now() - Duration::from_secs(600);
        for key in [1, 2] {
            File::options().write(true).open(cache.entry(key)).unwrap().set_modified(old + Duration::from_secs(key)).unwrap();
        }

        // Reading 1 makes 2 the least recently used, so storing 3 drops 2
        assert!(cache.bvh(1, &mesh).1);
        cache.bvh(3, &mesh);

        assert_eq!(entries(&cache.folder), [cache.entry(1), cache.entry(3)]);
    }

    #[test]
    fn trimming_preserves_files_that_do_not_belong_to_the_cache() {
        let root = tempfile::tempdir().unwrap();
        let mesh = primitives::material_ball().unwrap();
        let entry_bytes = Bvh::new(&mesh).stored_len() + MAGIC.len() as u64;
        let cache = PreparedCache { folder: root.path().join("prepared"), cap: entry_bytes * 2 };
        fs::create_dir_all(&cache.folder).unwrap();
        let other_tree = cache.folder.join("reference.bvh");
        let other_temporary = cache.folder.join("backup.tmp");
        for path in [&other_tree, &other_temporary] {
            fs::write(path, b"user data").unwrap();
            File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - STALE_TEMPORARY * 2).unwrap();
        }

        cache.bvh(1, &mesh);
        cache.bvh(2, &mesh);

        assert_eq!(fs::read(other_tree).unwrap(), b"user data");
        assert_eq!(fs::read(other_temporary).unwrap(), b"user data");
        assert!(cache.entry(1).exists() && cache.entry(2).exists(), "only cache entries count against the cap");
    }

    #[test]
    fn rebuilding_the_high_polys_stores_them_only_while_the_cache_is_on() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("prepared");
        let mesh = std::sync::Arc::new(primitives::sphere(1.0, 24, 12));
        let high = BakeMesh {
            name: "high.obj".into(),
            folder: None,
            bytes: std::sync::Arc::new(vec![1, 2, 3]),
            mesh: mesh.clone(),
            base_color: Vec::new(),
            fingerprint: 0x51ce,
        };
        let mut meshes = super::super::BakeMeshes { high: vec![high.clone()], ..Default::default() };

        set_prepared_cache(None);
        meshes.rebuild().unwrap();
        assert!(!folder.exists(), "off: nothing is written");

        set_prepared_cache(Some(folder.clone()));
        meshes.rebuild().unwrap();
        set_prepared_cache(None);

        // Concurrent tests may add other meshes
        let entry = PreparedCache { folder: folder.clone(), cap: CAP_BYTES }.entry(key(&[high], &mesh));
        assert!(entries(&folder).contains(&entry));
    }
}
