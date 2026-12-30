//! Files: projects (`.tcraft`), mesh import, texture export. Byte-based functions work on the
//! web; path-based commands are native only.

use std::borrow::Cow;
use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::Arc;

use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use texturecraft_core::NormalFormat;
use texturecraft_core::{PROJECT_EXT, Project, TextureSet};
use texturecraft_formats::PlannedFile;
#[cfg(not(target_arch = "wasm32"))]
use texturecraft_formats::mesh_import::{MeshUvSource, import_mesh_geometry};
use texturecraft_formats::{ExportInput, ExportOptions, ExportedFile, FileFormat, MapOverride, MapPreview, Padding, ProjectFile};
use texturecraft_geom::{Mesh, UvGBuffer, primitives};
use web_time::Instant;

use crate::commands::{CommandSpec, always, bad, normal_format_param, strp, u64p};
use crate::session::{Document, Session, working_mesh_copy};
use crate::{EngineError, Result, cmd};

/// Portable shortcut text uses Ctrl for the platform command key.
pub const fn close_shortcut(macos: bool) -> &'static str {
    if macos { "Ctrl+W" } else { "Ctrl+F4" }
}

/// export.preview's picture width when the params name none
const DEFAULT_PREVIEW_SIDE_PIXELS: u32 = 128;

/// Export dilation in pixels: the default and the widest a command may ask for
const DEFAULT_DILATION_PIXELS: u32 = 16;
const MAX_DILATION_PIXELS: u64 = 256;

type BakePaintMaps = BTreeMap<(usize, texturecraft_core::BakePaintTarget), Arc<texturecraft_bake::BakePaintMap>>;

/// Recorded strokes the archive saves, with the mesh their world strokes were painted on
type ReplaySource<'a> = (&'a crate::stroke_replay::StrokeReplays, &'a Arc<Mesh>);

fn prepare_archive<Bytes>(archive: &mut ProjectFile<Bytes, Bytes>, uv_source: Option<&Mesh>, bake_paint: &BakePaintMaps, (replays, mesh): ReplaySource<'_>) {
    let project = &mut archive.project;
    project.format_version = project.save_format_version();

    // Drop pixel images whose size no longer matches their texture set
    let size_of = |id: texturecraft_core::LayerId| {
        project.locate(id).and_then(|(ts, _, _)| project.texture_sets.get(ts)).map(TextureSet::size).or_else(|| {
            project.effect(id).and_then(|(owner, _)| project.locate(owner)).and_then(|(ts, _, _)| project.texture_sets.get(ts)).map(TextureSet::size)
        })
    };
    archive.pixels.layers.retain(|(id, _), img| size_of(*id) == Some((img.width(), img.height())));
    archive.pixels.masks.retain(|id, img| size_of(*id) == Some((img.width(), img.height())));

    // Recorded strokes describe the pixels the archive keeps
    archive.stroke_replay = replays.archive(&archive.project, &archive.pixels, mesh);

    archive.mesh_uvs = uv_source.map(texturecraft_formats::mesh_import::corner_uvs);
    archive.bake_paint = bake_paint
        .iter()
        .map(|(key, map)| (*key, texturecraft_formats::BakePaintData { width: map.width, height: map.height, values: map.values.clone() }))
        .collect();
}

const ACCOUNT_PROJECT_BYTES: usize = 128 << 20;

/// Receipt for the native project revision sent to account Storage.
pub struct PreparedAccountSave {
    project_id: u64,
    revision: u64,
    generation: u64,
    prior_path: Option<String>,
    destination: String,
}

fn account_path(cmd: &str, path: &str) -> Result<()> {
    if path.len() > 2048
        || ext_of(path) != PROJECT_EXT
        || path.chars().any(|ch| ch == '\\' || ch.is_control())
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(bad(cmd, "Choose an account-relative .tcraft project path."));
    }
    Ok(())
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "file.new",
            "New project from a mesh file",
            [],
            None,
            "{mesh: path to .glb/.gltf/.fbx/.dae/.usd/.usda/.usdc/.usdz/.abc/.obj/.ply/.stl, resolution?: 2048, name?, uvTiles?: bool (UDIM; default: when the UVs leave tile 1001), rebuildUvs?: bool (default false: auto-unwrap where needed), template?: project template name, importCameras?: bool (default true: keep the cameras stored in the file)}",
            always,
            new_from_mesh
        ),
        cmd!("file.open", "Open...", ["File"], Some("Ctrl+O"), "{path: .tcraft project or mesh file}", always, open),
        cmd!("file.save", "Save", ["File"], Some("Ctrl+S"), "{path?: .tcraft (default: the project's own file)}", always, save),
        cmd!("file.saveAs", "Save as...", ["File"], None, "{path}", always, save_as),
        cmd!("file.saveCopy", "Save as copy...", ["File"], None, "{path}", always, save_copy),
        cmd!("file.close", "Close", ["File"], Some(close_shortcut(cfg!(target_os = "macos"))), "{}", always, close),
        cmd!(
            "file.reimportMesh",
            "Reimport mesh",
            ["Edit"],
            None,
            "{path?, preserveStrokes?: bool (painted pixels follow the surface when the UVs changed; default false)} → {preserved?: texels re-projected}",
            always,
            reimport
        ),
        cmd!(
            "file.changeMesh",
            "Change mesh",
            [],
            None,
            "{path: the new mesh file, preserveStrokes?: bool (painted pixels follow the surface where the UVs differ; default true)} → {preserved?: texels re-projected}. Keeps layers, texture sets and settings; texture sets map to the new mesh by material index",
            always,
            change_mesh
        ),
        cmd!(
            "file.exportTextures",
            "Export textures",
            ["File"],
            None,
            "{dir, preset?: built-in or user preset name, or a preset object {name, maps}, ts?: index|[indexes]|\"all\", format?: bmp|jpeg|jng|pgm|png|targa|tiff|hdr|exr|webp|psd (or the extension; the maps written as psd are the layers of one <mesh>_<texture set>.psd per texture set and UV tile, which the USD asset and MaterialX don't read), bitDepth?: 8|16|32 (32 is float for tiff, hdr and exr; 16 is half float for exr), dithering?: bool (8-bit files), padding?: none|dilation|dilationDefault|diffusion|infinite, dilation?: px, size?: px, normalFormat?: openGl|directX, maps?: [{map: index into the preset's maps, enabled?: bool (false leaves the map out), format?, bitDepth?, dithering?, size?: px (wins over `size`)}] (per map file type, bit depth and size), colorSpace?: sRGB (default for 8/16-bit files)|Linear Rec.709 (default for exr, hdr)|ACEScg|ACES2065-1 (colour maps are converted, data maps never are; 8/16-bit files clamp to 0-1; a chosen space is also recorded in the colour maps: an ICC profile in PNG, JPEG, TIFF and WebP, the chromaticities in EXR; TGA, BMP, HDR, JNG, PGM and PSD exports warn about missing metadata), reservedNames?: [file names or UDIM patterns] (from earlier commands of the same export, compared ignoring case), materialX?: bool (also write an OpenPBR .mtlx per texture set, reusing compatible OpenPBR maps and writing dedicated textures for the remaining inputs), usdAsset?: true|[export params, one object per texture set (not empty)] (also write <mesh>.usd, a binary USD file, next to the textures: the whole mesh, a UsdPreviewSurface material per texture set whose inputs read the files the export wrote with its output template (base color, roughness, metallic, normal, emissive, opacity, clear coat; packed maps read their own channels); a texture set outside the export has none; true takes this command's ts, options and reservedNames, a list gives each texture set's own `ts`, options and `reservedNames`, a file the texture export skipped is not read, the export window sends it with the last command; a failure is a warning), shaderParameters?: true|[texture set indexes] (also write <project>_shaders.json: the shader's model and settings and the texture sets using it; true lists this command's ts, the export window sends every set of the export with the last command; a failure is a warning)} → {files, warnings, materialUdimPatterns?}",
            always,
            export_textures
        ),
        cmd!(
            "file.exportMesh",
            "Export Mesh...",
            ["File"],
            None,
            "{path: .obj, .glb, .usda, .usdc or .usdz file, format?: obj|glb|usda|usdc|usdz (default: from the extension, else obj), recomputeNormals?: bool (default false: smooth area-weighted normals replace the stored normals on the exported copy only); obj writes its .mtl and textures, usda/usdc their textures, next to the file} → {path, textures?}",
            always,
            export_mesh
        ),
        cmd!(
            "export.plan",
            "List export outputs",
            [],
            None,
            "{preset?: name or preset object, ts?, format?, bitDepth?, dithering?, size?, colorSpace?, maps?} → [{ts, map, file, tile: UV tile number or null, udimPattern: file pattern with <UDIM> or null, format, bitDepth, dithering, size (width), height, sourceSize, sourceHeight, warnings, layers: [{map, name}] (a PSD's maps, top first)}] (keeps the first file per case-insensitive name, warns about later duplicates, and rejects file and folder conflicts)",
            always,
            plan
        ),
        cmd!(
            "export.preview",
            "Preview an output map",
            [],
            None,
            "{map: index into the preset's maps, side?: px (default 128, at most 512), plus the params of export.plan (the first texture set `ts` names)} → {width, height, channels: [\"R\", ...], pixels: [8-bit values as an sRGB file stores them, channels interleaved, row by row]}, or null when the texture set writes no file for the map",
            always,
            preview
        ),
    ]
}

fn fe(e: texturecraft_formats::FormatError) -> EngineError {
    EngineError::Other(e.to_string())
}

fn ext_of(name: &str) -> String {
    std::path::Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn stem_of(name: &str) -> String {
    std::path::Path::new(name).file_stem().and_then(|e| e.to_str()).unwrap_or("Untitled").to_string()
}

/// The leaf of an imported mesh file's name (kept in [`Project::mesh_file`]).
fn leaf_of(name: &str) -> String {
    std::path::Path::new(name).file_name().and_then(|e| e.to_str()).unwrap_or_default().to_string()
}

/// Keep the imported name for unnamed parts and the geometry masks that use them.
fn stored_mesh_name(project: &Project, ext: &str) -> String {
    let stem = std::path::Path::new(&project.mesh_file).file_stem().and_then(|stem| stem.to_str()).filter(|stem| !stem.is_empty()).unwrap_or("mesh");
    format!("{stem}.{ext}")
}

/// Exporters read just the working UVs. Borrow unchanged geometry and copy only when
/// replacing normals or giving a mesh without materials its implicit material.
fn mesh_for_export(source: &Mesh, recompute_normals: bool, require_material: bool) -> Cow<'_, Mesh> {
    let add_material = require_material && source.materials.is_empty();
    if !recompute_normals && !add_material {
        return Cow::Borrowed(source);
    }
    let mut mesh = working_mesh_copy(source);
    if recompute_normals {
        mesh.compute_smooth_normals();
    }
    if add_material {
        mesh.materials.push("default".into());
    }
    Cow::Owned(mesh)
}

impl Session {
    /// The working mesh as Wavefront OBJ (with its own UVs, UDIM tiles included).
    pub fn mesh_obj_bytes(&self) -> Result<Vec<u8>> {
        self.mesh_obj_bytes_with_normals(false)
    }

    /// [`Session::mesh_obj_bytes`], optionally replacing normals on the exported copy only.
    pub fn mesh_obj_bytes_with_normals(&self, recompute_normals: bool) -> Result<Vec<u8>> {
        let mesh = mesh_for_export(&self.source, recompute_normals, false);
        texturecraft_formats::obj_bytes(&mesh, &self.doc.project.name).map_err(fe)
    }

    /// [`Session::mesh_obj_bytes`] with an MTL material library and each material's maps (like
    /// [`Session::mesh_usd`]'s), to write next to it, named after `stem` (the OBJ file's).
    pub fn mesh_obj_with_mtl(&mut self, stem: &str) -> Result<(Vec<u8>, texturecraft_formats::NamedFiles)> {
        self.mesh_obj_with_mtl_and_normals(stem, false)
    }

    /// [`Session::mesh_obj_with_mtl`], optionally replacing normals on the exported copy only.
    pub fn mesh_obj_with_mtl_and_normals(&mut self, stem: &str, recompute_normals: bool) -> Result<(Vec<u8>, texturecraft_formats::NamedFiles)> {
        // OBJ keeps UDIM UVs, while each MTL map can hold only one image
        // Export tiled textures separately with `$udim` names
        let files = self.material_files(texturecraft_formats::usd_export_options(), false, self.source.materials.len().max(1))?;
        let mesh = mesh_for_export(&self.source, recompute_normals, true);
        texturecraft_formats::obj_with_mtl(&mesh, &self.doc.project.name, stem, &files).map_err(fe)
    }

    /// The working mesh as binary glTF with each material's textures (from its texture set's
    /// composite, through the texture export pipeline) embedded. glTF has no UV tiles: a
    /// UV-tiled set embeds its tile atlas, with the mesh's UVs in atlas space.
    pub fn mesh_glb_bytes(&mut self) -> Result<Vec<u8>> {
        self.mesh_glb_bytes_with_normals(false)
    }

    /// [`Session::mesh_glb_bytes`], optionally replacing normals on the exported copy only.
    pub fn mesh_glb_bytes_with_normals(&mut self, recompute_normals: bool) -> Result<Vec<u8>> {
        let files = self.material_files(texturecraft_formats::glb_export_options(), true, self.mesh.materials.len())?;
        let textures: Vec<_> = files.into_iter().map(texturecraft_formats::GlbTextures::from_files).collect();
        let mesh = mesh_for_export(&self.mesh, recompute_normals, false);

        texturecraft_formats::glb_bytes(&mesh, &self.doc.project.name, &textures).map_err(fe)
    }

    /// The working mesh as USD with a UsdPreviewSurface per material (textures like
    /// [`Session::mesh_glb_bytes`]): usdz packages them, usda / usdc list them to write alongside.
    pub fn mesh_usd(&mut self, format: texturecraft_formats::UsdFormat) -> Result<texturecraft_formats::UsdExport> {
        self.mesh_usd_with_normals(format, false)
    }

    /// [`Session::mesh_usd`], optionally replacing normals on the exported copy only.
    pub fn mesh_usd_with_normals(&mut self, format: texturecraft_formats::UsdFormat, recompute_normals: bool) -> Result<texturecraft_formats::UsdExport> {
        let files = self.material_files(texturecraft_formats::usd_export_options(), true, self.mesh.materials.len())?;
        let mesh = mesh_for_export(&self.mesh, recompute_normals, false);

        texturecraft_formats::usd_bytes(&mesh, &self.doc.project.name, &files, format).map_err(fe)
    }

