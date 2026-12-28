//! Mesh-map baking commands (the "Bake Mesh Maps" window): bake settings, the
//! high-definition mesh list, the cage, and running a bake. Bakes cast their rays on the GPU
//! tracer the app installs ([`install_gpu_tracer`]) and on the CPU otherwise.

use super::model_patch;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use texturecraft_core::BakePaintTarget;

use super::{BakeCageInputs, BakeDistanceLimits, HighPolyLoad, MergedHigh};
use crate::{BakeMesh, BakeTask, StreamedBake};
use serde_json::{Value, json};
use texturecraft_bake::tracing::Tracer;
use texturecraft_bake::{BakeOutput, BakePaintMap, MAX_RAYS, Progress};
use texturecraft_core::{
    BackfaceMode, BakeAntialiasing, BakeResolution, BakeSettings, BakeSource, BakeSyncGroup, BakedMap, CurvatureMethod, PositionAxis, PositionMode,
    RayDistribution, RaySettings, SelfOcclusion,
};
use texturecraft_geom::Mesh;

use crate::commands::{CommandSpec, always, bad, boolp, f32p, strp, u64p};
use crate::{EngineError, Result, Session, cmd};

/// Undo step names of the bake mesh edits
pub(super) const ADD_HIGH_POLY_LABEL: &str = "Add high poly mesh";
const REMOVE_HIGH_POLY_LABEL: &str = "Remove high poly mesh";
const SET_CAGE_LABEL: &str = "Load cage mesh";
const REMOVE_CAGE_LABEL: &str = "Remove cage mesh";

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "bake.run",
            "Bake mesh maps",
            ["Mode"],
            None,
            "{ts?: index|[indices]|\"all\"|\"selected\", cpu?: true (skip the GPU), ...bake.settings parameters except exactTargets} → {baked, tracer: [where each set's rays ran]}; settings reach sync partners, only the requested sets bake",
            always,
            bake_run
        ),
        cmd!(
            "bake.settings",
            "Bake settings",
            [],
            None,
            "{ts?: index|[indices]|\"all\"|\"selected\" (default: the active set), exactTargets?: true (edit only the named sets without propagating to sync partners), model?: complete nested BakeSettings (named enum values), preserveEnabled?: keep each texture set enabled flag when replacing the model, preset?: allow legacy flat-parameter ranges for the model, patch?: nested BakeSettings fields to update after model (omitted fields stay unchanged, null clears optional fields), resolution?, outputSizeLinked?: true (height follows width)|false (retain each set's effective height), antialiasing?: 1|2|4|8, dilation?, ao?: {rays?, maxDistance?, spread?: degrees (180 = hemisphere), distribution?: cosine|uniform, ignoreBackface?: never|always|byMeshName, selfOcclusion?: always|sameMeshName}, thickness?: {rays?, maxDistance?, spread?, distribution?}, bentNormal?: {rays?, maxDistance?, spread?, distribution?}, rays?, maxDistance? (all three ray maps), curvatureMethod?: normalMap|mesh, positionOneAxis?: true (keep an existing axis or choose X)|false (use all axes), positionMode?: boundingBox|boundingSphere|none, maps?: [ids], invertMaps?: true (invert each target's checks after maps), enabled?, invertEnabled?: true (flip each target's enabled flag), useLowAsHigh?, maxFrontal?, maxRear?, averageNormals?, lowSuffix?, highSuffix?}",
            always,
            settings
        ),
        cmd!(
            "bake.highPoly.add",
            "Add high definition mesh",
            [],
            None,
            "{path} — a mesh file (glb, gltf, fbx, dae, usd, usda, usdc, usdz, abc, obj, ply, stl; base color textures from glTF, embedded FBX media, usdz packages and image files next to a .gltf or USD layer supply opacity)",
            always,
            high_add
        ),
        cmd!("bake.highPoly.remove", "Remove high definition mesh", [], None, "{index? | name? | all?: true}", always, high_remove),
        cmd!("bake.highPoly.list", "List high definition meshes", [], None, "{}", always, |s, _| Ok(meshes_json(s))),
        cmd!("bake.cage.set", "Load cage mesh", [], None, "{path} — a mesh with the low poly's triangles", always, cage_set),
        cmd!("bake.cage.clear", "Remove cage mesh", [], None, "{}", always, |s, _| {
            if s.doc.bake_meshes.cage.is_some() {
                let before = s.doc.clone();
                s.doc.bake_meshes.cage = None;
                s.push_history(REMOVE_CAGE_LABEL, before);
            }
            Ok(meshes_json(s))
        }),
    ]
}

/// A mesh file as saved in a project: (file name, bytes).
type MeshFile = (String, Vec<u8>);

static GPU_TRACER: OnceLock<Arc<dyn Tracer>> = OnceLock::new();
/// Whether bakes may use the installed GPU tracer (Settings > Enable GPU raytracing).
static GPU_RAYTRACING: AtomicBool = AtomicBool::new(true);

/// Cast bake rays with `tracer` (the apps install the render crate's GPU baker at start-up);
/// the first call wins.
pub fn install_gpu_tracer(tracer: Arc<dyn Tracer>) {
    let _ = GPU_TRACER.set(tracer);
}

/// Let bakes cast their rays on the installed GPU tracer (`true`, the default) or keep them on
/// the CPU (`false`). Applies to bakes started afterwards.
pub fn set_gpu_raytracing(enabled: bool) {
    GPU_RAYTRACING.store(enabled, Ordering::Relaxed);
}

/// The tracer a bake starting now uses: the installed one while GPU raytracing is on, else none (the CPU)
fn chosen_tracer(installed: Option<&Arc<dyn Tracer>>, enabled: bool) -> Option<Arc<dyn Tracer>> {
    // The coverage build bakes on the CPU, the fallback every GPU failure takes anyway. Its tests run on
    // a headless runner, and the bake's GPU device is created on a worker thread there: tearing that
    // GL context down crashes the test process at exit (a wgpu-hal GLES `BadDisplay` panic, or a
    // SIGSEGV in the driver), which took a different test down on every run. The compute shaders are
    // never line-covered, so nothing is lost.
    if cfg!(coverage) {
        return None;
    }

    installed.filter(|_| enabled).cloned()
}

/// A mesh file name made unique among `taken` (and safe as a project file entry)
pub(super) fn unique_name(file_name: &str, taken: &[&str]) -> String {
    let leaf = std::path::Path::new(file_name).file_name().and_then(|n| n.to_str()).unwrap_or("mesh");
    let base = texturecraft_formats::sanitize_resource_name(leaf);
    let mut name = base.clone();
    let mut suffix = 2;
    while taken.contains(&name.as_str()) {
        name = format!("{suffix}_{base}");
        suffix += 1;
    }
    name
}

pub(super) fn parse_mesh(file_name: &str, bytes: Vec<u8>) -> Result<BakeMesh> {
    let imported = texturecraft_formats::import_high_poly_bytes(file_name, &bytes).map_err(|e| EngineError::Other(format!("{file_name}: {e}")))?;
    let base_color = imported.base_color.into_iter().map(|c| c.map(Arc::new)).collect();
    let folder = std::path::Path::new(file_name).parent().map(|folder| folder.display().to_string()).filter(|folder| !folder.is_empty());
    let fingerprint = texturecraft_core::fingerprint(&bytes);
    Ok(BakeMesh { name: file_name.to_string(), folder, bytes: Arc::new(bytes), mesh: Arc::new(imported.mesh), base_color, fingerprint })
}

impl Session {
    /// Upper limits of the bake distances for the low poly, measured once per loaded mesh (a UV layout change keeps its positions)
    pub fn bake_distance_limits(&self) -> BakeDistanceLimits {
        *self.bake_distance_limits.get_or_init(|| BakeDistanceLimits::of(&self.source))
    }

    /// The bake of texture set `texture_set`'s checked maps
    pub fn bake_task(&self, texture_set: usize) -> Result<BakeTask> {
        self.bake_task_of(texture_set, None)
    }

    /// A task that bakes only `maps` of texture set `texture_set`, checked or not; its other baked maps stay as they are
    pub fn bake_task_for(&self, texture_set: usize, maps: &[BakedMap]) -> Result<BakeTask> {
        self.bake_task_of(texture_set, Some(maps))
    }

    /// The bake of texture set `texture_set`'s map `map` alone, checked or not
    pub fn bake_task_only(&self, texture_set: usize, map: BakedMap) -> Result<BakeTask> {
        self.bake_task_of(texture_set, Some(&[map]))
    }

    /// Prepare a display-only bake, retaining previous pixels only for the displayed map's excluded UV tiles
    pub fn bake_map_preview_task(&self, texture_set: usize, map: BakedMap) -> Result<BakeTask> {
        let mut task = self.bake_task_only(texture_set, map)?;
        task.previous_maps.maps.retain(|&previous_map, _| previous_map == map);
        Ok(task)
    }

