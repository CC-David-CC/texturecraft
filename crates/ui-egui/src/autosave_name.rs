//! Where a project's autosave copy goes. Each project has a file of its own, `<stem>-copy-<suffix>.tcraft`,
//! even if several projects share a name or a project is renamed.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use texturecraft_engine::autosave_cmds::held_by_another_run;
use texturecraft_engine::copy_claim::CopyClaim;
use texturecraft_engine::core::PROJECT_EXT;
use texturecraft_engine::formats::export::sanitize_library_stem;

use crate::autosave_claim::AutosaveClaim;
use crate::{TextureCraftApp, user_dir};

/// Name of the data subfolder holding autosave copies
pub(super) const AUTOSAVE_DIR: &str = "autosave";

/// Hex digits of a copy's suffix
const SUFFIX_DIGITS: usize = 16;

/// Between a copy's stem and its suffix, so a user's own file named like `report-20240115` is not taken for a copy
const COPY_MARK: &str = "copy";

/// The longest stem kept, so the suffix and the temporary files of a save still fit a file name
const MAX_STEM_CHARS: usize = 170;

/// The most names tried for a saved project's copy while other runs hold the earlier ones
const MAX_COPY_NAMES: u32 = 64;

impl TextureCraftApp {
    /// Detach a recovered project because the original can overwrite its autosave copy.
    pub(crate) fn detach_autosave_copy(&mut self) -> Option<PathBuf> {
        let path = PathBuf::from(self.session.path.as_deref()?);
        if !self.answer_recovery(&path) && !is_copy_in(&path, &user_dir(AUTOSAVE_DIR)) {
            return None;
        }

        self.session.path = None;
        self.session.modified = true;
        Some(path)
    }

    /// Keep the engine's open reply consistent with the desktop session.
    pub(crate) fn recover_file_open(&mut self, command: &str, mut result: Value) -> Value {
        if command == "file.open" && self.detach_autosave_copy().is_some() {
            result["path"] = Value::Null;
            result["modified"] = Value::Bool(true);
        }

        result
    }

    pub(crate) fn release_changed_autosave_claim(&mut self) {
        if self.autosave_claim.as_ref().is_some_and(|claim| !claim.matches(&self.session))
            && let Some(claim) = self.autosave_claim.take()
        {
            claim.release();
        }
    }

    /// Choose an autosave destination, keeping the same name while this project holds it.
    /// For a saved project, prefer a name that is also stable across runs.
    pub(crate) fn autosave_path(&mut self, folder: &Path) -> io::Result<PathBuf> {
        if let Err(error) = self.ensure_session_marker(folder) {
            log::warn!("could not mark this session for recovery: {error}");
        }

        self.release_changed_autosave_claim();
        if let Some(claim) = &self.autosave_claim
            && claim.lock.path().parent() == Some(folder)
        {
            return Ok(claim.lock.path().to_path_buf());
        }

        let Some(saved) = self.session.path.as_deref() else {
            let project = self.session.project_id;
            if let Some((owner, name)) = &self.unsaved_autosave_file
                && *owner == project
            {
                return Ok(folder.join(name));
            }

            let name = file_name(&self.session.doc.project.name, new_suffix(project));
            let path = folder.join(&name);
            self.unsaved_autosave_file = Some((project, name));
            return Ok(path);
        };

        let saved_path = absolute(Path::new(saved));
        let stem = saved_path.file_stem().map_or_else(|| self.session.doc.project.name.clone(), |stem| stem.to_string_lossy().into_owned());
        let key = saved_path.as_os_str().as_encoded_bytes();
        let own_run = self.session_marker.as_ref().map(|marker| marker.id());
        let suffixes = (0..MAX_COPY_NAMES).map(|attempt| copy_suffix(key, attempt)).chain(std::iter::once_with(|| new_suffix(self.session.project_id)));

        let mut claim_error = None;
        for (attempt, suffix) in suffixes.enumerate() {
            let copy = folder.join(file_name(&stem, suffix));
            let legacy_project = (attempt == 0).then_some(saved_path.as_path());

            // Hold the name while checking whether the earlier copy needs to stay
            match CopyClaim::take(&copy) {
                Ok(Some(lock)) if !held_by_another_run(&copy, own_run, legacy_project) => {
                    self.autosave_claim = Some(AutosaveClaim::new(&self.session, saved, lock));
                    return Ok(copy);
                }
                Ok(_) => {}
                Err(error) => {
                    log::warn!("could not claim {}: {error}", copy.display());
                    claim_error = Some(error);
                }
            }
        }

        Err(claim_error.unwrap_or_else(|| io::Error::other("no free autosave copy name")))
    }
}

