//! Capability-based file access for untrusted automation paths (MCP, `serve`).
//!
//! Roots are trusted launch-time configuration (`--read-root`, `--write-root`); request paths
//! are untrusted, forward-slash relative paths resolved by `cap-std` beneath the held directory
//! handle, so `..`, absolute paths, drive prefixes and symlink or junction escapes all fail.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use serde_json::Value;
use texturecraft_engine::formats::MeshReference;

use crate::{AutomationError, bad};

/// Separate read and write directory capabilities. A missing authority fails closed.
#[derive(Clone, Default)]
pub struct AuthorizedWorkspace {
    read: Option<Arc<Dir>>,
    write: Option<Arc<Dir>>,
    /// The roots as given, for the `agent_folders` answer.
    read_path: Option<PathBuf>,
    write_path: Option<PathBuf>,
    /// A folder nothing may be read or written in, resolved ([`resolved`]).
    guard: Option<PathBuf>,
}

impl AuthorizedWorkspace {
    pub fn new(read_root: Option<&Path>, write_root: Option<&Path>) -> Result<Self, AutomationError> {
        Ok(Self {
            read: open_root(read_root, "read")?,
            write: open_root(write_root, "write")?,
            read_path: read_root.map(Path::to_path_buf),
            write_path: write_root.map(Path::to_path_buf),
            guard: None,
        })
    }

    /// The read root, as given.
    pub fn read_folder(&self) -> Option<&Path> {
        self.read_path.as_deref()
    }

    /// The write root, as given.
    pub fn write_folder(&self) -> Option<&Path> {
        self.write_path.as_deref()
    }

    /// The same roots with nothing read or written in `dir` or below it (an app's settings folder,
    /// with its agent token, which a root chosen wide may hold). A root inside `dir` can't be used.
    pub fn denying_access_in(mut self, dir: &Path) -> Self {
        self.guard = Some(resolved(dir));
        self
    }

    /// Refuses `rel` (already validated) below `root` when it lies in the guarded folder. The path
    /// is resolved as the file system will open it, so another letter case on a case-insensitive
    /// volume, or a link on the way, names the guarded folder too.
    fn check_guard(&self, root: Option<&Path>, rel: &Path, path: &str) -> Result<(), AutomationError> {
        match (&self.guard, root) {
            (Some(denied), Some(root)) if is_within(&resolved(&root.join(rel)), denied) => {
                Err(bad(format!("`{path}` is in the app's settings folder, which agents can't open or write to")))
            }
            _ => Ok(()),
        }
    }

    /// [`Self::check_guard`] for a write: the folder that receives the entry counts too, since a
    /// write replaces the entry itself, a link in the guarded folder included, wherever it points.
    fn check_write_guard(&self, rel: &Path, path: &str) -> Result<(), AutomationError> {
        self.check_guard(self.write_path.as_deref(), rel, path)?;
        self.check_guard(self.write_path.as_deref(), rel.parent().unwrap_or(Path::new("")), path)
    }

    /// Read one regular file below the read root, whole: the file is what the caller opens (a mesh,
    /// a project, an image), so no share of RAM bounds it; memory the system cannot give is an error.
    pub fn read(&self, path: &str) -> Result<Vec<u8>, AutomationError> {
        let rel = relative_path(path)?;
        let root = self.read.as_ref().ok_or_else(|| denied("read"))?;
        self.check_guard(self.read_path.as_deref(), &rel, path)?;
        let file = root.open(&rel).map_err(|e| file_error("read", path, e))?;
        let meta = file.metadata().map_err(|e| file_error("read", path, e))?;
        if !meta.is_file() {
            return Err(bad(format!("not a regular file: `{path}`")));
        }

        read_file(file, meta.len(), path)
    }

    /// File `rel` a mesh in folder `dir` (below the read root, `.` for the root itself) references:
    /// the folder is opened first and the file resolved beneath it, so a link that leaves the
    /// mesh's folder is Outside, even when it stays inside the read root.
    pub fn read_reference(&self, dir: &str, rel: &str) -> MeshReference {
        self.read_reference_within(dir, rel, u64::MAX).unwrap_or_else(|error| MeshReference::Failed(error.to_string()))
    }

    /// Refuse a reference that cannot fit before reserving storage for its contents.
    pub(crate) fn read_reference_within(&self, dir: &str, rel: &str, limit: u64) -> texturecraft_formats::Result<MeshReference> {
        let Some(root) = self.read.as_ref() else { return Ok(MeshReference::Missing) };
        let folder = if dir == "." { root.try_clone().ok() } else { relative_path(dir).ok().and_then(|dir| root.open_dir(dir).ok()) };
        let Some(folder) = folder else { return Ok(MeshReference::Missing) };
        let Ok(rel) = relative_path(rel) else { return Ok(MeshReference::Outside) };

        let reference = Path::new(dir).join(&rel);
        if self.check_guard(self.read_path.as_deref(), &reference, &reference.to_string_lossy()).is_err() {
            return Ok(MeshReference::Outside);
        }

        let file = match folder.open(&rel) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(MeshReference::Outside),
            Err(_) => return Ok(MeshReference::Missing),
        };