    fn bake_task_of(&self, texture_set: usize, only: Option<&[BakedMap]>) -> Result<BakeTask> {
        let set = self.doc.project.texture_set(texture_set)?;
        if !set.has_enabled_bake_tiles() {
            return Err(EngineError::Other(format!("texture set {} has no UV tiles selected for baking", set.name)));
        }

        let mut settings = set.bake.clone();
        if let Some(maps) = only {
            settings.maps.select(maps.iter().copied());
        }

        // Read from the maps that bake, so a map baked alone while unchecked still gets the colours
        let needs_low_color = settings.maps.enabled().any(|map| settings.maps.reads_material_colors(map));
        let low_base_color = if needs_low_color && (settings.high_poly.use_low_as_high || self.doc.bake_meshes.high.is_empty()) {
            self.doc
                .bake_meshes
                .low_base_color
                .get_or_init(|| match &self.mesh_source {
                    Some((extension, bytes)) => texturecraft_formats::import_high_poly_bytes(&format!("mesh.{extension}"), bytes)
                        .map(|imported| Arc::new(imported.base_color.into_iter().map(|color| color.map(Arc::new)).collect()))
                        .map_err(|error| error.to_string()),
                    None => Ok(Arc::new(Vec::new())),
                })
                .clone()
                .map_err(EngineError::Other)?
        } else {
            Arc::new(Vec::new())
        };

        let high = self.bake_high(texture_set)?;
        let cage = self.bake_cage(texture_set, high.is_some())?;
        let skew = self.bake_paint(texture_set, high.is_some(), BakePaintTarget::Skew)?;
        let cage_paint = self.bake_paint(texture_set, high.is_some(), BakePaintTarget::Cage)?;

        let grid = set.tile_grid();
        let tiles = grid.map_or((1, 1), |grid| (grid.cols, grid.rows));
        let excluded_tiles: Vec<_> = set.uv_tiles.iter().filter(|tile| set.bake_excluded_tiles.contains(tile)).filter_map(|tile| grid?.block(*tile)).collect();
        let previous_maps = if excluded_tiles.is_empty() { Default::default() } else { self.doc.baked.get(&texture_set).cloned().unwrap_or_default() };

        let tracer = chosen_tracer(GPU_TRACER.get(), GPU_RAYTRACING.load(Ordering::Relaxed));
        let sources = self.task_bake_sources(set, settings.maps.enabled());

        Ok(BakeTask {
            mesh_id: self.mesh_id,
            low_base_color,
            ts: texture_set,
            mesh: self.bake_mesh(texture_set)?,
            bvh: self.bvh.clone(),
            material: set.material,
            settings,
            high,
            cage,
            skew,
            cage_paint,
            tiles,
            excluded_tiles,
            previous_maps,
            tracer,
            sources,
            painted_stroke: self.painted_strokes,
            region: None,
        })
    }

    /// What texture set `texture_set`'s bake reads to place its transfer rays; `None` when the set bakes without a high poly or misses its cage file
    pub fn bake_cage_inputs(&self, texture_set: usize) -> Result<Option<BakeCageInputs>> {
        let set = self.doc.project.texture_set(texture_set)?;
        let Some(high) = self.bake_high(texture_set)? else { return Ok(None) };
        let Ok(cage) = self.bake_cage(texture_set, true) else { return Ok(None) };

        Ok(Some(BakeCageInputs {
            mesh: self.bake_mesh(texture_set)?,
            bvh: self.bvh.clone(),
            material: set.material,
            settings: set.bake.clone(),
            high,
            cage,
            skew: self.bake_paint(texture_set, true, BakePaintTarget::Skew)?,
            cage_paint: self.bake_paint(texture_set, true, BakePaintTarget::Cage)?,
        }))
    }

    /// The merged high polys texture set `texture_set` bakes from, unless it bakes from the low poly
    fn bake_high(&self, texture_set: usize) -> Result<Option<MergedHigh>> {
        let set = self.doc.project.texture_set(texture_set)?;
        if set.bake.high_poly.use_low_as_high {
            return Ok(None);
        }

        // High polys that could not be merged must not quietly bake from the low poly
        let meshes = &self.doc.bake_meshes;
        if meshes.merged.is_none() && !meshes.high.is_empty() {
            return Err(EngineError::Other("the high poly meshes together hold more vertices or indices than one mesh can address".into()));
        }

        Ok(meshes.merged.clone())
    }

    /// Texture set `texture_set`'s cage mesh when it bakes from a high poly with a Custom File cage
    fn bake_cage(&self, texture_set: usize, has_high: bool) -> Result<Option<Arc<Mesh>>> {
        let set = self.doc.project.texture_set(texture_set)?;
        if !has_high || set.bake.cage.kind != texturecraft_core::CageType::CustomFile {
            return Ok(None);
        }

        let cage = self.doc.bake_meshes.cage.as_ref().ok_or_else(|| EngineError::Other("Custom File requires a cage mesh".into()))?;
        Ok(Some(cage.mesh.clone()))
    }

    /// Texture set `texture_set`'s painted skew or cage map, used only when it bakes from a high poly
    fn bake_paint(&self, texture_set: usize, has_high: bool, target: BakePaintTarget) -> Result<Option<Arc<BakePaintMap>>> {
        let set = self.doc.project.texture_set(texture_set)?;
        let steers = has_high && (target != BakePaintTarget::Skew || set.bake.skew_applies());
        let paint = self.doc.bake_paint.get(&(texture_set, target)).filter(|_| steers);
        paint.map(|map| super::layout::paint_for_bake(map, set)).transpose()
    }

    /// The low poly texture set `texture_set` bakes: UV tiles of mixed resolutions move into its atlas
    pub(super) fn bake_mesh(&self, texture_set: usize) -> Result<Arc<Mesh>> {
        let set = self.doc.project.texture_set(texture_set)?;
        let has_material = set.material < self.source.materials.len().max(1);
        Ok(match set.tile_grid().filter(|_| has_material && !set.tile_resolutions.is_empty()) {
            Some(grid) => {
                let mut mesh = crate::session::working_mesh_copy(&self.source);
                mesh.map_material_uvs_with_options(set.material, crate::session::ATLAS_MAP, |_, uv| {
                    texturecraft_geom::glam::Vec2::from_array(grid.to_atlas(uv.to_array()))
                })?;
                Arc::new(mesh)
            }
            None => self.mesh.clone(),
        })
    }

    /// Store a finished bake as one undo step
    pub fn apply_bake(&mut self, texture_set: usize, output: BakeOutput) -> Result<()> {
        let tracer = output.tracer.clone();
        self.edit("Bake mesh maps", |session| session.store_bake(texture_set, output, None))?;
        self.log.info("Baker", format!("Baked texture set {texture_set} ({tracer})"));
        Ok(())
    }

    /// Apply a streamed bake like [`Session::apply_bake`], keeping the buffers the preview that showed them shares
    pub fn apply_streamed_bake(&mut self, texture_set: usize, output: StreamedBake) -> Result<()> {
        if self.mesh_id != output.mesh_id || texture_set != output.texture_set {
            return Err(EngineError::Other("The bake belongs to another mesh or texture set.".into()));
        }

        let tracer = output.tracer.clone();
        self.edit("Bake mesh maps", |session| {
            session.store_bake_maps(texture_set, output.resolution, output.height, output.maps, Some((&output.sources, output.painted_stroke)))
        })?;
        self.log.info("Baker", format!("Baked texture set {texture_set} ({tracer})"));
        Ok(())
    }

    /// Store `output`, recording what its maps were baked from when known (see [`Session::record_bake_sources`])
    fn store_bake(&mut self, texture_set: usize, output: BakeOutput, recorded: Option<(&BTreeMap<BakedMap, BakeSource>, u64)>) -> Result<()> {
        let maps = output.maps.into_iter().map(|(map, pixels)| (map, Arc::new(pixels))).collect();
        self.store_bake_maps(texture_set, output.resolution, output.height, maps, recorded)
    }

    pub(super) fn store_bake_maps(
        &mut self,
        texture_set: usize,
        resolution: u32,
        height: u32,
        maps: BTreeMap<BakedMap, Arc<Vec<f32>>>,
        recorded: Option<(&BTreeMap<BakedMap, BakeSource>, u64)>,
    ) -> Result<()> {
        let stored: Vec<BakedMap> = maps.keys().copied().collect();
        let entry = self.doc.baked.entry(texture_set).or_default();
        let size_changed = entry.resolution != resolution || entry.maps.keys().any(|map| entry.height(*map) != height);
        crate::meshmap_cmds::detach_imported_sources(&mut self.doc.project, texture_set, |map| size_changed || maps.contains_key(&map));
        if size_changed {
            entry.maps.clear();
        }

        entry.resolution = resolution;
        entry.maps.extend(maps);
        self.doc.project.texture_set_mut(texture_set)?.baked = entry.maps.keys().copied().collect();
        self.record_bake_sources(texture_set, recorded, &stored)
    }