/// The project part of a copy's file stem, without the mark and suffix; any other stem as it is
pub(crate) fn project_stem(stem: &str) -> &str {
    stem.rsplit_once('-')
        .filter(|(_, suffix)| suffix.len() == SUFFIX_DIGITS && suffix.bytes().all(|digit| digit.is_ascii_hexdigit()))
        .and_then(|(prefix, _)| prefix.rsplit_once('-'))
        .filter(|(_, mark)| mark.eq_ignore_ascii_case(COPY_MARK))
        .map_or(stem, |(project, _)| project)
}

fn file_name(stem: &str, suffix: u64) -> String {
    // Keep the previous spelling so autosave replaces the same copy across releases
    let stem: String = sanitize_library_stem(stem).chars().take(MAX_STEM_CHARS).collect();
    format!("{stem}-{COPY_MARK}-{suffix:0SUFFIX_DIGITS$x}.{PROJECT_EXT}")
}

/// Canonical file name when `path` matches the pattern written by [`file_name`]
fn canonical_copy_name(path: &Path) -> Option<String> {
    path.extension().filter(|extension| extension.eq_ignore_ascii_case(PROJECT_EXT))?;
    let (stem_and_mark, suffix) = path.file_stem().and_then(|stem| stem.to_str())?.rsplit_once('-')?;
    let (stem, mark) = stem_and_mark.rsplit_once('-')?;

    if stem.is_empty() || !mark.eq_ignore_ascii_case(COPY_MARK) || suffix.len() != SUFFIX_DIGITS || !suffix.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }

    Some(format!("{stem}-{COPY_MARK}-{}.{PROJECT_EXT}", suffix.to_ascii_lowercase()))
}

/// `path` made absolute, as given when that fails
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Compare device and inode without opening the directory or a possible special file.
#[cfg(unix)]
fn same_location(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    matches!((left.metadata(), right.metadata()), (Ok(left), Ok(right)) if (left.dev(), left.ino()) == (right.dev(), right.ino()))
}

#[cfg(not(unix))]
fn same_location(left: &Path, right: &Path) -> bool {
    same_file::is_same_file(left, right).unwrap_or(false)
}

/// Whether `parent` is the current autosave folder or another data folder's `autosave` directory
fn is_autosave_folder(parent: &Path, current: &Path) -> bool {
    let folder_name = parent.file_name();

    // A folder named autosave needs no lookup of either data root
    if folder_name == Some(OsStr::new(AUTOSAVE_DIR)) {
        return true;
    }

    if parent == current || same_location(parent, current) {
        return true;
    }

    let Some(name) = folder_name else {
        return false;
    };

    // On a case-insensitive volume an alternate casing still names the autosave folder
    name.eq_ignore_ascii_case(AUTOSAVE_DIR) && same_location(parent, &parent.with_file_name(AUTOSAVE_DIR))
}

/// Whether the opened file is a generated autosave copy in the current or another data folder
fn is_copy_in(path: &Path, folder: &Path) -> bool {
    let Some(generated_name) = canonical_copy_name(path) else {
        return false;
    };

    let opened = absolute(path);
    let Some(parent) = opened.parent() else {
        return false;
    };

    if !is_autosave_folder(parent, folder) {
        return false;
    }

    if path.file_name() == Some(OsStr::new(&generated_name)) {
        return true;
    }

    // On a case-sensitive volume the alternate spelling may be a separate user file
    same_location(path, &parent.join(generated_name))
}

/// The suffix of the `attempt`th name for the copy of the saved project file `key`
fn copy_suffix(key: &[u8], attempt: u32) -> u64 {
    if attempt == 0 {
        return hash(key);
    }

    // A path holds no zero byte, so no other project's file gives these bytes
    hash(&[key, &[0], &attempt.to_le_bytes()].concat())
}

