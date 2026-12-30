//! Meshes that keep part of their data in other files: a `.gltf`'s buffers and images, a loose
//! USD layer's textures, an FBX's texture files. [`self_contained_mesh`] folds those files in, so a project stores the
//! mesh as one file and imports it again from its bytes alone.

use base64::Engine as _;
use serde_json::Value;

use crate::{FormatError, Result, malformed};

/// A mesh file ready to import from its bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshFile {
    /// The name to import it by: the original, or `.usdz` for a loose USD layer packaged with its
    /// textures.
    pub name: String,
    pub bytes: Vec<u8>,
    /// Referenced files that could not be read, as messages for the log.
    pub warnings: Vec<String>,
}

mod mesh_reference;
pub use mesh_reference::MeshReference;

/// `bytes` of mesh `name` with the files it references folded in: a `.gltf`'s external buffers
/// and images become data URIs, a `.usd`/`.usda`/`.usdc` layer whose materials use texture files
/// becomes a `.usdz` package holding them, and an FBX whose base color textures are files becomes
/// a package of it and them (still named `.fbx`). `read` gets a referenced file by its path below
/// the mesh's folder (`/`-separated); files outside that folder (absolute paths, URLs, `..` above
/// it) are not read. Other formats, and meshes that reference nothing, come back unchanged.
pub fn self_contained_mesh(name: &str, bytes: Vec<u8>, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<MeshFile> {
    self_contained_mesh_confined(name, bytes, &mut |path| read(path).map_or(MeshReference::Missing, MeshReference::Read))
}

/// [`self_contained_mesh`] with a reader that also says when a reference leads outside the
/// mesh's folder (a link out of it): such a file, like an absolute path or one above the folder,
/// is not read, and its warning says it is outside the folder.
pub fn self_contained_mesh_confined(name: &str, bytes: Vec<u8>, read: &mut dyn FnMut(&str) -> MeshReference) -> Result<MeshFile> {
    self_contained_mesh_bounded(name, bytes, &mut |path, _| Ok(read(path)))
}

/// Package a mesh with a reader that checks the remaining raw byte allowance before allocation.
pub fn self_contained_mesh_bounded(name: &str, bytes: Vec<u8>, read: &mut dyn FnMut(&str, u64) -> Result<MeshReference>) -> Result<MeshFile> {
    let outside = std::cell::RefCell::new(Vec::<String>::new());

    // The paths that could not be read and why
    let failed = std::cell::RefCell::new(Vec::<(String, String)>::new());
    let mut read = |path: &str, limit: u64| -> Result<Option<Vec<u8>>> {
        Ok(match read(path, limit)? {
            MeshReference::Read(bytes) => Some(bytes),
            MeshReference::Missing => None,
            MeshReference::Failed(cause) => {
                failed.borrow_mut().push((path.to_string(), cause));
                None
            }
            MeshReference::Outside => {
                outside.borrow_mut().push(path.to_string());
                None
            }
        })
    };
    let message = |asset: &str| {
        let Some(path) = below(asset) else { return format!("{name}: {asset} is outside the mesh's folder and was not read") };
        if let Some((_, cause)) = failed.borrow().iter().find(|(failed_path, _)| *failed_path == path) {
            return format!("{name}: {asset} could not be read: {cause}");
        }

        if outside.borrow().contains(&path) {
            format!("{name}: {asset} is outside the mesh's folder and was not read")
        } else {
            format!("{name}: {asset} was not found next to the mesh")
        }
    };
    let mut warnings = Vec::new();
    let mut found = |asset: &str, limit: u64| -> Result<Option<Vec<u8>>> {
        let data = match below(asset) {
            Some(path) => read(&path, limit)?,
            None => None,
        };
        if data.is_none() {
            let warning = message(asset);
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }

        Ok(data)
    };

    let (name, bytes) = match super::extension(name).as_str() {
        "gltf" => (name.to_string(), inline_gltf_within(bytes, &mut found, file_work_budget())?),
        "fbx" => {
            let mut failure = None;
            let (package, missing) = super::fbx::package(name, &bytes, &mut |asset| {
                below(asset).and_then(|path| {
                    read(&path, u64::MAX).unwrap_or_else(|error| {
                        failure = Some(error);
                        None
                    })
                })
            })?;
            if let Some(error) = failure {
                return Err(error);
            }

            warnings.extend(missing.iter().map(|asset| message(asset)));
            (name.to_string(), package.unwrap_or(bytes))
        }
        "usd" | "usda" | "usdc" => {
            let mut failure = None;
            let package = super::usd::package(name, &bytes, &mut |asset| {
                found(asset, u64::MAX).unwrap_or_else(|error| {
                    failure = Some(error);
                    None
                })
            })?;
            if let Some(error) = failure {
                return Err(error);
            }

            match package {
                Some(usdz) => (std::path::Path::new(name).with_extension("usdz").to_string_lossy().into_owned(), usdz),
                None => (name.to_string(), bytes),
            }
        }
        _ => (name.to_string(), bytes),
    };

    Ok(MeshFile { name, bytes, warnings })
}

/// Read mesh file `path` with the files it references from its folder (see
/// [`self_contained_mesh`]). A referenced file is used only
/// when, after symbolic links and junctions are followed, it is still inside the mesh's folder;
/// one that leads outside is not read (a warning says so), while links that stay inside the
/// folder work. Hard links cannot be told apart by path (see `MeshFolder::read`).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_mesh_file(path: &std::path::Path) -> Result<MeshFile> {
    let bytes = crate::read_capped(path, u64::MAX)?;
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new(""));
    let folder = MeshFolder::open(dir);
    self_contained_mesh_bounded(&path.to_string_lossy(), bytes, &mut |rel, limit| {
        folder.as_ref().map_or(Ok(MeshReference::Missing), |folder| folder.read(rel, limit))
    })
}