    /// Bake texture set `texture_set` now (blocking), on the CPU when `cpu`; returns where the rays ran
    pub fn bake_now(&mut self, texture_set: usize, cpu: bool) -> Result<String> {
        let mut task = self.bake_task(texture_set)?;
        if cpu {
            task.tracer = None;
        }

        let output = task.run(&Progress::new())?;
        let tracer = output.tracer.clone();
        self.edit("Bake mesh maps", |session| session.store_bake(texture_set, output, Some((&task.sources, task.painted_stroke))))?;
        self.log.info("Baker", format!("Baked texture set {texture_set} ({tracer})"));
        Ok(tracer)
    }

    /// Add a high-definition mesh from file bytes as one undo step; every texture set then bakes from the high polys. Returns its name
    pub fn add_high_poly_bytes(&mut self, file_name: &str, bytes: Vec<u8>) -> Result<String> {
        let file = texturecraft_formats::MeshFile { name: file_name.to_string(), bytes, warnings: Vec::new() };
        let load = HighPolyLoad::prepare(&self.doc.bake_meshes, file)?;
        self.apply_high_poly_load(load)
    }

    /// Remove high-definition mesh `index` as one undo step
    pub fn remove_high_poly(&mut self, index: usize) -> Result<BakeMesh> {
        if index >= self.doc.bake_meshes.high.len() {
            return Err(EngineError::Other(format!("no high poly mesh {index}")));
        }

        let before = self.doc.clone();
        let removed = self.doc.bake_meshes.high.remove(index);
        if let Err(e) = self.doc.bake_meshes.rebuild() {
            self.log.warn("Baker", e);
        }
        self.push_history(REMOVE_HIGH_POLY_LABEL, before);
        Ok(removed)
    }

    /// Use a cage mesh (same triangles as the low poly) from file bytes as one undo step. Returns its name
    pub fn set_cage_bytes(&mut self, file_name: &str, bytes: Vec<u8>) -> Result<String> {
        let cage = self.cage_from_bytes(file_name, bytes)?;
        let name = cage.name.clone();
        let before = self.doc.clone();
        self.doc.bake_meshes.cage = Some(cage);
        self.push_history(SET_CAGE_LABEL, before);
        Ok(name)
    }

    /// Parse a cage mesh file, refusing one whose triangles are not the low poly's
    fn cage_from_bytes(&self, file_name: &str, bytes: Vec<u8>) -> Result<BakeMesh> {
        let mut cage = parse_mesh(file_name, bytes)?;
        if cage.mesh.triangle_count() != self.mesh.triangle_count() {
            return Err(EngineError::Other(format!(
                "the cage has {} triangles but the low poly has {}; export the cage from the low poly",
                cage.mesh.triangle_count(),
                self.mesh.triangle_count()
            )));
        }

        cage.name = unique_name(file_name, &[]);
        cage.base_color.clear();
        Ok(cage)
    }

    /// Add mesh file `file` as a high poly or the cage, logging what it could not fold in; replies `{name, meshes}` like `bake.highPoly.add` / `bake.cage.set`
    pub fn add_bake_mesh(&mut self, file: texturecraft_formats::MeshFile, cage: bool) -> Result<Value> {
        let name = if cage {
            let name = self.set_cage_bytes(&file.name, file.bytes)?;
            self.log.warnings("Baker", file.warnings);
            name
        } else {
            let load = HighPolyLoad::prepare(&self.doc.bake_meshes, file)?;
            self.apply_high_poly_load(load)?
        };
        Ok(json!({ "name": name, "meshes": meshes_json(self) }))
    }

    /// Restore the bake meshes saved in a project file; unreadable ones are logged and skipped
    pub(crate) fn load_bake_meshes(&mut self, high: Vec<MeshFile>, cage: Option<MeshFile>) {
        for (name, bytes) in high {
            match parse_mesh(&name, bytes) {
                Ok(m) => self.doc.bake_meshes.high.push(m),
                Err(e) => self.log.warn("Baker", format!("skipped high poly mesh: {e}")),
            }
        }
        if let Err(e) = self.doc.bake_meshes.rebuild() {
            self.log.warn("Baker", e);
        }
        if let Some((name, bytes)) = cage {
            match self.cage_from_bytes(&name, bytes) {
                Ok(cage) => self.doc.bake_meshes.cage = Some(cage),
                Err(e) => self.log.warn("Baker", format!("skipped cage mesh: {e}")),
            }
        }
    }

    pub(crate) fn load_bake_paint(&mut self, maps: BTreeMap<(usize, BakePaintTarget), texturecraft_formats::BakePaintData>) {
        for (key, data) in maps {
            if key.0 >= self.doc.project.texture_sets.len() {
                self.log.warn("Baker", format!("skipped bake paint map for missing texture set {}", key.0));
                continue;
            }

            let map = BakePaintMap { width: data.width, height: data.height, values: data.values };
            match map.validate() {
                Ok(()) => {
                    self.doc.bake_paint.insert(key, Arc::new(map));
                }
                Err(error) => self.log.warn("Baker", format!("skipped bake paint map: {error}")),
            }
        }
    }
}

/// `bake.highPoly.list`: the high polys and the cage (also part of `project.inspect`).
pub fn meshes_json(s: &Session) -> Value {
    let one = |m: &BakeMesh| json!({ "name": m.name, "triangles": m.mesh.triangle_count(), "parts": m.mesh.submeshes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>() });
    let painted = |target| s.doc.bake_paint.get(&(s.ts(), target)).map(|map| json!({ "width": map.width, "height": map.height }));
    json!({ "highPoly": s.doc.bake_meshes.high.iter().map(one).collect::<Vec<_>>(), "cage": s.doc.bake_meshes.cage.as_ref().map(one), "skew": painted(BakePaintTarget::Skew), "paintedCage": painted(BakePaintTarget::Cage), "paintMaps": s.doc.bake_paint.iter().map(|((texture_set, target), map)| {
        let default = match target { BakePaintTarget::Cage => 1.0, BakePaintTarget::Skew => 0.0 };
        json!({"textureSet": texture_set, "target": target, "width": map.width, "height": map.height, "paintedTexels": map.values.iter().filter(|value| **value != default).count()})
    }).collect::<Vec<_>>() })
}

#[cfg(not(target_arch = "wasm32"))]
fn read_mesh_file(cmd: &str, p: &Value) -> Result<texturecraft_formats::MeshFile> {
    let path = strp(p, "path").ok_or_else(|| bad(cmd, "`path` is required"))?;
    crate::file_cmds::read_mesh(cmd, path)
}

#[cfg(target_arch = "wasm32")]
fn read_mesh_file(_: &str, _: &Value) -> Result<texturecraft_formats::MeshFile> {
    Err(EngineError::Other("file paths are not available in the browser; use the bake panel's file picker".into()))
}

fn high_add(s: &mut Session, p: &Value) -> Result<Value> {
    s.add_bake_mesh(read_mesh_file("bake.highPoly.add", p)?, false)
}

fn high_remove(s: &mut Session, p: &Value) -> Result<Value> {
    if boolp(p, "all") == Some(true) {
        if !s.doc.bake_meshes.high.is_empty() {
            let before = s.doc.clone();
            s.doc.bake_meshes.high.clear();
            s.doc.bake_meshes.merged = None;
            s.push_history(REMOVE_HIGH_POLY_LABEL, before);
        }
        return Ok(meshes_json(s));
    }

    let index = match (u64p(p, "index"), strp(p, "name")) {
        (Some(i), _) => usize::try_from(i).unwrap_or(usize::MAX),
        (None, Some(n)) => s.doc.bake_meshes.high.iter().position(|h| h.name == n).ok_or_else(|| bad("bake.highPoly.remove", format!("no high poly `{n}`")))?,
        (None, None) => return Err(bad("bake.highPoly.remove", "`index`, `name` or `all` is required")),
    };
    s.remove_high_poly(index)?;
    Ok(meshes_json(s))
}

fn cage_set(s: &mut Session, p: &Value) -> Result<Value> {
    s.add_bake_mesh(read_mesh_file("bake.cage.set", p)?, true)
}

/// Texture sets named by `ts` (default: the active one)
pub(super) fn sets_param(session: &Session, command: &str, params: &Value) -> Result<Vec<usize>> {
    let set_count = session.set_count();
    let parse_index = |value: &Value| {
        value
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| *index < set_count)
            .ok_or_else(|| bad(command, format!("invalid texture set {value}")))
    };

    match params.get("ts") {
        Some(Value::String(selection)) if selection == "all" => Ok((0..set_count).collect()),
        Some(Value::String(selection)) if selection == "selected" => {
            Ok(session.doc.project.texture_sets.iter().enumerate().filter_map(|(index, set)| set.bake.common.is_enabled.then_some(index)).collect())
        }
        Some(Value::Array(indices)) => indices.iter().map(parse_index).collect(),
        Some(value) => Ok(vec![parse_index(value)?]),
        None => Ok(vec![session.ts()]),
    }
}

