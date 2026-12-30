//! The autosave copies a folder holds. Beside each copy a small record says which saved project it was made from: a
//! copy's file name cannot tell, and without it nothing can say whether the copy holds work the saved project lacks

use serde_json::Value;

use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session, cmd};

const LIST_COMMAND: &str = "project.autosaves";
const DISCARD_COMMAND: &str = "project.autosave.discard";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "project.autosaves",
            "List autosave copies",
            [],
            None,
            "{dir?: the autosave folder (default: the app's own)} → {copies: [{path, name, modified: RFC 3339 UTC, savedProject: the project file it was made from, or null for an unsaved project or an unknown one, newer: true while the copy may hold work that file lacks, session: the app run that wrote it, or null}]}, newest first",
            always,
            list
        ),
        cmd!(
            "project.autosave.discard",
            "Discard autosave copy",
            [],
            None,
            "{path: a copy in the autosave folder, dir?: that folder (default: the app's own), ifVersion?: the recovery selection's version}: delete the copy and its record",
            always,
            discard
        ),
    ]
}

#[cfg(target_arch = "wasm32")]
fn list(_: &mut Session, _: &Value) -> Result<Value> {
    Err(bad(LIST_COMMAND, "the browser keeps no autosave copies"))
}

#[cfg(target_arch = "wasm32")]
fn discard(_: &mut Session, _: &Value) -> Result<Value> {
    Err(bad(DISCARD_COMMAND, "the browser keeps no autosave copies"))
}

#[cfg(not(target_arch = "wasm32"))]
fn list(session: &mut Session, params: &Value) -> Result<Value> {
    let folder = folder_of(session, params, LIST_COMMAND)?;
    let copies = native::copies(&folder).map_err(|error| bad(LIST_COMMAND, format!("cannot read {}: {error}", folder.display())))?;

    Ok(serde_json::json!({ "copies": copies }))
}

#[cfg(not(target_arch = "wasm32"))]
fn discard(session: &mut Session, params: &Value) -> Result<Value> {
    let folder = folder_of(session, params, DISCARD_COMMAND)?;
    let path =
        params.get("path").and_then(Value::as_str).filter(|path| !path.is_empty()).ok_or_else(|| bad(DISCARD_COMMAND, "`path` is the copy to delete"))?;
    let version =
        params.get("ifVersion").map(|value| value.as_u64().ok_or_else(|| bad(DISCARD_COMMAND, "`ifVersion` is the selected copy version"))).transpose()?;

    native::discard(&folder, std::path::Path::new(path), version).map_err(|error| bad(DISCARD_COMMAND, format!("cannot delete {path}: {error}")))?;

    Ok(serde_json::json!({ "discarded": path }))
}