/// `rel` (a path below the mesh folder `dir`, as [`self_contained_mesh`] asks for it) read only
/// when it stays inside that folder (see [`read_mesh_file`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_mesh_reference(dir: &std::path::Path, rel: &str) -> MeshReference {
    read_mesh_reference_within(dir, rel, u64::MAX).unwrap_or_else(|error| MeshReference::Failed(error.to_string()))
}

/// Read a mesh reference only if its opened file fits the remaining raw byte allowance.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_mesh_reference_within(dir: &std::path::Path, rel: &str, limit: u64) -> Result<MeshReference> {
    MeshFolder::open(dir).map_or(Ok(MeshReference::Missing), |folder| folder.read(rel, limit))
}

#[cfg(not(target_arch = "wasm32"))]
mod mesh_folder;
#[cfg(not(target_arch = "wasm32"))]
use mesh_folder::MeshFolder;

/// [`MeshFolder::read`] on `dir`, for tests
#[cfg(all(test, not(target_arch = "wasm32")))]
fn read_inside(dir: &std::path::Path, rel: &str) -> MeshReference {
    read_mesh_reference(dir, rel)
}

/// `asset` as a path below the mesh's folder (`/`-separated, `.` and `..` resolved), or None when
/// it is absolute, has a URL scheme or drive letter, or leaves the folder.
pub(crate) fn below(asset: &str) -> Option<String> {
    let s = asset.replace('\\', "/");
    if s.starts_with('/') || s.contains(':') {
        return None;
    }

    let mut parts = Vec::new();
    for c in s.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The "Max RAM for file work" share of available memory; the browser has no memory reading, so
/// rely on fallible reservations there
pub(super) fn file_work_budget() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::configured_ram_budget()
    }
    #[cfg(target_arch = "wasm32")]
    {
        u64::MAX
    }
}