/// Parameters shared by the current bake command and UI
pub fn settings_params(settings: &BakeSettings) -> Value {
    let mut ao = rays_params(&settings.maps.ao.parameters.rays);
    ao["ignoreBackface"] = match settings.maps.ao.parameters.ignore_backface {
        BackfaceMode::Never => "never",
        BackfaceMode::Always => "always",
        BackfaceMode::ByMeshName => "byMeshName",
    }
    .into();
    ao["selfOcclusion"] = match settings.maps.ao.parameters.self_occlusion {
        SelfOcclusion::Always => "always",
        SelfOcclusion::SameMeshName => "sameMeshName",
    }
    .into();

    json!({
        "resolution": settings.common.resolution.pixels(),
        "antialiasing": settings.common.antialiasing.samples_per_axis(),
        "dilation": settings.common.dilation,
        "ao": ao,
        "thickness": rays_params(&settings.maps.thickness.parameters.rays),
        "bentNormal": rays_params(&settings.maps.bent_normal.parameters.rays),
        "curvatureMethod": match settings.maps.curvature.parameters.method { CurvatureMethod::NormalMap => "normalMap", CurvatureMethod::Mesh => "mesh" },
        "positionMode": match settings.maps.position.parameters.normalization { PositionMode::BoundingBox => "boundingBox", PositionMode::BoundingSphere => "boundingSphere", PositionMode::None => "none" },
        "maps": settings.maps.enabled().map(|m| m.id()).collect::<Vec<_>>(),
        "enabled": settings.common.is_enabled,
        "useLowAsHigh": settings.high_poly.use_low_as_high,
        "maxFrontal": settings.cage.max_frontal,
        "maxRear": settings.cage.max_rear,
        "averageNormals": settings.cage.average_normals,
        "lowSuffix": settings.high_poly.low_suffix,
        "highSuffix": settings.high_poly.high_suffix,
    })
}

/// Apply only the bake parameters supplied by the caller
fn apply_settings(settings: &mut BakeSettings, params: &Value, command: &str, exact_targets: bool, limits: BakeDistanceLimits) -> Result<()> {
    const MAX_SUFFIX_CHARS: usize = 64;

    if let Some(model) = params.get("model") {
        let replacement: BakeSettings = serde_json::from_value(model.clone()).map_err(|error| bad(command, error.to_string()))?;
        validate_model_settings(&replacement, command, boolp(params, "preset") == Some(true), None, limits, [false; 2], [false; 3])?;
        let (is_enabled, sync) = (settings.common.is_enabled, std::mem::take(&mut settings.sync));

        // Sync membership is not a setting: only `bake.sync` changes it
        *settings = BakeSettings { sync, ..replacement };
        if boolp(params, "preserveEnabled") == Some(true) {
            settings.common.is_enabled = is_enabled;
        }
    }

    let width_before_resize = settings.common.resolution;
    let cage_overrides = CAGE_DISTANCE_KEYS.map(|(_, flat)| f32p(params, flat));
    let flat_maximums = flat_occluder_distances(params);
    if let Some(patch) = params.get("patch") {
        if patch.get("sync").is_some() {
            return Err(bad(command, "use bake.sync to change sync membership"));
        }

        let mut model = json!(settings);
        model_patch::apply_patch(&mut model, patch, command)?;
        let mut updated: BakeSettings = serde_json::from_value(model).map_err(|error| bad(command, error.to_string()))?;
        if exact_targets {
            constrain_occluder_distances_after_mode_change(settings, &mut updated, patch, limits);
        }
        if params.pointer(SAMPLING_RADIUS_PATH).is_none() {
            constrain_sampling_radius_after_mode_change(settings, &mut updated, limits);
        }

        convert_cage_distances_after_mode_change(settings, &mut updated, params, limits);
        apply_flat_cage_distances(&mut updated, cage_overrides, limits);
        apply_flat_occluder_distances(&mut updated, flat_maximums, limits, command)?;
        validate_model_settings(
            &updated,
            command,
            false,
            Some(settings),
            limits,
            cage_overrides.map(|value| value.is_some()),
            flat_maximums.map(|value| value.is_some()),
        )?;
        *settings = updated;
    } else {
        apply_flat_cage_distances(settings, cage_overrides, limits);
        apply_flat_occluder_distances(settings, flat_maximums, limits, command)?;
    }

    if let Some(resolution) = u64p(params, "resolution") {
        settings.common.resolution = u32::try_from(resolution)
            .ok()
            .and_then(BakeResolution::from_pixels)
            .ok_or_else(|| bad(command, "resolution must be a power of two from 16 to 8192"))?;
    }

    if let Some(linked) = boolp(params, "outputSizeLinked") {
        let common = &mut settings.common;
        if linked {
            common.resolution_height = None;
        } else if common.resolution_height.is_none() {
            // An explicit null clears the height before unlocking at the requested width
            let height = if params.pointer("/patch/common/resolution_height").is_some() { common.resolution } else { width_before_resize };
            common.resolution_height = Some(height);
        }
    }

    if let Some(antialiasing) = u64p(params, "antialiasing") {
        settings.common.antialiasing = u32::try_from(antialiasing)
            .ok()
            .and_then(BakeAntialiasing::from_samples_per_axis)
            .ok_or_else(|| bad(command, "antialiasing must be 1, 2, 4 or 8"))?;
    }

    if let Some(dilation) = u64p(params, "dilation") {
        settings.common.dilation = dilation.min(u64::from(MAX_DILATION_PIXELS)) as u32;
    }

    // Per-map values override the remaining shared ray settings
    for ((_, flat), rays) in OCCLUDER_MAP_KEYS.into_iter().zip([
        &mut settings.maps.ao.parameters.rays,
        &mut settings.maps.thickness.parameters.rays,
        &mut settings.maps.bent_normal.parameters.rays,
    ]) {
        apply_rays(rays, params, command)?;
        apply_rays(rays, &params[flat], command)?;
    }

    if let Some(ao) = params.get("ao") {
        if let Some(value) = ao.get("ignoreBackface") {
            let mode = value.as_str().ok_or_else(|| bad(command, "ignoreBackface must be never, always or byMeshName"))?;
            settings.maps.ao.parameters.ignore_backface = match mode {
                "never" => BackfaceMode::Never,
                "always" => BackfaceMode::Always,
                "byMeshName" => BackfaceMode::ByMeshName,
                _ => return Err(bad(command, "ignoreBackface must be never, always or byMeshName")),
            };
        }

        if let Some(self_occlusion) = strp(ao, "selfOcclusion") {
            settings.maps.ao.parameters.self_occlusion = match self_occlusion {
                "always" => SelfOcclusion::Always,
                "sameMeshName" => SelfOcclusion::SameMeshName,
                _ => return Err(bad(command, "selfOcclusion must be always or sameMeshName")),
            };
        }
    }

    if let Some(one_axis) = boolp(params, "positionOneAxis") {
        let axis = &mut settings.maps.position.parameters.axis;
        if !one_axis {
            *axis = PositionAxis::All;
        } else if *axis == PositionAxis::All {
            *axis = PositionAxis::X;
        }
    }

    if let Some(position_mode) = strp(params, "positionMode") {
        settings.maps.position.parameters.normalization = match position_mode {
            "boundingBox" => PositionMode::BoundingBox,
            "boundingSphere" => PositionMode::BoundingSphere,
            "none" => PositionMode::None,
            _ => return Err(bad(command, "positionMode must be boundingBox, boundingSphere or none")),
        };
    }

    if let Some(value) = params.get("curvatureMethod") {
        let method = value.as_str().ok_or_else(|| bad(command, "curvatureMethod must be normalMap or mesh"))?;
        settings.maps.curvature.parameters.method = match method {
            "normalMap" => CurvatureMethod::NormalMap,
            "mesh" => CurvatureMethod::Mesh,
            _ => return Err(bad(command, "curvatureMethod must be normalMap or mesh")),
        };
    }

    for (key, setting) in [
        ("enabled", &mut settings.common.is_enabled),
        ("useLowAsHigh", &mut settings.high_poly.use_low_as_high),
        ("averageNormals", &mut settings.cage.average_normals),
    ] {
        if let Some(value) = boolp(params, key) {
            *setting = value;
        }
    }

    if let Some(maps) = params.get("maps").and_then(Value::as_array) {
        let selected = maps
            .iter()
            .map(|map| map.as_str().and_then(BakedMap::parse).ok_or_else(|| bad(command, format!("unknown mesh map {map}"))))
            .collect::<Result<Vec<_>>>()?;
        settings.maps.select(selected);
    }

    if boolp(params, "invertEnabled") == Some(true) {
        settings.common.is_enabled = !settings.common.is_enabled;
    }

    if boolp(params, "invertMaps") == Some(true) {
        for map in BakedMap::ALL {
            settings.maps.set_enabled(map, !settings.maps.is_enabled(map));
        }
    }

    for (key, setting) in [("lowSuffix", &mut settings.high_poly.low_suffix), ("highSuffix", &mut settings.high_poly.high_suffix)] {
        if let Some(suffix) = strp(params, key) {
            *setting = suffix.chars().take(MAX_SUFFIX_CHARS).collect();
        }
    }

    Ok(())
}