    /// The texture sets of the first `materials` materials rendered with `opts` (as a tile atlas
    /// for UV-tiled sets, or nothing for them without `tiled`).
    fn material_files(&mut self, opts: ExportOptions, tiled: bool, materials: usize) -> Result<Vec<Vec<ExportedFile>>> {
        let opts = ExportOptions { atlas: true, ..opts };

        (0..materials)
            .map(|m| match self.texture_set_of_material(m) {
                Some(ts) if tiled || self.doc.project.texture_sets.get(ts).is_some_and(|t| t.tile_grid().is_none()) => self.export_files(&[ts], &opts),
                _ => Ok(Vec::new()),
            })
            .collect()
    }

    /// A new project from mesh file bytes (one texture set per material).
    pub fn from_mesh_bytes(file_name: &str, bytes: &[u8], resolution: u32, name: &str) -> Result<Session> {
        Session::from_mesh_bytes_tiled(file_name, bytes, resolution, name, None)
    }

    /// [`Session::from_mesh_bytes`] with a UV tile mode (see [`Session::new_project_tiled`]).
    pub fn from_mesh_bytes_tiled(file_name: &str, bytes: &[u8], resolution: u32, name: &str, uv_tiles: Option<bool>) -> Result<Session> {
        Self::from_mesh_bytes_with_uvs(file_name, bytes, resolution, name, uv_tiles, false)
    }

    /// Create a project with an explicit choice to rebuild the imported mesh's UVs.
    pub fn from_mesh_bytes_with_uvs(file_name: &str, bytes: &[u8], resolution: u32, name: &str, uv_tiles: Option<bool>, rebuild_uvs: bool) -> Result<Session> {
        Self::from_mesh_source(file_name, Cow::Borrowed(bytes), resolution, name, uv_tiles, rebuild_uvs)
    }

    /// Opening a project and replacing its mesh read geometry without the initial import's report.
    pub(crate) fn uv_set_limit_warning(&self) -> Option<String> {
        let (ext, _) = self.mesh_source.as_ref()?;
        if ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf") {
            texturecraft_formats::mesh_import::gltf_uv_limit_warning(self.source.uv_set_count() + self.omitted_uv_sets)
        } else {
            None
        }
    }

    fn from_mesh_source(file_name: &str, bytes: Cow<'_, [u8]>, resolution: u32, name: &str, uv_tiles: Option<bool>, rebuild_uvs: bool) -> Result<Session> {
        let imported = texturecraft_formats::mesh_import::import_mesh_bytes_with_uvs(file_name, &bytes, rebuild_uvs).map_err(fe)?;
        let extension = ext_of(file_name);
        let mut session = Session::new_project_tiled(name, imported.mesh, &format!("mesh.{extension}"), None, resolution, uv_tiles)?;

        // Packed mesh files can have spare capacity that the project would otherwise retain
        let mut source = bytes.into_owned();
        source.shrink_to_fit();
        session.mesh_source = Some((extension, Arc::new(source)));
        session.doc.project.mesh_file = leaf_of(file_name);
        session.doc.project.mesh_rebuild_uvs = rebuild_uvs;
        session.doc.project.cameras = imported.cameras;

        session.log.warnings("Importer", imported.report.warnings);
        if imported.report.uv_sets > 1 {
            session.log.info("Importer", format!("Imported {} UV sets. The first is used for painting.", imported.report.uv_sets));
        }
        session.log.info(
            "Importer",
            format!(
                "Imported {} ({} triangles, {} materials{})",
                file_name,
                imported.report.triangles,
                imported.report.materials,
                if imported.report.uvs_generated { ", UVs generated" } else { "" }
            ),
        );

        Ok(session)
    }

    /// Open a `.tcraft` project from bytes.
    pub fn from_project_bytes(bytes: &[u8]) -> Result<Session> {
        let start = Instant::now();
        let pf = texturecraft_formats::load_project_bytes(bytes).map_err(fe)?;
        let mut log = crate::SessionLog::new();
        log.performance(format!("CPU project archive decoded in {} ms", start.elapsed().as_millis()));
        let mut session = Session::from_project_file(pf)?;
        session.log.prepend(log);
        Ok(session)
    }

    pub fn from_project_file(project_file: ProjectFile) -> Result<Session> {
        Self::from_project_file_with_uv_budget(project_file, u64::MAX)
    }

    fn from_project_file_with_uv_budget(project_file: ProjectFile, max_extra_uv_bytes: u64) -> Result<Session> {
        let start = Instant::now();
        project_file.validate_mesh_uvs().map_err(fe)?;

        let (mesh, omitted_uv_sets) = match (&project_file.mesh, project_file.project.mesh.strip_prefix("builtin:")) {
            (_, Some(id)) => (primitives::builtin(id).ok_or_else(|| EngineError::Other(format!("unknown built-in mesh `{id}`")))?, 0),
            (Some((ext, bytes)), None) => {
                let name = stored_mesh_name(&project_file.project, ext);
                texturecraft_formats::mesh_import::reopen_mesh_geometry(&name, bytes, project_file.mesh_uvs.as_deref(), max_extra_uv_bytes).map_err(fe)?
            }
            (None, None) => return Err(EngineError::Other("the project has no mesh".into())),
        };

        // Mesh construction consumed the layout data, so release it before building session caches
        drop(project_file.mesh_uvs);
        check_materials(&project_file.project, &mesh)?;
        let resources = project_file.resources.into_iter().map(|(name, bytes)| (name, Arc::new(bytes))).collect();
        let mesh_time = Instant::now();

        let mut session = Session::new(
            Document {
                bake_meshes: Default::default(),
                bake_paint: Default::default(),
                project: project_file.project,
                pixels: project_file.pixels,
                stroke_replays: Default::default(),
                baked: project_file.baked,
                resources,
                painted_regions: Default::default(),
            },
            mesh,
            project_file.mesh,
        )?;

        let cache_time = Instant::now();
        let (stroke_replays, ignored_replays) = project_file
            .stroke_replay
            .map(|data| crate::stroke_replay::StrokeReplays::load(&data, &session.doc.project, &session.doc.pixels, &session.mesh))
            .unwrap_or_default();
        session.doc.stroke_replays = stroke_replays;
        session.sync_images();
        session.load_bake_meshes(project_file.high_poly, project_file.cage);
        session.load_bake_paint(project_file.bake_paint);
        session.omitted_uv_sets = omitted_uv_sets;
        if omitted_uv_sets > 0 {
            session.log.warn("Importer", "Additional glTF UV sets exceeded the file work memory budget. Only the working UV layout was loaded. The embedded mesh still contains the other layouts.");
        }
        session.log.warnings("Importer", session.uv_set_limit_warning());
        session.log.performance(format!(
            "CPU project setup: mesh {} ms, UV and mesh indexes {} ms, resources {} ms ({} texture sets)",
            mesh_time.duration_since(start).as_millis(),
            cache_time.duration_since(mesh_time).as_millis(),
            cache_time.elapsed().as_millis(),
            session.caches.len()
        ));
        session.log.warnings("Project", project_file.warnings);
        if ignored_replays {
            session.log.warn("Project", "Some saved stroke operations could not be restored. The affected paint is available as raster pixels.");
        }

        Ok(session)
    }

    /// Capture just the archive inputs. The caller prepares derived data before writing.
    fn capture_archive<Bytes>(&self, resources: BTreeMap<String, Bytes>, store_mesh_bytes: impl Fn(&Arc<Vec<u8>>) -> Bytes) -> ProjectFile<Bytes, Bytes> {
        let bake_mesh = |mesh: &crate::BakeMesh| (mesh.name.clone(), store_mesh_bytes(&mesh.bytes));
        ProjectFile {
            project: self.doc.project.clone(),
            pixels: self.doc.pixels.clone(),
            stroke_replay: None,
            baked: self.doc.baked.clone(),
            mesh: self.mesh_source.as_ref().map(|(extension, bytes)| (extension.clone(), store_mesh_bytes(bytes))),
            mesh_uvs: None,
            high_poly: self.doc.bake_meshes.high.iter().map(bake_mesh).collect(),
            cage: self.doc.bake_meshes.cage.as_ref().map(bake_mesh),
            bake_paint: BTreeMap::new(),
            thumbnail: None,
            resources,
            warnings: Vec::new(),
        }
    }

    /// The project with independently owned resource and mesh bytes.
    pub fn project_file(&self) -> ProjectFile {
        let resources = self.doc.resources.iter().map(|(name, bytes)| (name.clone(), bytes.as_ref().clone())).collect();
        let mut archive = self.capture_archive(resources, |bytes| bytes.as_ref().clone());
        prepare_archive(&mut archive, self.saved_uv_source().map(Arc::as_ref), &self.doc.bake_paint, (&self.doc.stroke_replays, &self.mesh));
        archive
    }

    /// A save snapshot that shares immutable resource and mesh payloads with the document.
    pub fn project_snapshot(&self) -> ProjectFile<Arc<Vec<u8>>, Arc<Vec<u8>>> {
        let mut archive = self.capture_archive(self.doc.resources.clone(), Arc::clone);
        prepare_archive(&mut archive, self.saved_uv_source().map(Arc::as_ref), &self.doc.bake_paint, (&self.doc.stroke_replays, &self.mesh));
        archive
    }

    /// The imported geometry needed to save rebuilt corner UVs and skip unwrapping on reopen.
    fn saved_uv_source(&self) -> Option<&Arc<Mesh>> {
        (self.doc.project.mesh_rebuild_uvs && self.mesh_source.is_some()).then_some(&self.source)
    }

    pub fn to_project_bytes(&self) -> Result<Vec<u8>> {
        let mut reservation = texturecraft_formats::RamReservation::for_save().map_err(fe)?;
        reservation.save_bytes(&self.project_snapshot()).map_err(fe)
    }

    /// An unfinished stroke or path is still a live preview.
    pub fn account_project_capturable(&self) -> bool {
        !self.stroke_active() && self.path_draft.is_none()
    }

    /// Capture the editable project and all embedded assets for browser recovery.
    pub fn capture_account_draft(&self) -> Result<Vec<u8>> {
        if !self.account_project_capturable() {
            return Err(bad("file.save", "Finish the active stroke or path before saving."));
        }
        let bytes = self.to_project_bytes()?;
        if bytes.is_empty() || bytes.len() > ACCOUNT_PROJECT_BYTES {
            return Err(bad("file.save", "The native project exceeds the WebOS account file size limit."));
        }
        Ok(bytes)
    }

    /// Capture a project for the host without adopting the destination.
    pub fn prepare_account_save(&self, path: &str) -> Result<(PreparedAccountSave, Vec<u8>)> {
        account_path("file.save", path)?;
        let bytes = self.capture_account_draft()?;
        let receipt = PreparedAccountSave {
            project_id: self.project_id,
            revision: self.revision,
            generation: self.account_save_generation,
            prior_path: self.path.clone(),
            destination: path.to_string(),
        };
        Ok((receipt, bytes))
    }

    /// Accept only the acknowledged save. Later edits remain dirty.
    pub fn adopt_account_save(&mut self, receipt: PreparedAccountSave) -> Result<()> {
        if self.project_id != receipt.project_id || self.account_save_generation != receipt.generation || self.path != receipt.prior_path {
            return Err(bad("file.save", "The confirmed account save belongs to a different project or save."));
        }
        self.path = Some(receipt.destination);
        self.account_save_generation = self.account_save_generation.wrapping_add(1);
        if self.revision == receipt.revision && self.account_project_capturable() {
            self.modified = false;
        }
        Ok(())
    }

    /// Open native project bytes supplied by the account host.
    pub fn open_account_project(path: Option<&str>, bytes: &[u8], recover: bool) -> Result<Self> {
        if let Some(path) = path {
            account_path("file.open", path)?;
        } else if !recover {
            return Err(bad("file.open", "Choose an account project."));
        }
        if bytes.is_empty() || bytes.len() > ACCOUNT_PROJECT_BYTES {
            return Err(bad("file.open", "The native account project size is invalid."));
        }
        let mut session = Self::from_project_bytes(bytes)?;
        session.path = path.map(str::to_owned);
        session.modified = recover;
        Ok(session)
    }

    /// Render every export file for texture sets `sets` (in memory; works on the web). A file
    /// named like one an earlier set exports is left out, with a warning.
    pub fn export_files(&mut self, sets: &[usize], opts: &ExportOptions) -> Result<Vec<ExportedFile>> {
        self.export_file_jobs(sets.iter().map(|&set| (set, opts)))
    }

    /// Render one in-memory batch, using each set's own export settings when supplied.
    pub fn export_file_jobs<'a>(&mut self, jobs: impl IntoIterator<Item = (usize, &'a ExportOptions)>) -> Result<Vec<ExportedFile>> {
        self.render_export_jobs(jobs, |_, plans| plans)
    }

    /// Render texture files in batches sized by the native file-work settings, passing ownership
    /// to the sink after each batch. The caller controls where the files are staged and published.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn stream_export_files(
        &mut self,
        sets: &[usize],
        options: &ExportOptions,
        mut sink: impl FnMut(Vec<ExportedFile>) -> texturecraft_formats::Result<()> + Send,
    ) -> Result<()> {
        let working_budget_bytes = texturecraft_formats::configured_ram_budget();
        texturecraft_formats::file_work::run_file_work(|| {
            self.render_export_jobs_to(sets.iter().map(|&set| (set, options)), |_, plans| plans, working_budget_bytes, &mut sink)
        })
    }

    /// Render the export files of `sets` and stage each batch in `dir` as soon as it is encoded, so
    /// the encoded files never sit in memory together: only as many files render in parallel as the
    /// "Max RAM for file work" share allows. The files are published together, and none if one fails.
    /// Returns the published paths in export order and the files' warnings.
    #[cfg(not(target_arch = "wasm32"))]
    fn export_files_to_dir(
        &mut self,
        sets: &[usize],
        options: &ExportOptions,
        dir: &std::path::Path,
        select: impl FnMut(usize, Vec<PlannedFile>) -> Vec<PlannedFile>,
    ) -> Result<(Vec<std::path::PathBuf>, Vec<String>)> {
        let mut export = texturecraft_formats::export::StagedExport::new(dir).map_err(fe)?;
        let mut file_warnings = Vec::new();

        self.render_export_jobs_to(sets.iter().map(|&set| (set, options)), select, texturecraft_formats::configured_ram_budget(), &mut |files| {
            for file in files {
                export.stage(&file)?;
                file_warnings.extend(file.warnings);
            }

            Ok(())
        })?;

        let written = export.publish().map_err(fe)?;

        Ok((written, file_warnings))
    }

    fn render_export_jobs<'a>(
        &mut self,
        jobs: impl IntoIterator<Item = (usize, &'a ExportOptions)>,
        select: impl FnMut(usize, Vec<PlannedFile>) -> Vec<PlannedFile>,
    ) -> Result<Vec<ExportedFile>> {
        let mut rendered = Vec::new();

        // The caller keeps every file, so there is no memory to share: one file at a time
        self.render_export_jobs_to(jobs, select, 0, &mut |files| {
            rendered.extend(files);
            Ok(())
        })?;

        Ok(rendered)
    }

    /// Render the files of `jobs` and hand them to `sink` a batch at a time, in export order. A batch
    /// holds as many files as render and encode together within `working_budget_bytes`.
    fn render_export_jobs_to<'a>(
        &mut self,
        jobs: impl IntoIterator<Item = (usize, &'a ExportOptions)>,
        mut select: impl FnMut(usize, Vec<PlannedFile>) -> Vec<PlannedFile>,
        working_budget_bytes: u64,
        sink: &mut dyn FnMut(Vec<ExportedFile>) -> texturecraft_formats::Result<()>,
    ) -> Result<()> {
        let project = &self.doc.project;
        let mesh_name = stem_of(project.mesh.trim_start_matches("builtin:"));
        let mut pending = Vec::new();
        for (set_index, options) in jobs {
            let plans = texturecraft_formats::list_outputs(project, set_index, &mesh_name, options).map_err(fe)?;
            let plans = select(set_index, plans);
            if !plans.is_empty() {
                pending.push((set_index, options, plans));
            }
        }

        // Keep each winning plan with the options of the job that produced it
        let plans = pending.iter_mut().enumerate().flat_map(|(job, (_, _, plans))| plans.drain(..).map(move |plan| (job, plan)));
        let plans = texturecraft_formats::export::keep_first_planned_names(plans);
        if pending.len() > 1 {
            texturecraft_formats::export::validate_export_paths(plans.iter().map(|(_, plan)| plan.name.as_str())).map_err(fe)?;
        }

        for (job, plan) in plans {
            pending[job].2.push(plan);
        }
        pending.retain(|(_, _, plans)| !plans.is_empty());

        let mut psd_bytes = 0;
        for (set_index, options, plans) in &pending {
            let set = project.texture_set(*set_index).map_err(|error| EngineError::Other(error.to_string()))?;
            texturecraft_formats::export::check_psd_batch(set, options, plans, &mut psd_bytes).map_err(fe)?;
        }

        if self.solo.is_none() {
            self.update();
        }

        for (set_index, options, plans) in pending {
            self.with_export_input(
                set_index,
                &mesh_name,
                options.padding != Padding::None,
                |grid| Cow::Owned(grid.coverage_mask()),
                |input| {
                    texturecraft_formats::export::render_planned_maps_with_device(
                        input,
                        options,
                        plans,
                        working_budget_bytes,
                        self.orm_export_device.as_deref(),
                        &mut *sink,
                    )
                    .map_err(fe)
                },
            )?;
        }

        Ok(())
    }

    /// Run `with` on texture set `set_index`'s export input: its document composite, coverage and baked maps
    fn with_export_input<T, Coverage: Clone>(
        &self,
        set_index: usize,
        mesh_name: &str,
        needs_padding: bool,
        coverage: impl FnOnce(&UvGBuffer) -> Cow<'_, [Coverage]>,
        with: impl FnOnce(&ExportInput<Coverage>) -> Result<T>,
    ) -> Result<T> {
        let missing = || EngineError::Other(format!("no texture set {set_index}"));
        let cache = self.caches.get(set_index).ok_or_else(missing)?;
        let composite = self.document_composite(set_index, &cache.covered_tiles).ok_or_else(missing)?;
        let coverage = coverage(&cache.gbuf);
        let seams = if needs_padding {
            self.doc.project.texture_sets.get(set_index).and_then(|set| crate::session::padding_seams(&self.mesh, set, &cache.gbuf))
        } else {
            None
        };
        let empty = Default::default();
        let input = ExportInput {
            project: &self.doc.project,
            ts: set_index,
            composite: &composite,
            baked: self.doc.baked.get(&set_index).unwrap_or(&empty),
            coverage: &coverage,
            seams: seams.as_ref(),
            mesh_name,
        };
        with(&input)
    }

    /// A picture of output map `map` for the first texture set named in `params`, with each side at most `side` pixels.
    /// Returns None when the map writes no file.
    pub fn export_preview(&mut self, params: &Value, map: usize, side: u32) -> Result<Option<MapPreview>> {
        let options = export_options(self, params, "export.preview")?;
        let Some(&set_index) = sets_param(self, params, "export.preview")?.first() else { return Ok(None) };

        if self.solo.is_none() {
            self.update();
        }
        let mesh_name = stem_of(self.doc.project.mesh.trim_start_matches("builtin:"));
        self.with_export_input(
            set_index,
            &mesh_name,
            false,
            |grid| Cow::Borrowed(&grid.tri),
            |input| MapPreview::sample_triangles(input, &options, map, side).map_err(fe),
        )
    }
}

