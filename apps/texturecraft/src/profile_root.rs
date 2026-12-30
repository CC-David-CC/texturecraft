//! App-owned nightly profile specification backed by `craft-nightly`.
//!
//! A Nightly profile holds *all* of its user state: eframe's `app.ron`/`ui.json`, the error log,
//! session logs, autosave copies, smart materials, layouts, templates, brush and export presets.
//! `craft-nightly` enforces the security fence, symlink/hardlink checks, `0o700` hardening, and
//! writability probe using the TextureCraft-specific boundaries declared here.

use std::ffi::OsString;
use std::path::PathBuf;

use craft::nightly::AppProfileSpec;

/// Canonical lowercase app identifier used for the default nightly profile path.
pub const APP_ID: &str = "texturecraft";
/// Human-readable application name and stable folder name.
const BRAND: &str = "TextureCraft";
/// eframe lowercases its folder name on Linux (`file_storage.rs`), so Stable's real settings folder
/// is `$XDG_DATA_HOME/texturecraft`, not the capitalised `TextureCraft` the app is called.
const LINUX_STORAGE_BRAND: &str = "texturecraft";
/// The bundle identifier of the stable package (macOS library folders, the Linux Flatpak).
const STABLE_ID: &str = "ai.storyteller.texturecraft";
/// The package id of the Nightly Flatpak bundle (`packaging/linux/flatpak-bundle.sh`).
const NIGHTLY_ID: &str = "ai.storyteller.texturecraft.nightly";

/// Known folder-only entries directly inside a Nightly profile.
const PROFILE_FOLDERS: &[&str] = &["autosave", "logs", "cache", "library", "layouts", "templates", "brushes", "export", "export-presets", "Samples"];

/// Build TextureCraft's `craft::nightly::AppProfileSpec` from the current process environment.
pub fn spec() -> AppProfileSpec {
    spec_with_env(|key| std::env::var_os(key))
}

/// Build TextureCraft's `craft::nightly::AppProfileSpec` using a custom environment lookup.
pub fn spec_with_env(env: impl Fn(&str) -> Option<OsString>) -> AppProfileSpec {
    AppProfileSpec {
        app_id: APP_ID,
        display_name: BRAND,
        stable_dir_names: &[BRAND, LINUX_STORAGE_BRAND],
        stable_package_id: STABLE_ID,
        nightly_package_id: NIGHTLY_ID,
        profile_root_env: None,
        forbidden_env_vars: &[],
        portable_markers: &[],
        folder_only_entries: PROFILE_FOLDERS,
        extra_forbidden_roots: extra_forbidden_roots(&env),
    }
}