const MAX_DILATION_PIXELS: u32 = 256;
const MAX_MODEL_DILATION_PIXELS: u32 = 128;
const MAX_MODEL_SECONDARY_RAYS: u32 = 256;
const MAX_FLAT_CAGE_DISTANCE: f32 = 1.0;
const MAX_FLAT_RAY_DISTANCE: f32 = 10.0;

const CAGE_DISTANCE_KEYS: [(&str, &str); 2] = [("max_frontal", "maxFrontal"), ("max_rear", "maxRear")];
const OCCLUDER_MAP_KEYS: [(&str, &str); 3] = [("ao", "ao"), ("thickness", "thickness"), ("bent_normal", "bentNormal")];
const SAMPLING_RADIUS_PATH: &str = "/patch/maps/curvature/parameters/mesh/sampling_radius";

/// Smallest distance, radius or divisor a setting takes, so none is zero
const MIN_POSITIVE_SETTING: f32 = 0.00001;

/// Largest Min Occluder Distance
const MAX_MIN_OCCLUDER_DISTANCE: f32 = 1.0;

/// Widest ray spread, in degrees: a hemisphere
const MAX_SPREAD_DEGREES: f32 = 180.0;

/// Most rays per texel the mesh curvature casts
const MAX_CURVATURE_RAYS: u32 = 256;

/// Largest AO ground plane offset, in scene units
const MAX_GROUND_PLANE_OFFSET: f32 = 100.0;

/// Mesh curvature's value bounds stay within plus or minus this
const CURVATURE_VALUE_BOUND: f32 = 10.0;

/// Largest height map scaling divisor
const MAX_HEIGHT_SCALING_DIVISOR: f32 = 100.0;

/// Smallest Max Occluder Distance the short `maxDistance` form sets
const MIN_SHORT_FORM_RAY_DISTANCE: f32 = 0.001;

/// A batch mode change retains each set's occluder distance wherever it fits the newly selected units
fn constrain_occluder_distances_after_mode_change(before: &BakeSettings, after: &mut BakeSettings, patch: &Value, limits: BakeDistanceLimits) {
    for (name, previous, rays) in [
        ("ao", before.maps.ao.parameters.rays, &mut after.maps.ao.parameters.rays),
        ("thickness", before.maps.thickness.parameters.rays, &mut after.maps.thickness.parameters.rays),
        ("bent_normal", before.maps.bent_normal.parameters.rays, &mut after.maps.bent_normal.parameters.rays),
    ] {
        if rays.relative_to_bounding_box && !previous.relative_to_bounding_box && patch["maps"][name]["parameters"]["rays"].get("max_distance").is_none() {
            rays.max_distance = rays.max_distance.min(limits.occluder(true));
        }
    }
}

/// Clamp an omitted sampling radius to the destination unit's range
fn constrain_sampling_radius_after_mode_change(before: &BakeSettings, after: &mut BakeSettings, limits: BakeDistanceLimits) {
    let mesh = &mut after.maps.curvature.parameters.mesh;
    if mesh.relative_to_bounding_box != before.maps.curvature.parameters.mesh.relative_to_bounding_box {
        mesh.sampling_radius = mesh.sampling_radius.min(limits.sampling_radius(mesh.relative_to_bounding_box));
    }
}

fn flat_cage_limit(limits: BakeDistanceLimits, relative: bool) -> f32 {
    MAX_FLAT_CAGE_DISTANCE.max(limits.cage(relative))
}

fn apply_flat_cage_distances(settings: &mut BakeSettings, overrides: [Option<f32>; 2], limits: BakeDistanceLimits) {
    let maximum = flat_cage_limit(limits, settings.cage.relative_to_bounding_box);
    for (distance, value) in [&mut settings.cage.max_frontal, &mut settings.cage.max_rear].into_iter().zip(overrides) {
        if let Some(value) = value {
            *distance = value.clamp(0.0, maximum);
        }
    }
}

/// Switching the cage's Relative to Bounding Box converts each distance the caller leaves out from its value before, so the cage stays in place
fn convert_cage_distances_after_mode_change(before: &BakeSettings, after: &mut BakeSettings, params: &Value, limits: BakeDistanceLimits) {
    let relative = after.cage.relative_to_bounding_box;
    if relative == before.cage.relative_to_bounding_box {
        return;
    }

    // Dividing the rounded scene endpoint back can overshoot the relative limit by one ULP
    let relative_limit = limits.cage(true);
    let scene_endpoint = limits.convert(relative_limit, false);
    let previous = [before.cage.max_frontal, before.cage.max_rear];
    let distances = [&mut after.cage.max_frontal, &mut after.cage.max_rear];
    for ((key, flat_key), (previous, distance)) in CAGE_DISTANCE_KEYS.into_iter().zip(previous.into_iter().zip(distances)) {
        if params["patch"]["cage"].get(key).is_none() && f32p(params, flat_key).is_none() {
            *distance = if relative && previous == scene_endpoint { relative_limit } else { limits.convert(previous, relative) };
        }
    }
}

fn occluder_rays(settings: &BakeSettings) -> [RaySettings; 3] {
    [settings.maps.ao.parameters.rays, settings.maps.thickness.parameters.rays, settings.maps.bent_normal.parameters.rays]
}

fn validate_model_settings(
    settings: &BakeSettings,
    command: &str,
    from_preset: bool,
    previous: Option<&BakeSettings>,
    limits: BakeDistanceLimits,
    flat_cage_overrides: [bool; 2],
    flat_occluder_overrides: [bool; 3],
) -> Result<()> {
    let range = |name: &str, value: f32, minimum: f32, maximum: f32| {
        if value.is_finite() && (minimum..=maximum).contains(&value) { Ok(()) } else { Err(bad(command, format!("{name} must be in {minimum}..={maximum}"))) }
    };

    // A preset may contain scene distances saved before a mesh shrank
    let restores_scene_distance = |relative: bool| from_preset && !relative;

    // Legacy flat-parameter values from presets may stay as they are, but an edit uses the ordinary limits
    let keeps_dilation = previous.is_some_and(|previous| previous.common.dilation == settings.common.dilation);
    let max_dilation = if from_preset || keeps_dilation { MAX_DILATION_PIXELS } else { MAX_MODEL_DILATION_PIXELS };
    if settings.common.dilation > max_dilation {
        return Err(bad(command, format!("dilation must be at most {max_dilation}")));
    }

    let previous_rays = previous.map(occluder_rays).map_or([None; 3], |rays| rays.map(Some));
    for ((rays, previous_rays), flat_override) in occluder_rays(settings).into_iter().zip(previous_rays).zip(flat_occluder_overrides) {
        let keeps_count = previous_rays.is_some_and(|previous| previous.rays == rays.rays);
        let max_rays = if from_preset || keeps_count { MAX_RAYS } else { MAX_MODEL_SECONDARY_RAYS };
        if !(1..=max_rays).contains(&rays.rays) {
            return Err(bad(command, format!("secondary rays must be in 1..={max_rays}")));
        }

        let keeps_distance = previous_rays
            .is_some_and(|previous| previous.max_distance == rays.max_distance && previous.relative_to_bounding_box == rays.relative_to_bounding_box);
        let max_distance = if keeps_distance || restores_scene_distance(rays.relative_to_bounding_box) {
            f32::MAX
        } else if from_preset || flat_override {
            flat_occluder_limit(limits, rays.relative_to_bounding_box)
        } else {
            limits.occluder(rays.relative_to_bounding_box)
        };
        range("minimum occluder distance", rays.min_distance, MIN_POSITIVE_SETTING, MAX_MIN_OCCLUDER_DISTANCE)?;
        range("maximum occluder distance", rays.max_distance, MIN_POSITIVE_SETTING, max_distance)?;
        range("spread angle", rays.spread, 0.0, MAX_SPREAD_DEGREES)?;
        validate_ray_interval(&rays, command)?;
    }

    let curvature = &settings.maps.curvature.parameters;
    if !(1..=MAX_CURVATURE_RAYS).contains(&curvature.mesh.rays) {
        return Err(bad(command, format!("curvature rays must be in 1..={MAX_CURVATURE_RAYS}")));
    }

    if !curvature.mesh.auto_tonemapping && curvature.mesh.value_min >= curvature.mesh.value_max {
        return Err(bad(command, "curvature minimum must be below maximum"));
    }

    let keeps_radius = previous.is_some_and(|previous| {
        let previous = &previous.maps.curvature.parameters.mesh;
        previous.sampling_radius == curvature.mesh.sampling_radius && previous.relative_to_bounding_box == curvature.mesh.relative_to_bounding_box
    });
    let relative_radius = curvature.mesh.relative_to_bounding_box;
    let max_radius = if keeps_radius || restores_scene_distance(relative_radius) { f32::MAX } else { limits.sampling_radius(relative_radius) };
    range("sampling radius", curvature.mesh.sampling_radius, MIN_POSITIVE_SETTING, max_radius)?;

    // An unchanged distance stays valid after a reimport shrinks the mesh
    let relative = settings.cage.relative_to_bounding_box;
    let keeps_unit = previous.is_some_and(|previous| previous.cage.relative_to_bounding_box == settings.cage.relative_to_bounding_box);
    let keeps_frontal = keeps_unit && previous.is_some_and(|previous| previous.cage.max_frontal == settings.cage.max_frontal);
    let keeps_rear = keeps_unit && previous.is_some_and(|previous| previous.cage.max_rear == settings.cage.max_rear);
    for (name, value, keeps_distance, flat_override) in [
        ("frontal distance", settings.cage.max_frontal, keeps_frontal, flat_cage_overrides[0]),
        ("rear distance", settings.cage.max_rear, keeps_rear, flat_cage_overrides[1]),
    ] {
        let maximum = if keeps_distance || restores_scene_distance(relative) {
            f32::MAX
        } else if from_preset || flat_override {
            flat_cage_limit(limits, relative)
        } else {
            limits.cage(relative)
        };
        range(name, value, 0.0, maximum)?;
    }

    for (name, value, minimum, maximum) in [
        ("edge distance", settings.skew.edge_distance, 0.0, 1.0),
        ("edge contrast", settings.skew.edge_contrast, 0.0, 1.0),
        ("ground plane offset", settings.maps.ao.parameters.ground_plane.offset, 0.0, MAX_GROUND_PLANE_OFFSET),
        ("curvature details", curvature.normal_map.details, 0.0, 1.0),
        ("seams intensity", curvature.normal_map.seams_intensity, 0.0, 1.0),
        ("value bounds minimum", curvature.mesh.value_min, -CURVATURE_VALUE_BOUND, CURVATURE_VALUE_BOUND),
        ("value bounds maximum", curvature.mesh.value_max, -CURVATURE_VALUE_BOUND, CURVATURE_VALUE_BOUND),
        ("height scaling divisor", settings.maps.height.parameters.scaling_divisor, MIN_POSITIVE_SETTING, MAX_HEIGHT_SCALING_DIVISOR),
    ] {
        range(name, value, minimum, maximum)?;
    }

    Ok(())
}