/// Inline external glTF buffers and images within their payload allowance. JSON structure,
/// escaping and parser bookkeeping are separate from the source and base64 payload estimate.
fn inline_gltf_within(mut bytes: Vec<u8>, found: &mut impl FnMut(&str, u64) -> Result<Option<Vec<u8>>>, budget_bytes: u64) -> Result<Vec<u8>> {
    let mut doc: Value = serde_json::from_slice(&bytes).map_err(|e| malformed("glTF", e))?;
    let mut changed = false;
    let mut inlined_bytes: u64 = 0;
    let mut uri_growth = 0usize;
    for key in ["buffers", "images"] {
        let Some(items) = doc.get_mut(key).and_then(Value::as_array_mut) else { continue };
        for item in items {
            let Some(uri) = item.get("uri").and_then(Value::as_str) else { continue };
            if uri.starts_with("data:") {
                continue;
            }

            let path = super::gltf::percent_decode(uri).ok_or_else(|| malformed("glTF", format!("URI \"{uri}\" is not valid UTF-8")))?;

            let mime = match item.get("mimeType").and_then(Value::as_str) {
                Some(mime) => mime,
                None if key == "buffers" => "application/octet-stream",
                None => image_mime(&path),
            };

            const URI_MARKERS: [&str; 2] = ["data:", ";base64,"];
            let prefix_bytes = (URI_MARKERS[0].len() + URI_MARKERS[1].len() + mime.len()) as u64;

            // The base64 is at least as large as its source and coexists with its serialized copy
            let encoded_room = (budget_bytes / 2).saturating_sub(inlined_bytes).saturating_sub(prefix_bytes);
            let raw_limit = encoded_room / 4 * 3;
            let Some(data) = found(&path, raw_limit)? else { continue };

            let encoded_bytes = (data.len() as u64).div_ceil(3).saturating_mul(4);
            let uri_bytes = prefix_bytes.saturating_add(encoded_bytes);
            inlined_bytes = inlined_bytes.saturating_add(uri_bytes);
            if data.len() as u64 > raw_limit || inlined_bytes > budget_bytes / 2 {
                return Err(FormatError::TooLarge(format!(
                    "the files this glTF references need more than {budget_bytes} bytes once embedded (Max RAM for file work in the settings)"
                )));
            }

            let mut data_uri = String::new();
            let uri_len = usize::try_from(uri_bytes).map_err(|error| FormatError::TooLarge(error.to_string()))?;
            data_uri.try_reserve_exact(uri_len).map_err(|error| FormatError::TooLarge(error.to_string()))?;
            data_uri.push_str(URI_MARKERS[0]);
            data_uri.push_str(mime);
            data_uri.push_str(URI_MARKERS[1]);
            base64::engine::general_purpose::STANDARD.encode_string(&data, &mut data_uri);

            uri_growth = uri_growth.saturating_add(data_uri.len().saturating_sub(uri.len()));
            item["uri"] = Value::String(data_uri);
            changed = true;
        }
    }
    if !changed {
        return Ok(bytes);
    }

    // Reuse the input allocation for the document with its expanded URIs
    bytes.try_reserve_exact(uri_growth).map_err(|error| FormatError::TooLarge(error.to_string()))?;
    bytes.clear();
    serde_json::to_writer(&mut bytes, &doc).map_err(|error| FormatError::Invalid(error.to_string()))?;

    Ok(bytes)
}