        Ok(match file.metadata() {
            Ok(meta) if meta.is_file() && meta.len() > limit => {
                return Err(texturecraft_formats::FormatError::TooLarge(format!("{} exceeds the remaining Max RAM for file work allowance", rel.display())));
            }

            Ok(meta) if meta.is_file() => {
                read_file(file, meta.len(), &rel.display().to_string()).map_or_else(|error| MeshReference::Failed(error.to_string()), MeshReference::Read)
            }
            _ => MeshReference::Missing,
        })
    }

    /// Create or replace one file below the write root: a temporary file beside the target,
    /// synced and renamed over it. The parent directory must exist.
    pub fn write(&self, path: &str, bytes: &[u8]) -> Result<(), AutomationError> {
        let rel = relative_path(path)?;
        let root = self.write.as_ref().ok_or_else(|| denied("write"))?;
        self.check_write_guard(&rel, path)?;
        let leaf = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = rel.with_file_name(format!(".{leaf}.{}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let res = root
            .open_with(&tmp, &options)
            .and_then(|mut f| {
                f.write_all(bytes)?;
                f.sync_all()
            })
            .and_then(|()| root.rename(&tmp, root, &rel));
        if let Err(e) = res {
            let _ = root.remove_file(&tmp);
            return Err(file_error("write", path, e));
        }

        Ok(())
    }

    /// Create a directory (and its parents) below the write root.
    pub fn create_dir_all(&self, path: &str) -> Result<(), AutomationError> {
        let rel = relative_path(path)?;
        let root = self.write.as_ref().ok_or_else(|| denied("write"))?;
        self.check_write_guard(&rel, path)?;
        root.create_dir_all(&rel).map_err(|e| file_error("create", path, e))
    }

    pub(crate) fn open_export_dir(&self, path: &str) -> Result<Dir, AutomationError> {
        let root = self.write.as_ref().ok_or_else(|| denied("write"))?;
        if path == "." {
            self.check_guard(self.write_path.as_deref(), Path::new(""), path)?;
            return root.try_clone().map_err(|error| file_error("open", path, error));
        }

        self.create_dir_all(path)?;
        root.open_dir(relative_path(path)?).map_err(|error| file_error("open", path, error))
    }

    pub(crate) fn check_export_target(&self, path: &str) -> Result<(), AutomationError> {
        self.check_write_guard(&relative_path(path)?, path)
    }
}

fn open_root(path: Option<&Path>, authority: &str) -> Result<Option<Arc<Dir>>, AutomationError> {
    let Some(path) = path else { return Ok(None) };
    if path.as_os_str().is_empty() {
        return Err(bad(format!("the automation {authority} root is empty")));
    }

    let dir =
        Dir::open_ambient_dir(path, ambient_authority()).map_err(|e| AutomationError::Io(format!("cannot open {authority} root `{}`: {e}", path.display())))?;
    Ok(Some(Arc::new(dir)))
}

/// Validate an untrusted path before any I/O (cap-std then confines resolution to the root).
pub fn relative_path(raw: &str) -> Result<PathBuf, AutomationError> {
    let reject = |why: &str| bad(format!("path rejected ({why}): `{raw}`; use a forward-slash path relative to the workspace root"));
    if raw.is_empty() {
        return Err(reject("empty"));
    }

    if raw.contains('\\') {
        return Err(reject("backslash"));
    }

    if raw.starts_with('/') {
        return Err(reject("absolute"));
    }

    if raw.contains(':') {
        return Err(reject("drive, scheme or stream prefix"));
    }

    for c in raw.split('/') {
        if c.is_empty() || c == "." || c == ".." {
            return Err(reject("empty, `.` or `..` component"));
        }

        if c.ends_with(['.', ' ']) || c.chars().any(char::is_control) {
            return Err(reject("component ends in a dot or space, or has control characters"));
        }

        let stem = c.split('.').next().unwrap_or(c).to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|ch: char| ch.is_ascii_digit()));
        if device {
            return Err(reject("reserved device name"));
        }
    }
    Ok(PathBuf::from(raw))
}

fn denied(authority: &str) -> AutomationError {
    bad(format!("file access is not granted: no {authority} root (start the server with --{authority}-root <dir>)"))
}

fn file_error(op: &str, path: &str, e: std::io::Error) -> AutomationError {
    AutomationError::Io(format!("{op} `{path}` failed: {e}"))
}