/// Ray settings supported by the current bake command
fn rays_params(settings: &RaySettings) -> Value {
    json!({
        "rays": settings.rays,
        "maxDistance": settings.max_distance,
        "spread": settings.spread,
        "distribution": match settings.distribution {
            RayDistribution::Cosine => "cosine",
            RayDistribution::Uniform => "uniform",
        },
    })
}

/// Apply only the ray parameters supplied by the caller
fn apply_rays(settings: &mut RaySettings, params: &Value, command: &str) -> Result<()> {
    if let Some(count) = u64p(params, "rays") {
        settings.rays = count.clamp(1, u64::from(MAX_RAYS)) as u32;
    }

    if let Some(spread) = f32p(params, "spread") {
        settings.spread = spread.clamp(0.0, MAX_SPREAD_DEGREES);
    }

    if let Some(distribution) = strp(params, "distribution") {
        settings.distribution = match distribution {
            "cosine" => RayDistribution::Cosine,
            "uniform" => RayDistribution::Uniform,
            _ => return Err(bad(command, "distribution must be cosine or uniform")),
        };
    }

    Ok(())
}

fn flat_occluder_limit(limits: BakeDistanceLimits, relative: bool) -> f32 {
    MAX_FLAT_RAY_DISTANCE.max(limits.occluder(relative))
}

fn flat_occluder_distances(params: &Value) -> [Option<f32>; 3] {
    let shared = f32p(params, "maxDistance");
    OCCLUDER_MAP_KEYS.map(|(_, flat)| f32p(&params[flat], "maxDistance").or(shared))
}

fn validate_ray_interval(rays: &RaySettings, command: &str) -> Result<()> {
    if rays.min_distance > rays.max_distance {
        return Err(bad(command, "minimum occluder distance must not exceed maximum distance"));
    }

    Ok(())
}

fn apply_flat_occluder_distances(settings: &mut BakeSettings, maximums: [Option<f32>; 3], limits: BakeDistanceLimits, command: &str) -> Result<()> {
    let rays = [&mut settings.maps.ao.parameters.rays, &mut settings.maps.thickness.parameters.rays, &mut settings.maps.bent_normal.parameters.rays];
    for (rays, maximum) in rays.into_iter().zip(maximums) {
        if let Some(maximum) = maximum {
            rays.max_distance = maximum.clamp(MIN_SHORT_FORM_RAY_DISTANCE, flat_occluder_limit(limits, rays.relative_to_bounding_box));
            validate_ray_interval(rays, command)?;
        }
    }

    Ok(())
}

fn updated_settings(session: &Session, params: &Value, command: &str, exact_targets: bool, limits: BakeDistanceLimits) -> Result<Vec<(usize, BakeSettings)>> {
    // A malformed targeting flag must never silently widen a write to sync partners
    for flag in ["exactTargets", "outputSizeLinked", "positionOneAxis", "invertMaps", "invertEnabled"] {
        if params.get(flag).is_some_and(|value| !value.is_boolean()) {
            return Err(bad(command, format!("{flag} must be a boolean")));
        }
    }

    sets_param(session, command, params)?
        .into_iter()
        .map(|index| {
            let mut settings = session.doc.project.texture_set(index)?.bake.clone();
            apply_settings(&mut settings, params, command, exact_targets, limits)?;
            Ok((index, settings))
        })
        .collect()
}

fn set_settings(session: &mut Session, params: &Value, command: &str) -> Result<Vec<usize>> {
    let exact_targets = boolp(params, "exactTargets") == Some(true);
    let limits = session.bake_distance_limits();
    let targets = updated_settings(session, params, command, exact_targets, limits)?;
    let sets = targets.iter().map(|(index, _)| *index).collect();
    let next = if exact_targets { targets } else { with_sync_partners(&session.doc.project, targets, params, command, limits)? };

    super::sync_command::store(session, "Bake Settings", next)?;
    Ok(sets)
}

/// Share explicit distances, even when their numbers did not change with the unit
fn adjust_synced_distance_patch(before: &BakeSettings, settings: &BakeSettings, params: &Value, flat_maximums: [Option<f32>; 3], changed: &mut Value) {
    let has_model = params.get("model").is_some();
    if before.cage.relative_to_bounding_box != settings.cage.relative_to_bounding_box
        && let Some(cage) = changed["cage"].as_object_mut()
    {
        for ((nested, flat), distance) in CAGE_DISTANCE_KEYS.into_iter().zip([settings.cage.max_frontal, settings.cage.max_rear]) {
            if has_model || params["patch"]["cage"].get(nested).is_some() || f32p(params, flat).is_some() {
                cage.insert(nested.to_owned(), json!(distance));
            } else {
                cage.remove(nested);
            }
        }
    }

    for (((nested, _), flat), (before, rays)) in
        OCCLUDER_MAP_KEYS.into_iter().zip(flat_maximums).zip(occluder_rays(before).into_iter().zip(occluder_rays(settings)))
    {
        if before.relative_to_bounding_box != rays.relative_to_bounding_box
            && (has_model || flat.is_some() || params["patch"]["maps"][nested]["parameters"]["rays"].get("max_distance").is_some())
        {
            changed["maps"][nested]["parameters"]["rays"]["max_distance"] = json!(rays.max_distance);
        }
    }

    let mesh = settings.maps.curvature.parameters.mesh;
    if before.maps.curvature.parameters.mesh.relative_to_bounding_box != mesh.relative_to_bounding_box
        && let Some(mesh_patch) = changed["maps"]["curvature"]["parameters"]["mesh"].as_object_mut()
    {
        if has_model || params.pointer(SAMPLING_RADIUS_PATH).is_some() {
            mesh_patch.insert("sampling_radius".to_owned(), json!(mesh.sampling_radius));
        } else {
            mesh_patch.remove("sampling_radius");
        }
    }
}

fn partner_validation_baseline(before: &BakeSettings, updated: &BakeSettings) -> BakeSettings {
    let mut previous = before.clone();

    // Copied counts already passed validation on their targets and may come from the wider short form
    previous.common.dilation = updated.common.dilation;
    for (rays, updated) in [&mut previous.maps.ao.parameters.rays, &mut previous.maps.thickness.parameters.rays, &mut previous.maps.bent_normal.parameters.rays]
        .into_iter()
        .zip(occluder_rays(updated))
    {
        rays.rays = updated.rays;
    }

    previous
}