/// `dir`, or the app's autosave folder
#[cfg(not(target_arch = "wasm32"))]
fn folder_of(session: &Session, params: &Value, command: &str) -> Result<std::path::PathBuf> {
    match params.get("dir") {
        None | Some(Value::Null) => session.autosave_dir.clone().ok_or_else(|| bad(command, "no autosave folder here: give `dir`")),
        Some(Value::String(folder)) if !folder.is_empty() => Ok(folder.into()),
        Some(_) => Err(bad(command, "`dir` is a folder path")),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use crate::autosave_copy::AutosaveCopy;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{copies, current_copy_version, held_by_another_run, is_current_copy, newer_copies_of, record_origin, recovery_copies};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::collections::HashSet;
    use std::fs::Metadata;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use chrono::{DateTime, SecondsFormat, Utc};
    use texturecraft_core::PROJECT_EXT;

    use crate::autosave_copy::AutosaveCopy;
    use crate::autosave_record::AutosaveRecord;
    use crate::copy_claim::CopyClaim;
    use crate::session_marker::{SessionMarker, valid_id};
    use crate::{EngineError, Result};

    /// A copy's record is its file name with this extension
    const RECORD_EXT: &str = "origin.json";
    /// The largest record read: it holds one path
    const MAX_RECORD_BYTES: u64 = 64 << 10;
    /// The most copies listed
    const MAX_COPIES: usize = 10_000;

    /// Record beside the autosave `copy` the project file `saved_project` it was made from (None: never saved) and the
    /// app run `session` that wrote it
    pub fn record_origin(copy: &Path, saved_project: Option<&Path>, session: Option<&str>) -> Result<()> {
        let saved_project = saved_project.map(absolute);

        // The origin format can only represent Unicode project paths
        let record = AutosaveRecord { saved_project: saved_project.and_then(|path| path.to_str().map(str::to_owned)), session: session.map(str::to_owned) };
        let bytes = serde_json::to_vec(&record).map_err(|error| EngineError::Other(error.to_string()))?;
        texturecraft_formats::write_atomic(&copy.with_extension(RECORD_EXT), &bytes).map_err(|error| EngineError::Other(error.to_string()))
    }

    /// Whether `copy` could hold unanswered work. Supply `legacy_project` only for the exact name that
    /// versions before origin records used for that saved project.
    pub fn held_by_another_run(copy: &Path, own_run: Option<&str>, legacy_project: Option<&Path>) -> bool {
        let metadata = match std::fs::symlink_metadata(copy) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Ok(metadata) if metadata.is_file() => metadata,
            _ => return true,
        };

        let origin = copy.with_extension(RECORD_EXT);
        let record = match read_record(&origin) {
            Ok(Some(record)) => record,
            // A damaged record or a link is never evidence of a pre-record copy
            Ok(None) if std::fs::symlink_metadata(&origin).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) => {
                return metadata.modified().map_or(true, |time| may_hold_newer_work(time, legacy_project));
            }
            _ => return true,
        };

        match record.session.as_deref() {
            Some(run) if !valid_id(run) => return true,
            Some(run) if own_run == Some(run) => return false,
            Some(run) if copy.parent().is_some_and(|folder| SessionMarker::remains(folder, run)) => return true,
            _ => {}
        }

        // Deferring recovery leaves the copy available until a later save covers it
        match record.saved_project.as_deref() {
            Some(saved) => metadata.modified().map_or(true, |time| may_hold_newer_work(time, Some(Path::new(saved)))),
            None => record.session.is_none(),
        }
    }

    /// Check the chosen copy without consulting other copies or their saved projects
    pub fn is_current_copy(copy: &AutosaveCopy) -> std::io::Result<bool> {
        Ok(current_copy_version(copy)?.is_some())
    }

    /// Read the version of the archive while its recovery record still belongs to the chosen run
    pub fn current_copy_version(copy: &AutosaveCopy) -> std::io::Result<Option<u64>> {
        let path = Path::new(&copy.path);
        let Some(metadata) = regular_file(path)? else { return Ok(None) };

        let modified = metadata.modified()?;
        let session = read_record(&path.with_extension(RECORD_EXT))?.and_then(|record| record.session);
        if session != copy.session {
            return Ok(None);
        }

        Ok(Some(copy_version(&metadata, modified, session.as_deref())))
    }

    /// The project files of `folder`, newest first; a folder not made yet holds none
    pub fn copies(folder: &Path) -> std::io::Result<Vec<AutosaveCopy>> {
        scan_copies(folder, None, None)
    }

    /// Newer copies from the runs claimed for recovery, newest first
    pub fn recovery_copies(folder: &Path, interrupted: &HashSet<&str>) -> std::io::Result<Vec<AutosaveCopy>> {
        scan_copies(folder, Some(interrupted), None)
    }

    /// The copies of `project` that may hold work its saved file lacks, newest first. The caller must still check
    /// which runs and copy names are held by other apps before offering these candidates for recovery.
    pub fn newer_copies_of(folder: &Path, project: &Path) -> std::io::Result<Vec<AutosaveCopy>> {
        scan_copies(folder, None, Some(project))
    }

    fn scan_copies(folder: &Path, interrupted: Option<&HashSet<&str>>, project: Option<&Path>) -> std::io::Result<Vec<AutosaveCopy>> {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let project_path = project.map(absolute);
        let canonical_project = project.and_then(|path| path.canonicalize().ok());
        let project_time = project.and_then(opened_project_time);
        let recovery = interrupted.is_some() || project.is_some();
        let mut found: Vec<(SystemTime, AutosaveCopy)> = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_none_or(|extension| extension != PROJECT_EXT) {
                continue;
            }

            let Some(metadata) = regular_file(&path)? else { continue };

            if !recovery && found.len() == MAX_COPIES {
                return Err(std::io::Error::other(format!("more than {MAX_COPIES} autosave copies")));
            }

            let time = metadata.modified()?;
            if project_time.is_some_and(|saved_time| time < saved_time) {
                continue;
            }

            let (saved_project, session) = read_record(&path.with_extension(RECORD_EXT))?.map_or((None, None), |record| (record.saved_project, record.session));
            if let Some(runs) = interrupted
                && !session.as_deref().is_some_and(|id| runs.contains(id))
            {
                continue;
            }

            let saved_path = saved_project.as_deref().map(Path::new);
            let newer = if let Some(project_path) = &project_path {
                if !saved_path.is_some_and(|saved| {
                    saved == project_path || canonical_project.as_ref().is_some_and(|project| saved.canonicalize().is_ok_and(|saved| saved == *project))
                }) {
                    continue;
                }

                true
            } else {
                may_hold_newer_work(time, saved_path)
            };
            if recovery && !newer {
                continue;
            }

            // Refuse an incomplete listing before accumulating any more paths
            if found.len() == MAX_COPIES {
                return Err(std::io::Error::other(format!("more than {MAX_COPIES} autosave copies")));
            }

            let version = recovery.then(|| copy_version(&metadata, time, session.as_deref()));
            let name = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_owned();
            let path = path.into_os_string().into_string().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "autosave path is not Unicode"))?;
            let modified = DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true);
            found.push((time, AutosaveCopy { name, path, modified, saved_project, newer, session, version }));
        }

        found.sort_unstable_by(|(first_time, first), (second_time, second)| {
            second_time.cmp(first_time).then_with(|| Path::new(&first.path).cmp(Path::new(&second.path)))
        });
        Ok(found.into_iter().map(|(_, copy)| copy).collect())
    }

    /// Delete the autosave copy at `path` and its record. Only a project file directly inside `folder` is deleted
    pub(super) fn discard(folder: &Path, path: &Path, version: Option<u64>) -> std::io::Result<()> {
        let refuse = |reason: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, reason.to_owned());
        if path.extension().is_none_or(|extension| extension != PROJECT_EXT) {
            return Err(refuse("not a project file"));
        }

        let parent = path.parent().ok_or_else(|| refuse("not in the autosave folder"))?;
        if std::fs::canonicalize(parent)? != std::fs::canonicalize(folder)? {
            return Err(refuse("not in the autosave folder"));
        }

        // Keep the name occupied until both files have been removed
        let Some(claim) = CopyClaim::take(path)? else {
            return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "the copy is in use; try again"));
        };

        let Some(metadata) = regular_file(path)? else {
            return Err(refuse("not a regular file"));
        };

        if let Some(version) = version {
            let session = read_record(&path.with_extension(RECORD_EXT))?.and_then(|record| record.session);
            if version != copy_version(&metadata, metadata.modified()?, session.as_deref()) {
                return Err(refuse("the copy has changed since it was listed"));
            }
        }

        std::fs::remove_file(path)?;

        // The copy is gone: a record left behind lists nothing, and the next copy of the name rewrites it
        match std::fs::remove_file(path.with_extension(RECORD_EXT)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => log::warn!("could not remove the record of {}: {error}", path.display()),
            _ => {}
        }

        // Nothing is left to protect, so the claim file need not stay behind
        if let Err(error) = claim.remove() {
            log::warn!("could not remove the claim of {}: {error}", path.display());
        }

        Ok(())
    }

    /// A transient version for conditional discard, never saved in the origin record
    fn copy_version(metadata: &Metadata, modified: SystemTime, session: Option<&str>) -> u64 {
        let mut hasher = DefaultHasher::new();
        (modified, metadata.created().ok(), metadata.len(), session).hash(&mut hasher);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino(), metadata.ctime(), metadata.ctime_nsec()).hash(&mut hasher);
        }

        hasher.finish()
    }

    /// When the regular file at `path` was last written; None when there is none, as for a link or a folder
    fn written(path: &Path) -> std::io::Result<Option<SystemTime>> {
        regular_file(path)?.map(|metadata| metadata.modified()).transpose()
    }

    fn regular_file(path: &Path) -> std::io::Result<Option<Metadata>> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Only a strictly later save covers the copy, including on filesystems with coarse timestamps.
    fn may_hold_newer_work(time: SystemTime, saved_project: Option<&Path>) -> bool {
        // A link at a recorded path could now point to an unrelated project
        saved_project.and_then(|path| written(path).ok().flatten()).is_none_or(|saved_time| time >= saved_time)
    }

    /// For an explicit open, compare with the actual file the user just loaded.
    fn opened_project_time(path: &Path) -> Option<SystemTime> {
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }

        metadata.modified().ok()
    }

    /// The record at `path`; None when there is none or its content is damaged, an error when it cannot be read
    fn read_record(path: &Path) -> std::io::Result<Option<AutosaveRecord>> {
        if written(path)?.is_none() {
            return Ok(None);
        }

        let mut bytes = Vec::new();
        std::fs::File::open(path)?.take(MAX_RECORD_BYTES).read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes).ok())
    }

    fn absolute(path: &Path) -> PathBuf {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    }
}