/// Host keys a command reads or writes a file through, at the top level or in each `files` entry
const HOST_PATH_KEYS: [&str; 2] = ["path", "dir"];

/// Refuses engine commands that would reach host paths around the workspace roots, so clients use the workspace tools
pub fn authorize_command(id: &str, params: &Value) -> Result<(), AutomationError> {
    // The Resources Updater reads the files a project names, which may lie outside the read root
    if matches!(id, "resource.status" | "resource.update" | "resource.relink") {
        return Err(bad(format!(
            "`{id}` reads the image files the project names on this machine, so it is disabled for automation; re-import changed files with resource_import"
        )));
    }

    // Without `dir` they use the window's own autosave folder, whose paths and saved projects lie outside the roots
    if matches!(id, "project.autosaves" | "project.autosave.discard") {
        return Err(bad(format!("`{id}` reads the autosave folder of this machine, so it is disabled for automation")));
    }

    let has_path = names_host_path(params) || params.get("files").and_then(Value::as_array).is_some_and(|files| files.iter().any(names_host_path));

    // `file.save` is refused even without a path: a headless session's path is workspace-relative, not a host path
    let allowed = match id {
        "file.close" | "file.removeUnused" => true,
        "file.reimportMesh" => !has_path,
        _ => !id.starts_with("file.") && !has_path,
    };
    if allowed {
        Ok(())
    } else {
        Err(bad(format!(
            "`{id}` with host paths is disabled for automation; use project_open, project_save, mesh_import, resource_import, material_save, material_load or textures_export"
        )))
    }
}