/// `targets` plus every set sharing a sync group with a target, which takes the fields the target changed in that group; fails when a set's values come out inconsistent
fn with_sync_partners(
    project: &texturecraft_core::Project,
    targets: Vec<(usize, BakeSettings)>,
    params: &Value,
    command: &str,
    limits: BakeDistanceLimits,
) -> Result<Vec<(usize, BakeSettings)>> {
    let targets: BTreeMap<usize, BakeSettings> = targets.into_iter().collect();

    // Each explicit target already has its final settings
    if targets.len() == project.texture_sets.len() {
        return Ok(targets.into_iter().collect());
    }

    // A mode switch derives a value per partner unless the caller supplied that value
    let unlock =
        boolp(params, "outputSizeLinked") == Some(false) && params.get("model").is_none() && params.pointer("/patch/common/resolution_height").is_none();
    let one_axis =
        boolp(params, "positionOneAxis") == Some(true) && params.get("model").is_none() && params.pointer("/patch/maps/position/parameters/axis").is_none();

    let has_model = params.get("model").is_some();
    let preset_model = has_model && boolp(params, "preset") == Some(true);
    let clamp_partner_radius = !has_model && params.pointer(SAMPLING_RADIUS_PATH).is_none();
    let flat_cage_overrides = CAGE_DISTANCE_KEYS.map(|(_, flat)| f32p(params, flat).is_some());
    let flat_maximums = flat_occluder_distances(params);
    let flat_occluder_overrides = flat_maximums.map(|value| value.is_some());

    let has_common_partner = project.texture_sets.iter().enumerate().any(|(index, set)| set.bake.sync.common && !targets.contains_key(&index));
    let mut next: BTreeMap<usize, BakeSettings> = BTreeMap::new();
    for (target, settings) in &targets {
        let Some(before) = project.texture_sets.get(*target).map(|set| &set.bake) else { continue };

        if before == settings {
            continue;
        }

        // Skip the model diff when a common-only edit has no partner outside the selection
        let changes_maps = before.maps != settings.maps;
        if !changes_maps && (!before.sync.common || !has_common_partner) {
            continue;
        }

        let Some(mut changed) = model_patch::changed_fields(&json!(before), &json!(settings)) else { continue };

        adjust_synced_distance_patch(before, settings, params, flat_maximums, &mut changed);

        for (partner, set) in project.texture_sets.iter().enumerate() {
            if targets.contains_key(&partner) || (!changes_maps && !set.bake.sync.common) {
                continue;
            }

            // Decode the patch once per partner even when several groups are shared
            let mut shared = std::iter::once(BakeSyncGroup::Common)
                .chain(BakedMap::ALL.map(BakeSyncGroup::Map))
                .filter(|&group| before.sync.shares(group) && set.bake.sync.shares(group))
                .peekable();
            if shared.peek().is_none() {
                continue;
            }

            let entry = next.entry(partner).or_insert_with(|| set.bake.clone());
            let mut model = json!(entry);
            model_patch::apply_patch(&mut model, &changed, command)?;
            let mut patched: BakeSettings = serde_json::from_value(model).map_err(|error| bad(command, error.to_string()))?;

            if unlock {
                let original = &set.bake.common;
                patched.common.resolution_height = Some(original.resolution_height.unwrap_or(original.resolution));
            }
            if one_axis && before.maps.position.parameters.axis == PositionAxis::All && entry.maps.position.parameters.axis != PositionAxis::All {
                patched.maps.position.parameters.axis = entry.maps.position.parameters.axis;
            }
            if clamp_partner_radius {
                constrain_sampling_radius_after_mode_change(entry, &mut patched, limits);
            }

            for group in shared {
                entry.copy_group(&patched, group);
            }
        }
    }

    // A partner whose cage switches unit converts its own distances, as each target does
    if !has_model {
        for (partner, settings) in &mut next {
            if let Some(before) = project.texture_sets.get(*partner).map(|set| &set.bake) {
                convert_cage_distances_after_mode_change(before, settings, params, limits);
            }
        }
    }

    // A copied value can conflict with a partner's retained settings
    for (partner, settings) in &next {
        let previous = project.texture_sets.get(*partner).map(|set| partner_validation_baseline(&set.bake, settings));
        validate_model_settings(settings, command, preset_model, previous.as_ref(), limits, flat_cage_overrides, flat_occluder_overrides)?;
    }

    next.extend(targets);
    Ok(next.into_iter().collect())
}

fn settings(session: &mut Session, params: &Value) -> Result<Value> {
    let sets = set_settings(session, params, "bake.settings")?;
    let result: Vec<Value> = sets
        .iter()
        .filter_map(|set_index| {
            session
                .doc
                .project
                .texture_sets
                .get(*set_index)
                .map(|texture_set| json!({ "ts": set_index, "settings": settings_params(&texture_set.bake), "model": &texture_set.bake }))
        })
        .collect();

    Ok(Value::Array(result))
}

fn bake_run(session: &mut Session, params: &Value) -> Result<Value> {
    // The bake leaves the cores kept for the UI free
    texturecraft_formats::file_work::run_file_work(|| bake_sets(session, params))
}

fn bake_sets(session: &mut Session, params: &Value) -> Result<Value> {
    let limits = session.bake_distance_limits();
    let next: Vec<_> = updated_settings(session, params, "bake.run", false, limits)?
        .into_iter()
        .filter(|(index, _)| session.doc.project.texture_sets.get(*index).is_some_and(|texture_set| texture_set.has_enabled_bake_tiles()))
        .collect();
    let sets: Vec<usize> = next.iter().map(|(index, _)| *index).collect();
    if sets.is_empty() {
        return Ok(json!({"baked": [], "tracer": []}));
    }

    let next = with_sync_partners(&session.doc.project, next, params, "bake.run", limits)?;
    let cpu = boolp(params, "cpu") == Some(true);
    let tracers = session.edit("Bake mesh maps", |session| {
        for (index, settings) in next {
            session.doc.project.texture_set_mut(index)?.bake = settings;
        }
        session.begin_bake_log(&sets);

        let mut tracers = Vec::with_capacity(sets.len());
        for &index in &sets {
            session.bake_log.set_started(index);
            let baked = bake_one_set(session, index, cpu);
            match baked {
                Ok(tracer) => tracers.push(tracer),
                Err(error) => {
                    session.bake_log.set_failed(index, &error.to_string());

                    // The edit rolls back the sets baked before this one too
                    session.bake_log.discard();
                    return Err(error);
                }
            }
        }
        Ok(tracers)
    })?;
    for (index, tracer) in sets.iter().zip(&tracers) {
        session.log.info("Baker", format!("Baked texture set {index} ({tracer})"));
    }
    session.update();

    Ok(json!({ "baked": sets, "tracer": tracers }))
}

/// Bake every checked map of texture set `index` at once, store them and mark them baked in the Baking Log
fn bake_one_set(session: &mut Session, index: usize, cpu: bool) -> Result<String> {
    let mut task = session.bake_task(index)?;
    session.bake_log.high_polys_loaded(index);
    if cpu {
        task.tracer = None;
    }

    let maps = task.maps();
    let output = task.run(&Progress::new())?;
    let tracer = output.tracer.clone();
    session.store_bake(index, output, Some((&task.sources, task.painted_stroke)))?;
    for map in maps {
        session.bake_log.map_baked(index, map);
    }
    Ok(tracer)
}