fn check_materials(p: &texturecraft_core::Project, mesh: &Mesh) -> Result<()> {
    for t in &p.texture_sets {
        if t.material >= mesh.materials.len().max(1) {
            return Err(EngineError::Other(format!("texture set \"{}\" refers to a material the mesh doesn't have", t.name)));
        }
    }
    Ok(())
}

/// Export options from command params; `preset` is a built-in or user preset name, or an inline
/// preset object (validated).
pub fn export_options(session: &Session, params: &Value, cmd: &str) -> Result<ExportOptions> {
    let preset = match params.get("preset") {
        None | Some(Value::Null) => session.export_preset(texturecraft_formats::DEFAULT_PRESET),
        Some(Value::String(name)) => session.export_preset(name),
        Some(v @ Value::Object(_)) => Some(crate::preset_cmds::preset_param(v, cmd)?),
        Some(_) => return Err(bad(cmd, "`preset` must be a preset name or a preset object")),
    };

    let preset = preset.ok_or_else(|| bad(cmd, format!("unknown export preset {}", params.get("preset").unwrap_or(&Value::Null))))?;
    let mut options = ExportOptions::new(preset);
    if let Some(f) = strp(params, "format") {
        options.format_override = Some(FileFormat::from_extension(f).ok_or_else(|| bad(cmd, format!("unknown format `{f}`")))?);
    }
    if let Some(depth) = u64p(params, "bitDepth") {
        options.bit_depth_override = Some(depth.min(32) as u8);
    }
    options.dither = params.get("dithering").and_then(Value::as_bool).unwrap_or(false);
    let dilation_pixels = u64p(params, "dilation").map(|v| v.min(MAX_DILATION_PIXELS) as u32).unwrap_or(DEFAULT_DILATION_PIXELS);
    if let Some(pad) = strp(params, "padding") {
        options.padding = match pad {
            "none" => Padding::None,
            "dilation" => Padding::Dilation(dilation_pixels),
            "dilationDefault" => Padding::DilationDefault(dilation_pixels),
            "diffusion" => Padding::DilationDiffusion(dilation_pixels),
            "infinite" => Padding::Infinite,
            other => return Err(bad(cmd, format!("unknown padding `{other}`"))),
        };
    }
    if let Some(size) = u64p(params, "size") {
        options.size = Some(crate::session::check_resolution(u32::try_from(size).unwrap_or(0))?);
    }
    options.normal_format = normal_format_param(cmd, params)?;
    options.maps = map_overrides(params, options.preset.maps.len(), cmd)?;
    match params.get("colorSpace") {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) => {
            options.color_space = Some(
                texturecraft_texel::ColorSpace::from_name(name)
                    .ok_or_else(|| bad(cmd, format!("unknown colorSpace `{name}` (sRGB, Linear Rec.709, ACEScg or ACES2065-1)")))?,
            );
        }

        // A value of the wrong type is an error, not the format's default space
        Some(other) => return Err(bad(cmd, format!("`colorSpace` is a name (sRGB, Linear Rec.709, ACEScg or ACES2065-1), not {other}"))),
    }

    Ok(options)
}

/// `maps`: per map `{map: index into the preset's maps, enabled?, format?, bitDepth?, dithering?, size?}`
fn map_overrides(params: &Value, map_count: usize, cmd: &str) -> Result<std::collections::BTreeMap<usize, MapOverride>> {
    let mut overrides = std::collections::BTreeMap::new();
    let Some(list) = params.get("maps").filter(|value| !value.is_null()) else { return Ok(overrides) };

    let list = list.as_array().ok_or_else(|| bad(cmd, "`maps` must be a list of {map, enabled?, format?, bitDepth?, dithering?, size?}"))?;
    for settings in list {
        let index = u64p(settings, "map").and_then(|value| usize::try_from(value).ok()).filter(|index| *index < map_count);
        let index = index.ok_or_else(|| bad(cmd, format!("`maps`: `map` must be the index of one of the preset's {map_count} maps")))?;
        let mut options = MapOverride::default();
        if let Some(enabled) = settings.get("enabled") {
            options.enabled = enabled.as_bool().ok_or_else(|| bad(cmd, "`maps`: `enabled` must be true or false"))?;
        }
        if let Some(format) = settings.get("format").filter(|value| !value.is_null()) {
            let name = format.as_str().ok_or_else(|| bad(cmd, "`maps`: `format` must be a file type name"))?;
            options.format = Some(FileFormat::from_extension(name).ok_or_else(|| bad(cmd, format!("unknown format `{name}`")))?);
        }
        if let Some(depth) = settings.get("bitDepth").filter(|value| !value.is_null()) {
            let depth = depth.as_u64().ok_or_else(|| bad(cmd, "`maps`: `bitDepth` must be a nonnegative integer"))?;
            options.bit_depth = Some(depth.min(32) as u8);
        }
        if let Some(dithering) = settings.get("dithering").filter(|value| !value.is_null()) {
            options.dither = Some(dithering.as_bool().ok_or_else(|| bad(cmd, "`maps`: `dithering` must be true or false"))?);
        }
        if let Some(size) = settings.get("size").filter(|value| !value.is_null()) {
            let size = size.as_u64().and_then(|size| u32::try_from(size).ok()).ok_or_else(|| bad(cmd, "`maps`: `size` must be a size in texels"))?;
            options.size = Some(crate::session::check_resolution(size)?);
        }

        overrides.insert(index, options);
    }

    Ok(overrides)
}

fn sets_param(s: &Session, p: &Value, cmd: &str) -> Result<Vec<usize>> {
    match p.get("ts") {
        None => Ok((0..s.set_count()).collect()),
        Some(Value::String(a)) if a == "all" => Ok((0..s.set_count()).collect()),

        // Several sets in one command, so a file name two of them share is found before anything is written
        Some(Value::Array(a)) => {
            let mut sets = a.iter().map(|v| set_index(s, v, cmd)).collect::<Result<Vec<_>>>()?;

            // A set listed twice is written once
            let mut seen = std::collections::HashSet::new();
            sets.retain(|t| seen.insert(*t));
            Ok(sets)
        }
        Some(v) => Ok(vec![set_index(s, v, cmd)?]),
    }
}

fn set_index(s: &Session, v: &Value, cmd: &str) -> Result<usize> {
    v.as_u64().and_then(|index| usize::try_from(index).ok()).filter(|index| *index < s.set_count()).ok_or_else(|| bad(cmd, "invalid `ts`"))
}

fn preview(session: &mut Session, params: &Value) -> Result<Value> {
    let map = u64p(params, "map").and_then(|map| usize::try_from(map).ok());
    let map = map.ok_or_else(|| bad("export.preview", "`map` (an output map index) is required"))?;
    let side = u64p(params, "side").map_or(DEFAULT_PREVIEW_SIDE_PIXELS, |side| side.clamp(1, u64::from(texturecraft_formats::MAX_PREVIEW_SIDE)) as u32);

    Ok(match session.export_preview(params, map, side)? {
        Some(preview) => json!({
            "width": preview.width,
            "height": preview.height,
            "channels": preview.channels.iter().map(|dest| format!("{dest:?}")).collect::<Vec<_>>(),
            "pixels": preview.pixels,
        }),
        None => Value::Null,
    })
}