/// `path` as the file system resolves it: its deepest existing folder canonical (the letter case on
/// disk, links followed), the components below that as given.
fn resolved(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(mut found) = std::fs::canonicalize(existing) {
            found.extend(rest.iter().rev());
            return found;
        }

        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Whether `path` lies in `folder` (both [`resolved`]). Windows and macOS volumes usually ignore
/// letter case, so there the names below the existing part compare without it.
fn is_within(path: &Path, folder: &Path) -> bool {
    let mut parts = path.components();
    folder.components().all(|want| {
        parts.next().is_some_and(
            |got| {
                if cfg!(any(windows, target_os = "macos")) { got.as_os_str().eq_ignore_ascii_case(want.as_os_str()) } else { got == want }
            },
        )
    })
}

/// Whether `params` names a host path or folder at its own top level
fn names_host_path(params: &Value) -> bool {
    HOST_PATH_KEYS.iter().any(|key| params.get(key).is_some_and(|value| !value.is_null()))
}

/// All of `file`'s `len` bytes; memory the system cannot give is an error, not an abort
pub(crate) fn read_file(file: impl Read, len: u64, path: &str) -> Result<Vec<u8>, AutomationError> {
    // A file that grows or shrinks during the read is an error, never part of it
    texturecraft_engine::formats::read_whole(file, len, Path::new(path)).map_err(|e| match e {
        texturecraft_engine::formats::FormatError::Io(e) => AutomationError::Io(format!("cannot read {path}: {e}")),
        e => bad(e.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roots(name: &str) -> (PathBuf, PathBuf, AuthorizedWorkspace) {
        let base = std::env::temp_dir().join(format!("tc-ws-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (inside, outside) = (base.join("inside"), base.join("outside"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let ws = AuthorizedWorkspace::new(Some(&inside), Some(&inside)).unwrap();
        (inside, outside, ws)
    }

    /// A file that grows while it is read is an error, not the part read so far
    #[test]
    fn a_file_that_grows_while_it_is_read_is_an_error() {
        let error = read_file(&b"pixels and more"[..], 6, "map.png").unwrap_err();

        assert!(error.to_string().contains("changed while it was read"), "{error}");
    }

    #[test]
    fn reads_and_writes_stay_in_the_root() {
        let (inside, _, ws) = roots("valid");
        std::fs::write(inside.join("a.txt"), b"canary").unwrap();
        assert_eq!(ws.read("a.txt").unwrap(), b"canary");
        ws.create_dir_all("out/deep").unwrap();
        ws.write("out/deep/b.txt", b"one").unwrap();
        ws.write("out/deep/b.txt", b"two").unwrap();
        assert_eq!(std::fs::read(inside.join("out/deep/b.txt")).unwrap(), b"two");
        let leftovers = std::fs::read_dir(inside.join("out/deep")).unwrap().count();
        assert_eq!(leftovers, 1, "no temporary files left behind");
        assert!(ws.write("missing/c.txt", b"x").is_err(), "parent must exist");
    }

    #[test]
    fn escapes_and_malformed_paths_are_rejected() {
        let (_, outside, ws) = roots("reject");
        let abs = outside.join("x.txt").display().to_string();
        for p in ["", "/abs", "../x", "a/../../x", "a\\b", "C:/x", "a//b", "./a", "a:b", "NUL", "con.txt", "x/COM1.log", "dot.", abs.as_str()] {
            assert!(ws.read(p).is_err(), "read accepted {p:?}");
            assert!(ws.write(p, b"x").is_err(), "write accepted {p:?}");
            assert!(ws.create_dir_all(p).is_err(), "mkdir accepted {p:?}");
        }
    }

    #[test]
    fn authorities_are_separate_and_fail_closed() {
        let (inside, _, _) = roots("separate");
        std::fs::write(inside.join("r.txt"), b"r").unwrap();
        let ro = AuthorizedWorkspace::new(Some(&inside), None).unwrap();
        assert!(ro.read("r.txt").is_ok());
        assert!(ro.write("w.txt", b"x").is_err());
        let none = AuthorizedWorkspace::default();
        assert!(none.read("r.txt").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected() {
        let (inside, outside, ws) = roots("symlink");
        std::fs::write(outside.join("secret.txt"), b"s").unwrap();
        std::os::unix::fs::symlink(&outside, inside.join("link")).unwrap();
        assert!(ws.read("link/secret.txt").is_err());
        assert!(ws.write("link/new.txt", b"x").is_err());
        assert!(!outside.join("new.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn junction_escape_is_rejected() {
        let (inside, outside, ws) = roots("junction");
        std::fs::write(outside.join("secret.txt"), b"s").unwrap();
        let link = inside.join("junction");
        let made = std::process::Command::new("cmd.exe").args(["/D", "/C", "mklink", "/J"]).arg(&link).arg(&outside).output();
        if !made.is_ok_and(|o| o.status.success()) {
            eprintln!("skipping: cannot create a junction");
            return;
        }

        assert!(ws.read("junction/secret.txt").is_err());
        assert!(ws.write("junction/new.txt", b"x").is_err());
        assert!(!outside.join("new.txt").exists());
        let _ = std::fs::remove_dir(link);
    }

    #[test]
    fn path_commands_are_denied() {
        for id in ["file.open", "file.new", "file.save", "file.saveAs", "file.saveCopy", "file.exportTextures"] {
            assert!(authorize_command(id, &json!({})).is_err(), "{id}");
        }
        for id in ["resource.import", "material.save", "material.load", "mask.smart.create", "mask.smart.apply", "anything.new"] {
            assert!(authorize_command(id, &json!({"path": "/etc/x"})).is_err(), "{id}");
            assert!(authorize_command(id, &json!({"dir": "/etc"})).is_err(), "{id}");
        }
        assert!(authorize_command("file.reimportMesh", &json!({"path": "/etc/x.obj"})).is_err());
        assert!(authorize_command("file.reimportMesh", &json!({})).is_ok());
        assert!(authorize_command("file.close", &json!({})).is_ok());
        for id in ["resource.status", "resource.update", "resource.relink"] {
            let error = authorize_command(id, &json!({})).unwrap_err().to_string();
            assert!(error.contains("reads the image files"), "{id}: {error}");
        }
        assert!(authorize_command("layer.add.fill", &json!({"color": "#ff0000", "path": null})).is_ok());
    }

    #[test]
    fn the_autosave_folder_is_denied_even_without_a_dir() {
        assert!(authorize_command("project.autosaves", &json!({})).is_err());
        assert!(authorize_command("project.autosave.discard", &json!({"path": "copy.tcraft"})).is_err());
    }

    #[test]
    fn nested_file_paths_are_denied() {
        let outside_file = json!({"files": [{"path": "/etc/x_ao.png", "map": "ao"}]});
        assert!(authorize_command("textureSet.meshMap.import", &outside_file).is_err());

        let one_of_many = json!({"files": [{"map": "ao"}, {"path": "/etc/x_ao.png"}]});
        assert!(authorize_command("textureSet.meshMap.import", &one_of_many).is_err());

        let no_paths = json!({"files": [{"map": "ao"}, {"path": null}]});
        assert!(authorize_command("textureSet.meshMap.import", &no_paths).is_ok());
    }

    /// Every registry command documenting a host path must be classified (fails when a new
    /// path-taking command is added without an automation policy).
    #[test]
    fn registry_path_params_are_classified() {
        let probe = json!({"path": "/outside/probe", "dir": "/outside", "mesh": "/outside/m.obj"});
        let open: Vec<&str> = texturecraft_engine::command_specs()
            .iter()
            .filter(|c| c.params.contains("path") || c.params.contains("{dir"))
            .filter(|c| authorize_command(c.id, &probe).is_ok())
            .map(|c| c.id)
            .collect();
        assert!(open.is_empty(), "path-taking commands need an automation policy: {open:?}");
    }
}