#[cfg(test)]
mod named_tracer;

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn a_partners_kept_occluder_distance_is_checked_again_when_a_synced_unit_change_reaches_it() {
        let mut session = crate::sample_session(128, 32).unwrap();
        let partner_rays = &mut session.doc.project.texture_sets[1].bake.maps.ao.parameters.rays;
        (partner_rays.relative_to_bounding_box, partner_rays.max_distance) = (false, 50.0);
        let target_rays = &mut session.doc.project.texture_sets[0].bake.maps.ao.parameters.rays;
        (target_rays.relative_to_bounding_box, target_rays.max_distance) = (false, 1.0);

        let patch = json!({"maps": {"ao": {"parameters": {"rays": {"relative_to_bounding_box": true}}}}});
        let fifty_mesh_sizes = crate::execute(&mut session, "bake.settings", &json!({"ts": 0, "patch": patch}));

        let refusal = fifty_mesh_sizes.unwrap_err().to_string();
        assert!(refusal.contains("maximum occluder distance"), "the partner's 50 scene units would become 50 times the mesh: {refusal}");
    }

    #[test]
    fn synced_output_unlock_uses_the_partners_own_effective_height() {
        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = BakeResolution::R1024;
        session.doc.project.texture_sets[1].bake.common.resolution = BakeResolution::R2048;
        let height = session.doc.project.texture_sets[1].bake.common.output_size().1;

        crate::execute(&mut session, "bake.settings", &json!({"ts": 0, "outputSizeLinked": false})).unwrap();

        let peer = &session.doc.project.texture_sets[1].bake.common;
        assert!(peer.resolution_height.is_some());
        assert_eq!(peer.output_size().1, height);
    }

    #[test]
    fn output_resize_and_unlock_keep_each_exact_targets_previous_height() {
        use BakeResolution::{R512, R1024, R2048};

        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = R1024;
        session.doc.project.texture_sets[1].bake.common.resolution = R2048;
        let params = json!({"ts": [0, 1], "exactTargets": true, "outputSizeLinked": false, "resolution": R512.pixels()});

        crate::execute(&mut session, "bake.settings", &params).unwrap();

        for (set, previous_width) in session.doc.project.texture_sets.iter().zip([R1024, R2048]) {
            assert_eq!(set.bake.common.resolution, R512);
            assert_eq!(set.bake.common.resolution_height, Some(previous_width));
        }
    }

    #[test]
    fn output_resize_and_unlock_keep_the_sync_partners_previous_height() {
        use BakeResolution::{R512, R1024, R2048};

        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = R1024;
        session.doc.project.texture_sets[1].bake.common.resolution = R2048;
        let params = json!({"ts": 0, "outputSizeLinked": false, "resolution": R512.pixels()});

        crate::execute(&mut session, "bake.settings", &params).unwrap();

        let partner = session.doc.project.texture_sets[1].bake.common;
        assert_eq!(partner.resolution, R512);
        assert_eq!(partner.resolution_height, Some(R2048));
    }

    #[test]
    fn output_resize_and_unlock_keep_the_sync_partners_height_when_source_is_unlocked() {
        use BakeResolution::{R512, R1024, R2048};

        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = R1024;
        session.doc.project.texture_sets[1].bake.common.resolution = R2048;
        crate::execute(&mut session, "bake.settings", &json!({"ts": 0, "exactTargets": true, "outputSizeLinked": false})).unwrap();
        let width = R512.pixels();

        crate::execute(&mut session, "bake.settings", &json!({"ts": 0, "outputSizeLinked": false, "resolution": width})).unwrap();

        let sets = &session.doc.project.texture_sets;
        assert_eq!(sets[0].bake.common.output_size(), (width, R1024.pixels()));
        assert_eq!(sets[1].bake.common.output_size(), (width, R2048.pixels()));
    }

    #[test]
    fn output_resize_in_a_patch_also_keeps_the_previous_height_on_unlock() {
        use BakeResolution::{R512, R1024};

        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = R1024;
        let params = json!({"ts": 0, "outputSizeLinked": false, "patch": {"common": {"resolution": R512}}});

        crate::execute(&mut session, "bake.settings", &params).unwrap();

        let common = session.doc.project.texture_sets[0].bake.common;
        assert_eq!(common.resolution, R512);
        assert_eq!(common.resolution_height, Some(R1024));
    }

    #[test]
    fn output_resize_and_unlock_honor_an_explicit_height_for_the_sync_group() {
        use BakeResolution::{R512, R1024, R2048, R4096};

        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.common.resolution = R1024;
        session.doc.project.texture_sets[1].bake.common.resolution = R2048;
        let params = json!({"ts": 0, "outputSizeLinked": false, "resolution": R512.pixels(), "patch": {"common": {"resolution_height": R4096}}});

        crate::execute(&mut session, "bake.settings", &params).unwrap();

        for set in &session.doc.project.texture_sets {
            assert_eq!(set.bake.common.resolution, R512);
            assert_eq!(set.bake.common.resolution_height, Some(R4096));
        }
    }

    #[test]
    fn synced_position_mode_keeps_the_partners_existing_single_axis() {
        let mut session = crate::sample_session(128, 32).unwrap();
        session.doc.project.texture_sets[0].bake.maps.position.parameters.axis = PositionAxis::All;
        session.doc.project.texture_sets[1].bake.maps.position.parameters.axis = PositionAxis::Y;

        crate::execute(&mut session, "bake.settings", &json!({"ts": 0, "positionOneAxis": true})).unwrap();

        assert_eq!(session.doc.project.texture_sets[0].bake.maps.position.parameters.axis, PositionAxis::X);
        assert_eq!(session.doc.project.texture_sets[1].bake.maps.position.parameters.axis, PositionAxis::Y);
    }

    #[test]
    fn malformed_exact_targets_cannot_propagate_a_write_to_sync_partners() {
        let mut session = crate::sample_session(128, 32).unwrap();
        let dilations = |session: &Session| session.doc.project.texture_sets.iter().map(|set| set.bake.common.dilation).collect::<Vec<_>>();
        let before = dilations(&session);
        let params = json!({"ts": [0], "exactTargets": "true", "dilation": 7});

        let result = crate::execute(&mut session, "bake.settings", &params);

        assert_eq!(dilations(&session), before);
        assert!(result.is_err());
    }

    #[test]
    fn feedback_bake_patches_preserve_unchanged_preset_values() {
        let mut session = crate::sample_session(128, 32).unwrap();
        let mut model = session.doc.project.texture_sets[0].bake.clone();
        model.common.dilation = 200;
        model.cage.max_frontal = 0.5;
        model.maps.ao.parameters.rays.rays = 300;
        model.maps.ao.parameters.rays.relative_to_bounding_box = true;
        model.maps.ao.parameters.rays.max_distance = 2.0;
        crate::execute(&mut session, "bake.settings", &json!({"model": model, "preset": true})).unwrap();

        crate::execute(&mut session, "bake.settings", &json!({"patch": {}})).unwrap();
        crate::execute(&mut session, "bake.settings", &json!({"patch": {"common": {"is_enabled": false}}})).unwrap();
        model.common.is_enabled = false;
        assert_eq!(session.doc.project.texture_sets[0].bake, model);

        for patch in [
            json!({"common": {"dilation": 201}}),
            json!({"cage": {"max_frontal": 0.6}}),
            json!({"maps": {"ao": {"parameters": {"rays": {"rays": 301}}}}}),
            json!({"maps": {"ao": {"parameters": {"rays": {"max_distance": 3.0}}}}}),
        ] {
            assert!(crate::execute(&mut session, "bake.settings", &json!({"patch": patch, "preset": true})).is_err(), "{patch}");
            assert_eq!(session.doc.project.texture_sets[0].bake, model);
        }

        crate::execute(&mut session, "bake.settings", &json!({"patch": {"common": {"dilation": 128}}})).unwrap();
        assert_eq!(session.doc.project.texture_sets[0].bake.common.dilation, 128);
    }
}

#[cfg(test)]
mod gpu_raytracing_tests {
    use super::*;

    use super::named_tracer::NamedTracer;

    #[test]
    fn bakes_use_the_installed_gpu_tracer_only_while_gpu_raytracing_is_on() {
        let installed: Arc<dyn Tracer> = Arc::new(NamedTracer);

        // A coverage build keeps every bake on the CPU: its headless runner has no GPU to bake on
        let gpu = (!cfg!(coverage)).then(|| "gpu".to_string());
        assert_eq!(chosen_tracer(Some(&installed), true).map(|tracer| tracer.name()), gpu, "on casts the rays on the GPU");
        assert!(chosen_tracer(Some(&installed), false).is_none(), "off keeps the rays on the CPU");
        assert!(chosen_tracer(None, true).is_none(), "no installed tracer bakes on the CPU");
    }
}

#[cfg(test)]
mod bake_task_tests {
    use std::sync::Arc;

    use texturecraft_core::BakedMap;

    #[test]
    fn a_mixed_resolution_bake_falls_back_to_the_working_mesh_for_a_missing_material() {
        let mesh = texturecraft_geom::primitives::plane(1.0, 1);
        let missing = mesh.materials.len().max(1);
        let mut session = crate::Session::new_project("Bake tiles", mesh, "builtin:plane", None, 128).unwrap();
        let set = &mut session.doc.project.texture_sets[0];
        set.uv_tiles = vec![1001, 1002];
        set.tile_resolutions.insert(1002, 64);

        let mapped = session.bake_task_only(0, BakedMap::Normal).unwrap();
        assert!(!Arc::ptr_eq(&mapped.mesh, &session.mesh));

        session.doc.project.texture_sets[0].material = missing;
        let task = session.bake_task_only(0, BakedMap::Normal).unwrap();
        assert!(Arc::ptr_eq(&task.mesh, &session.mesh));
    }

    #[test]
    fn a_map_baked_alone_while_unchecked_still_reads_the_low_polys_colours() {
        let mut session = crate::sample_session(128, 64).unwrap();
        session.doc.project.texture_sets[0].bake.maps.select([BakedMap::Normal]);
        let colours = Arc::new(vec![None]);

        // The sample bakes when made, which already read the colours
        session.doc.bake_meshes.low_base_color = Default::default();
        assert!(session.doc.bake_meshes.low_base_color.set(Ok(colours.clone())).is_ok());

        assert!(session.bake_task(0).unwrap().low_base_color.is_empty(), "the checked maps need no colours");
        let task = session.bake_task_only(0, BakedMap::Opacity).unwrap();
        assert!(Arc::ptr_eq(&task.low_base_color, &colours), "Opacity reads them");
        assert!(task.settings.maps.opacity.is_enabled);
    }
}