fn image_mime(path: &str) -> &'static str {
    match super::extension(path).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link `link` inside `dir` leading to `target` (a folder): a symbolic link on Unix, a junction
    /// on Windows. False when the system refuses to make one.
    #[cfg(not(target_arch = "wasm32"))]
    fn link_dir(link: &std::path::Path, target: &std::path::Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        return std::process::Command::new("cmd.exe").args(["/D", "/C", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success());
        #[cfg(not(any(unix, windows)))]
        return false;
    }

    /// Files are read through ordinary paths and links that stay inside the folder, but not through a link
    /// (folder or file) that leads outside it. Fails when the system refuses to make the links (Unix
    /// symbolic links and Windows junctions need no privilege), so it cannot pass without testing them.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_link_in_the_mesh_folder_cannot_lead_outside_it() {
        let base = std::env::temp_dir().join(format!("tc-mesh-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (dir, outside) = (base.join("model"), base.join("secret"));
        let result = std::panic::catch_unwind(|| {
            std::fs::create_dir_all(dir.join("tex")).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("key.txt"), b"private").unwrap();
            std::fs::write(dir.join("tex/a.png"), b"inside").unwrap();
            assert_eq!(read_inside(&dir, "tex/a.png").into_bytes().as_deref(), Some(&b"inside"[..]), "ordinary files below the folder are read");
            assert_eq!(read_inside(&dir, "tex/missing.png"), MeshReference::Missing);
            assert!(matches!(read_mesh_reference_within(&dir, "tex/a.png", 5), Err(FormatError::TooLarge(_))));
            assert_eq!(read_mesh_reference_within(&dir, "tex/a.png", 6).unwrap().into_bytes().unwrap(), b"inside");
            assert!(link_dir(&dir.join("out"), &outside), "this system would not make a link");
            assert_eq!(read_inside(&dir, "out/key.txt"), MeshReference::Outside, "through a link to another folder");

            assert!(link_dir(&dir.join("shortcut"), &dir.join("tex")), "this system would not make a link");
            assert_eq!(read_inside(&dir, "shortcut/a.png").into_bytes().as_deref(), Some(&b"inside"[..]), "through a link to a folder inside");

            // Windows file links can require privileges
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(outside.join("key.txt"), dir.join("tex/key.png")).unwrap();
                assert_eq!(read_inside(&dir, "tex/key.png"), MeshReference::Outside, "through a link to an outside file");
            }

            // Resolve the mesh folder and the linked target before comparing them
            assert!(link_dir(&base.join("alias"), &dir), "this system would not make a link");
            assert_eq!(read_inside(&base.join("alias"), "tex/a.png").into_bytes().as_deref(), Some(&b"inside"[..]), "folder given through a link");

            // Check the bytes embedded in the exported mesh
            std::fs::write(
                dir.join("m.gltf"),
                br#"{"asset": {"version": "2.0"}, "buffers": [{"uri": "out/key.txt", "byteLength": 7}, {"uri": "tex/a.png", "byteLength": 6}]}"#,
            )
            .unwrap();
            let mesh = read_mesh_file(&dir.join("m.gltf")).unwrap();
            let text = String::from_utf8(mesh.bytes).unwrap();
            let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
            assert!(!text.contains(&b64(b"private")), "outside bytes were inlined");
            assert!(text.contains(&b64(b"inside")), "the inside file is inlined");
            assert_eq!(mesh.warnings.len(), 1, "{:?}", mesh.warnings);
            assert!(mesh.warnings[0].contains("out/key.txt is outside the mesh's folder"), "{:?}", mesh.warnings);
        });
        let _ = std::fs::remove_dir_all(&base);
        if let Err(e) = result {
            std::panic::resume_unwind(e);
        }
    }

    #[test]
    fn below_keeps_paths_inside_the_folder() {
        assert_eq!(below("tex/a.png").as_deref(), Some("tex/a.png"));
        assert_eq!(below("./tex\\b.png").as_deref(), Some("tex/b.png"));
        assert_eq!(below("tex/../c.png").as_deref(), Some("c.png"));
        for outside in ["../a.png", "/etc/passwd", "C:/x.png", "C:x.png", "http://host/a.png", "file:///a.png", "", ".", "tex/../.."] {
            assert_eq!(below(outside), None, "{outside}");
        }
    }

    #[test]
    fn a_failed_read_names_its_cause_and_a_missing_file_does_not() {
        let gltf = br#"{"asset": {"version": "2.0"}, "buffers": [{"uri": "a.bin", "byteLength": 3}, {"uri": "b.bin", "byteLength": 3}]}"#.to_vec();
        let mut read = |path: &str| match path {
            "a.bin" => MeshReference::Failed("a.bin changed while it was read".into()),
            _ => MeshReference::Missing,
        };

        let mesh = self_contained_mesh_confined("m.gltf", gltf, &mut read).unwrap();

        assert_eq!(mesh.warnings.len(), 2, "{:?}", mesh.warnings);
        assert!(mesh.warnings[0].contains("a.bin changed while it was read") && !mesh.warnings[0].contains("not found"), "{:?}", mesh.warnings);
        assert!(mesh.warnings[1].contains("b.bin was not found next to the mesh"), "{:?}", mesh.warnings);
    }

    #[test]
    fn inlined_gltf_references_stop_at_the_budget_however_often_a_file_is_listed() {
        let entry = r#"{"uri": "big.bin", "byteLength": 300}"#;
        let gltf = format!(r#"{{"asset": {{"version": "2.0"}}, "buffers": [{entry}, {entry}, {entry}]}}"#).into_bytes();
        let file = vec![7u8; 300];
        let embedded_bytes = 300u64.div_ceil(3) * 4;
        let mut allowances = Vec::new();
        let mut found = |_: &str, allowance: u64| {
            allowances.push(allowance);
            Ok(Some(file.clone()))
        };

        let uri_bytes = "data:application/octet-stream;base64,".len() as u64 + embedded_bytes;
        let budget = 2 * 3 * uri_bytes;
        let fits = inline_gltf_within(gltf.clone(), &mut found, budget).unwrap();
        let over = inline_gltf_within(gltf, &mut found, budget - 1);

        assert!(allowances[2] >= file.len() as u64 && allowances[5] < file.len() as u64);
        assert_eq!(String::from_utf8(fits).unwrap().matches("base64,").count(), 3);
        assert!(matches!(over, Err(FormatError::TooLarge(message)) if message.contains("Max RAM for file work")));
    }

    #[test]
    fn other_formats_and_self_contained_files_are_unchanged() {
        let mut read = |_: &str| -> Option<Vec<u8>> { panic!("nothing to read") };
        let obj = b"v 0 0 0\n".to_vec();
        assert_eq!(self_contained_mesh("a.obj", obj.clone(), &mut read).unwrap(), MeshFile { name: "a.obj".into(), bytes: obj, warnings: vec![] });
        let gltf = br#"{"asset": {"version": "2.0"}, "buffers": [{"uri": "data:application/octet-stream;base64,AAAA", "byteLength": 3}]}"#.to_vec();
        assert_eq!(self_contained_mesh("a.gltf", gltf.clone(), &mut read).unwrap().bytes, gltf);
    }
}