fn non_empty_abs_env(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<PathBuf> {
    let value = env(key).filter(|v| !v.is_empty())?;
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

/// Platform-specific stable data and install roots beyond the OS config/data/cache dirs that
/// `craft-nightly` already fences from `stable_dir_names` and `stable_package_id`.
fn extra_forbidden_roots(env: &impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut roots = Vec::new();

    // The user's own Documents folder is Stable's default data folder on every platform; a profile
    // there would share autosaves, smart materials and presets with it.
    #[cfg(target_os = "windows")]
    if let Some(home) = non_empty_abs_env(env, "USERPROFILE") {
        roots.push(home.join("Documents").join(BRAND));
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(home) = non_empty_abs_env(env, "HOME") {
        roots.push(home.join("Documents").join(BRAND));
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local) = non_empty_abs_env(env, "LOCALAPPDATA") {
            roots.push(local.join("Programs").join("ArtCraft").join(BRAND));
        }
        for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = non_empty_abs_env(env, key) {
                roots.push(base.join(BRAND));
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        roots.extend(["/usr/bin/texturecraft", "/usr/local/bin/texturecraft", "/opt/texturecraft"].map(PathBuf::from));
        if let Some(home) = non_empty_abs_env(env, "HOME") {
            roots.push(home.join(format!(".var/app/{STABLE_ID}")));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = non_empty_abs_env(env, "HOME") {
            let library = home.join("Library");
            roots.push(library.join("Preferences").join(format!("{STABLE_ID}.plist")));
            roots.push(library.join("Saved Application State").join(format!("{STABLE_ID}.savedState")));
            roots.push(home.join("Applications").join(format!("{BRAND}.app")));
        }
        roots.push(PathBuf::from("/Applications").join(format!("{BRAND}.app")));
    }

    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::nightly::{ProfileError, validate_and_prepare_root};
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let base = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
            let path = loop {
                let candidate = base.join(format!("texturecraft-profile-spec-{label}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => break candidate,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("cannot create owned fixture: {error}"),
                }
            };
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn spec_declares_texturecraft_ids_folders_and_extra_forbidden_roots() {
        let tmp = TempDir::new("spec");
        let home = tmp.path().join("home");
        let mut env = BTreeMap::new();
        env.insert("HOME", home.clone().into_os_string());
        env.insert("USERPROFILE", home.clone().into_os_string());
        env.insert("LOCALAPPDATA", tmp.path().join("local").into_os_string());
        env.insert("ProgramFiles", tmp.path().join("Program Files").into_os_string());

        let spec = spec_with_env(|key| env.get(key).cloned());
        assert_eq!(spec.app_id, "texturecraft");
        assert_eq!(spec.display_name, "TextureCraft");
        assert_eq!(spec.stable_dir_names, &["TextureCraft", "texturecraft"]);
        assert_eq!(spec.stable_package_id, "ai.storyteller.texturecraft");
        assert_eq!(spec.nightly_package_id, "ai.storyteller.texturecraft.nightly");
        assert_eq!(spec.profile_root_env, None);
        assert!(spec.forbidden_env_vars.is_empty());
        assert!(spec.portable_markers.is_empty());
        assert_eq!(spec.folder_only_entries, PROFILE_FOLDERS);
        assert!(spec.extra_forbidden_roots.contains(&home.join("Documents").join(BRAND)));

        #[cfg(target_os = "linux")]
        {
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from("/usr/bin/texturecraft")));
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from("/opt/texturecraft")));
            assert!(spec.extra_forbidden_roots.contains(&home.join(format!(".var/app/{STABLE_ID}"))));
        }
        #[cfg(target_os = "macos")]
        {
            assert!(spec.extra_forbidden_roots.contains(&home.join(format!("Library/Preferences/{STABLE_ID}.plist"))));
            assert!(spec.extra_forbidden_roots.contains(&home.join(format!("Library/Saved Application State/{STABLE_ID}.savedState"))));
            assert!(spec.extra_forbidden_roots.contains(&home.join(format!("Applications/{BRAND}.app"))));
            assert!(spec.extra_forbidden_roots.contains(&PathBuf::from(format!("/Applications/{BRAND}.app"))));
        }
        #[cfg(target_os = "windows")]
        {
            assert!(spec.extra_forbidden_roots.contains(&tmp.path().join("local/Programs/ArtCraft").join(BRAND)));
            assert!(spec.extra_forbidden_roots.contains(&tmp.path().join("Program Files").join(BRAND)));
        }
    }

    #[test]
    fn nightly_profile_reopens_and_enforces_folder_only_entries() {
        let tmp = TempDir::new("reopen");
        let private = tmp.path().join("nightly-profile");
        let spec = spec_with_env(|_| None);

        let canonical = validate_and_prepare_root(&private, &spec).expect("fresh private profile");
        assert_eq!(canonical, private);
        for name in ["app.ron", "ui.json", "errors.log", "nightly-session.lock", "nightly-session.json"] {
            std::fs::write(private.join(name), b"saved profile data").unwrap();
        }
        for name in PROFILE_FOLDERS {
            std::fs::create_dir(private.join(name)).unwrap();
        }

        assert_eq!(validate_and_prepare_root(&private, &spec).expect("reopen populated profile"), private);
        for name in ["app.ron", "ui.json", "errors.log", "nightly-session.lock", "nightly-session.json"] {
            assert_eq!(std::fs::read(private.join(name)).unwrap(), b"saved profile data", "{name} remains intact after reopen");
        }

        for name in PROFILE_FOLDERS {
            let path = private.join(name);
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, b"not a directory").unwrap();
            assert!(matches!(validate_and_prepare_root(&private, &spec), Err(ProfileError::ExpectedDirectoryEntry(_))), "{name} must stay a directory");
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
    }

    #[test]
    fn documents_data_folder_is_refused() {
        let tmp = TempDir::new("documents");
        let home = tmp.path().join("home");
        let documents_stable = home.join("Documents").join(BRAND);
        let spec = spec_with_env(|key| matches!(key, "HOME" | "USERPROFILE").then(|| home.clone().into_os_string()));

        assert!(matches!(validate_and_prepare_root(&documents_stable, &spec), Err(ProfileError::ForbiddenRootOverlap { .. })));
        assert!(matches!(validate_and_prepare_root(&documents_stable.join("nested"), &spec), Err(ProfileError::ForbiddenRootOverlap { .. })));
    }
}