/// A suffix for the unsaved project `project`: from this process and the moment, so another instance or a later run
/// takes a different one
fn new_suffix(project: u64) -> u64 {
    let now = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let mut seed = Vec::new();
    seed.extend_from_slice(&std::process::id().to_le_bytes());
    seed.extend_from_slice(&now.to_le_bytes());
    seed.extend_from_slice(&project.to_le_bytes());
    hash(&seed)
}

/// 64-bit FNV-1a: the same bytes give the same suffix in every release, which the standard hasher does not promise.
/// Wide enough that two paths are very unlikely to share one
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use texturecraft_engine::Session;
    use texturecraft_engine::autosave_cmds::record_origin;
    use texturecraft_engine::geom::primitives;
    use texturecraft_engine::session_marker::SessionMarker;

    use super::*;

    fn project(name: &str) -> Session {
        Session::new_project(name, primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap()
    }

    fn app(session: Session) -> TextureCraftApp {
        TextureCraftApp::new(&eframe::CreationContext::_new_kittest(egui::Context::default()), session)
    }

    fn name_of(path: &Path) -> &str {
        path.file_name().and_then(|name| name.to_str()).unwrap()
    }

    #[test]
    fn unsaved_projects_with_one_name_get_different_copies_that_stay_put() {
        let folder = Path::new("autosave");
        let mut first = app(project("hero"));
        let mut second = app(project("hero"));

        let (one, other) = (first.autosave_path(folder).unwrap(), second.autosave_path(folder).unwrap());

        assert_ne!(one, other, "another instance never writes the same file");
        assert!(name_of(&one).starts_with("hero-") && name_of(&one).ends_with(".tcraft"), "{one:?}");
        assert_eq!(one.parent(), Some(folder));
        assert_eq!(first.autosave_path(folder).unwrap(), one, "the next autosave replaces this project's copy");

        first.session.switch_to(project("hero"));
        assert_ne!(first.autosave_path(folder).unwrap(), one, "a new project of the same name starts its own copy");
    }

    #[test]
    fn renaming_an_unsaved_project_keeps_its_autosave_copy() {
        let folder = Path::new("autosave");
        let mut app = app(project("hero"));
        let copy = app.autosave_path(folder).unwrap();

        for name in ["Knight", "Knight final"] {
            texturecraft_engine::execute(&mut app.session, "project.rename", &serde_json::json!({"name": name})).unwrap();

            assert_eq!(app.autosave_path(folder).unwrap(), copy);
        }

        app.session.switch_to(project("Knight"));

        assert_ne!(app.autosave_path(folder).unwrap(), copy);
    }

    #[test]
    fn a_saved_project_names_its_copy_after_its_file_and_keeps_it_across_restarts() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let copy_of = |saved: &str| {
            let mut app = app(project("hero"));
            app.session.path = Some(saved.to_string());
            app.autosave_path(folder).unwrap()
        };

        let first = copy_of("work/Hero_v1.tcraft");
        let second = copy_of("work/Hero_v2.tcraft");
        let same_name_elsewhere = copy_of("backup/Hero_v1.tcraft");

        assert!(name_of(&first).starts_with("Hero_v1-"), "{first:?}");
        assert_ne!(first, second);
        assert_ne!(first, same_name_elsewhere, "files of one name in two folders keep two copies");
        assert_eq!(copy_of("work/Hero_v1.tcraft"), first, "a later run finds the same copy");
    }

    #[test]
    fn a_saved_project_reuses_its_legacy_name_only_after_a_newer_save() {
        use std::time::{Duration, SystemTime};

        let folder = tempfile::tempdir().unwrap();
        let saved = folder.path().join("hero.tcraft");
        let preferred = folder.path().join(file_name("hero", hash(saved.as_os_str().as_encoded_bytes())));
        let copy_of = || {
            let mut app = app(project("hero"));
            app.session.path = Some(saved.to_str().unwrap().to_owned());
            app.autosave_path(folder.path()).unwrap()
        };
        let moment = SystemTime::now() - Duration::from_secs(3600);
        std::fs::write(&preferred, b"legacy autosave").unwrap();
        std::fs::File::options().write(true).open(&preferred).unwrap().set_modified(moment).unwrap();
        let project_file = std::fs::File::create(&saved).unwrap();

        project_file.set_modified(moment).unwrap();
        let fallback = copy_of();
        assert_ne!(fallback, preferred, "a tie may still hold unsaved work");

        project_file.set_modified(SystemTime::now()).unwrap();
        assert_eq!(copy_of(), preferred, "a later save covers the copy from before origin records");

        // Neither a damaged record nor a fallback name can identify a legacy copy
        std::fs::write(preferred.with_extension("origin.json"), b"damaged").unwrap();
        std::fs::File::create(&fallback).unwrap().set_modified(moment).unwrap();
        let next = copy_of();

        assert_ne!(next, preferred);
        assert_ne!(next, fallback);
    }

    #[test]
    #[cfg(unix)]
    fn a_link_at_the_saved_path_does_not_cover_a_legacy_copy() {
        let folder = tempfile::tempdir().unwrap();
        let saved = folder.path().join("hero.tcraft");
        let preferred = folder.path().join(file_name("hero", hash(saved.as_os_str().as_encoded_bytes())));
        let other = folder.path().join("other.tcraft");
        std::fs::File::create(&preferred).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        std::fs::File::create(&other).unwrap();
        std::os::unix::fs::symlink(&other, &saved).unwrap();
        let mut app = app(project("hero"));
        app.session.path = Some(saved.to_str().unwrap().to_owned());

        let next = app.autosave_path(folder.path()).unwrap();

        assert_ne!(next, preferred, "the newer file at the link target could be a different project");
    }

    #[test]
    fn a_saved_project_leaves_a_copy_with_an_unknown_origin_alone() {
        for origin in ["missing", "damaged", "directory", "unknown"] {
            let folder = tempfile::tempdir().unwrap();
            let saved_app = || {
                let mut app = app(project("hero"));
                app.session.path = Some("work/hero.tcraft".to_owned());
                app
            };
            let preferred = saved_app().autosave_path(folder.path()).unwrap();
            let record = preferred.with_extension("origin.json");
            std::fs::write(&preferred, b"earlier work").unwrap();
            match origin {
                "damaged" => std::fs::write(record, b"invalid JSON").unwrap(),
                "directory" => std::fs::create_dir(record).unwrap(),
                "unknown" => record_origin(&preferred, None, None).unwrap(),
                _ => {}
            }

            let next = saved_app().autosave_path(folder.path()).unwrap();

            assert_ne!(next, preferred, "the {origin} origin cannot identify the archive");
        }
    }

    #[test]
    fn two_running_apps_never_pick_one_copy_for_the_same_project() {
        let folder = tempfile::tempdir().unwrap();
        let saved_app = || {
            let mut app = app(project("hero"));
            app.session.path = Some("work/hero.tcraft".to_string());
            app
        };
        let mut first = saved_app();
        let mut second = saved_app();

        // Neither has written yet, so no record tells them apart
        let one = first.autosave_path(folder.path()).unwrap();
        let other = second.autosave_path(folder.path()).unwrap();
        assert_ne!(one, other);
        assert_eq!(first.autosave_path(folder.path()).unwrap(), one);
        assert_eq!(second.autosave_path(folder.path()).unwrap(), other);

        drop(first);
        assert_eq!(saved_app().autosave_path(folder.path()).unwrap(), one, "the name is free once its app is gone");
    }

    #[test]
    fn a_saved_project_keeps_its_fallback_copy_while_preferred_names_are_held() {
        let folder = tempfile::tempdir().unwrap();
        let saved = absolute(Path::new("work/hero.tcraft"));
        let mut app = app(project("hero"));
        app.session.path = Some(saved.to_str().unwrap().to_owned());
        let claims: Vec<_> = (0..MAX_COPY_NAMES)
            .map(|attempt| {
                let name = file_name("hero", copy_suffix(saved.as_os_str().as_encoded_bytes(), attempt));
                CopyClaim::take(&folder.path().join(name)).unwrap().unwrap()
            })
            .collect();

        let copy = app.autosave_path(folder.path()).unwrap();
        std::fs::write(&copy, b"first autosave").unwrap();
        let next = app.autosave_path(folder.path()).unwrap();

        assert_eq!(next, copy, "the next autosave replaces the previous archive");
        drop(claims);
    }

    #[test]
    fn switching_projects_releases_the_old_claim_after_its_writer_finishes() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = app(project("first"));
        app.session.path = Some("work/first.tcraft".to_owned());
        let mut first_copy = app.autosave_path(folder.path()).unwrap();

        for name in ["second", "third", "fourth"] {
            let writer = app.autosave_claim.as_ref().unwrap().lock.clone();
            app.run("file.close", serde_json::json!({})).unwrap();

            assert!(app.autosave_claim.is_none());
            assert!(CopyClaim::take(&first_copy).unwrap().is_none(), "the writer still owns the name");

            drop(writer);
            assert!(CopyClaim::take(&first_copy).unwrap().is_some(), "the finished writer releases the old name");

            app.session.switch_to(project(name));
            app.session.path = Some(format!("work/{name}.tcraft"));
            first_copy = app.autosave_path(folder.path()).unwrap();
        }
    }

    #[test]
    fn an_unavailable_claim_keeps_the_existing_copy_and_uses_another_name() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = app(project("hero"));
        app.session.path = Some("work/hero.tcraft".to_owned());
        let preferred = app.autosave_path(folder.path()).unwrap();
        app.autosave_claim = None;
        let claim = preferred.with_extension("claim");
        std::fs::remove_file(&claim).unwrap();
        std::fs::create_dir(&claim).unwrap();
        std::fs::write(&preferred, b"previous copy").unwrap();

        let next = app.autosave_path(folder.path()).unwrap();

        assert_ne!(next, preferred);
        assert!(CopyClaim::take(&next).unwrap().is_none(), "the new name is locked");
        assert_eq!(std::fs::read(&preferred).unwrap(), b"previous copy");
    }

    #[test]
    fn an_autosave_never_writes_over_a_copy_an_unfinished_run_left() {
        let folder = tempfile::tempdir().unwrap();
        let saved_app = || {
            let mut app = app(project("hero"));
            app.session.path = Some("work/hero.tcraft".to_string());
            app
        };
        let left = saved_app().autosave_path(folder.path()).unwrap();
        let crashed = SessionMarker::start(folder.path()).unwrap();
        std::fs::write(&left, b"unsaved work").unwrap();
        record_origin(&left, None, Some(crashed.id())).unwrap();
        drop(crashed);

        let mut later = saved_app();
        later.session_marker = Some(SessionMarker::start(folder.path()).unwrap());
        let other = later.autosave_path(folder.path()).unwrap();
        assert_ne!(other, left);

        std::fs::write(&other, b"later work").unwrap();
        record_origin(&other, None, later.session_marker.as_ref().map(SessionMarker::id)).unwrap();
        assert_eq!(later.autosave_path(folder.path()).unwrap(), other, "a run keeps replacing its own copy");

        for marker in SessionMarker::claim_interrupted(folder.path()).unwrap() {
            marker.retire().unwrap();
        }
        assert_eq!(saved_app().autosave_path(folder.path()).unwrap(), left, "the name is free once that run is finished with");
    }

    #[test]
    fn a_saved_projects_newer_copy_survives_the_next_runs_autosave() {
        use std::time::{Duration, SystemTime};

        let folder = tempfile::tempdir().unwrap();
        let saved = folder.path().join("hero.tcraft");
        let saved_file = std::fs::File::create(&saved).unwrap();
        saved_file.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        let saved_app = || {
            let mut app = app(project("hero"));
            app.session.path = Some(saved.to_str().unwrap().to_owned());
            app
        };
        let previous = saved_app().autosave_path(folder.path()).unwrap();
        let finished = SessionMarker::start(folder.path()).unwrap();
        std::fs::write(&previous, b"earlier unsaved work").unwrap();
        record_origin(&previous, Some(&saved), Some(finished.id())).unwrap();
        finished.retire().unwrap();

        let later = saved_app().autosave_path(folder.path()).unwrap();

        assert_ne!(later, previous, "a new autosave preserves the earlier copy");
        std::fs::write(later, b"unrelated later edit").unwrap();
        assert_eq!(std::fs::read(&previous).unwrap(), b"earlier unsaved work");

        saved_file.set_modified(SystemTime::now() + Duration::from_secs(3600)).unwrap();
        assert_eq!(saved_app().autosave_path(folder.path()).unwrap(), previous, "a save of the original covers the earlier copy");
    }

    #[test]
    fn only_a_project_opened_from_a_copy_is_detached_from_its_file() {
        let folder = user_dir(AUTOSAVE_DIR);
        let mut app = app(project("hero"));
        let copy = app.autosave_path(&folder).unwrap();

        // Ordinary files and copies kept elsewhere retain their save paths
        let elsewhere = folder.join("kept").join(name_of(&copy));
        for project_path in [folder.join("hero.tcraft"), folder.join("hero-20240115.tcraft"), elsewhere] {
            let project_path = project_path.display().to_string();
            app.session.path = Some(project_path.clone());

            app.detach_autosave_copy();

            assert_eq!(app.session.path, Some(project_path));
        }

        app.session.path = Some(copy.display().to_string());

        app.detach_autosave_copy();

        assert_eq!(app.session.path, None, "Save asks for a file");
        assert!(app.session.modified, "closing asks to save the recovered work");
    }

    #[test]
    fn suffixes_have_a_fixed_width_and_long_names_are_cut() {
        let narrow = file_name("hero", 1);
        let wide = file_name("hero", u64::MAX);

        assert_eq!(narrow.len(), wide.len(), "every suffix has the same width");
        assert!(file_name(&"a".repeat(500), 1).len() < 200);
    }

    #[test]
    fn generated_copy_names_match_the_copy_pattern() {
        for generated in [file_name("hero", 0x0123_4567_89ab_cdef), file_name("hero-v2", 1), file_name("a", u64::MAX)] {
            assert_eq!(canonical_copy_name(Path::new(&generated)).as_deref(), Some(generated.as_str()), "{generated}");
        }

        let invalid = [
            "hero.tcraft",
            "hero-0123456789abcdef.tcraft",
            "-copy-0123456789abcdef.tcraft",
            "hero-copy-0123456789abcde.tcraft",
            "hero-copy-0123456789abcdef0.tcraft",
            "hero-copy-0123456789abcdeg.tcraft",
            "hero-copy-0123456789abcdef.zip",
        ];
        for name in invalid {
            assert_eq!(canonical_copy_name(Path::new(name)), None, "{name}");
        }
    }

    #[test]
    fn a_copy_from_another_data_folder_detaches_without_chaining_its_name() {
        let old_data = tempfile::tempdir().unwrap();
        let old_autosave = old_data.path().join(AUTOSAVE_DIR);
        std::fs::create_dir(&old_autosave).unwrap();
        let original_suffix = 0x0123_4567_89ab_cdef;
        let old_copy = old_autosave.join(file_name("hero", original_suffix));
        project("hero").save_task(old_copy.to_str().unwrap(), false).run(None).unwrap();
        let mut app = app(project("other"));

        let opened = app.run("file.open", serde_json::json!({"path": old_copy})).unwrap();

        assert_eq!(opened["path"], Value::Null);
        assert_eq!(opened["modified"], true);
        assert_eq!(app.session.path, None, "recovered copy becomes unsaved");
        assert!(app.session.modified, "closing asks to save the recovered work");
        assert_eq!(app.session.doc.project.name, "hero");

        let next = app.autosave_path(&user_dir(AUTOSAVE_DIR)).unwrap();
        let next_name = name_of(&next);

        assert!(next_name.starts_with("hero-copy-"), "{next_name}");
        assert_ne!(next_name, name_of(&old_copy));
        assert_eq!(next_name.matches("-copy-").count(), 1, "{next_name}");
    }

    #[test]
    fn non_copies_and_files_outside_an_autosave_folder_keep_their_paths() {
        let old_root = std::env::temp_dir().join("old");
        let old_autosave = old_root.join(AUTOSAVE_DIR);
        let generated = file_name("hero", 0x0123_4567_89ab_cdef);
        let mut app = app(project("hero"));

        let kept = [
            old_autosave.join("hero.tcraft"),
            old_autosave.join("hero-20240115.tcraft"),
            old_autosave.join("hero-copy-0123456789abcde.tcraft"),
            old_autosave.join("hero-copy-0123456789abcdef0.tcraft"),
            old_autosave.join("hero-copy-0123456789abcdeg.tcraft"),
            old_autosave.join("-copy-0123456789abcdef.tcraft"),
            old_root.join("projects").join(&generated),
            old_autosave.join("kept").join(&generated),
        ];

        for project_path in kept {
            let project_path = project_path.display().to_string();
            app.session.path = Some(project_path.clone());
            app.session.modified = false;

            let detached = app.detach_autosave_copy();

            assert!(detached.is_none(), "{project_path}");
            assert_eq!(app.session.path, Some(project_path));
            assert!(!app.session.modified);
        }
    }
}