fn plan(session: &mut Session, params: &Value) -> Result<Value> {
    use texturecraft_formats::export::{list_set_outputs, output_dimensions};

    let options = export_options(session, params, "export.plan")?;
    let project = &session.doc.project;
    let mesh_name = stem_of(project.mesh.trim_start_matches("builtin:"));
    let sets = sets_param(session, params, "export.plan")?;
    let outputs = list_set_outputs(project, &sets, &mesh_name, &options).map_err(fe)?;

    let mut files = Vec::with_capacity(outputs.len());
    for set_outputs in outputs.chunk_by(|(left, _), (right, _)| left == right) {
        let Some((set_index, _)) = set_outputs.first() else { continue };

        let set = project.texture_set(*set_index).map_err(|error| EngineError::Other(error.to_string()))?;
        for (_, output) in set_outputs {
            let source = output_dimensions(set, output.tile, None);

            // A PSD's canvas takes the largest width and height of its exported layers
            let (size, height) = output
                .maps()
                .map(|map| output_dimensions(set, output.tile, options.map_size(map)))
                .reduce(|(width, height), (next_width, next_height)| (width.max(next_width), height.max(next_height)))
                .unwrap_or(source);

            files.push(json!({
                "ts": set_index,
                "map": output.map,
                "file": output.name,
                "tile": output.tile,
                "udimPattern": output.udim_name,
                "format": output.format.extension(),
                "bitDepth": output.bit_depth,
                "dithering": output.dither,
                "size": size,
                "height": height,
                "sourceSize": source.0,
                "sourceHeight": source.1,
                "warnings": output.warnings,
                "layers": output.layers.iter().map(|layer| json!({ "map": layer.map, "name": layer.name })).collect::<Vec<_>>(),
            }));
        }
    }

    Ok(Value::Array(files))
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::path::Path;

    pub fn path_param<'a>(p: &'a Value, key: &str, cmd: &str) -> Result<&'a str> {
        strp(p, key).filter(|s| !s.trim().is_empty()).ok_or_else(|| bad(cmd, format!("`{key}` is required")))
    }

    /// `path` made absolute (as given when that fails), for [`Project::mesh_path`].
    pub fn absolute(path: &str) -> String {
        std::path::absolute(Path::new(path)).map_or_else(|_| path.to_string(), |p| p.display().to_string())
    }

    /// Mesh file `path` with the files it references next to it folded in (a `.gltf`'s buffers
    /// and images, a loose USD layer's textures), ready to import and store in the project.
    pub fn read_mesh(cmd: &str, path: &str) -> Result<texturecraft_formats::MeshFile> {
        texturecraft_formats::read_mesh_file(Path::new(path)).map_err(|e| bad(cmd, format!("cannot read {path}: {e}")))
    }

    /// Open a project or a mesh file.
    pub fn open_path(path: &str) -> Result<Session> {
        const DEFAULT_MESH_RESOLUTION_PX: u32 = 2048;

        if ext_of(path) == PROJECT_EXT {
            let start = Instant::now();
            let project_file = texturecraft_formats::load_project(Path::new(path)).map_err(fe)?;
            let mut log = crate::SessionLog::new();
            log.performance(format!("CPU project archive read and decoded in {} ms", start.elapsed().as_millis()));
            let mut session = Session::from_project_file(project_file)?;
            session.log.prepend(log);
            session.path = Some(path.to_string());
            session.modified = false;
            Ok(session)
        } else {
            let mesh_file = read_mesh("file.open", path)?;
            let mut session = Session::from_mesh_source(&mesh_file.name, Cow::Owned(mesh_file.bytes), DEFAULT_MESH_RESOLUTION_PX, &stem_of(path), None, false)?;
            session.doc.project.mesh_path = absolute(path);
            session.log.warnings("Importer", mesh_file.warnings);
            Ok(session)
        }
    }

    pub fn save_to(s: &mut Session, path: &str, adopt: bool) -> Result<Value> {
        let output = s.save_task(path, adopt).run(None)?;
        output.apply(s);
        Ok(json!({ "path": output.path }))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{absolute, open_path, read_mesh};
#[cfg(not(target_arch = "wasm32"))]
mod load_task;
#[cfg(not(target_arch = "wasm32"))]
pub use load_task::{LoadTask, adopt_loaded};
#[cfg(not(target_arch = "wasm32"))]
mod save_output;
#[cfg(not(target_arch = "wasm32"))]
mod save_target;
#[cfg(not(target_arch = "wasm32"))]
mod save_task;
#[cfg(not(target_arch = "wasm32"))]
pub use {save_output::SaveOutput, save_task::SaveTask};

/// `file.new {mesh, name?, resolution?, uvTiles?, rebuildUvs?, template?, importCameras?}`: a new project from the
/// mesh file `mesh`, remembering its path for Reimport mesh.
#[cfg(not(target_arch = "wasm32"))]
fn new_from_mesh(session: &mut Session, params: &Value) -> Result<Value> {
    let next = session.load_task("file.new", params)?.run()?;
    Ok(adopt_loaded(session, next))
}

#[cfg(not(target_arch = "wasm32"))]
fn open(session: &mut Session, params: &Value) -> Result<Value> {
    let next = session.load_task("file.open", params)?.run()?;
    Ok(adopt_loaded(session, next))
}

#[cfg(not(target_arch = "wasm32"))]
fn save(s: &mut Session, p: &Value) -> Result<Value> {
    let path = match strp(p, "path") {
        Some(x) => x.to_string(),
        None => s.path.clone().ok_or_else(|| bad("file.save", "the project has no file yet: give `path` (Save as)"))?,
    };
    native::save_to(s, &path, true)
}

#[cfg(not(target_arch = "wasm32"))]
fn save_as(s: &mut Session, p: &Value) -> Result<Value> {
    let path = native::path_param(p, "path", "file.saveAs")?.to_string();
    native::save_to(s, &path, true)
}

#[cfg(not(target_arch = "wasm32"))]
fn save_copy(s: &mut Session, p: &Value) -> Result<Value> {
    let path = native::path_param(p, "path", "file.saveCopy")?.to_string();
    native::save_to(s, &path, false)
}

/// `file.reimportMesh {path?, preserveStrokes?}`: reimport from `path`, or from the project's own
/// copy of the mesh when there is none. A path given is remembered as the project's mesh path.
/// The remembered path is never read implicitly (a project file could point it anywhere on the
/// host); callers that may read host files pass [`Session::remembered_mesh_path`] as `path`.
#[cfg(not(target_arch = "wasm32"))]
fn reimport(s: &mut Session, p: &Value) -> Result<Value> {
    let path = strp(p, "path");
    let file = path.map(|path| native::read_mesh("file.reimportMesh", path)).transpose()?;
    let reply = s.reimport_mesh(file, crate::commands::boolp(p, "preserveStrokes").unwrap_or(false))?;
    if let Some(path) = path {
        s.doc.project.mesh_path = native::absolute(path);
    }
    Ok(reply)
}

#[cfg(not(target_arch = "wasm32"))]
fn change_mesh(s: &mut Session, p: &Value) -> Result<Value> {
    let path = native::path_param(p, "path", "file.changeMesh")?;
    let file = native::read_mesh("file.changeMesh", path)?;
    let reply = s.replace_mesh(Some(file), crate::commands::boolp(p, "preserveStrokes").unwrap_or(true), false)?;

    // Keep following the original path if the swap fails
    s.doc.project.mesh_path = native::absolute(path);

    Ok(reply)
}

#[cfg(not(target_arch = "wasm32"))]
impl Session {
    /// The file the mesh was imported from, when it is still there: what Reimport mesh reads again.
    pub fn remembered_mesh_path(&self) -> Option<&str> {
        Some(self.doc.project.mesh_path.as_str()).filter(|m| !m.is_empty() && std::path::Path::new(m).is_file())
    }

    /// Replace the mesh with `file` or re-read the project's own copy.
    /// With `preserve_strokes`, painted pixels follow the surface. The reply includes
    /// `preserved` when preservation was requested.
    pub fn reimport_mesh(&mut self, file: Option<texturecraft_formats::MeshFile>, preserve_strokes: bool) -> Result<Value> {
        self.replace_mesh(file, preserve_strokes, self.doc.project.mesh_rebuild_uvs)
    }

    fn replace_mesh(&mut self, file: Option<texturecraft_formats::MeshFile>, preserve_strokes: bool, rebuild_uvs: bool) -> Result<Value> {
        let (mesh, replacement_source, warnings, mesh_file) = match file {
            Some(file) => {
                let mesh = import_mesh_geometry(&file.name, &file.bytes, MeshUvSource::from_rebuild_setting(rebuild_uvs)).map_err(fe)?;
                (mesh, Some((ext_of(&file.name), file.bytes)), file.warnings, leaf_of(&file.name))
            }
            None => match &self.mesh_source {
                Some((ext, bytes)) => {
                    let layout = self.saved_uv_source().map(|source| texturecraft_formats::mesh_import::corner_uvs(source));
                    let name = stored_mesh_name(&self.doc.project, ext);
                    let mesh = import_mesh_geometry(&name, bytes, layout.as_deref().map_or(MeshUvSource::FromFile, MeshUvSource::Saved)).map_err(fe)?;
                    (mesh, None, Vec::new(), self.doc.project.mesh_file.clone())
                }
                None => return Err(bad("file.reimportMesh", "built-in meshes can't be reimported; give `path`")),
            },
        };

        check_materials(&self.doc.project, &mesh)?;
        let mut doc = self.doc.clone();
        let extension = replacement_source.as_ref().map(|(extension, _)| extension).or_else(|| self.mesh_source.as_ref().map(|(extension, _)| extension));
        if let Some(ext) = extension {
            doc.project.mesh = format!("mesh.{ext}");
            doc.project.mesh_file = mesh_file;
            doc.project.mesh_rebuild_uvs = rebuild_uvs;
        }

        let mut next = Session::new_for_project(doc, mesh, replacement_source, self.project_id)?;
        next.log.warnings("Importer", warnings);
        next.path = self.path.clone();
        next.sync_images();

        // The cage uses triangle indices and barycentrics, so it needs identical geometry
        next.doc.bake_meshes.low_base_color = Default::default();
        if next.doc.bake_meshes.cage.is_some() && !next.mesh.same_paint_geometry(&self.mesh) {
            next.doc.bake_meshes.cage = None;
            next.log.warn("Project", "the cage mesh was dropped: the low-poly mesh changed");
        }

        if self.doc.bake_paint.keys().any(|(_, target)| *target == texturecraft_core::BakePaintTarget::Skew) && self.source.uvs != next.source.uvs {
            next.log.warn("Project", "the skew map is laid over the old UV layout; check it in Bake mode");
        }

        next.modified = true;

        // Keep the stroke counter aligned with the painted regions in the cloned document
        next.painted_strokes = self.painted_strokes;

        let preserved = preserve_strokes.then(|| crate::preserve::preserve_strokes(self, &mut next));
        if next.doc.stroke_replays.discard_for_mesh_change(&self.mesh, &next.mesh)
            || next.doc.stroke_replays.discard_stale(&next.doc.project, &next.doc.pixels, &next.mesh)
        {
            next.note_raster_paint();
        }

        // Keep the stored source in the current session until reimport succeeds
        if next.mesh_source.is_none() {
            next.mesh_source = self.mesh_source.take();
        }
        next.log.warnings("Importer", next.uv_set_limit_warning());

        self.switch_to(next);

        Ok(preserved.map_or(Value::Null, |n| json!({ "preserved": n })))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn export_textures(session: &mut Session, params: &Value) -> Result<Value> {
    // Rendering and encoding the maps leave the cores kept for the UI free
    texturecraft_formats::file_work::run_file_work(|| export_texture_files(session, params))
}

#[cfg(not(target_arch = "wasm32"))]
fn export_texture_files(session: &mut Session, params: &Value) -> Result<Value> {
    let dir = std::path::Path::new(native::path_param(params, "dir", "file.exportTextures")?);
    let options = export_options(session, params, "file.exportTextures")?;
    let sets = sets_param(session, params, "file.exportTextures")?;
    let mut taken_names = reserved_names(params)?;
    let reserved_patterns: Vec<_> = taken_names.keys().filter(|name| name.contains("<udim>")).cloned().collect();
    let material = params.get("materialX").and_then(Value::as_bool).unwrap_or(false);
    let usd_asset = usd_asset_param(session, params, &options, &sets)?;
    let shader_sets = crate::shader_parameters::shader_parameters_param(&session.doc.project, params, &sets, "file.exportTextures")?;
    let mut warnings = Vec::new();
    let mut udim_patterns = Vec::new();

    std::fs::create_dir_all(dir).map_err(|error| bad("file.exportTextures", format!("cannot create {}: {error}", dir.display())))?;

    let mut written = if material {
        let (fallback, selected_inputs, fallback_inputs) = material_map_options(&options, session.doc.project.normal_format)?;
        let mut textures = BTreeMap::new();

        let (mut written, selected_warnings) = session.export_files_to_dir(&sets, &options, dir, |set, mut plans| {
            let blocked = reserve_export_names(set, &mut plans, &mut taken_names, &reserved_patterns, &mut warnings, false);
            collect_material_maps(&options, &selected_inputs, &plans, &blocked, textures.entry(set).or_default(), &mut warnings);
            plans
        })?;

        append_export_warnings(&mut warnings, selected_warnings);

        if !fallback_inputs.is_empty() {
            let (fallback_written, fallback_warnings) = session.export_files_to_dir(&sets, &fallback, dir, |set, mut plans| {
                let blocked = reserve_export_names(set, &mut plans, &mut taken_names, &reserved_patterns, &mut warnings, true);
                collect_material_maps(&fallback, &fallback_inputs, &plans, &blocked, textures.entry(set).or_default(), &mut warnings);
                plans
            })?;

            if options.normal_format == Some(NormalFormat::DirectX)
                && options.preset.maps.iter().any(|map| texturecraft_formats::materialx::input_of_template(&map.file) == Some("geometry_normal"))
                && fallback_inputs.values().any(|input| *input == "geometry_normal")
                && textures.values().flatten().any(|texture| texture.input == "geometry_normal")
            {
                warnings.push(
                    "MaterialX: the normalmap node reads OpenGL (+Y) normals. The material uses a separate OpenGL map alongside the selected DirectX map"
                        .into(),
                );
            }

            append_export_warnings(&mut warnings, fallback_warnings);
            written.extend(fallback_written);
        }

        written.extend(write_materialx(session, &sets, &mut textures, dir, &mut taken_names, &mut warnings, &mut udim_patterns)?);
        written
    } else if taken_names.is_empty() {
        let (written, file_warnings) = session.export_files_to_dir(&sets, &options, dir, |_, plans| plans)?;
        warnings.extend(file_warnings);
        written
    } else {
        let (written, file_warnings) = session.export_files_to_dir(&sets, &options, dir, |set, mut plans| {
            reserve_export_names(set, &mut plans, &mut taken_names, &reserved_patterns, &mut warnings, false);
            plans
        })?;
        append_export_warnings(&mut warnings, file_warnings);
        written
    };

    if let Some(exports) = &usd_asset {
        written.extend(write_usd_asset(session, dir, exports, &mut warnings));
    }
    if let Some(shader_sets) = shader_sets {
        let name = crate::shader_parameters::shader_parameters_file(&session.doc.project.name);
        let path = dir.join(&name);
        let parameters = crate::shader_parameters::shader_parameters(&session.doc.project, &shader_sets);

        // Reserve names across the whole export, including earlier commands
        let roots = written.iter().filter_map(|written| written.strip_prefix(dir).ok()?.components().next()?.as_os_str().to_str());
        let checked = crate::shader_parameters::check_shader_parameters_name(&name, roots.chain(taken_names.keys().map(String::as_str)));

        // The textures are written by now: a shaders file that fails is a warning, as a failed USD asset is
        let text = checked.and_then(|()| serde_json::to_vec_pretty(&parameters).map_err(|error| error.to_string()));
        match text.and_then(|text| texturecraft_formats::write_atomic(&path, &text).map_err(|error| error.to_string())) {
            Ok(()) => written.push(path),
            Err(error) => warnings.push(format!("The shader settings file was not written: {error}")),
        }
    }

    session.log.info("MapExporter", format!("Exported {} textures to {}", written.len(), dir.display()));
    let mut response = json!({ "files": written.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(), "warnings": warnings });
    if !udim_patterns.is_empty() {
        response["materialUdimPatterns"] = json!(udim_patterns);
    }

    Ok(response)
}

/// What the warning of a USD asset that could not be written starts with (`file.exportTextures`).
pub const USD_ASSET_FAILED: &str = "The USD asset was not written";

/// The texture sets, options and `reservedNames` of one export a USD asset refers to.
#[cfg(not(target_arch = "wasm32"))]
type UsdAssetExport = (Vec<usize>, ExportOptions, HashMap<String, Option<usize>>);

/// What `usdAsset` asks for: the texture sets, options and `reservedNames` of each export whose
/// textures the USD asset refers to. `true` is this command's own; a list gives every entry's.
#[cfg(not(target_arch = "wasm32"))]
fn usd_asset_param(session: &Session, params: &Value, options: &ExportOptions, sets: &[usize]) -> Result<Option<Vec<UsdAssetExport>>> {
    match params.get("usdAsset") {
        None | Some(Value::Null | Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(vec![(sets.to_vec(), options.clone(), reserved_names(params)?)])),
        Some(Value::Array(exports)) if !exports.is_empty() && exports.iter().all(Value::is_object) => exports
            .iter()
            .map(|export| {
                Ok((sets_param(session, export, "file.exportTextures")?, export_options(session, export, "file.exportTextures")?, reserved_names(export)?))
            })
            .collect::<Result<Vec<_>>>()
            .map(Some),
        Some(_) => Err(bad("file.exportTextures", "`usdAsset` must be true, false or a non-empty list of export param objects")),
    }
}

/// `<mesh>.usd` (binary USD) next to the textures: the whole mesh (every texture set, not only the sets of this
/// command) with a UsdPreviewSurface material per texture set that reads the files `exports`
/// wrote (see `texturecraft_formats::usd_texture_bindings`). A failure to build or write it is a
/// warning: the textures of the command are already written.
#[cfg(not(target_arch = "wasm32"))]
fn write_usd_asset(session: &Session, dir: &std::path::Path, exports: &[UsdAssetExport], warnings: &mut Vec<String>) -> Option<std::path::PathBuf> {
    match build_usd_asset(session, dir, exports, warnings) {
        Ok(path) => Some(path),
        Err(error) => {
            warnings.push(format!("{USD_ASSET_FAILED}: {error}"));
            None
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_usd_asset(session: &Session, dir: &std::path::Path, exports: &[UsdAssetExport], warnings: &mut Vec<String>) -> Result<std::path::PathBuf> {
    use texturecraft_formats::{list_outputs, usd_layer_with_textures, usd_texture_bindings};
    let project = &session.doc.project;
    let mesh_name = stem_of(project.mesh.trim_start_matches("builtin:"));

    // Keep the files each export kept, by the rule `file.exportTextures` applies to its reserved and earlier names
    let mut taken_names = HashMap::new();
    let mut by_set = HashMap::new();
    for (sets, options, reserved) in exports {
        for name in reserved.keys() {
            taken_names.entry(name.clone()).or_insert(None);
        }
        let reserved_patterns: Vec<_> = reserved.keys().filter(|name| name.contains("<udim>")).cloned().collect();

        for &set in sets {
            let texture_set = project.texture_set(set).map_err(|error| EngineError::Other(error.to_string()))?;
            let mut kept = list_outputs(project, set, &mesh_name, options).map_err(fe)?;
            let skipped_maps = reserve_export_names(set, &mut kept, &mut taken_names, &reserved_patterns, &mut Vec::new(), false);

            // A map that lost any file (a tile of a UDIM map) is not bound: its `<UDIM>` name would read a file it does not own
            kept.retain(|file| !skipped_maps.contains(&file.map));
            let mut unsupported = HashSet::new();
            for file in kept.iter().filter(|file| !file.format.usable_by_usd_asset() && unsupported.insert(file.format)) {
                let format = file.format.extension().to_ascii_uppercase();
                let warning =
                    format!("The USD asset doesn't read {format} files, so the material of texture set \"{}\" leaves out those maps", texture_set.name);
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
            by_set.entry(set).or_insert_with(|| usd_texture_bindings(texture_set, options, project.normal_format, &kept));
        }
    }

    let mesh = mesh_for_export(&session.source, false, true);
    let bindings: Vec<_> =
        (0..mesh.materials.len()).map(|material| session.texture_set_of_material(material).and_then(|set| by_set.remove(&set)).unwrap_or_default()).collect();
    let layer = usd_layer_with_textures(&mesh, &project.name, &bindings).map_err(fe)?;
    let path = dir.join(format!("{}.usd", texturecraft_formats::export::sanitize_file_stem(&mesh_name)));
    texturecraft_formats::write_atomic(&path, &layer).map_err(fe)?;
    Ok(path)
}

/// Reserve paths and UDIM patterns from earlier commands without assigning them to a current set.
#[cfg(not(target_arch = "wasm32"))]
fn reserved_names(params: &Value) -> Result<HashMap<String, Option<usize>>> {
    match params.get("reservedNames") {
        None | Some(Value::Null) => Ok(HashMap::new()),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                name.as_str()
                    .map(|name| (texturecraft_formats::export::file_name_key(name), None))
                    .ok_or_else(|| bad("file.exportTextures", "`reservedNames` must be a list of file names"))
            })
            .collect(),
        Some(_) => Err(bad("file.exportTextures", "`reservedNames` must be a list of file names")),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn reserve_export_names(
    set_index: usize,
    plans: &mut Vec<PlannedFile>,
    taken_names: &mut HashMap<String, Option<usize>>,
    reserved_patterns: &[String],
    warnings: &mut Vec<String>,
    fallback: bool,
) -> HashSet<usize> {
    let mut blocked_maps = HashSet::new();
    plans.retain(|plan| {
        let name = texturecraft_formats::export::file_name_key(&plan.name);
        let reserved = reserved_patterns.iter().any(|pattern| udim_matches(pattern, &name));
        if !reserved && let Entry::Vacant(entry) = taken_names.entry(name) {
            entry.insert(Some(set_index));
            return true;
        }

        // A set warning outlives the file that carried it
        for warning in plan.warnings.iter().filter(|warning| texturecraft_formats::export::is_set_warning(warning)) {
            if !warnings.contains(warning) {
                warnings.push(warning.clone());
            }
        }
        blocked_maps.extend(plan.maps());
        if reserved {
            warnings.push(format!(
                "\"{}\" was not written: an earlier MaterialX document uses that UDIM pattern. Rename a texture set or change the template file names",
                plan.name
            ));
            return false;
        }

        if fallback {
            warnings.push(format!(
                "MaterialX: \"{}\" was not written: a file of the chosen template or of an earlier command of this export has the name. Rename a texture set or change the template file names",
                plan.name
            ));
        } else {
            warnings.push(format!(
                "\"{}\" was not written: an earlier file of this export has the same name. Rename a texture set or change the template file names",
                plan.name
            ));
        }
        false
    });
    blocked_maps
}

#[cfg(not(target_arch = "wasm32"))]
fn udim_matches(pattern: &str, filename: &str) -> bool {
    let Some((prefix, suffix)) = pattern.split_once("<udim>") else { return false };

    filename
        .strip_prefix(prefix)
        .and_then(|name| name.strip_suffix(suffix))
        .is_some_and(|tile| tile.len() == 4 && tile.parse::<u32>().is_ok_and(|tile| texturecraft_core::project::UDIM_RANGE.contains(&tile)))
}

#[cfg(not(target_arch = "wasm32"))]
fn append_export_warnings(warnings: &mut Vec<String>, file_warnings: Vec<String>) {
    for warning in file_warnings {
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
type MaterialInputs = BTreeMap<usize, &'static str>;

/// Identify reusable maps and prepare separate, canonical maps for the remaining inputs.
#[cfg(not(target_arch = "wasm32"))]
fn material_map_options(options: &ExportOptions, project_normal: NormalFormat) -> Result<(ExportOptions, MaterialInputs, MaterialInputs)> {
    use texturecraft_formats::materialx::input_of_template;

    let canonical = texturecraft_formats::builtin_preset("OpenPBR (separate maps)")
        .ok_or_else(|| bad("file.exportTextures", "the OpenPBR export preset is unavailable"))?;
    let mut fallback = ExportOptions::new(texturecraft_formats::ExportPreset { name: canonical.name, maps: Vec::new() });
    fallback.padding = options.padding;
    fallback.size = options.size;
    fallback.normal_format = Some(NormalFormat::OpenGl);
    fallback.atlas = options.atlas;
    fallback.color_space = options.color_space;
    fallback.dither = options.dither;
    let mut reusable = BTreeMap::new();
    let mut generated = BTreeMap::new();

    for mut map in canonical.maps {
        let Some(input) = input_of_template(&map.file) else { continue };

        let selected = options.preset.maps.iter().enumerate().filter(|(_, selected)| selected.file == map.file);
        let selected_format = |index: usize| {
            options.maps.get(&index).and_then(|settings| settings.format).or(options.format_override).unwrap_or(options.preset.maps[index].format)
        };
        let enabled = |index: usize| options.maps.get(&index).is_none_or(|settings| settings.enabled);
        let compatible = selected.clone().find(|(index, selected)| {
            enabled(*index) && material_format(selected_format(*index)) && compatible_material_map(&map, selected, options.normal_format, project_normal)
        });
        if let Some((index, _)) = compatible {
            reusable.insert(index, input);
            continue;
        }

        let replacement = selected.clone().find(|(index, _)| enabled(*index));
        if replacement.is_none() && selected.clone().next().is_some() {
            continue;
        }

        let settings = replacement.and_then(|(index, _)| options.maps.get(&index));
        let mut overrides = MapOverride { size: settings.and_then(|settings| settings.size), ..MapOverride::default() };
        let requested_format = replacement.map(|(index, _)| selected_format(index)).or(options.format_override);
        if requested_format.is_none_or(material_format) {
            overrides.format = requested_format;
            overrides.bit_depth =
                settings.and_then(|settings| settings.bit_depth).or(options.bit_depth_override).or_else(|| replacement.map(|(_, selected)| selected.bit_depth));
            overrides.dither = settings.and_then(|settings| settings.dither);
        }

        // A replacement with the same format needs its own name beside the selected output
        if selected.filter(|(index, _)| enabled(*index)).any(|(index, _)| selected_format(index) == overrides.format.unwrap_or(map.format)) {
            map.file.push_str("_mtlx");
        }

        let index = fallback.preset.maps.len();
        generated.insert(index, input);
        fallback.maps.insert(index, overrides);
        fallback.preset.maps.push(map);
    }

    Ok((fallback, reusable, generated))
}

#[cfg(not(target_arch = "wasm32"))]
fn material_format(format: FileFormat) -> bool {
    !matches!(format, FileFormat::Psd | FileFormat::Jng | FileFormat::Pgm | FileFormat::Webp)
}

#[cfg(not(target_arch = "wasm32"))]
fn compatible_material_map(
    canonical: &texturecraft_formats::MapSpec,
    selected: &texturecraft_formats::MapSpec,
    normal_override: Option<NormalFormat>,
    project_normal: NormalFormat,
) -> bool {
    use texturecraft_formats::{Dest, SourceRef, VirtualMap};

    canonical.channels.iter().all(|(dest, expected)| {
        !selected.inverted.contains(dest)
            && selected.channels.iter().any(|(actual_dest, actual)| {
                if actual_dest != dest {
                    return false;
                }

                match (expected, actual) {
                    (
                        SourceRef::Virtual { map: VirtualMap::NormalOpenGl, component },
                        SourceRef::Virtual { map: VirtualMap::NormalOpenGl | VirtualMap::NormalDirectX, component: selected_component },
                    ) => {
                        let default = if matches!(actual, SourceRef::Virtual { map: VirtualMap::NormalDirectX, .. }) {
                            NormalFormat::DirectX
                        } else {
                            NormalFormat::OpenGl
                        };
                        component == selected_component && normal_override.unwrap_or(default) == NormalFormat::OpenGl
                    }
                    (
                        SourceRef::Virtual { map: VirtualMap::NormalOpenGl, component },
                        SourceRef::Channel { channel: texturecraft_core::Channel::Normal, component: selected_component },
                    ) => component == selected_component && normal_override.unwrap_or(project_normal) == NormalFormat::OpenGl,
                    _ => expected == actual,
                }
            })
    }) && selected.channels.iter().all(|(dest, _)| *dest == Dest::A || canonical.channels.iter().any(|(canonical_dest, _)| canonical_dest == dest))
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_material_maps(
    options: &ExportOptions,
    inputs: &MaterialInputs,
    plans: &[PlannedFile],
    blocked_maps: &HashSet<usize>,
    textures: &mut Vec<texturecraft_formats::materialx::Texture>,
    warnings: &mut Vec<String>,
) {
    use texturecraft_formats::materialx::{Texture, colorspace_name};

    for (&map_index, &input) in inputs {
        // A UDIM pattern is safe only if every tile was retained
        if blocked_maps.contains(&map_index) {
            continue;
        }

        let mut tiles = plans.iter().filter(|plan| plan.map == map_index);
        let Some(first) = tiles.next() else { continue };

        let filename = if first.tile.is_none() {
            &first.name
        } else if let Some(pattern) = &first.udim_name
            && tiles.all(|plan| plan.udim_name.as_ref() == Some(pattern))
        {
            pattern
        } else {
            warnings.push(format!("MaterialX: \"{}\" has no consistent UDIM pattern. Shorten the texture set or template name", first.name));
            continue;
        };

        let space = options.space_for_map(&options.preset.maps[map_index], first.format, first.bit_depth);
        textures.push(Texture { input: input.into(), file: filename.clone(), colorspace: colorspace_name(space) });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_materialx(
    session: &Session,
    sets: &[usize],
    textures: &mut BTreeMap<usize, Vec<texturecraft_formats::materialx::Texture>>,
    dir: &std::path::Path,
    taken_names: &mut HashMap<String, Option<usize>>,
    warnings: &mut Vec<String>,
    udim_patterns: &mut Vec<String>,
) -> Result<Vec<std::path::PathBuf>> {
    use texturecraft_formats::materialx::{self, Kind};

    let mesh_name = stem_of(session.doc.project.mesh.trim_start_matches("builtin:"));
    let mut paths = Vec::new();
    let mut aces2065_written = false;
    let aces2065_tag = materialx::colorspace_name(texturecraft_texel::ColorSpace::Aces2065);
    for &index in sets {
        let set = session.doc.project.texture_set(index).map_err(|error| EngineError::Other(error.to_string()))?;
        let Some(inputs) = textures.get_mut(&index) else { continue };

        inputs.retain(|texture| {
            if !texture.file.contains("<UDIM>") {
                return true;
            }

            let pattern = texturecraft_formats::export::file_name_key(&texture.file);
            if taken_names.iter().any(|(filename, owner)| *owner != Some(index) && udim_matches(&pattern, filename)) {
                warnings.push(format!(
                    "MaterialX: \"{}\" also matches another texture set's files. Rename a texture set or change the template file names",
                    texture.file
                ));
                return false;
            }

            true
        });
        if inputs.is_empty() {
            warnings.push(format!("MaterialX: texture set \"{}\" has no OpenPBR maps to refer to", set.name));
            continue;
        }

        let material_name = format!("{mesh_name}_{}", set.name);
        let stem = texturecraft_formats::export::sanitize_file_stem(&material_name);
        let filename = format!("{stem}.mtlx");
        let Entry::Vacant(entry) = taken_names.entry(texturecraft_formats::export::file_name_key(&filename)) else {
            warnings.push(format!(
                "MaterialX: texture set \"{}\" exports as \"{filename}\" like an earlier file of this export, so its .mtlx was not written. Rename one of the texture sets",
                set.name
            ));
            continue;
        };

        entry.insert(Some(index));

        let path = dir.join(filename);
        texturecraft_formats::write_atomic(&path, materialx::write(&material_name, inputs, None).as_bytes()).map_err(fe)?;
        udim_patterns.extend(inputs.iter().filter(|texture| texture.file.contains("<UDIM>")).map(|texture| texture.file.clone()));
        aces2065_written |=
            inputs.iter().any(|texture| texture.colorspace == aces2065_tag && materialx::INPUTS.contains(&(texture.input.as_str(), Kind::Color)));
        paths.push(path);
    }

    if aces2065_written {
        warnings.push("MaterialX: version 1.39 has no ACES2065-1 colour space; the colour maps are tagged lin_ap0_scene, its name in later versions, which older readers may not know".into());
    }

    Ok(paths)
}

#[cfg(not(target_arch = "wasm32"))]
fn export_mesh(session: &mut Session, params: &Value) -> Result<Value> {
    let path = native::path_param(params, "path", "file.exportMesh")?;
    let recompute_normals = match params.get("recomputeNormals") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool().ok_or_else(|| bad("file.exportMesh", "`recomputeNormals` must be true or false"))?,
    };

    let output = session.mesh_export_with_normals(path, strp(params, "format"), recompute_normals)?;
    let directory = std::path::Path::new(&output.path).parent().unwrap_or(std::path::Path::new(""));
    let texture_paths: Vec<std::path::PathBuf> = output.textures.iter().map(|(name, _)| directory.join(name)).collect();
    let main_path = std::path::PathBuf::from(&output.path);
    let entries = texture_paths
        .iter()
        .zip(&output.textures)
        .map(|(file, (_, bytes))| (file.as_path(), bytes.as_slice()))
        .chain(std::iter::once((main_path.as_path(), output.bytes.as_slice())));
    texturecraft_formats::write_batch_atomic(entries).map_err(|e| bad("file.exportMesh", format!("cannot write {}: {e}", output.path)))?;

    let textures = texture_paths.into_iter().map(|file| file.display().to_string()).collect();
    session.log.info("Exporter", format!("Exported mesh to {}", output.path));

    Ok(output.reply(textures))
}

/// The mesh formats `file.exportMesh` writes.
pub const MESH_EXPORT_FORMATS: [&str; 5] = ["obj", "glb", "usda", "usdc", "usdz"];

/// A mesh export: the mesh file's path (with its extension) and bytes, and (obj, usda, usdc) the
/// files it references (textures, an OBJ's MTL), by file name, to write next to it.
pub struct MeshExport {
    pub path: String,
    pub bytes: Vec<u8>,
    pub textures: Vec<(String, Vec<u8>)>,
}

impl MeshExport {
    /// The `file.exportMesh` reply, given where the textures were written.
    pub fn reply(&self, textures: Vec<String>) -> Value {
        if textures.is_empty() { json!({ "path": self.path }) } else { json!({ "path": self.path, "textures": textures }) }
    }
}

impl Session {
    /// The working mesh as a file for `path`, in `format` (obj, glb, usda, usdc, usdz; default:
    /// from the extension, else OBJ). The extension is appended when it doesn't match.
    pub fn mesh_export(&mut self, path: &str, format: Option<&str>) -> Result<MeshExport> {
        self.mesh_export_with_normals(path, format, false)
    }

    /// [`Session::mesh_export`], optionally computing smooth area-weighted normals on the
    /// exported copy. The project's source and render meshes are never changed.
    pub fn mesh_export_with_normals(&mut self, path: &str, format: Option<&str>, recompute_normals: bool) -> Result<MeshExport> {
        let ext = match format {
            Some(f) if MESH_EXPORT_FORMATS.contains(&f) => f.to_string(),
            Some(other) => return Err(bad("file.exportMesh", format!("unknown mesh format `{other}` ({})", MESH_EXPORT_FORMATS.join(", ")))),
            None if MESH_EXPORT_FORMATS.contains(&ext_of(path).as_str()) => ext_of(path),
            None => "obj".into(),
        };
        let path = if ext_of(path) == ext { path.to_string() } else { format!("{path}.{ext}") };

        let (bytes, textures) = match (ext.as_str(), texturecraft_formats::UsdFormat::from_ext(&ext)) {
            ("glb", _) => (self.mesh_glb_bytes_with_normals(recompute_normals)?, Vec::new()),
            (_, Some(format)) => {
                let usd = self.mesh_usd_with_normals(format, recompute_normals)?;
                (usd.bytes, usd.textures)
            }
            _ => self.mesh_obj_with_mtl_and_normals(std::path::Path::new(&path).file_stem().and_then(|s| s.to_str()).unwrap_or("mesh"), recompute_normals)?,
        };

        Ok(MeshExport { path, bytes, textures })
    }
}

#[cfg(target_arch = "wasm32")]
fn unsupported(_: &mut Session, _: &Value) -> Result<Value> {
    Err(EngineError::Other("file paths are not available in the browser; use the web file buttons".into()))
}
#[cfg(target_arch = "wasm32")]
use unsupported as new_from_mesh;
#[cfg(target_arch = "wasm32")]
use unsupported as open;
#[cfg(target_arch = "wasm32")]
use unsupported as save;
#[cfg(target_arch = "wasm32")]
use unsupported as save_as;
#[cfg(target_arch = "wasm32")]
use unsupported as save_copy;
#[cfg(target_arch = "wasm32")]
use unsupported as reimport;
#[cfg(target_arch = "wasm32")]
use unsupported as change_mesh;
#[cfg(target_arch = "wasm32")]
use unsupported as export_textures;
#[cfg(target_arch = "wasm32")]
use unsupported as export_mesh;

fn close(s: &mut Session, _: &Value) -> Result<Value> {
    s.switch_to(Session::closed()?);
    Ok(Value::Null)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use texturecraft_geom::glam::Vec2;

    #[test]
    fn reimporting_an_identical_mesh_keeps_world_strokes_for_resize() {
        let obj = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n";
        let mut session = Session::from_mesh_bytes("quad.obj", obj, 128, "Quad").unwrap();
        crate::execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let viewport = texturecraft_geom::glam::Vec2::splat(500.0);
        session.stroke_points(&[viewport * 0.5], viewport).unwrap();
        assert!(session.project_file().stroke_replay.is_some(), "the original stroke must be recorded");

        crate::execute(&mut session, "file.reimportMesh", &Value::Null).unwrap();
        crate::execute(&mut session, "textureSet.resolution", &json!({"resolution": 256})).unwrap();

        assert!(session.log.iter().any(|entry| entry.message.contains("Replayed 1 recorded paint strokes")));
    }

    #[test]
    fn account_save_keeps_original_mesh_and_the_captured_layer_revision() {
        let mesh = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nf 1/1 2/2 3/3\n";
        let mut session = Session::from_mesh_bytes("mesh.obj", mesh, 128, "Account mesh").unwrap();
        let path = "3D Objects/Painted.tcraft";
        let layer = session.selected_layer().unwrap();
        crate::execute(&mut session, "layer.rename", &json!({"name":"Saved layer"})).unwrap();
        let stroke = crate::execute(&mut session, "tool.strokeUv", &json!({"points":[[0.65,0.3],[0.75,0.3]]})).unwrap();
        assert!(stroke["tiles"].as_u64().unwrap() > 0);
        let painted = session.doc.pixels.layer(layer, texturecraft_core::Channel::BaseColor).unwrap().clone();
        assert!(painted.allocated_count() > 0);
        let (receipt, bytes) = session.prepare_account_save(path).unwrap();
        let (duplicate, _) = session.prepare_account_save(path).unwrap();
        assert!(session.modified && session.path.is_none());
        crate::execute(&mut session, "layer.rename", &json!({"name":"Later layer"})).unwrap();
        session.adopt_account_save(receipt).unwrap();
        assert!(session.modified);
        assert_eq!(session.path.as_deref(), Some(path));
        assert!(session.adopt_account_save(duplicate).is_err());
        assert!(session.prepare_account_save("../Painted.tcraft").is_err());

        let saved = Session::open_account_project(Some(path), &bytes, false).unwrap();
        assert!(!saved.modified);
        assert_eq!(saved.mesh_source.as_ref().unwrap().1.as_slice(), mesh);
        assert_eq!(saved.doc.project.layer(layer).unwrap().name, "Saved layer");
        assert_eq!(saved.doc.pixels.layer(layer, texturecraft_core::Channel::BaseColor), Some(&painted));

        let draft = session.capture_account_draft().unwrap();
        let recovered = Session::open_account_project(Some(path), &draft, true).unwrap();
        assert!(recovered.modified);
        assert_eq!(recovered.doc.project.layer(layer).unwrap().name, "Later layer");
        assert_eq!(recovered.doc.pixels.layer(layer, texturecraft_core::Channel::BaseColor), Some(&painted));
        let (receipt, _) = session.prepare_account_save(path).unwrap();
        session.adopt_account_save(receipt).unwrap();
        assert!(!session.modified);
    }

    /// `file.new` keeps the cameras stored in the mesh file unless `importCameras` is false.
    #[test]
    fn new_from_mesh_imports_cameras_unless_told_not_to() {
        let dir = std::env::temp_dir().join(format!("tc_new_cameras_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shot.gltf");
        let gltf = json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": 36, "uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}],
            "bufferViews": [{"buffer": 0, "byteLength": 36}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
            "cameras": [{"name": "Shot", "type": "perspective", "perspective": {"yfov": 0.8, "znear": 0.1}}],
            "nodes": [{"mesh": 0}, {"camera": 0, "translation": [0.5, 0.5, 4.0]}],
            "scenes": [{"nodes": [0, 1]}],
            "scene": 0
        });
        std::fs::write(&file, serde_json::to_vec(&gltf).unwrap()).unwrap();
        let path = file.display().to_string();
        let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();

        crate::execute(&mut s, "file.new", &json!({"mesh": path, "resolution": 128})).unwrap();
        assert_eq!(s.doc.project.cameras.len(), 1, "the file's camera comes along by default");

        crate::execute(&mut s, "file.new", &json!({"mesh": path, "resolution": 128, "importCameras": false})).unwrap();
        assert!(s.doc.project.cameras.is_empty(), "importCameras false leaves the cameras out");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Reimport mesh reads the mesh file again from where it was imported, so a change saved to
    /// the file since shows up (it used to re-read the project's own copy and change nothing).
    #[test]
    fn reimport_picks_up_changes_saved_to_the_mesh_file() {
        let dir = std::env::temp_dir().join(format!("tc_reimport_disk_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tri.obj");
        let obj = |z: f32| {
            format!(
                "v -1 -1 {z}
v 1 -1 0
v 1 1 0
vt 0 0
vt 1 0
vt 1 1
f 1/1 2/2 3/3
"
            )
        };
        std::fs::write(&file, obj(0.0)).unwrap();
        let path = file.display().to_string();
        let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        crate::execute(&mut s, "file.new", &json!({"mesh": path, "resolution": 128})).unwrap();
        let low = |s: &Session| s.mesh.positions.iter().map(|p| p.z.abs()).fold(0.0_f32, f32::max);
        assert_eq!(low(&s), 0.0);
        // Edit the file, save the project, reopen it, then reimport with no path.
        std::fs::write(&file, obj(0.5)).unwrap();
        let mut reopened = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();
        assert_eq!(low(&reopened), 0.0, "the project still holds the old copy");
        // A command without a path never reads the remembered host path (automation allows it).
        crate::execute(&mut reopened, "file.reimportMesh", &Value::Null).unwrap();
        assert_eq!(low(&reopened), 0.0, "no path: the project's own copy");
        let remembered = reopened.remembered_mesh_path().map(str::to_string).expect("the imported file is remembered");
        crate::execute(&mut reopened, "file.reimportMesh", &json!({ "path": remembered })).unwrap();
        assert!(low(&reopened) > 0.0, "the edited file must be read again");
        // The file gone: nothing is remembered, so the UI asks for one.
        std::fs::remove_file(&file).unwrap();
        assert!(reopened.remembered_mesh_path().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reimporting_a_saved_project_marks_it_modified() {
        let obj = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nf 1/1 2/2 3/3\n";
        let original = Session::from_mesh_bytes("mesh.obj", obj, 128, "mesh").unwrap();
        let mut saved = Session::from_project_bytes(&original.to_project_bytes().unwrap()).unwrap();
        assert!(!saved.modified);
        let project = saved.project_id;
        crate::execute(&mut saved, "file.reimportMesh", &Value::Null).unwrap();
        assert!(saved.modified, "reimport must trigger the unsaved-changes prompt");
        assert_eq!(saved.project_id, project, "a reimport stays the same project");
    }

    #[test]
    fn rejected_obj_export_preserves_existing_files_and_publishes_nothing() {
        let mut s = Session::new_project("t", primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        let dir = std::env::temp_dir().join(format!("tc_rejected_obj_export_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cube.obj");
        // The same command first writes a valid mesh and all its companions.
        crate::execute(&mut s, "file.exportMesh", &json!({ "path": path })).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("\nf "));
        let snapshot = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let bytes = std::fs::read(&path).unwrap();
                    (path, bytes)
                })
                .collect::<BTreeMap<_, _>>()
        };
        let before = snapshot();
        assert!(before.len() > 2, "the valid export includes its MTL and maps");
        // Keep the working/render mesh valid; corrupt only the source exported by both APIs.
        Arc::make_mut(&mut s.source).indices[0] = u32::MAX;
        assert!(s.mesh_obj_bytes().unwrap_err().to_string().contains("corner index is out of range"));
        assert!(s.mesh_obj_with_mtl("cube").unwrap_err().to_string().contains("corner index is out of range"));
        for destination in [path, dir.join("new.obj")] {
            let error = crate::execute(&mut s, "file.exportMesh", &json!({ "path": destination })).unwrap_err();
            assert!(error.to_string().contains("corner index is out of range"), "{error}");
            assert_eq!(snapshot(), before, "a rejected mesh must neither overwrite nor publish any file");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_mesh_writes_obj_by_default_and_textured_glb() {
        let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        let dir = std::env::temp_dir().join(format!("tc_export_mesh_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("ball").display().to_string();
        let obj = crate::execute(&mut s, "file.exportMesh", &json!({ "path": base })).unwrap();
        assert!(obj["path"].as_str().unwrap().ends_with("ball.obj"));
        // The OBJ names its MTL, which names every material and its maps, all written beside it.
        let text = std::fs::read_to_string(obj["path"].as_str().unwrap()).unwrap();
        assert!(text.lines().any(|l| l == "mtllib ball.mtl"), "named after the OBJ: {}", &text[..120]);
        let files: Vec<_> = obj["textures"].as_array().unwrap().iter().map(|f| std::path::PathBuf::from(f.as_str().unwrap())).collect();
        assert!(files.iter().all(|f| f.is_file()));
        let mtl = std::fs::read_to_string(&files[0]).unwrap();
        assert!(files[0].ends_with("ball.mtl"));
        for m in &s.mesh.materials {
            assert!(mtl.contains(&format!("newmtl {m}")) && text.contains(&format!("usemtl {m}")), "{m}");
        }
        for key in ["map_Kd", "map_Pr", "map_Pm", "norm"] {
            assert_eq!(mtl.lines().filter(|l| l.starts_with(&format!("{key} "))).count(), s.mesh.materials.len(), "{key}");
        }
        for f in &files[1..] {
            assert!(mtl.contains(f.file_name().unwrap().to_str().unwrap()), "{f:?} is used");
        }
        let back = texturecraft_formats::import_mesh_bytes("ball.obj", text.as_bytes()).unwrap();
        assert_eq!(back.mesh.triangle_count(), s.mesh.triangle_count());
        let glb = crate::execute(&mut s, "file.exportMesh", &json!({ "path": base, "format": "glb" })).unwrap();
        let bytes = std::fs::read(glb["path"].as_str().unwrap()).unwrap();
        let back = texturecraft_formats::import_mesh_bytes("ball.glb", &bytes).unwrap();
        assert_eq!(back.mesh.triangle_count(), s.mesh.triangle_count());
        assert_eq!(back.mesh.materials, s.mesh.materials);
        // Base color, ORM and normal per texture set.
        assert_eq!(bytes.windows(9).filter(|w| *w == b"image/png").count(), 3 * s.mesh.materials.len());
        let reopened = Session::from_mesh_bytes("ball.glb", &bytes, 128, "ball").unwrap();
        assert_eq!(reopened.mesh.triangle_count(), s.mesh.triangle_count());
        assert_eq!(reopened.mesh.materials, s.mesh.materials);
        assert!(crate::execute(&mut s, "file.exportMesh", &json!({ "path": base, "format": "fbx" })).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mesh_export_can_recompute_normals_without_changing_the_project() {
        let mut s = Session::new_project("t", primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        std::sync::Arc::make_mut(&mut s.source).normals.fill(texturecraft_geom::glam::Vec3::Y);
        std::sync::Arc::make_mut(&mut s.mesh).normals.fill(texturecraft_geom::glam::Vec3::Y);
        let mut expected = s.source_mesh();
        expected.compute_smooth_normals();
        let dir = std::env::temp_dir().join(format!("tc_export_recompute_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        for (format, suffix) in [("obj", "obj"), ("glb", "glb"), ("usda", "usda")] {
            let path = dir.join(format!("cube-{format}.{suffix}"));
            let reply = crate::execute(&mut s, "file.exportMesh", &json!({"path": path, "recomputeNormals": true})).unwrap();
            let bytes = std::fs::read(reply["path"].as_str().unwrap()).unwrap();
            let back = texturecraft_formats::import_mesh_bytes(&format!("cube.{suffix}"), &bytes).unwrap().mesh;

            assert_eq!(back.normals.len(), expected.normals.len(), "{format}: one normal per exported vertex");
            for (position, actual) in back.positions.iter().zip(&back.normals) {
                let wanted = expected
                    .positions
                    .iter()
                    .zip(&expected.normals)
                    .find_map(|(expected_position, normal)| ((*expected_position - *position).length() < 1e-4).then_some(*normal))
                    .unwrap_or_else(|| panic!("{format}: exported position {position:?} is missing from the source"));
                assert!((*actual - wanted).length() < 1e-4, "{format}: actual {actual:?}, wanted {wanted:?}");
            }
        }

        assert!(s.source.normals.iter().all(|n| *n == texturecraft_geom::glam::Vec3::Y), "the source project is unchanged");
        assert!(s.mesh.normals.iter().all(|n| *n == texturecraft_geom::glam::Vec3::Y), "the render project is unchanged");

        let stored_path = dir.join("stored.obj");
        let stored = crate::execute(&mut s, "file.exportMesh", &json!({"path": stored_path})).unwrap();
        let stored = std::fs::read(stored["path"].as_str().unwrap()).unwrap();
        let stored = texturecraft_formats::import_mesh_bytes("stored.obj", &stored).unwrap().mesh;
        assert!(stored.normals.iter().all(|n| *n == texturecraft_geom::glam::Vec3::Y), "the default keeps stored normals for compatibility");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recomputed_normals_weld_uv_seams_in_exported_mesh() {
        use texturecraft_geom::glam::Vec3;

        // The UV seam duplicates edge 0–2 at vertices 3 and 4
        let positions = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ZERO, Vec3::Y, Vec3::new(-1.0, 0.0, 1.0)];
        let mesh = Mesh::from_parts(
            positions,
            Some(vec![Vec3::Y; 6]),
            vec![Vec2::new(0.0, 0.0), Vec2::new(0.5, 0.5), Vec2::new(0.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(1.0, 1.0), Vec2::new(0.5, 1.0)],
            vec![0, 1, 2, 3, 4, 5],
            "Default",
        )
        .unwrap();
        let mut s = Session::new_project("seam", mesh, "builtin:seam", None, 128).unwrap();

        let bytes = s.mesh_glb_bytes_with_normals(true).unwrap();
        let back = texturecraft_formats::import_mesh_bytes("seam.glb", &bytes).unwrap().mesh;

        for point in [Vec3::ZERO, Vec3::Y] {
            let normals: Vec<_> = back.positions.iter().zip(&back.normals).filter_map(|(position, normal)| (*position == point).then_some(*normal)).collect();
            assert!(normals.len() >= 2, "{point:?}: the UV seam must still have two exported vertices");
            assert!(normals.windows(2).all(|pair| (pair[0] - pair[1]).length() < 1e-5), "{point:?}: UV split normals disagree: {normals:?}");
        }
    }

    #[test]
    fn mesh_export_rejects_non_boolean_recompute_normals() {
        use texturecraft_geom::glam::Vec3;

        let mut session = Session::new_project("t", primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        std::sync::Arc::make_mut(&mut session.mesh).normals.fill(Vec3::Y);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cube.glb");

        for invalid_value in [json!("true"), json!(1)] {
            let error = crate::execute(&mut session, "file.exportMesh", &json!({ "path": path, "recomputeNormals": invalid_value })).unwrap_err();

            assert!(error.to_string().contains("`recomputeNormals` must be true or false"), "{error}");
            assert!(!path.exists(), "invalid option must not write a file");
        }

        crate::execute(&mut session, "file.exportMesh", &json!({ "path": path, "recomputeNormals": Value::Null })).unwrap();
        let stored = texturecraft_formats::import_mesh_bytes("cube.glb", &std::fs::read(&path).unwrap()).unwrap().mesh;

        assert!(stored.normals.iter().all(|normal| normal.dot(Vec3::Y) > 0.999), "null keeps the project's stored normals");
    }

    #[test]
    fn rejected_glb_export_preserves_existing_files_and_publishes_nothing() {
        let mut s = Session::new_project("t", primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        let dir = std::env::temp_dir().join(format!("tc_rejected_glb_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cube.glb");
        crate::execute(&mut s, "file.exportMesh", &json!({ "path": path, "format": "glb" })).unwrap();
        let before = std::fs::read(&path).unwrap();

        std::sync::Arc::make_mut(&mut s.mesh).indices[0] = u32::MAX;
        assert!(s.mesh_glb_bytes().unwrap_err().to_string().contains("corner index is out of range"));
        for destination in [path.clone(), dir.join("new.glb")] {
            let error = crate::execute(&mut s, "file.exportMesh", &json!({ "path": destination, "format": "glb" })).unwrap_err();
            assert!(error.to_string().contains("corner index is out of range"), "{error}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!dir.join("new.glb").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_mesh_publishes_nothing_when_final_target_is_a_directory() {
        let mut s = Session::new_project("t", primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        let dir = std::env::temp_dir().join(format!("tc_atomic_obj_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("blocked.obj")).unwrap();
        let existing_mtl = dir.join("blocked.mtl");
        std::fs::write(&existing_mtl, b"keep-existing-mtl").unwrap();

        let error = crate::execute(&mut s, "file.exportMesh", &json!({ "path": dir.join("blocked.obj") })).unwrap_err();
        assert!(error.to_string().contains("cannot write"), "{error}");
        assert_eq!(std::fs::read(&existing_mtl).unwrap(), b"keep-existing-mtl");
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(entries.len(), 2, "no companion textures or temp files should be published: {entries:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mesh without materials exports its one implicit material, maps included.
    #[test]
    fn obj_export_declares_the_implicit_material() {
        let mut mesh = primitives::cube(1.0).unwrap();
        mesh.materials.clear();
        mesh.submeshes.clear();
        let mut s = Session::new_project("t", mesh, "builtin:cube", None, 128).unwrap();
        let (obj, files) = s.mesh_obj_with_mtl("cube").unwrap();
        assert!(String::from_utf8(obj).unwrap().contains("usemtl default\n"));
        let mtl = String::from_utf8(files[0].1.clone()).unwrap();
        assert!(mtl.contains("newmtl default\nKd 1 1 1\nmap_Kd cube_default_BaseColor.png"), "{mtl}");
        assert!(files.iter().any(|f| f.0 == "cube_default_BaseColor.png"));
    }

    #[test]
    fn export_mesh_writes_usd_with_textures() {
        let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        let dir = std::env::temp_dir().join(format!("tc_export_usd_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let usdz = crate::execute(&mut s, "file.exportMesh", &json!({ "path": dir.join("ball.usdz").display().to_string() })).unwrap();
        assert!(usdz.get("textures").is_none(), "usdz packages its textures");
        let bytes = std::fs::read(usdz["path"].as_str().unwrap()).unwrap();
        let back = texturecraft_formats::import_mesh_bytes("ball.usdz", &bytes).unwrap();
        assert_eq!(back.mesh.triangle_count(), s.mesh.triangle_count());
        assert_eq!(back.mesh.materials, s.mesh.materials);
        // Stored (uncompressed) entries: count the PNG signatures.
        let pngs = bytes.windows(4).filter(|w| *w == b"\x89PNG").count();
        assert!(pngs >= s.mesh.materials.len(), "{pngs} textures");
        let usda = crate::execute(&mut s, "file.exportMesh", &json!({ "path": dir.join("ball").display().to_string(), "format": "usda" })).unwrap();
        let textures = usda["textures"].as_array().unwrap();
        assert_eq!(textures.len(), pngs);
        let text = std::fs::read_to_string(usda["path"].as_str().unwrap()).unwrap();
        for t in textures {
            let t = std::path::Path::new(t.as_str().unwrap());
            assert!(t.is_file() && text.contains(&format!("@./{}@", t.file_name().unwrap().to_str().unwrap())));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A project built on one mesh moves to another mesh file with its layers intact, even when
    /// it carries its own copy of the mesh (a plain reimport would only re-read that copy).
    #[test]
    fn change_mesh_swaps_the_mesh_and_keeps_the_layers() {
        let dir = std::env::temp_dir().join(format!("tc_change_mesh_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let quad = dir.join("quad.obj");
        std::fs::write(&quad, "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3 4/4\n").unwrap();
        let tri = dir.join("tri.obj");
        std::fs::write(&tri, "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n").unwrap();
        let mut s = Session::from_mesh_bytes("quad.obj", &std::fs::read(&quad).unwrap(), 128, "quad").unwrap();
        crate::execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        let layers = s.doc.project.layers.len();
        assert!(crate::execute(&mut s, "file.changeMesh", &json!({})).is_err(), "a path is required");
        crate::execute(&mut s, "file.changeMesh", &json!({"path": tri.display().to_string()})).unwrap();
        assert_eq!(s.mesh.triangle_count(), 1, "the new mesh is in use");
        assert_eq!(s.doc.project.mesh_file, "tri.obj");
        assert_eq!(s.doc.project.layers.len(), layers, "the layers stay");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Open A, change to B, edit B on disk: Reimport mesh (also after save and reopen) must read B,
    /// not A. A failed change leaves the remembered path alone.
    #[test]
    fn change_mesh_remembers_the_new_file_for_reimport() {
        let dir = std::env::temp_dir().join(format!("tc_change_mesh_path_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let obj = |x: f32| format!("v 0 0 0\nv {x} 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n");
        let (a, b) = (dir.join("a.obj"), dir.join("b.obj"));
        std::fs::write(&a, obj(1.0)).unwrap();
        std::fs::write(&b, obj(2.0)).unwrap();
        let width = |s: &Session| s.mesh.positions.iter().map(|p| p.x).fold(0.0_f32, f32::max);
        let mut s = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        crate::execute(&mut s, "file.new", &json!({"mesh": a.display().to_string(), "resolution": 128})).unwrap();
        let a_abs = s.remembered_mesh_path().map(str::to_string).unwrap();
        // A failed change (unreadable file) keeps A.
        let missing = dir.join("missing.obj");
        assert!(crate::execute(&mut s, "file.changeMesh", &json!({"path": missing.display().to_string()})).is_err());
        assert_eq!(s.remembered_mesh_path(), Some(a_abs.as_str()));
        crate::execute(&mut s, "file.changeMesh", &json!({"path": b.display().to_string()})).unwrap();
        assert_eq!(width(&s), 2.0);
        let b_abs = s.remembered_mesh_path().map(str::to_string).expect("B is remembered");
        assert_ne!(a_abs, b_abs);
        // The remembered path survives save and reopen.
        let mut reopened = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();
        assert_eq!(reopened.remembered_mesh_path(), Some(b_abs.as_str()));
        // Edit B, then Reimport from the remembered path: B's edits arrive, not A.
        std::fs::write(&b, obj(3.0)).unwrap();
        let remembered = reopened.remembered_mesh_path().map(str::to_string).unwrap();
        crate::execute(&mut reopened, "file.reimportMesh", &json!({"path": remembered})).unwrap();
        assert_eq!(width(&reopened), 3.0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn change_mesh_resets_base_colours_and_drops_a_cage_of_another_mesh() {
        let dir = std::env::temp_dir().join(format!("tc_change_mesh_cage_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.obj");
        std::fs::write(&a, "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n").unwrap();

        // Keep the triangle count fixed while changing the geometry
        let b = dir.join("b.obj");
        std::fs::write(&b, "v 0 0 0\nv 2 0 0\nv 0 2 0\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n").unwrap();
        let mut s = Session::from_mesh_bytes("a.obj", &std::fs::read(&a).unwrap(), 128, "a").unwrap();
        let cage = crate::bake::BakeMesh {
            name: "cage".into(),
            folder: None,
            bytes: Default::default(),
            mesh: s.mesh.clone(),
            base_color: Vec::new(),
            fingerprint: 0,
        };
        s.doc.bake_meshes.cage = Some(cage);
        let _ = s.doc.bake_meshes.low_base_color.set(Err("old".into()));

        // The same mesh again keeps the cage but not the cached colours
        crate::execute(&mut s, "file.changeMesh", &json!({"path": a.display().to_string()})).unwrap();

        assert!(s.doc.bake_meshes.cage.is_some());
        assert!(s.doc.bake_meshes.low_base_color.get().is_none(), "the colours are read again");

        crate::execute(&mut s, "file.changeMesh", &json!({"path": b.display().to_string()})).unwrap();

        assert!(s.doc.bake_meshes.cage.is_none(), "the cage was made for another mesh");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn unnamed_quad_glb(extra_uvs: bool) -> Vec<u8> {
        quad_with_uv_sets(1 + usize::from(extra_uvs))
    }

    fn quad_with_uv_sets(count: usize) -> Vec<u8> {
        // A GLB quad whose mesh and node have no name: its one part is named after the file.
        let mut bin: Vec<u8> = [-1.0f32, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .chain([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| i.to_le_bytes()))
            .collect();
        bin.resize(92, 0);
        let mut gltf = json!({
            "asset": {"version": "2.0"}, "buffers": [{"byteLength": 92}],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 48}, {"buffer": 0, "byteOffset": 48, "byteLength": 32}, {"buffer": 0, "byteOffset": 80, "byteLength": 12}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1, -1, 0], "max": [1, 1, 0]},
                {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC2"}, {"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2}]}],
            "nodes": [{"mesh": 0}], "scenes": [{"nodes": [0]}], "scene": 0
        });
        for index in 1..count {
            gltf["meshes"][0]["primitives"][0]["attributes"][format!("TEXCOORD_{index}")] = 1.into();
        }
        let mut gltf = gltf.to_string().into_bytes();
        gltf.resize(gltf.len().div_ceil(4) * 4, b' ');
        let mut glb = b"glTF".to_vec();
        glb.extend(2u32.to_le_bytes());
        glb.extend(((12 + 8 + gltf.len() + 8 + bin.len()) as u32).to_le_bytes());
        glb.extend((gltf.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(gltf);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(bin);
        glb
    }

    fn reimport_extra_layout(session: &mut Session) -> crate::Result<()> {
        let file = texturecraft_formats::MeshFile { name: "quad.glb".into(), bytes: unnamed_quad_glb(true), warnings: Vec::new() };
        session.reimport_mesh(Some(file), false)?;
        assert_eq!(session.mesh.uv_set_count(), 2);
        Ok(())
    }

    #[test]
    fn extra_uv_sets_stay_in_the_files_without_expanding_cages_or_joined_high_polys() {
        let plain = unnamed_quad_glb(false);
        let extra = unnamed_quad_glb(true);
        let mut session = Session::from_mesh_bytes("low.glb", &extra, 128, "quad").unwrap();
        session.add_high_poly_bytes("first.glb", extra.clone()).unwrap();
        session.add_high_poly_bytes("second.glb", plain.clone()).unwrap();
        session.set_cage_bytes("cage.glb", extra.clone()).unwrap();
        let reopened = Session::from_project_bytes(&session.to_project_bytes().unwrap()).unwrap();
        let resaved = Session::from_project_bytes(&reopened.to_project_bytes().unwrap()).unwrap();

        for s in [&session, &reopened, &resaved] {
            let meshes = &s.doc.bake_meshes;
            let cage = meshes.cage.as_ref().unwrap();
            assert_eq!(meshes.high.len(), 2);
            assert_eq!(*meshes.high[0].bytes, extra);
            assert_eq!(*meshes.high[1].bytes, plain);
            assert_eq!(*cage.bytes, extra);
            assert_eq!(s.source.uv_set_count(), 2);
            for input in meshes.high.iter().chain([cage]) {
                assert!(input.mesh.extra_uvs.is_empty());
                assert_eq!(input.mesh.uvs, s.source.uvs);
            }
            let joined = &meshes.merged_high().unwrap().mesh;
            assert!(joined.extra_uvs.is_empty());
            assert_eq!(joined.uvs.len(), meshes.high.iter().map(|m| m.mesh.uvs.len()).sum::<usize>());
        }
    }

    #[test]
    fn extra_uv_sets_report_the_reader_limit_after_reopening_and_reimporting() {
        let warnings = |s: &Session| s.log.iter().filter(|entry| entry.message.contains("UV sets") && entry.message.contains("limit")).count();
        let bytes = quad_with_uv_sets(9);
        let session = Session::from_mesh_bytes("many.glb", &bytes, 128, "many").unwrap();
        assert_eq!(warnings(&session), 1);
        let mut reopened = Session::from_project_bytes(&session.to_project_bytes().unwrap()).unwrap();
        assert_eq!(crate::inspect::session(&reopened)["mesh"]["uvSetLimitReached"], true);
        assert_eq!(warnings(&reopened), 1);
        reopened.reimport_mesh(None, false).unwrap();
        assert_eq!(warnings(&reopened), 1);
        let file = texturecraft_formats::MeshFile { name: "few.glb".into(), bytes: unnamed_quad_glb(true), warnings: Vec::new() };
        reopened.reimport_mesh(Some(file), false).unwrap();
        assert_eq!(crate::inspect::session(&reopened)["mesh"]["uvSetLimitReached"], false);
        assert_eq!(warnings(&reopened), 0);

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("many.glb");
        std::fs::write(&path, bytes).unwrap();
        crate::execute(&mut reopened, "file.changeMesh", &json!({"path": path})).unwrap();
        assert_eq!(warnings(&reopened), 1);
    }

    #[test]
    fn extra_uv_sets_keep_the_cage_when_only_the_secondary_layout_changes() {
        let mut session = Session::from_mesh_bytes("quad.glb", &unnamed_quad_glb(false), 128, "quad").unwrap();
        session.doc.bake_meshes.cage = Some(crate::bake::BakeMesh {
            name: "cage".into(),
            folder: None,
            bytes: Default::default(),
            mesh: session.mesh.clone(),
            base_color: Vec::new(),
            fingerprint: 0,
        });
        reimport_extra_layout(&mut session).unwrap();
        assert!(session.doc.bake_meshes.cage.is_some());
    }

    #[test]
    fn extra_uv_sets_keep_the_world_strokes_when_only_the_secondary_layout_changes() {
        let mut session = Session::from_mesh_bytes("quad.glb", &unnamed_quad_glb(false), 128, "quad").unwrap();
        crate::execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let viewport = texturecraft_geom::glam::Vec2::splat(500.0);
        session.stroke_points(&[viewport * 0.5], viewport).unwrap();
        assert!(session.project_file().stroke_replay.is_some());
        reimport_extra_layout(&mut session).unwrap();
        assert!(session.project_file().stroke_replay.is_some());
    }

    #[test]
    fn extra_uv_sets_live_only_on_the_source_for_a_tiled_mesh() {
        let mut glb = unnamed_quad_glb(true);

        // Stretch the two triangles across tiles 1001 and 1002
        let uv_start = glb.len() - 92 + 48;
        for vertex in [1, 2] {
            let offset = uv_start + vertex * 2 * size_of::<f32>();
            glb[offset..offset + size_of::<f32>()].copy_from_slice(&2.0_f32.to_le_bytes());
        }

        let session = Session::from_mesh_bytes("quad.glb", &glb, 128, "quad").unwrap();
        let reopened = Session::from_project_bytes(&session.to_project_bytes().unwrap()).unwrap();
        for s in [&session, &reopened] {
            assert_ne!(s.mesh.uvs, s.source.uvs);
            assert_eq!(s.source.extra_uvs[0], s.source.uvs);
            assert!(s.mesh.extra_uvs.is_empty());
            assert_eq!(crate::inspect::session(s)["mesh"]["uvSets"], 2);
        }
    }

    #[test]
    fn extra_uv_sets_over_budget_leave_the_saved_layout_and_stroke_replay_intact() {
        let glb = unnamed_quad_glb(true);
        let mut session = Session::from_mesh_bytes_with_uvs("quad.glb", &glb, 128, "quad", None, true).unwrap();
        assert_ne!(session.source.uvs, session.source.extra_uvs[0]);
        crate::execute(&mut session, "layer.add.paint", &json!({})).unwrap();
        let viewport = Vec2::splat(500.0);
        session.stroke_points(&[viewport * 0.5], viewport).unwrap();
        let bytes = session.to_project_bytes().unwrap();
        let saved = texturecraft_formats::load_project_bytes(&bytes).unwrap();
        assert!(saved.stroke_replay.is_some());
        assert!(!saved.pixels.layers.is_empty());

        // The flat-shaded quad has one vertex per corner. The first budget admits
        // that array but cannot also fit its remap onto the saved layout
        let first_copy = (session.source.indices.len() * size_of::<Vec2>()) as u64;
        for budget in [first_copy, 0] {
            let mut reopened = Session::from_project_file_with_uv_budget(saved.clone(), budget).unwrap();

            assert!(reopened.source.same_paint_geometry(&session.source));
            assert_eq!(reopened.texture_set_of_material(0), session.texture_set_of_material(0));
            assert!(reopened.source.extra_uvs.is_empty());
            assert_eq!(crate::inspect::session(&reopened)["mesh"]["omittedUvSets"], 1);
            assert!(reopened.log.iter().any(|entry| entry.message.contains("UV sets") && entry.message.contains("memory budget")));
            assert!(reopened.project_file().stroke_replay.is_some());

            let recovered = Session::from_project_bytes(&reopened.to_project_bytes().unwrap()).unwrap();
            assert_eq!(recovered.source.extra_uvs, session.source.extra_uvs);
            crate::execute(&mut reopened, "textureSet.resolution", &json!({"resolution": 256})).unwrap();
            assert!(reopened.log.iter().any(|entry| entry.message.contains("Replayed 1 recorded paint strokes")));
        }
    }

    #[test]
    fn extra_uv_sets_are_reported_on_import_and_project_reopen() {
        for extra in [false, true] {
            let session = Session::from_mesh_bytes("dir/quad.glb", &unnamed_quad_glb(extra), 128, "quad").unwrap();
            let reopened = Session::from_project_bytes(&session.to_project_bytes().unwrap()).unwrap();
            for s in [&session, &reopened] {
                assert_eq!(crate::inspect::session(s)["mesh"]["uvSets"], 1 + usize::from(extra));
                if extra {
                    assert_eq!(s.mesh.extra_uvs[0], s.mesh.uvs);
                }
            }
        }
    }

    #[test]
    fn unnamed_parts_keep_their_names_and_masks_through_save_and_reopen() {
        let glb = unnamed_quad_glb(false);
        let mut s = Session::from_mesh_bytes("dir/quad.glb", &glb, 128, "quad").unwrap();
        let parts = |s: &mut Session| crate::execute(s, "textureSet.parts", &Value::Null).unwrap();
        assert_eq!(parts(&mut s), json!(["quad"]));
        crate::execute(&mut s, "layer.add.fill", &json!({"color": [1.0, 0.0, 0.0]})).unwrap();
        crate::execute(&mut s, "layer.set", &json!({"geometryMask": ["quad"]})).unwrap();
        let mut back = Session::from_project_bytes(&s.to_project_bytes().unwrap()).unwrap();
        assert_eq!(parts(&mut back), json!(["quad"]), "the reopened mesh names its part as the import did");
        crate::execute(&mut back, "file.reimportMesh", &Value::Null).unwrap();
        assert_eq!(parts(&mut back), json!(["quad"]), "and so does a reimport of the stored mesh");
        // Projects saved before the file name was kept read the mesh as before.
        let mut old = back.project_file();
        old.project.mesh_file.clear();
        let mut old = Session::from_project_bytes(&texturecraft_formats::save_project_bytes(&old).unwrap()).unwrap();
        assert_eq!(parts(&mut old), json!(["mesh"]));
    }
}

#[cfg(all(test, target_pointer_width = "32"))]
mod index_tests {
    use super::*;

    #[test]
    fn export_rejects_an_index_that_would_wrap_to_the_first_set() {
        let mut session = Session::new_project("t", primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();
        let wrapped_index = u64::from(u32::MAX) + 1;

        assert!(crate::execute(&mut session, "export.plan", &json!({ "ts": wrapped_index })).is_err());
        assert!(crate::execute(&mut session, "export.plan", &json!({ "ts": [wrapped_index] })).is_err());
    }
}
