//! The editing session: document, mesh, per-texture-set caches, history, tool state.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use texturecraft_compose::tile_length::MeshSize;
use texturecraft_compose::{BakedMaps, BelowCache, Composite, PaintTarget, PixelStore, SeamPaddingInput, StackKey, StrokePreview, covered_tiles};
use texturecraft_core::{Channel, ChannelFormat, Layer, LayerId, LayerKind, Project, TextureSet, TileGrid, UvPaddingMode};
use texturecraft_geom::glam::{Vec2, Vec3};
use texturecraft_geom::{Bvh, MAX_NUMBERED_TRIANGLES, Mesh, OrbitCamera, UvGBuffer, UvMapOptions, build_uv_gbuffer};
use texturecraft_paint::{BrushSettings, EyeDepth, Stroke, StrokeCanvas};
use texturecraft_texel::TILE;

pub use crate::display_padding::DisplayPadding;
use crate::fill_mode::FillMode;
pub use crate::stencil_look::StencilLook;
use crate::{EngineError, Result};

/// Padding (texels) applied to composites for display.
pub const DISPLAY_PADDING: u32 = 8;

/// Everything that undo/redo restores. Pixel data is copy-on-write, so snapshots are cheap.
#[derive(Clone, Debug)]
pub struct Document {
    pub project: Project,
    pub pixels: PixelStore,
    pub(crate) stroke_replays: crate::stroke_replay::StrokeReplays,
    pub baked: BTreeMap<usize, BakedMaps>,
    pub bake_paint: BTreeMap<(usize, texturecraft_core::BakePaintTarget), Arc<texturecraft_bake::BakePaintMap>>,
    /// Imported image resources by name: original file bytes.
    pub resources: BTreeMap<String, Arc<Vec<u8>>>,
    /// High-definition meshes and cage for baking (saved inside the project)
    pub bake_meshes: crate::BakeMeshes,
    /// Skew and cage paint bounds since each set's last Auto-rebake. Undo restores the bounds
    /// with their maps. The project file omits these bounds.
    pub(crate) painted_regions: BTreeMap<usize, crate::bake::PaintedRegion>,
}

mod display_stroke_end;
mod released_dab;

pub(crate) use display_stroke_end::DisplayStrokeEnd;
pub use released_dab::ReleasedDab;

/// Derived per-texture-set data (rebuilt when the mesh or resolution changes).
pub struct SetCache {
    /// Texels across and down (`TextureSet::size`).
    pub size: (u32, u32),
    pub gbuf: Arc<UvGBuffer>,
    pub dilation: DisplayPadding,
    /// The set's UV padding mode and the display padding it gives
    pub uv_padding: UvPaddingMode,
    /// The channels' storage formats the composite was made with
    pub formats: Vec<(Channel, ChannelFormat)>,
    pub covered_tiles: Arc<Vec<(u32, u32)>>,
    pub composite: Composite,
    /// Tiles to recomposite.
    pub dirty: BTreeSet<(u32, u32)>,
    /// Tiles to recomposite at low priority: what they show is already right (a committed
    /// stroke's live preview), but it was composited from the stroke, not the layer pixels.
    pub settle: BTreeSet<(u32, u32)>,
    /// Tiles whose display textures must be re-uploaded.
    pub upload: BTreeSet<(u32, u32)>,
    /// A dab released before its first display upload.
    pub(crate) finished_dab: Option<ReleasedDab>,
    /// Bumps on every composite change (thumbnails, exports, caches).
    pub revision: u64,
    /// Changes when this set's material inputs change, independently of CPU display work.
    pub material_revision: u64,
    /// Everything but the layer being edited, per tile (repaints evaluate only that layer).
    pub below: BelowCache,
    /// Tiles per composite chunk that fit the last frame's budget (0: not measured yet).
    pub chunk: usize,
    /// Recent high cost of a chunk that may rebuild a neighbourhood filter field.
    filter_chunk_ms: f64,
    /// Invalidated when the document stack is synchronized.
    paint_margin: Option<(PaintTarget, Option<u32>)>,
}

impl SetCache {
    /// Fails with a plain message when the set's UV buffers do not fit in memory
    pub(crate) fn new(mesh: &Arc<Mesh>, ts: &TextureSet) -> Result<SetCache> {
        #[cfg(test)]
        if failing_caches::fails_now() {
            return Err(EngineError::Other("Not enough memory (injected)".into()));
        }

        let (w, h) = ts.size();
        // A side past the library's own limit counts as too large for memory; an empty side is invalid
        let gbuf = build_uv_gbuffer(mesh, ts.material, w, h).map_err(|error| match (w, h) {
            (0, _) | (_, 0) => error.into(),
            _ => EngineError::Other(format!("Not enough memory for a {w} x {h} texture set")),
        })?;
        let gbuf = Arc::new(gbuf);
        let covered = covered_tiles(&gbuf);
        let dilation = DisplayPadding::new(mesh, ts, &gbuf, !covered.is_empty(), ts.block_size());
        let all: BTreeSet<(u32, u32)> = texturecraft_compose::all_tiles(w, h).into_iter().collect();

        Ok(SetCache {
            size: (w, h),
            gbuf,
            dilation,
            uv_padding: ts.uv_padding,
            formats: ts.formats(),
            covered_tiles: Arc::new(covered),
            composite: Composite { block_scales: ts.block_scales(), ..Composite::with_size(&ts.channel_list(), w, h) },
            dirty: all,
            settle: BTreeSet::new(),
            upload: BTreeSet::new(),
            finished_dab: None,
            revision: 0,
            material_revision: 0,
            below: BelowCache::default(),
            chunk: 0,
            filter_chunk_ms: 0.0,
            paint_margin: None,
        })
    }

    /// Replay a lost or recreated GPU texture. Tiles still awaiting composition will be
    /// queued with their finished pixels by update_tiles.
    pub fn queue_ready_uploads(&mut self) {
        let (cols, rows) = (self.size.0.div_ceil(TILE), self.size.1.div_ceil(TILE));
        if self.dirty.len() < cols as usize * rows as usize {
            self.upload.extend((0..cols).flat_map(|x| (0..rows).map(move |y| (x, y))).filter(|t| !self.dirty.contains(t)));
        }
    }

    /// Drain one upload slice, giving the brush and visible UVs first use of it.
    pub fn take_upload_batch(&mut self, limit: usize, demand: crate::TileDemand) -> Vec<(u32, u32)> {
        if self.upload.len() <= limit {
            std::mem::take(&mut self.upload).into_iter().collect()
        } else {
            let mut tiles = demand.take(&mut self.upload, limit);
            tiles.extend((tiles.len()..limit).filter_map(|_| self.upload.pop_first()));
            tiles
        }
    }

    /// Carry this receipt with the scene so a lost render callback leaves the dab pending.
    pub fn released_dab_in(&self, tiles: &[(u32, u32)]) -> Option<ReleasedDab> {
        let dab = self.finished_dab.as_ref()?;
        tiles.contains(&dab.pending_tile()?).then(|| dab.clone())
    }

    fn queue_painted(
        &mut self,
        project: &Project,
        ts: usize,
        target: PaintTarget,
        tiles: &[(u32, u32)],
        queue: impl FnOnce(&mut Self) -> &mut BTreeSet<(u32, u32)>,
    ) {
        if tiles.is_empty() {
            return;
        }

        let margin = match self.paint_margin {
            Some((cached, margin)) if cached == target => margin,
            _ => {
                let margin = texturecraft_compose::eval::painted_tile_margin(project, ts, target);
                self.paint_margin = Some((target, margin));
                margin
            }
        };
        let covered = Arc::clone(&self.covered_tiles);
        let (width, height) = self.size;
        let queue = queue(self);
        match margin {
            Some(0) => queue.extend(tiles.iter().copied()),
            Some(radius) => {
                let (last_x, last_y) = (width.saturating_sub(1) / TILE, height.saturating_sub(1) / TILE);
                let mut add_rect = |(left, top): (u32, u32), (right, bottom): (u32, u32)| {
                    let left = left.saturating_sub(radius);
                    let right = right.saturating_add(radius).min(last_x);
                    for row in top.saturating_sub(radius)..=bottom.saturating_add(radius).min(last_y) {
                        // Covered tiles are sorted by row, then column
                        let start = covered.partition_point(|&(tx, ty)| (ty, tx) < (row, left));
                        queue.extend(covered[start..].iter().take_while(|&&(tx, ty)| ty == row && tx <= right).copied());
                    }
                };

                // Coalesce expensive, overlapping halos without scanning distant atlas tiles
                let diameter = (radius as usize).saturating_mul(2).saturating_add(1);
                if diameter.saturating_mul(diameter).saturating_mul(tiles.len()) >= covered.len() {
                    let bounds = tiles.iter().fold(((last_x, last_y), (0, 0)), |((l, t), (r, b)), &(x, y)| ((l.min(x), t.min(y)), (r.max(x), b.max(y))));
                    add_rect(bounds.0, bounds.1);
                } else {
                    for &tile in tiles {
                        add_rect(tile, tile);
                    }
                }
            }
            None => queue.extend(covered.iter().copied()),
        }
    }

    fn has_channels(&self, set: &TextureSet) -> bool {
        if self.composite.channels.len() != set.channels.len() {
            return false;
        }

        if self.composite.channels.keys().copied().eq(set.channels.iter().map(|&(channel, _)| channel)) {
            return true;
        }

        // Saved sets can list their channels in a different order from the composite
        let mut present = [false; Channel::ALL.len()];
        for &(channel, _) in &set.channels {
            present[channel.index()] = true;
        }

        self.composite.channels.keys().all(|channel| present[channel.index()])
    }

    pub fn invalidate_all(&mut self) {
        self.material_revision = self.material_revision.wrapping_add(1);
        self.dirty.extend(self.covered_tiles.iter().copied());
    }

    pub(crate) fn invalidate_paint_margin(&mut self) {
        self.paint_margin = None;
    }
}

/// The geometry needed to continue UV padding across the seams of this set
pub(crate) fn padding_seams<'a>(mesh: &'a Mesh, set: &TextureSet, grid: &'a UvGBuffer) -> Option<SeamPaddingInput<'a>> {
    if set.uv_padding == UvPaddingMode::Space2d {
        return None;
    }

    SeamPaddingInput::of_material(mesh, set.material, &grid.tri)
}

/// Active tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Tool {
    #[default]
    Paint,
    Eraser,
    Projection,
    PolygonFill,
    Smudge,
    Clone,
    ColorPicker,
    /// Paint along an editable curve (or fill a closed one).
    Path,
    /// Click mesh parts to show or hide the selected layer on them.
    GeometryMask,
}

impl Tool {
    pub const ALL: [Tool; 9] =
        [Tool::Paint, Tool::Eraser, Tool::Projection, Tool::PolygonFill, Tool::Smudge, Tool::Clone, Tool::ColorPicker, Tool::Path, Tool::GeometryMask];

    /// The brush tools whose strokes the stencil shapes
    pub fn uses_stencil(self) -> bool {
        matches!(self, Tool::Paint | Tool::Eraser | Tool::Projection | Tool::Smudge | Tool::Clone)
    }

    pub fn label(self) -> &'static str {
        match self {
            Tool::Paint => "Paint",
            Tool::Eraser => "Eraser",
            Tool::Projection => "Projection",
            Tool::PolygonFill => "Polygon fill",
            Tool::Smudge => "Smudge",
            Tool::Clone => "Clone",
            Tool::ColorPicker => "Material picker",
            Tool::Path => "Path",
            Tool::GeometryMask => "Geometry mask",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Tool::Paint => "paint",
            Tool::Eraser => "eraser",
            Tool::Projection => "projection",
            Tool::PolygonFill => "polygonFill",
            Tool::Smudge => "smudge",
            Tool::Clone => "clone",
            Tool::ColorPicker => "colorPicker",
            Tool::Path => "path",
            Tool::GeometryMask => "geometryMask",
        }
    }

    pub fn parse(s: &str) -> Option<Tool> {
        let n = |x: &str| x.to_ascii_lowercase().replace([' ', '_', '-'], "");
        Tool::ALL.into_iter().find(|t| n(t.id()) == n(s) || n(t.label()) == n(s))
    }
}

/// What the viewport displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    /// The lit material.
    #[default]
    Material,
    /// One channel, unlit.
    Channel(Channel),
    /// A baked mesh map.
    MeshMap(texturecraft_core::BakedMap),
    /// UV checker (texel density and seams).
    UvChecker,
    /// One layer's mask, in grayscale (Alt+click a mask).
    Mask(LayerId),
    /// The surface normal the shading uses, unlit: the mesh normal turned by the Height
    /// channel's slope and the Normal channel ("Normal+height+mesh").
    NormalHeightMesh,
    /// One of the project's image resources shown on the mesh (and in the 2D view) as it is: the
    /// picker's "Other..." (the image is [`Session::view_image`]).
    Image,
}

/// The view picker's entry for [`ViewMode::NormalHeightMesh`]
pub const NORMAL_HEIGHT_MESH_LABEL: &str = "Normal+height+mesh";

impl ViewMode {
    pub fn label(&self) -> String {
        match self {
            ViewMode::Material => "Material".into(),
            ViewMode::Channel(c) => c.label().into(),
            ViewMode::MeshMap(m) => m.id().into(),
            ViewMode::UvChecker => "UV checker".into(),
            ViewMode::Mask(_) => "Layer mask".into(),
            ViewMode::NormalHeightMesh => NORMAL_HEIGHT_MESH_LABEL.into(),
            ViewMode::Image => "Other...".into(),
        }
    }
}

/// A screen-pinned image the brush tools paint through (a stencil)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StencilState {
    /// Image resource name.
    pub image: String,
    /// Center in normalized device coordinates (-1..1, y up).
    pub center: [f32; 2],
    /// Height of the image as a fraction of the viewport height (1 = full height).
    pub scale: f32,
    /// Rotation in degrees.
    pub rotation: f32,
    /// Repeat the image across the screen.
    pub tile: bool,
    /// Overlay opacity in the viewport (display only).
    pub opacity: f32,
}

impl StencilState {
    pub fn new(image: &str) -> StencilState {
        StencilState::with_look(image, StencilLook::default())
    }

    /// A stencil of `image` placed as `look` says.
    pub fn with_look(image: &str, look: StencilLook) -> StencilState {
        StencilState { image: image.to_string(), center: look.center, scale: look.scale, rotation: look.rotation, tile: look.tile, opacity: look.opacity }
    }

    pub fn look(&self) -> StencilLook {
        StencilLook { center: self.center, scale: self.scale, rotation: self.rotation, tile: self.tile, opacity: self.opacity }
    }

    /// Back to the placement a new stencil starts with (center, scale and rotation); the image, tiling and opacity stay.
    pub fn reset_placement(&mut self) {
        let start = StencilState::new(&self.image);
        self.center = start.center;
        self.scale = start.scale;
        self.rotation = start.rotation;
    }

    /// Placement for a viewport aspect (width / height): center, half extents in NDC, radians.
    pub fn placement(&self, image_aspect: f32, viewport_aspect: f32) -> ([f32; 2], [f32; 2], f32) {
        let hy = self.scale.max(0.01);
        let hx = hy * image_aspect / viewport_aspect.max(1e-3);
        (self.center, [hx, hy], self.rotation.to_radians())
    }
}

/// Tool settings shared by the UI, CLI and agents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolState {
    pub tool: Tool,
    pub brush: BrushSettings,
    /// Material painted per channel (linear values) and whether each channel is painted.
    pub values: BTreeMap<Channel, [f32; 3]>,
    pub enabled: BTreeSet<Channel>,
    /// The simple material (shelf id) the brush paints the pattern of, with `values` as its plain
    /// stand-in; `None` for plain values (any edit of a value clears it).
    #[serde(default)]
    pub material: Option<String>,
    /// Gray painted into masks.
    pub mask_value: f32,
    /// Image resource whose gray is painted into masks in place of `mask_value`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_image: Option<String>,
    pub fill_mode: FillMode,
    /// How a polygon fill box decides which polygons it selects
    #[serde(default)]
    pub fill_hit_test: crate::fill_hit_test::FillHitTest,
    /// Polygon fill boxes in the 3D view select only the polygons the camera sees
    #[serde(default = "default_fill_visible_only")]
    pub fill_visible_only: bool,
    /// Stencil the brush tools paint through (the Projection tool paints its colors)
    #[serde(default)]
    pub stencil: Option<StencilState>,
    /// Placement the next stencil starts with: the last stencil's, kept when the stencil is
    /// cleared or the project changes (its image belongs to the project, the placement does not).
    #[serde(default)]
    pub stencil_look: StencilLook,
    /// Smudge tool: how much of the picked-up values each stamp deposits (0..1).
    #[serde(default = "default_smudge_strength")]
    pub smudge_strength: f32,
    /// Clone tool source (V + click). It belongs to the active texture set: switching the set
    /// (`textureSet.select`, `layer.select` into another set) clears it.
    #[serde(default)]
    pub clone_source: Option<CloneSource>,
    /// Clone tool: keep the offset of the first stroke for the following strokes (aligned, the
    /// default). Off, every stroke starts sampling at the source point.
    #[serde(default = "default_clone_aligned")]
    pub clone_aligned: bool,
    /// What the Clone tool copies: the composite or the selected layer alone.
    #[serde(default)]
    pub clone_from: CloneFrom,
    /// The Path tool's curve being edited.
    #[serde(default)]
    pub path: crate::path_tool::PathState,
}

pub(crate) fn default_smudge_strength() -> f32 {
    0.5
}

fn default_clone_aligned() -> bool {
    true
}

fn default_fill_visible_only() -> bool {
    true
}

/// What the Clone tool copies (the clone source modes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CloneFrom {
    /// Everything the texture set shows.
    #[default]
    Composite,
    /// The selected layer only (its content and mask; empty parts copy nothing).
    Layer,
}

/// Where the Clone tool copies from, in texture coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloneSource {
    pub uv: [f32; 2],
    /// Source minus destination, fixed by the first stroke after the source was set and kept
    /// for the following strokes (aligned cloning; never set when the tool is not aligned).
    pub offset: Option<[f32; 2]>,
}

impl Default for ToolState {
    fn default() -> Self {
        let values = Channel::ALL.iter().map(|c| (*c, c.default_value())).collect();
        let mut t = ToolState {
            tool: Tool::Paint,
            brush: BrushSettings::default(),
            values,
            enabled: [Channel::BaseColor, Channel::Metallic, Channel::Roughness, Channel::Height, Channel::Normal].into_iter().collect(),
            material: None,
            mask_value: 1.0,
            mask_image: None,
            fill_mode: FillMode::Triangle,
            fill_hit_test: Default::default(),
            fill_visible_only: default_fill_visible_only(),
            stencil: None,
            stencil_look: StencilLook::default(),
            smudge_strength: default_smudge_strength(),
            clone_source: None,
            clone_aligned: true,
            clone_from: CloneFrom::Composite,
            path: Default::default(),
        };
        t.values.insert(Channel::BaseColor, [0.8, 0.8, 0.8]);
        t.values.insert(Channel::Roughness, [0.3; 3]);
        t
    }
}

/// What is selected in the layer stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum StackTarget {
    #[default]
    Content,
    /// The layer's mask (painting adds/uses a paint effect).
    Mask,
    /// A specific effect.
    Effect(LayerId),
}

pub(crate) struct ActiveStroke {
    /// A native mouse release owns the readback while the compositor still sees the stroke.
    pub releasing: bool,
    pub display_id: u64,
    pub display_tiles: BTreeSet<(u32, u32)>,
    pub ts: usize,
    /// None: the stroke edits the quick mask.
    pub target: Option<PaintTarget>,
    pub stroke: Stroke,
    pub image_alpha: Option<Arc<texturecraft_compose::ImageRes>>,
    pub library_alpha: Option<Arc<texturecraft_paint::alphas::AlphaImage>>,
    pub canvas: StrokeCanvas,
    /// Visible scene captured when a 3D stroke started. UV strokes use the full mesh.
    pub bvh: Arc<Bvh>,
    /// Camera visibility for 3D strokes (None for strokes in the 2D view).
    pub depth: Option<Arc<EyeDepth>>,
    /// 2D view strokes: where the stroke is between samples.
    pub uv: Option<crate::uv_stroke_state::UvStrokeState>,
    pub camera: OrbitCamera,
    pub viewport: Vec2,
    pub values: BTreeMap<Channel, [f32; 3]>,
    /// What a mask stroke paints, resolved once so staging, preview and commit read one image
    pub mask_gray: texturecraft_compose::MaskGray,
    pub erase: bool,
    /// The stencil captured with the stroke's camera.
    pub stencil: Option<texturecraft_compose::Stencil>,
    /// History snapshot taken when the stroke began.
    pub before: Document,
    /// Document revision before any edits made during the stroke.
    pub start_revision: u64,
    pub start_save_revision: u64,
    pub label: String,
    /// The commit's destination tiles, copied as the stroke reaches them.
    pub staging: texturecraft_paint::Staging,
    pub device: Option<Box<dyn crate::brush_device::DeviceStroke>>,
    /// The GPU brush's error: the stroke paints nothing more and its commit fails with it
    /// (the CPU does not redo GPU work).
    pub device_error: Option<String>,
    pub(crate) replay: Option<crate::stroke_replay::PaintPlacement>,
}

/// History labels that name a layer, a path number or a smart mask: the UI translates the
/// template and fills the value in (the control channel and `edit.history` keep the English label).
/// `{layer}` is a layer name, `{n}` a path number, `{name}` a smart mask name.
pub const HISTORY_TEMPLATES: &[&str] = &[
    "Paint on {layer}",
    "Erase on {layer}",
    "Clone on {layer}",
    "Smudge on {layer}",
    "Projection on {layer}",
    "Paint mask of {layer}",
    "Erase mask of {layer}",
    "Projection mask of {layer}",
    EDIT_PATH_TEMPLATE,
    APPLY_SMART_MASK_TEMPLATE,
];

pub(crate) const EDIT_PATH_TEMPLATE: &str = "Edit path {n}";
pub(crate) const APPLY_SMART_MASK_TEMPLATE: &str = "Apply smart mask {name}";
pub(crate) const QUICK_MASK_STROKE_LABEL: &str = "Quick mask stroke";

/// `template` with its one `{...}` placeholder replaced by `value`
pub fn history_label(template: &str, value: &str) -> String {
    match (template.find('{'), template.find('}')) {
        (Some(open), Some(close)) if open < close => format!("{}{}{}", &template[..open], value, &template[close + 1..]),
        _ => template.to_string(),
    }
}

/// The history template of a stroke by `tool`, on a layer or (`on_mask`) on its mask
pub fn stroke_template(tool: Tool, on_mask: bool) -> &'static str {
    match (tool, on_mask) {
        (Tool::Eraser, false) => "Erase on {layer}",
        (Tool::Eraser, true) => "Erase mask of {layer}",
        (Tool::Clone, _) => "Clone on {layer}",
        (Tool::Smudge, _) => "Smudge on {layer}",
        (Tool::Projection, false) => "Projection on {layer}",
        (Tool::Projection, true) => "Projection mask of {layer}",
        (_, false) => "Paint on {layer}",
        (_, true) => "Paint mask of {layer}",
    }
}

pub struct Session {
    pub orm_export_device: Option<Arc<dyn texturecraft_compose::orm_export::OrmExportDevice>>,
    pub brush_device: Option<crate::brush_device::BrushBackend>,
    /// Rasterizes the paint camera's depth on the GPU (None: in software)
    pub depth_device: Option<Arc<dyn crate::depth_device::DepthDevice>>,
    /// Composites the orb previews on the GPU (None: on the CPU)
    pub composite_device: Option<Arc<dyn crate::composite_device::CompositeDevice>>,
    /// Flattens layers and folders on the GPU while set (see [`crate::flatten_device`])
    pub flatten_device: Option<Arc<dyn crate::flatten_device::FlattenDevice>>,
    pub doc: Document,
    pub mesh: Arc<Mesh>,
    /// Unique per loaded mesh and UV layout (GPU caches compare it).
    pub mesh_id: u64,
    /// Unique per open project: a mesh reimport or UV layout change keeps it, and opening, closing
    /// or creating a project replaces it.
    pub project_id: u64,
    /// The mesh with its own UVs (`mesh` maps UV-tiled sets into their atlas).
    pub(crate) source: Arc<Mesh>,
    /// Fingerprint of the bake inputs in `source`, computed on first use
    pub(crate) low_poly_fingerprint: std::sync::OnceLock<u64>,
    /// Upper limits of the bake distances for `source`, computed on first use
    pub(crate) bake_distance_limits: std::sync::OnceLock<crate::bake::BakeDistanceLimits>,
    /// Fingerprint of the packed mesh file, computed only for bakes that read its material colors.
    pub(crate) low_material_file_fingerprint: std::sync::OnceLock<u64>,
    /// Skew and cage strokes so far
    pub(crate) painted_strokes: u64,
    pub bvh: Arc<Bvh>,
    /// Original mesh file (saved inside the project); None for built-in meshes.
    pub mesh_source: Option<(String, Arc<Vec<u8>>)>,
    /// Additional layouts omitted on project open because they exceeded the file work budget
    pub(crate) omitted_uv_sets: usize,
    pub caches: Vec<SetCache>,
    pub(crate) undo: VecDeque<(String, Document)>,
    pub(crate) redo: Vec<(String, Document)>,
    /// New undo steps so far: it moves even when a full history keeps its length
    steps_added: u64,
    /// Set by [`crate::execute`] from a command's `merge` param: its edits continue the previous
    /// undo step with the same label (a slider drag is one step however many values it applies).
    pub(crate) merge_edits: bool,
    pub tool: ToolState,
    pub active_set: usize,
    /// Last material composited as active and the previous one whose bands may still be warm.
    cache_active: usize,
    cache_previous: Option<usize>,
    /// Selected layer per texture set.
    pub selected: BTreeMap<usize, LayerId>,
    /// Layers selected together with the selected one (Shift+click, Ctrl+click), per texture set.
    /// Counts only while the selected layer is the one they were picked with (see [`Session::selected_layers`]).
    pub(crate) multi: BTreeMap<usize, crate::layer_selection::MultiSelection>,
    pub target: StackTarget,
    pub camera: OrbitCamera,
    pub(crate) selected_camera_name: Option<String>,
    pub view: ViewMode,
    /// The image resource [`ViewMode::Image`] shows
    pub view_image: Option<String>,
    /// The layer shown alone in the viewport (not saved, not in the history; see [`crate::solo`]).
    pub solo: Option<crate::Solo>,
    /// The live bake preview while the app bakes (see [`crate::bake_preview`]).
    pub bake_preview: Option<crate::bake_preview::BakePreview>,
    /// The latest bake, map by map (the Baking Log)
    pub bake_log: crate::bake::BakeLog,
    /// Viewport size (pixels) used by scripted strokes.
    pub viewport: Vec2,
    pub(crate) stroke: Option<ActiveStroke>,
    pub(crate) display_stroke_end: Option<DisplayStrokeEnd>,
    /// Layer clipboard: a document snapshot and the copied layer (or effect).
    pub clipboard: Option<(Document, LayerId)>,
    /// Channel blending copied from an effect (see [`crate::effect_blending_cmds`])
    pub blending_clipboard: Option<crate::effect_blending_cmds::CopiedBlending>,
    /// Mask copied from a layer (see [`crate::mask_clipboard`])
    pub mask_clipboard: Option<crate::copied_mask::CopiedMask>,
    /// Decoded image resources (rebuilt from `doc.resources` by `Session::sync_images`).
    pub images: texturecraft_compose::ImageStore,
    /// Resource names whose decoded pixels match a library alpha.
    pub(crate) library_alphas: BTreeSet<String>,
    /// Resources whose file was read for the Resources Updater, by name: the verdict stays while the file's size and time do
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) resource_checks: std::collections::HashMap<String, crate::resource_check::ResourceCheck>,
    /// Temporary texel mask limiting paint strokes (not saved, not in the history).
    pub quick_mask: crate::quick_mask::QuickMask,
    /// A path sublayer is being repainted from its paths (the only way to paint into one).
    pub(crate) painting_paths: bool,
    /// Materials excluded by the stored path being repainted
    pub(crate) path_hidden_materials: BTreeSet<usize>,
    /// A path sublayer as last painted, so a repaint skips the paths an edit didn't reach.
    pub(crate) path_cache: Option<crate::path_tool::PathCache>,
    /// Tiles painted since `render_paths` cleared it (the footprint of one path).
    pub(crate) path_tiles: std::collections::BTreeSet<(u32, u32)>,
    /// A new path's live preview: the path becomes an undo step only when it is applied
    pub(crate) path_draft: Option<crate::path_draft::PathDraft>,
    /// Point changes of the path being edited: (earlier states for undo, undone states for redo)
    pub(crate) path_steps: (VecDeque<crate::path_tool::PathState>, VecDeque<crate::path_tool::PathState>),
    pub path: Option<String>,
    /// False in the empty state (the app at start, or after File > Close): the document is a
    /// tiny placeholder that panels do not show. Project-independent commands remain available
    /// (see [`crate::commands::check_enabled`]).
    pub project_open: bool,
    pub modified: bool,
    /// Edits to saved data, independent of viewport and tool changes.
    pub(crate) save_revision: u64,
    pub(crate) account_save_generation: u64,
    /// Bumps on every document change.
    pub revision: u64,
    /// Messages for the UI (status bar / toasts).
    pub log: crate::log::SessionLog,
    /// Changes when the session and its log are replaced, including mesh reimport.
    pub log_id: u64,
    /// Reuses the visible geometry and camera depth across 3D strokes.
    pub(crate) stroke_visibility: Option<crate::stroke_visibility::StrokeVisibility>,
    /// Projection fill depth maps shared by this session's tile batches.
    pub(crate) projector_depth_cache: texturecraft_compose::ProjectorDepthCache,
    /// The polygon fill box being dragged
    pub(crate) polygon_fill_drag: Option<crate::polygon_fill_drag::PolygonFillDrag>,
    /// The user's export presets (kept when another project opens).
    pub export_presets: crate::preset_cmds::UserPresets,
    /// The mesh's size per material, measured when the mesh is set (one entry per material, at least one).
    mesh_sizes: Vec<MeshSize>,
    /// Where each mirrored axis' plane cuts the mesh; empty for an axis whose mirror is off.
    symmetry_cuts: [Arc<Vec<[Vec3; 2]>>; 3],
    /// The mesh id, symmetry offset and mirrored axes `symmetry_cuts` was computed at.
    symmetry_cut_inputs: Option<(u64, [f32; 3], [bool; 3])>,
    /// The sampled surface curve of each stored mesh-space path, by path effect and index, with the shape it was
    /// sampled from (L-65): kept in step by `sync_path_samples`.
    pub(crate) path_samples: BTreeMap<(LayerId, usize), (texturecraft_core::PathShape, crate::path_tool::PathSurfaceSamples)>,
    /// The mesh id `path_samples` was sampled on.
    pub(crate) path_samples_mesh: Option<u64>,
    /// The user's brush presets (kept when another project opens).
    pub brush_presets: crate::brush_preset_cmds::UserBrushes,
    /// The user's project templates (kept when another project opens).
    pub templates: crate::template_cmds::UserTemplates,
    /// Backing files in the native template library, keyed by ASCII case-insensitive name.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) template_files: BTreeMap<String, std::path::PathBuf>,
    /// Where the app writes autosave copies, listed by `project.autosaves` (kept when another project opens).
    #[cfg(not(target_arch = "wasm32"))]
    pub autosave_dir: Option<std::path::PathBuf>,
}

impl Session {
    /// A session for `project` on `mesh` (its sets must reference mesh materials), with UV-tiled sets' UVs mapped into their atlas ([`Session::source_mesh`])
    pub fn new(doc: Document, mesh: Mesh, mesh_source: Option<(String, Vec<u8>)>) -> Result<Session> {
        Self::new_for_project(doc, mesh, mesh_source, next_mesh_id())
    }

    pub(crate) fn new_for_project(mut doc: Document, mesh: Mesh, mesh_source: Option<(String, Vec<u8>)>, project_id: u64) -> Result<Session> {
        mesh.validate_with_limit(MAX_NUMBERED_TRIANGLES)?;
        doc.bake_meshes.project_id = project_id;

        let source = Arc::new(mesh);
        let mesh = tiled_mesh(&source, &doc.project)?;

        let bvh = Bvh::new(&mesh);
        let mut camera = OrbitCamera::default();
        camera.set_angles(0.6, 0.25);
        let (bounds_min, bounds_max) = mesh.bounds();
        // Bounds that no finite view can frame keep the default view, so the project still opens
        camera.frame(bounds_min, bounds_max);
        let caches = doc.project.texture_sets.iter().map(|texture_set| SetCache::new(&mesh, texture_set)).collect::<Result<_>>()?;
        let selected = doc.project.texture_sets.iter().enumerate().filter_map(|(index, texture_set)| texture_set.stack.last().map(|id| (index, *id))).collect();

        let mut session = Session {
            mesh_sizes: Vec::new(),
            symmetry_cuts: Default::default(),
            symmetry_cut_inputs: None,
            path_samples: BTreeMap::new(),
            path_samples_mesh: None,
            orm_export_device: None,
            brush_device: None,
            depth_device: None,
            composite_device: None,
            flatten_device: None,
            doc,
            mesh_id: next_mesh_id(),
            project_id,
            source,
            low_poly_fingerprint: Default::default(),
            bake_distance_limits: Default::default(),
            low_material_file_fingerprint: Default::default(),
            painted_strokes: 0,
            mesh,
            bvh: Arc::new(bvh),
            mesh_source: mesh_source.map(|(extension, bytes)| (extension, Arc::new(bytes))),
            omitted_uv_sets: 0,
            caches,
            undo: VecDeque::new(),
            redo: Vec::new(),
            steps_added: 0,
            merge_edits: false,
            tool: ToolState::default(),
            active_set: 0,
            cache_active: 0,
            cache_previous: None,
            selected,
            multi: BTreeMap::new(),
            target: StackTarget::Content,
            camera,
            selected_camera_name: None,
            view: ViewMode::Material,
            view_image: None,
            solo: None,
            bake_preview: None,
            bake_log: Default::default(),
            viewport: Vec2::new(1280.0, 800.0),
            stroke: None,
            display_stroke_end: None,
            clipboard: None,
            blending_clipboard: None,
            mask_clipboard: None,
            images: Default::default(),
            library_alphas: BTreeSet::new(),
            #[cfg(not(target_arch = "wasm32"))]
            resource_checks: std::collections::HashMap::new(),
            quick_mask: Default::default(),
            painting_paths: false,
            path_hidden_materials: BTreeSet::new(),
            path_cache: None,
            path_tiles: Default::default(),
            path_draft: None,
            path_steps: Default::default(),
            path: None,
            project_open: true,
            modified: false,
            save_revision: 0,
            account_save_generation: 0,
            revision: 1,
            log: crate::log::SessionLog::new(),
            log_id: next_mesh_id(),
            stroke_visibility: None,
            projector_depth_cache: Default::default(),
            polygon_fill_drag: None,
            export_presets: Default::default(),
            brush_presets: Default::default(),
            templates: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            template_files: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            autosave_dir: None,
        };
        session.refresh_mesh_derived();
        Ok(session)
    }

    /// Measure what the session derives from `self.mesh`: the size per material and the mirror cuts
    fn refresh_mesh_derived(&mut self) {
        let radius = self.mesh.radius();
        self.mesh_sizes =
            (0..self.mesh.materials.len().max(1)).map(|material| MeshSize { radius, uv_density: self.mesh.uv_density(material).unwrap_or(1.0) }).collect();
        self.sync_symmetry_cuts();
        self.sync_path_samples();
    }

    /// The mesh's size as the projections see it for `material`, measured once per mesh
    pub fn mesh_size(&self, material: usize) -> MeshSize {
        self.mesh_sizes
            .get(material)
            .copied()
            .unwrap_or_else(|| MeshSize { radius: self.mesh_sizes.first().map_or_else(|| self.mesh.radius(), |size| size.radius), uv_density: 1.0 })
    }

    /// Where the mirror plane `p[axis] = center[axis] + offset[axis]` cuts the mesh's triangles; empty for an axis whose mirror is off or past 2
    pub fn symmetry_cut_lines(&self, axis: usize) -> Arc<Vec<[Vec3; 2]>> {
        self.symmetry_cuts.get(axis).cloned().unwrap_or_default()
    }

    /// Apply restored tool settings, keeping the mirror cuts at the settings' offset
    pub fn apply_tool_settings(&mut self, settings: &crate::tool_settings::ToolSettings) {
        settings.apply(&mut self.tool);
        self.sync_symmetry_cuts();
    }

    /// Recompute the mirror cuts when the mesh, the symmetry offset or the mirrored axes differ from the ones they were computed at;
    /// only a mirrored axis walks the mesh
    pub(crate) fn sync_symmetry_cuts(&mut self) {
        let symmetry = &self.tool.brush.symmetry;
        let inputs = (self.mesh_id, symmetry.offset, [symmetry.x, symmetry.y, symmetry.z]);
        if self.symmetry_cut_inputs == Some(inputs) {
            return;
        }

        let (lo, hi) = self.mesh.bounds();
        let origin = symmetry.origin((lo + hi) * 0.5);
        self.symmetry_cuts = std::array::from_fn(|axis| {
            if inputs.2[axis] { Arc::new(crate::symmetry_cut_lines::cut_lines(&self.mesh, axis, origin[axis])) } else { Default::default() }
        });
        self.symmetry_cut_inputs = Some(inputs);
    }

    /// The empty state: no project is open. Holds a tiny placeholder document that the UI never
    /// shows; project-dependent commands are refused.
    pub fn closed() -> Result<Session> {
        // The hidden placeholder uses the minimum supported texture resolution
        let mut session = Session::new_project("", texturecraft_geom::primitives::plane(1.0, 1), "builtin:plane", None, texturecraft_core::MIN_RESOLUTION)?;
        session.project_open = false;

        Ok(session)
    }

    /// Replace this session with `next` (another project), keeping the viewport size, the
    /// user's brush presets, export presets, project templates and autosave folder and the tool settings.
    pub fn switch_to(&mut self, mut next: Session) {
        // Invalidate caches even when both projects were loaded with the same revision
        next.revision = self.revision.wrapping_add(1);
        next.save_revision = self.save_revision.wrapping_add(1);

        next.viewport = self.viewport;
        next.flatten_device = self.flatten_device.take();
        next.export_presets = std::mem::take(&mut self.export_presets);
        next.brush_presets = std::mem::take(&mut self.brush_presets);
        next.templates = std::mem::take(&mut self.templates);
        #[cfg(not(target_arch = "wasm32"))]
        {
            next.template_files = std::mem::take(&mut self.template_files);
            next.autosave_dir = self.autosave_dir.take();
        }

        next.apply_tool_settings(&crate::tool_settings::ToolSettings::of(&self.tool));
        *self = next;
    }

    /// A new project: one texture set per mesh material, each with an empty paint layer. Sets
    /// whose UVs leave tile 1001 paint UV tiles (see [`Session::new_project_tiled`]).
    pub fn new_project(name: &str, mesh: Mesh, mesh_ref: &str, mesh_source: Option<(String, Vec<u8>)>, resolution: u32) -> Result<Session> {
        Session::new_project_tiled(name, mesh, mesh_ref, mesh_source, resolution, None)
    }

    /// [`Session::new_project`] choosing the UV tile (UDIM) mode: `Some(true)` every set, `Some(false)` none, `None` the sets whose UVs leave tile 1001
    pub fn new_project_tiled(
        name: &str,
        mesh: Mesh,
        mesh_ref: &str,
        mesh_source: Option<(String, Vec<u8>)>,
        resolution: u32,
        uv_tiles: Option<bool>,
    ) -> Result<Session> {
        let res = check_resolution(resolution)?;
        let mut project = Project::new(name, mesh_ref);
        let mats = if mesh.materials.is_empty() { vec!["Default".to_string()] } else { mesh.materials.clone() };
        let mut log = crate::log::SessionLog::new();
        for (i, m) in mats.iter().enumerate() {
            let mut ts = TextureSet::new(m.clone(), i, res);
            ts.uv_tiles = detect_uv_tiles(&mesh, i, uv_tiles, &mut log).map_err(|e| EngineError::Other(format!("texture set \"{m}\": {e}")))?;
            check_size(&ts)?;
            let id = project.alloc_id();
            let layer = Layer::new(id, "Layer 1", LayerKind::Paint, &ts.channel_list());
            project.layers.insert(id, layer);
            ts.stack.push(id);
            project.texture_sets.push(ts);
        }

        let mut s = Session::new(
            Document {
                bake_meshes: Default::default(),
                bake_paint: BTreeMap::new(),
                project,
                pixels: PixelStore::default(),
                stroke_replays: Default::default(),
                baked: BTreeMap::new(),
                resources: BTreeMap::new(),
                painted_regions: Default::default(),
            },
            mesh,
            mesh_source,
        )?;

        s.log.append(log);
        Ok(s)
    }

    /// The mesh with its own UVs (UV-tiled sets' UVs outside their atlas), for mesh export.
    pub fn source_mesh(&self) -> Mesh {
        (*self.source).clone()
    }

    /// Full-size tile positions and packed texture coordinates for the 2D view. Uniform
    /// sets can draw directly from the 3D mesh, without an extra buffer.
    pub fn uv_view_vertices(&self) -> Option<Vec<[f32; 4]>> {
        let sets = &self.doc.project.texture_sets;
        if !sets.iter().any(TextureSet::has_mixed_tile_sizes) {
            return None;
        }

        let mut vertices: Vec<_> = (0..self.mesh.positions.len())
            .map(|index| {
                let uv = self.mesh.uvs.get(index).copied().unwrap_or_default();
                [uv.x, uv.y, uv.x, uv.y]
            })
            .collect();

        let mut mapped_materials = BTreeSet::new();
        for set in sets {
            let Some(grid) = set.tile_grid() else { continue };

            if !mapped_materials.insert(set.material) || !set.has_mixed_tile_sizes() {
                continue;
            }

            // Atlas packing may duplicate shared vertices while preserving triangle order
            for triangle in self.mesh.triangles_of(set.material) {
                let (Some(packed), Some(view_uvs)) = (self.mesh.tri(triangle), self.uv_view_triangle(grid, triangle)) else { continue };

                for (packed_index, uv) in packed.into_iter().zip(view_uvs) {
                    if let Some(vertex) = vertices.get_mut(packed_index) {
                        vertex[0] = uv.x;
                        vertex[1] = uv.y;
                    }
                }
            }
        }

        Some(vertices)
    }

    /// The displayed corners of a mixed-resolution triangle, in full-grid UVs.
    pub(crate) fn uv_view_triangle(&self, grid: TileGrid, triangle: usize) -> Option<[Vec2; 3]> {
        let [a, b, c] = self.source.tri(triangle)?;
        let corners = [*self.source.uvs.get(a)?, *self.source.uvs.get(b)?, *self.source.uvs.get(c)?];
        Some(corners.map(|uv| Vec2::from_array(grid.to_atlas(uv.to_array()))))
    }

    pub fn project(&self) -> &Project {
        &self.doc.project
    }

    pub fn set_count(&self) -> usize {
        self.doc.project.texture_sets.len()
    }

    /// The active texture set index, clamped.
    pub fn ts(&self) -> usize {
        self.active_set.min(self.set_count().saturating_sub(1))
    }

    pub fn selected_layer(&self) -> Option<LayerId> {
        let ts = self.ts();
        self.selected.get(&ts).copied().filter(|id| self.doc.project.locate(*id).is_some_and(|(t, _, _)| t == ts))
    }

    /// Run an undoable edit. On error, or if `f` panics, the document is left untouched (other
    /// session state, such as the selection, is not restored).
    pub fn edit<T>(&mut self, label: &str, f: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
        self.edit_merging(label, self.merge_edits, f)
    }

    /// [`Session::edit`] that, with `merge`, continues the previous undo step when it has the same label (a viewport drag is one step however many updates it makes).
    pub fn edit_merging<T>(&mut self, label: &str, merge: bool, change: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
        self.edit_if_changed(label, merge, |s| change(s).map(|value| (value, true)))
    }

    /// A conditional edit shares the usual rollback and history snapshot with layer reorders.
    pub(crate) fn edit_if_changed<T>(&mut self, label: &str, merge: bool, change: impl FnOnce(&mut Session) -> Result<(T, bool)>) -> Result<T> {
        // A box fill under way becomes its own step first, so this edit isn't written over or folded into it
        self.end_polygon_fill_box();

        let before = self.doc.clone();

        // Native edits can unwind and restore the document before automation resumes
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| change(self)));
        let result = match ran {
            Ok(result) => result,
            Err(panic) => {
                self.restore_after_failed_edit(before);
                std::panic::resume_unwind(panic);
            }
        };
        let result = result.and_then(|(value, changed)| {
            if changed && let Some(id) = self.doc.project.instance_cycle() {
                return Err(EngineError::Other(format!("instance layer {} would draw itself", id.0)));
            }

            Ok((value, changed))
        });
        match result {
            Ok((value, changed)) => {
                if changed {
                    self.try_record(label, before, merge)?;
                }

                Ok(value)
            }
            Err(error) => {
                self.restore_after_failed_edit(before);
                Err(error)
            }
        }
    }

    /// Put `before` back after an edit failed or panicked. The edit may have recomposited the
    /// discarded document (draining the dirty tiles) or cached path tiles from it, so mark what
    /// differs between the two dirty again, as undo does.
    fn restore_after_failed_edit(&mut self, before: Document) {
        let discarded = std::mem::replace(&mut self.doc, before);
        self.path_cache = None;
        self.invalidate_changed(&discarded);
    }

    pub(crate) fn push_history(&mut self, label: &str, before: Document) {
        self.record(label, before, false);
    }

    /// A change from `before`: a new undo step `label`, or with `merge` part of the previous one when it has the same label
    fn record(&mut self, label: &str, before: Document, merge: bool) {
        self.invalidate_changed(&before);
        self.record_invalidated(label, before, merge);
    }

    /// [`Session::record`] for a change that can resize a set. A set that no longer fits in memory
    /// fails the change and leaves the document as it was.
    fn try_record(&mut self, label: &str, before: Document, merge: bool) -> Result<()> {
        if let Err(error) = self.try_invalidate_changed(&before) {
            self.restore_after_failed_edit(before);
            return Err(error);
        }

        self.record_invalidated(label, before, merge);

        Ok(())
    }

    /// [`Session::try_record`] for a finished change that is not made in an edit (a resized set)
    pub(crate) fn try_push_history(&mut self, label: &str, before: Document) -> Result<()> {
        self.try_record(label, before, false)
    }

    /// [`Session::record`] after the caches followed the change
    fn record_invalidated(&mut self, label: &str, before: Document, merge: bool) {
        if self.doc.stroke_replays.discard_stale(&self.doc.project, &self.doc.pixels, &self.mesh) {
            self.note_raster_paint();
        }
        self.push_step(label, before, merge);
    }

    pub(crate) fn note_raster_paint(&mut self) {
        self.log.warn("Paint", "This edit uses raster paint. Affected paint will be resampled when the texture resolution changes.");
    }

    /// [`Session::record`] for a change whose tiles the caller already marked for recompositing
    pub(crate) fn push_step(&mut self, label: &str, before: Document, merge: bool) {
        // Another change during a new path's preview makes the path its own step first
        if !self.painting_paths
            && let Some(draft) = self.path_draft.take()
        {
            self.add_step(crate::path_tool::NEW_PATH_LABEL.to_string(), draft.base);
        }

        // Point changes of an edited path undo only until another step lands
        if !self.painting_paths {
            self.path_steps = Default::default();
        }

        self.mark_modified();
        if !(merge && self.undo.back().is_some_and(|(l, _)| l == label)) {
            self.add_step(label.to_string(), before);
        }

        self.redo.clear();
    }

    /// Append an undo step, dropping the oldest ones from a full history
    pub(crate) fn add_step(&mut self, label: String, before: Document) {
        self.undo.push_back((label, before));
        let over = crate::history_limit::excess_steps(self.undo.len());
        self.undo.drain(..over);

        // A repaint of paths runs strokes on a temporary history, none of which is a step
        if !self.painting_paths {
            self.steps_added = self.steps_added.wrapping_add(1);
        }
    }

    /// A change from `other` to the current document that is not an undo step (a path preview)
    pub(crate) fn changed_without_history(&mut self, other: &Document) {
        self.mark_modified();
        self.invalidate_changed(other);
    }

    /// Mark dirty every texture set whose composite differs between the previous and current
    /// document (after an edit, undo or redo).
    ///
    /// For changes that keep every set's size and UV layout (paint, effects, bakes, paths): their
    /// caches are not rebuilt, so nothing can run out of memory. A change that can resize a set
    /// goes through [`Session::try_invalidate_changed`].
    pub(crate) fn invalidate_changed(&mut self, previous_document: &Document) {
        if let Err(error) = self.try_invalidate_changed(previous_document) {
            self.log.error("Texture set", error.to_string());
        }
    }

    /// [`Session::invalidate_changed`] that returns the error when a rebuilt set's cache does not fit in memory
    pub(crate) fn try_invalidate_changed(&mut self, previous_document: &Document) -> Result<()> {
        self.follow_uv_layouts(&previous_document.project)?;
        self.sync_caches()?;

        // Removed path effects must release their cached painted tiles
        if self.path_cache.as_ref().is_some_and(|cache| self.paths(cache.eid).is_none()) {
            self.path_cache = None;
        }

        // Cached path pixels were painted with the mask images their paths name
        let resource_changed = |name: &str| match (previous_document.resources.get(name), self.doc.resources.get(name)) {
            (Some(previous), Some(current)) => !Arc::ptr_eq(previous, current),
            (previous, current) => previous.is_some() != current.is_some(),
        };
        if self.path_cache.as_ref().is_some_and(|cache| cache.images().any(resource_changed)) {
            self.path_cache = None;
        }

        // Removed or replaced resources may change any set's rendered content
        let removed_or_replaced_resource =
            previous_document.resources.iter().any(|(name, previous)| !self.doc.resources.get(name).is_some_and(|current| Arc::ptr_eq(previous, current)));
        if removed_or_replaced_resource {
            for cache in &mut self.caches {
                cache.invalidate_all();
            }

            return Ok(());
        }

        let added_resource_names: BTreeSet<&str> =
            self.doc.resources.keys().filter(|name| !previous_document.resources.contains_key(*name)).map(String::as_str).collect();
        let is_added = |name: &str| added_resource_names.contains(name);
        let added_environment = self.doc.project.display.environment_resource().is_some_and(is_added);
        let uses_added_resource = |texture_set_index: usize| {
            use texturecraft_core::{EffectKind, Fill, Filter};

            let uses_link = |fill: &Fill| fill.link.as_ref().is_some_and(|link| is_added(&link.package));
            let uses_fill = |fill: &Fill| fill.sources.values().any(|source| source.images().into_iter().any(is_added)) || uses_link(fill);
            let project = &self.doc.project;
            !added_resource_names.is_empty()
                && project.texture_sets.get(texture_set_index).is_some_and(|set| {
                    project.render_tree(&set.stack).iter().filter_map(|id| project.layers.get(id)).any(|layer| {
                        matches!(&layer.kind, LayerKind::Fill(fill) if uses_fill(fill))
                            || layer.mask.iter().flat_map(|mask| &mask.effects).chain(&layer.content_effects).any(|effect| {
                                effect.images_read().any(is_added)
                                    || matches!(&effect.kind, EffectKind::Material(fill) if uses_link(fill))
                                    || (added_environment && matches!(effect.kind, EffectKind::Filter(Filter::EnvironmentLighting { .. })))
                            })
                    })
                })
        };
        let (empty_baked_maps, empty_images) = (BakedMaps::default(), Default::default());
        let stack_key = |document: &Document, texture_set_index: usize| {
            let stack = document.project.texture_sets.get(texture_set_index).map(|set| set.stack.as_slice()).unwrap_or_default();
            StackKey::new(
                &document.project,
                &document.pixels,
                document.baked.get(&texture_set_index).unwrap_or(&empty_baked_maps),
                &empty_images,
                texture_set_index,
                stack,
            )
        };
        for (texture_set_index, cache) in self.caches.iter_mut().enumerate() {
            // AO mixing changes the packed display tiles and the GPU program
            let ao_mixing = |document: &Document| document.project.texture_sets.get(texture_set_index).map(|set| set.ao_mixing);
            if ao_mixing(previous_document) != ao_mixing(&self.doc) {
                cache.material_revision = cache.material_revision.wrapping_add(1);
                cache.upload.extend(texturecraft_compose::all_tiles(cache.size.0, cache.size.1));
            }

            if uses_added_resource(texture_set_index) {
                cache.invalidate_all();
                continue;
            }

            let before = stack_key(previous_document, texture_set_index);
            let after = stack_key(&self.doc, texture_set_index);
            if before == after {
                continue;
            }

            match before.as_ref().zip(after.as_ref()).and_then(|(before, after)| before.changed_paint(after)) {
                Some(changes) => {
                    cache.material_revision = cache.material_revision.wrapping_add(1);
                    for (target, changed) in changes {
                        let tiles: Vec<_> =
                            changed.into_iter().filter(|&(x, y)| cache.covered_tiles.binary_search_by_key(&(y, x), |&(tx, ty)| (ty, tx)).is_ok()).collect();
                        cache.queue_painted(&self.doc.project, texture_set_index, target, &tiles, |c| &mut c.dirty);
                    }
                }
                None => cache.invalidate_all(),
            }
        }

        Ok(())
    }

    /// After the UV tile layout of a texture set changed (UV tiles on or off, tile
    /// resolutions) between `before` and the current project, map the mesh's UVs into the new
    /// atlas and rebuild those sets' caches.
    fn follow_uv_layouts(&mut self, before: &Project) -> Result<()> {
        let changed: Vec<usize> = self
            .doc
            .project
            .texture_sets
            .iter()
            .enumerate()
            .filter_map(|(index, set)| before.texture_sets.get(index).is_none_or(|old| !same_uv_layout(old, set)).then_some(index))
            .collect();
        let new_layout = !changed.is_empty() || before.texture_sets.len() != self.doc.project.texture_sets.len();
        let mesh = if new_layout { tiled_mesh(&self.source, &self.doc.project)? } else { self.mesh.clone() };

        // Keep every previous cache until the entire restored layout fits
        let mut rebuilt = Vec::new();
        for (index, set) in self.doc.project.texture_sets.iter().enumerate() {
            if changed.binary_search(&index).is_ok() || self.caches.get(index).is_none_or(|cache| cache.size != set.size()) {
                rebuilt.push((index, SetCache::new(&mesh, set)?));
            }
        }

        let active_set = self.ts();
        if let Some((_, next_cache)) = rebuilt.iter().find(|(index, _)| *index == active_set)
            && let Some(installed_cache) = self.caches.get(active_set)
            && let (Some(old_set), Some(new_set)) = (before.texture_sets.get(active_set), self.doc.project.texture_sets.get(active_set))
            && old_set.uv_tiles == new_set.uv_tiles
        {
            let old = &installed_cache.composite.block_scales;
            let new = &next_cache.composite.block_scales;

            // A rejected layout may be in the previous document while the tools still use the installed cache's layout
            if old.layout().2 != new.layout().2 {
                let remap = |uv| new.atlas_uv(old.view_uv(uv, uv));
                if self.tool.path.uv {
                    for point in &mut self.tool.path.points {
                        let [x, y] = remap([point.x, point.y]);
                        point.x = x;
                        point.y = y;
                    }
                }

                if let Some(source) = &mut self.tool.clone_source {
                    let next = remap(source.uv);
                    if let Some(offset) = &mut source.offset {
                        let target = remap([source.uv[0] - offset[0], source.uv[1] - offset[1]]);
                        *offset = [next[0] - target[0], next[1] - target[1]];
                    }

                    source.uv = next;
                }
            }
        }

        if new_layout {
            self.mesh = mesh;
            self.mesh_id = next_mesh_id();
            self.stroke_visibility = None;
            self.projector_depth_cache = Default::default();
            self.refresh_mesh_derived();
        }

        for (index, cache) in rebuilt {
            if let Some(slot) = self.caches.get_mut(index) {
                *slot = cache;
            } else {
                self.caches.push(cache);
            }
        }

        Ok(())
    }

    /// Mark the document changed and every texture set dirty.
    pub fn touched(&mut self) {
        self.mark_modified();

        // The edit around this call fails with the same error when its caches are still out of step
        if let Err(error) = self.sync_caches() {
            self.log.error("Texture set", error.to_string());
        }

        for c in &mut self.caches {
            c.invalidate_all();
        }
    }

    /// The generation of saved data, independent of viewport and tool changes.
    pub fn saved_data_revision(&self) -> u64 {
        self.save_revision
    }

    /// Mark saved data changed without invalidating the texture sets.
    pub fn mark_modified(&mut self) {
        self.modified = true;
        self.revision = self.revision.wrapping_add(1);
        self.save_revision = self.save_revision.wrapping_add(1);
    }

    /// Make caches agree with the project's texture sets (resolution or channel changes). Fails,
    /// leaving that set's old cache in place, when a resized set does not fit in memory.
    pub fn sync_caches(&mut self) -> Result<()> {
        let sets = &self.doc.project.texture_sets;
        self.caches.truncate(sets.len());
        for (index, set) in sets.iter().enumerate() {
            match self.caches.get_mut(index) {
                Some(cache) if cache.size == set.size() => {
                    cache.invalidate_paint_margin();
                    cache.finished_dab = None;
                    if cache.uv_padding != set.uv_padding {
                        cache.uv_padding = set.uv_padding;
                        cache.dilation = DisplayPadding::new(&self.mesh, set, &cache.gbuf, !cache.covered_tiles.is_empty(), set.block_size());
                        cache.invalidate_all();
                    }

                    if !cache.formats.iter().copied().eq(set.iter_formats()) {
                        cache.formats = set.formats();
                        cache.invalidate_all();
                    }

                    let scales = set.block_scales();
                    if !cache.has_channels(set) || cache.composite.block_scales != scales {
                        cache.composite = Composite { block_scales: scales, ..Composite::with_size(&set.channel_list(), cache.size.0, cache.size.1) };
                        cache.upload.extend(texturecraft_compose::all_tiles(cache.size.0, cache.size.1));
                        cache.invalidate_all();
                    }
                }
                _ => {
                    let cache = SetCache::new(&self.mesh, set)?;
                    if index < self.caches.len() {
                        self.caches[index] = cache;
                    } else {
                        self.caches.push(cache);
                    }
                }
            }
        }

        Ok(())
    }

    /// Whether a point edit, an uncommitted path preview, or a document edit can be undone
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.path_draft.is_some() || self.path_step_pending(true)
    }

    /// Whether a point edit or document edit can be restored
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty() || self.path_step_pending(false)
    }

    /// Label of the next undo action, giving an active path's point edits and preview priority
    pub fn undo_label(&self) -> Option<&str> {
        if self.path_draft.is_some() || self.path_step_pending(true) {
            return Some(crate::path_tool::NEW_PATH_LABEL);
        }

        self.undo.back().map(|(l, _)| l.as_str())
    }

    /// Label of the next redo action, giving an active path's point history priority
    pub fn redo_label(&self) -> Option<&str> {
        if self.path_step_pending(false) {
            return Some(crate::path_tool::NEW_PATH_LABEL);
        }

        self.redo.last().map(|(l, _)| l.as_str())
    }

    /// The undone steps, the next one to redo first.
    pub fn redo_labels(&self) -> Vec<String> {
        self.iter_redo_labels().map(str::to_owned).collect()
    }

    /// Borrow undone step labels, with the next step to redo first
    pub fn iter_redo_labels(&self) -> impl ExactSizeIterator<Item = &str> {
        self.redo.iter().rev().map(|(label, _)| label.as_str())
    }

    /// Changes with every new undo step, not when a merged edit continues one
    pub fn steps_added(&self) -> u64 {
        self.steps_added
    }

    /// The done steps, the oldest first
    pub fn history_labels(&self) -> Vec<String> {
        self.iter_history_labels().map(str::to_owned).collect()
    }

    /// Borrow the labels of completed steps, oldest first
    pub fn iter_history_labels(&self) -> impl ExactSizeIterator<Item = &str> {
        self.undo.iter().map(|(label, _)| label.as_str())
    }

    /// Undo a point edit, cancel an uncommitted path, or restore a document snapshot, in that order
    pub fn undo(&mut self) -> Result<String> {
        // A stroke, a box fill or an edited path under way would otherwise write over the restored document
        self.cancel_stroke();
        self.end_polygon_fill_box();

        // While a path is edited, undo steps back through its point changes first
        if self.step_path(true)? {
            return Ok(crate::path_tool::NEW_PATH_LABEL.to_string());
        }

        // A path being placed isn't a step yet: undo removes it
        if self.path_draft.is_some() {
            self.stop_path_edit();
            return Ok(crate::path_tool::NEW_PATH_LABEL.to_string());
        }

        self.stop_path_edit();

        let (label, mut current) = self.undo.pop_back().ok_or_else(|| EngineError::Other("nothing to undo".into()))?;
        if let Err(error) = self.switch_document(&mut current) {
            self.undo.push_back((label, current));
            return Err(error);
        }

        self.forget_replaced_images(&current);
        self.redo.push((label.clone(), current));
        self.sync_images();

        Ok(label)
    }

    /// Restore a point edit and its pixels before considering document redo
    pub fn redo(&mut self) -> Result<String> {
        // A stroke, a box fill or an edited path under way would otherwise write over the restored document
        self.cancel_stroke();
        self.end_polygon_fill_box();

        if self.step_path(false)? {
            return Ok(crate::path_tool::NEW_PATH_LABEL.to_string());
        }

        self.stop_path_edit();

        let (label, mut current) = self.redo.pop().ok_or_else(|| EngineError::Other("nothing to redo".into()))?;
        if let Err(error) = self.switch_document(&mut current) {
            self.redo.push((label, current));
            return Err(error);
        }

        self.forget_replaced_images(&current);
        self.undo.push_back((label.clone(), current));
        self.sync_images();

        Ok(label)
    }

    /// Exchange a history snapshot with the live document, preserving both on failure.
    fn switch_document(&mut self, snapshot: &mut Document) -> Result<()> {
        std::mem::swap(&mut self.doc, snapshot);
        if let Err(error) = self.after_history(snapshot) {
            std::mem::swap(&mut self.doc, snapshot);
            return Err(error);
        }

        Ok(())
    }

    /// Bookkeeping after an undo or redo moved the document from `other` to the current one: mark it
    /// modified, invalidate what changed, and keep the paint target valid.
    fn after_history(&mut self, other: &Document) -> Result<()> {
        self.try_invalidate_changed(other)?;
        self.follow_renamed_resources(other);

        // Pending operations may still hold layer IDs from the discarded snapshot
        self.doc.project.next_id = self.doc.project.next_id.max(other.project.next_id);
        self.mark_modified();

        // Layers picked together belong to the stack they were picked in
        self.multi.clear();

        // An undone add or duplicate takes the selected effect away
        if let StackTarget::Effect(effect_id) = self.target
            && self.doc.project.effect(effect_id).is_none()
        {
            let previous_project = &other.project;
            let content = previous_project
                .effect(effect_id)
                .and_then(|(owner, _)| previous_project.layers.get(&owner))
                .is_some_and(|layer| layer.content_effects.iter().any(|effect| effect.id == effect_id));
            self.target = if content { StackTarget::Content } else { StackTarget::Mask };
        }

        self.settle_mask_target(other);

        Ok(())
    }

    /// Reconcile the live paint target with the selected layer's mask after a history step.
    fn settle_mask_target(&mut self, other: &Document) {
        let Some(layer_id) = self.selected_layer() else {
            if self.target == StackTarget::Mask {
                self.target = StackTarget::Content;
            }

            return;
        };

        let current_project = &self.doc.project;
        let previous_project = &other.project;
        let has_resolved_mask = |project: &Project| project.layers.get(&project.mask_owner(layer_id)).is_some_and(|owner| owner.mask.is_some());
        let has_own_mask = current_project.layers.get(&layer_id).is_some_and(|layer| layer.mask.is_some());
        let has_current_mask = has_own_mask || has_resolved_mask(current_project);

        // A layer that just reappeared has no prior mask state to compare
        if let Some(previous_layer) = previous_project.layers.get(&layer_id) {
            self.target = match (previous_layer.mask.is_some(), has_own_mask) {
                (false, true) => StackTarget::Mask,

                // Removing an override returns to content even if the source has a mask
                (true, false) if self.target == StackTarget::Mask => StackTarget::Content,
                (false, false) if has_current_mask && !has_resolved_mask(previous_project) => StackTarget::Mask,
                _ => self.target,
            };
        }

        if self.target == StackTarget::Mask && !has_current_mask {
            self.target = StackTarget::Content;
        }
    }

    /// The image names the tools and the 2D view read, which a resource rename follows
    pub(crate) fn tool_images_mut(&mut self) -> impl Iterator<Item = &mut String> {
        [
            self.tool.stencil.as_mut().map(|stencil| &mut stencil.image),
            self.tool.brush.alpha_image.as_mut(),
            self.tool.mask_image.as_mut(),
            self.view_image.as_mut(),
        ]
        .into_iter()
        .flatten()
    }

    /// Points tool images at a resource's name on this side of an undone or redone rename
    fn follow_renamed_resources(&mut self, other: &Document) {
        let names: Vec<String> = self.tool_images_mut().map(|name| name.clone()).collect();
        let renames: Vec<(String, String)> = names
            .into_iter()
            .filter(|name| !self.doc.resources.contains_key(name))
            .filter_map(|name| {
                let bytes = other.resources.get(&name)?;
                let to = self.doc.resources.iter().find(|(_, here)| Arc::ptr_eq(here, bytes)).map(|(here, _)| here.clone())?;
                Some((name, to))
            })
            .collect();

        for (name, to) in renames {
            for tool_image in self.tool_images_mut().filter(|tool_image| **tool_image == name) {
                tool_image.clone_from(&to);
            }
        }
    }

    /// Recomposite dirty tiles of every texture set (with the live stroke preview). Returns
    /// whether anything changed.
    pub fn update(&mut self) -> bool {
        self.update_for(f64::INFINITY, || 0.0)
    }

    /// [`Session::update`] within about `budget_ms` of `clock` (milliseconds): tiles go in
    /// chunks sized from the time the previous chunk took, and what is left stays dirty for the
    /// next call (at least one chunk runs). The UI calls this every frame so a full recomposite
    /// of a large texture set spreads over frames instead of freezing. The active texture set
    /// goes first; settling tiles (see [`SetCache::settle`]) get at most [`SETTLE_BUDGET_MS`]
    /// of a finite budget. A finite frame reserves progress for one committed tile even under continuous editing.
    pub fn update_for(&mut self, budget_ms: f64, clock: impl Fn() -> f64) -> bool {
        self.update_for_view(budget_ms, clock, crate::TileDemand::default())
    }

    /// Budgeted display update with the same tile demand used by the viewport uploader.
    pub fn update_for_view(&mut self, budget_ms: f64, clock: impl Fn() -> f64, demand: crate::TileDemand) -> bool {
        self.update_for_view_where(budget_ms, clock, demand, |_| true)
    }

    /// Maintain CPU display caches for the sets the viewport is composing on the CPU.
    pub fn update_for_view_where(&mut self, budget_ms: f64, clock: impl Fn() -> f64, demand: crate::TileDemand, include: impl Fn(usize) -> bool) -> bool {
        // Free the layers-below tiles the cache ledger evicted for memory, also of sets not in view
        for cache in &mut self.caches {
            cache.below.release_if_evicted();
        }
        if self.path_cache.as_ref().is_some_and(|cache| cache.ledger.evicted()) {
            self.path_cache = None;
        }

        let active = self.ts();
        if active != self.cache_active {
            // A third material replaces the parked one even when its turn falls in a later slice
            if let Some(displaced) = self.cache_previous.filter(|&ts| ts != active)
                && let Some(cache) = self.caches.get_mut(displaced)
            {
                cache.below.clear();
            }
            self.cache_previous = Some(self.cache_active);
            if let Some(cache) = self.caches.get_mut(self.cache_active) {
                cache.below.finish_pass();
            }
            self.cache_active = active;
        }
        let changed = self.update_tiles(budget_ms, clock, active, demand, include);

        // Parked bands still count toward the ledger and can be evicted under pressure
        let fixed_budget = self.caches.get(active).is_some_and(|c| c.below.budget.is_some());
        if fixed_budget && let Some(previous) = self.cache_previous.filter(|&ts| self.caches.get(ts).is_some_and(|c| !c.below.is_empty())) {
            // Only the active material can claim the full band budget
            let allowance = self.caches.get(active).map_or(0, |c| c.below.limit());

            // Instances in other sets can have live bands of their own
            let spare = self
                .caches
                .iter()
                .enumerate()
                .filter(|(ts, _)| *ts != previous)
                .fold(allowance, |remaining, (_, cache)| remaining.saturating_sub(cache.below.bytes()));
            if let Some(cache) = self.caches.get_mut(previous)
                && cache.below.bytes() > spare
            {
                cache.below.clear();
            }
        }
        changed
    }

    fn update_tiles(&mut self, budget_ms: f64, clock: impl Fn() -> f64, active: usize, demand: crate::TileDemand, include: impl Fn(usize) -> bool) -> bool {
        let start = clock();
        let initial_chunk_size = if budget_ms.is_finite() { rayon::current_num_threads().clamp(1, CHUNK) } else { CHUNK };

        // The layer being edited: everything else is cached per tile
        let hot = self.stroke.as_ref().and_then(|stroke| stroke.target).map(|target| self.paint_owner(target)).or_else(|| self.selected_layer());
        let stroke_size = self.stroke.as_ref().and_then(|stroke| self.caches.get(stroke.ts)).map(|cache| cache.size);
        let preview = self.stroke.as_ref().and_then(|stroke| {
            Some(StrokePreview {
                target: stroke.target?,
                alpha: stroke.canvas.alpha.clone(),
                opacity: stroke.stroke.settings.opacity,
                erase: stroke.erase,
                values: stroke.values.clone(),
                mask_gray: stroke.mask_gray.clone(),
                stencil: stroke.stencil.clone(),
                carried_mask: stroke.canvas.pickup.as_ref().and_then(|pickup| pickup.mask_values()).cloned(),
                carried: stroke.canvas.pickup.as_ref().map(|pickup| pickup.values.clone()).unwrap_or_default(),
                carried_alpha: stroke.canvas.pickup.as_ref().and_then(|pickup| pickup.channel_alphas()).cloned().unwrap_or_default(),
            })
        });

        // A soloed layer's view of the project; a removed layer ends the solo
        if self.solo.is_some_and(|solo| self.doc.project.locate(solo.layer).is_none()) {
            self.set_solo(None);
        }
        let solo_view = if self.pending_tiles() > 0 { self.solo_view() } else { None };
        let order = std::iter::once(active).chain((0..self.caches.len()).filter(|ts| *ts != active));

        // Include one committed tile in a finite frame even while new edits keep the dirty queue busy
        let mut settle_due = if budget_ms.is_finite() {
            order.clone().find(|&ts| include(ts) && self.caches.get(ts).is_some_and(|cache| !cache.settle.is_empty()))
        } else {
            None
        };
        let mut out_of_time = false;
        let mut mesh_bounds = None;
        let mut changed = false;
        let mut settle_start = None;
        for ts in order.filter(|&ts| include(ts)) {
            if out_of_time && settle_due != Some(ts) {
                continue;
            }

            let Some(cache) = self.caches.get_mut(ts) else { continue };
            if ts == active
                && budget_ms.is_finite()
                && let Some(brush) = demand.brush
                && cache.settle.remove(&brush)
            {
                cache.dirty.insert(brush);
            }
            if Some(ts) == self.cache_previous && cache.dirty.is_empty() && cache.settle.is_empty() && !cache.below.is_empty() {
                continue;
            }

            cache.below.set_hot(hot);
            cache.below.pass = cache.dirty.len() + cache.settle.len();

            // Instances in sets of the stroke's size show the live stroke too
            let preview = preview.as_ref().filter(|_| Some(cache.size) == stroke_size);

            let look_ahead = budget_ms.is_finite()
                && preview.is_none()
                && (!cache.dirty.is_empty() || !cache.settle.is_empty())
                && texturecraft_compose::stack_reads_neighbours(solo_view.as_ref().unwrap_or(&self.doc.project), ts);
            // Reuse the last affordable chunk size for heavy stacks
            let mut chunk = if budget_ms.is_finite() && cache.chunk > 0 { cache.chunk } else { initial_chunk_size };
            loop {
                let mut reserved = None;
                let due = settle_due == Some(ts);
                if due {
                    settle_due = None;
                }
                if cache.dirty.is_empty() {
                    if cache.settle.is_empty() {
                        break;
                    }

                    let now = clock();
                    let frame_spent = now - start >= budget_ms;
                    let settling_ms = now - *settle_start.get_or_insert(now);
                    if !due && ((changed && frame_spent) || settling_ms >= SETTLE_BUDGET_MS) {
                        break;
                    }

                    // A costly solo view can consume the frame before the first committed tile
                    let count = if frame_spent { 1 } else { chunk.min(initial_chunk_size) };
                    cache.dirty.extend(next_chunk(&mut cache.settle, count));
                } else if due && let Some(tile) = cache.settle.pop_first() {
                    // Keep the promised tile outside the priority queue so demand cannot displace it
                    cache.dirty.remove(&tile);
                    reserved = Some(tile);
                }
                let chunk_started = clock();
                let dirty_count = if out_of_time && reserved.is_some() { 0 } else { chunk.saturating_sub(usize::from(reserved.is_some())).max(1) };
                let mut tiles = if dirty_count > 0 && ts == active && budget_ms.is_finite() { demand.take(&mut cache.dirty, dirty_count) } else { Vec::new() };
                if tiles.is_empty() {
                    tiles = next_chunk(&mut cache.dirty, dirty_count);
                } else if tiles.len() < dirty_count {
                    tiles.extend(next_chunk(&mut cache.dirty, dirty_count - tiles.len()));
                }
                tiles.extend(reserved);
                for tile in &tiles {
                    cache.settle.remove(tile);
                }

                let empty = BakedMaps::default();
                let inputs = texturecraft_compose::Inputs {
                    project: solo_view.as_ref().unwrap_or(&self.doc.project),
                    ts,
                    mesh: &self.mesh,
                    gbuf: &cache.gbuf,
                    pixels: &self.doc.pixels,
                    baked: self.doc.baked.get(&ts).unwrap_or(&empty),
                    block_scales: cache.composite.block_scales.clone(),
                    preview,
                    images: &self.images,
                    bounds: *mesh_bounds.get_or_insert_with(|| self.mesh.bounds()),
                };

                // Look ahead so sliced updates filter a run of tiles once
                cache.below.ahead = if look_ahead { tiles_ahead(&cache.dirty, &tiles) } else { Vec::new() };
                texturecraft_compose::composite_tiles_with_projectors(
                    &inputs,
                    &self.mesh,
                    &mut self.projector_depth_cache,
                    &mut cache.composite,
                    &tiles,
                    Some(&mut cache.below),
                );

                // The composited tiles and the neighbours their padding reached change
                let padded = cache.dilation.apply_to_tiles(&mut cache.composite, &tiles);
                cache.upload.extend(tiles.iter().copied().chain(padded));
                cache.revision = cache.revision.wrapping_add(1);
                changed = true;

                let now = clock();

                // Leave the end of a finite slice for variation between tile batches and the upload queue
                const SCHEDULING_FRACTION: f64 = 0.85;
                let remaining_ms = budget_ms * SCHEDULING_FRACTION - (now - start);

                // Estimate how many tiles fit in the remaining frame budget
                let chunk_ms = now - chunk_started;
                let ms_per_tile = chunk_ms / tiles.len().max(1) as f64;
                if budget_ms.is_finite() && ms_per_tile > 0.0 {
                    // Never above one tile per thread: work can turn heavy from one frame to the next
                    cache.chunk = ((budget_ms / ms_per_tile) as usize).clamp(1, initial_chunk_size);
                }

                // A cached field can make the last chunk much cheaper than the next field rebuild
                let reserve_ms = if look_ahead {
                    const COST_RETENTION: f64 = 0.98;
                    const REBUILD_HEADROOM: f64 = 1.4;
                    cache.filter_chunk_ms = chunk_ms.max(cache.filter_chunk_ms * COST_RETENTION);
                    cache.filter_chunk_ms * REBUILD_HEADROOM
                } else {
                    0.0
                };
                let fitting_tiles = if ms_per_tile > 0.0 { (remaining_ms / ms_per_tile) as usize } else { CHUNK };
                if out_of_time || remaining_ms <= reserve_ms || fitting_tiles == 0 {
                    if settle_due.is_none() {
                        return changed;
                    }

                    out_of_time = true;
                    break;
                }

                // A cheap cache hit cannot predict the cost of the next filter field
                const FILTER_TILES_PER_WORKER: usize = 2;
                let maximum = if look_ahead { (initial_chunk_size * FILTER_TILES_PER_WORKER).min(CHUNK) } else { CHUNK };
                chunk = fitting_tiles.min(maximum);
            }
        }

        changed
    }

    /// Tiles still waiting to be composited, over every texture set (settling ones included).
    pub fn pending_tiles(&self) -> usize {
        self.caches.iter().map(|c| c.dirty.len() + c.settle.len()).sum()
    }

    /// The layer a stroke target belongs to (an effect's owner).
    pub(crate) fn paint_owner(&self, t: PaintTarget) -> LayerId {
        let (PaintTarget::Layer(id) | PaintTarget::Mask(id)) = t;
        self.doc.project.effect(id).map_or(id, |(owner, _)| owner)
    }

    /// Mark `tiles` of texture set `ts` dirty after painting `target`, and the same tiles of
    /// other sets of that size drawing it through an instance.
    pub(crate) fn mark_painted(&mut self, ts: usize, target: Option<PaintTarget>, tiles: impl IntoIterator<Item = (u32, u32)>, changed_document: bool) {
        self.mark_tiles(ts, target, tiles, false, changed_document);
    }

    /// [`Session::mark_painted`] for the tiles of a committed stroke: they settle at low
    /// priority (see [`SetCache::settle`]).
    pub(crate) fn mark_settle(&mut self, ts: usize, target: Option<PaintTarget>, tiles: impl IntoIterator<Item = (u32, u32)>) {
        self.mark_tiles(ts, target, tiles, true, true);
    }

    fn mark_tiles(&mut self, ts: usize, target: Option<PaintTarget>, tiles: impl IntoIterator<Item = (u32, u32)>, settle: bool, changed_document: bool) {
        let size = self.caches.get(ts).map(|c| c.size);
        let Some(target) = target else { return };
        let sets = self.doc.project.sets_drawing(self.paint_owner(target));
        let tiles: Vec<(u32, u32)> = tiles.into_iter().collect();
        for (i, c) in self.caches.iter_mut().enumerate() {
            if i != ts && !sets.contains(&i) {
                continue;
            }

            if Some(c.size) == size {
                if changed_document {
                    c.material_revision = c.material_revision.wrapping_add(1);
                }
                c.queue_painted(&self.doc.project, i, target, &tiles, |c| if settle { &mut c.settle } else { &mut c.dirty });
            } else if settle || changed_document {
                // Resampled instances read committed source pixels
                c.invalidate_all();
            }
        }
    }

    /// Drain tiles needing upload for texture set `ts`.
    pub fn take_uploads(&mut self, ts: usize) -> Vec<(u32, u32)> {
        let Some(cache) = self.caches.get_mut(ts) else { return Vec::new() };
        let tiles = cache.take_upload_batch(usize::MAX, crate::TileDemand::default());
        if let Some(dab) = cache.released_dab_in(&tiles) {
            dab.acknowledge_upload();
        }
        tiles
    }

    /// `f` on the compositor inputs of texture set `ts` (without a live stroke; None for a set
    /// not ready).
    pub(crate) fn with_inputs<R>(&self, ts: usize, f: impl FnOnce(&texturecraft_compose::Inputs) -> Option<R>) -> Option<R> {
        let cache = self.caches.get(ts)?;
        let empty = BakedMaps::default();
        f(&texturecraft_compose::Inputs {
            project: &self.doc.project,
            ts,
            mesh: &self.mesh,
            gbuf: &cache.gbuf,
            pixels: &self.doc.pixels,
            baked: self.doc.baked.get(&ts).unwrap_or(&empty),
            block_scales: cache.composite.block_scales.clone(),
            preview: None,
            images: &self.images,
            bounds: self.mesh.bounds(),
        })
    }

    /// Grayscale RGBA8 of layer `id`'s mask at `extent` (width, height) for the mask view (None
    /// without a mask).
    pub fn mask_view_rgba(&self, id: LayerId, extent: (u32, u32)) -> Option<Vec<u8>> {
        let (ts, _, _) = self.doc.project.locate(id)?;
        let gray = self.with_inputs(ts, |inp| texturecraft_compose::mask_image_sized(inp, id, extent))?;
        Some(gray.iter().flat_map(|g| [*g, *g, *g, 255]).collect())
    }

    /// The image resource of the "Other..." view as RGBA8 pixels at `extent` (width, height) over
    /// the UV square (stretched, bilinear, values as stored; HDR values clamp to 1). Returns None
    /// for a missing image, excessive resolution or allocation failure. Where layers composite on
    /// the GPU, the renderer draws this view itself (`AuxSource::Image`).
    pub fn image_view_rgba(&self, extent: (u32, u32)) -> Option<Vec<u8>> {
        // A legal UV atlas can be wider or taller than a single block
        if extent.0.max(extent.1) > texturecraft_core::MAX_RESOLUTION
            && !self.doc.project.texture_sets.iter().any(|set| {
                let (width, height) = set.size();
                extent.0 <= width && extent.1 <= height
            })
        {
            return None;
        }

        let image = self.images.get(self.view_image.as_deref()?)?;
        let (width, height) = (image.width.max(1) as usize, image.height.max(1) as usize);
        width.checked_mul(height)?;
        let (columns, rows) = (extent.0.max(1) as usize, extent.1.max(1) as usize);
        let fallback = [0.0, 0.0, 0.0, 1.0];
        let texel = |x: usize, y: usize| image.rgba.get(y.min(height - 1) * width + x.min(width - 1)).copied().unwrap_or(fallback);
        let mut out = Vec::new();
        out.try_reserve_exact(columns.checked_mul(rows)?.checked_mul(4)?).ok()?;

        for y in 0..rows {
            let v = ((y as f32 + 0.5) / rows as f32 * height as f32 - 0.5).max(0.0);
            let (y0, fy) = (v.floor() as usize, v.fract());
            for x in 0..columns {
                let u = ((x as f32 + 0.5) / columns as f32 * width as f32 - 0.5).max(0.0);
                let (x0, fx) = (u.floor() as usize, u.fract());
                let (a, b, c, d) = (texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1));
                for k in 0..3 {
                    let value = (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy;
                    out.push((value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                }
                out.push(255);
            }
        }
        Some(out)
    }

    /// Mask values at texture-set coordinates in request order; None without an enabled mask
    /// Uncovered and out-of-range texels read zero; neighbourhood filters also read surrounding texels
    pub fn mask_at(&self, id: LayerId, texels: &[(u32, u32)]) -> Option<Vec<f32>> {
        let (texture_set, _, _) = self.doc.project.locate(id)?;
        self.with_inputs(texture_set, |inputs| texturecraft_compose::mask_at(inputs, id, texels))
    }

    /// Histogram (`bins` buckets over 0..1) of the values entering effect `effect`: its layer's
    /// mask, or for a content effect the layer's `channel` (None for an unknown effect).
    pub fn effect_histogram(&self, effect: LayerId, channel: Channel, bins: usize) -> Option<texturecraft_compose::EffectHistogram> {
        let (owner, _) = self.doc.project.effect(effect)?;
        let (ts, _, _) = self.doc.project.locate(owner)?;
        self.with_inputs(ts, |inp| texturecraft_compose::effect_histogram(inp, effect, channel, bins))
    }

    /// Histograms (`bins` buckets over 0..1) of what the two sides of compare mask `effect` read, left then right (None for an unknown effect or one that is no compare mask)
    pub fn compare_histograms(&self, effect: LayerId, bins: usize) -> Option<[Vec<u32>; 2]> {
        let (owner, _) = self.doc.project.effect(effect)?;
        let (ts, _, _) = self.doc.project.locate(owner)?;
        self.with_inputs(ts, |inp| texturecraft_compose::compare_histograms(inp, effect, bins))
    }

    pub fn baked(&self, ts: usize) -> Option<&BakedMaps> {
        self.doc.baked.get(&ts)
    }

    /// Bytes held by painted layer pixels, the composites of every texture set and their
    /// hot-layer caches, UV geometry and display padding.
    pub fn memory(&self) -> Memory {
        let composites = self.caches.iter().flat_map(|c| c.composite.channels.values()).map(texturecraft_texel::TileImage::bytes).sum();
        let geometry = self
            .caches
            .iter()
            .map(|c| {
                c.gbuf.tri.capacity() * size_of::<u32>()
                    + c.gbuf.bary.capacity() * size_of::<[f32; 2]>()
                    + c.covered_tiles.capacity() * size_of::<(u32, u32)>()
                    + c.dilation.bytes()
            })
            .sum();
        Memory { pixels: self.doc.pixels.bytes(), composites, cache: self.caches.iter().map(|c| c.below.bytes()).sum(), geometry }
    }
}

/// Memory use reported by [`Session::memory`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub pixels: usize,
    pub composites: usize,
    pub cache: usize,
    pub geometry: usize,
}

impl Memory {
    pub fn total(self) -> usize {
        self.pixels.saturating_add(self.composites).saturating_add(self.cache).saturating_add(self.geometry)
    }
}

/// Most tiles per composite chunk (a 1024² region).
const CHUNK: usize = 256;
/// The most a budgeted update spends on settling tiles (what they show is already right).
pub const SETTLE_BUDGET_MS: f64 = 6.0;

/// Take up to `max_tiles` dirty tiles, block by block (16 × 16 tiles) so neighbourhood filters
/// evaluate compact regions.
fn next_chunk(dirty: &mut BTreeSet<(u32, u32)>, max_tiles: usize) -> Vec<(u32, u32)> {
    // A zero-sized request cannot select a pivot
    if max_tiles == 0 {
        return Vec::new();
    }

    if dirty.len() <= max_tiles {
        return std::mem::take(dirty).into_iter().collect();
    }

    // Keep only the earliest block-ordered tiles in this chunk
    let block_order = |(x, y)| (y / texturecraft_compose::BLOCK, x / texturecraft_compose::BLOCK, y, x);
    let mut keys = dirty.iter().copied().map(block_order);
    let mut selected: BinaryHeap<_> = keys.by_ref().take(max_tiles).collect();
    for key in keys {
        if let Some(mut latest) = selected.peek_mut()
            && key < *latest
        {
            *latest = key;
        }
    }

    selected
        .into_sorted_vec()
        .into_iter()
        .map(|(_, _, y, x)| {
            dirty.remove(&(x, y));
            (x, y)
        })
        .collect()
}

/// Dirty tiles a neighbourhood filter runs over ahead of the chunk being composited.
const FILTER_AHEAD: usize = 64;

/// The dirty tiles composited after `chunk` in its 16 × 16 tile blocks, in the order [`next_chunk`] takes them, at most [`FILTER_AHEAD`].
fn tiles_ahead(dirty: &BTreeSet<(u32, u32)>, chunk: &[(u32, u32)]) -> Vec<(u32, u32)> {
    use texturecraft_compose::BLOCK;

    // Warm at most four comparable chunks of neighbouring filter input
    const LOOKAHEAD_CHUNKS: usize = 4;
    let limit = chunk.len().saturating_mul(LOOKAHEAD_CHUNKS).min(FILTER_AHEAD);
    let blocks: BTreeSet<_> = chunk.iter().map(|&(x, y)| (y / BLOCK, x / BLOCK)).collect();
    let mut ahead = Vec::with_capacity(limit);
    for (by, bx) in blocks {
        let start = ahead.len();
        for x in bx * BLOCK..(bx + 1) * BLOCK {
            ahead.extend(dirty.range((x, by * BLOCK)..=(x, (by + 1) * BLOCK - 1)).copied());
        }
        ahead[start..].sort_unstable_by_key(|&(x, y)| (y, x));
        if ahead.len() >= limit {
            ahead.truncate(limit);
            break;
        }
    }
    ahead
}

/// Valid texture set resolutions: powers of two from 128 to 8192.
pub fn check_resolution(r: u32) -> Result<u32> {
    use texturecraft_core::{MAX_RESOLUTION, MIN_RESOLUTION};

    if (MIN_RESOLUTION..=MAX_RESOLUTION).contains(&r) && r.is_power_of_two() {
        Ok(r)
    } else {
        Err(EngineError::Other(format!("resolution {r} must be a power of two between {MIN_RESOLUTION} and {MAX_RESOLUTION}")))
    }
}

/// A texture set's texels over all its UV tiles must be addressable on this system; memory, not a
/// texel count, bounds how many UV tiles a set holds.
pub fn check_size(ts: &TextureSet) -> Result<()> {
    let (w, h) = ts.size();
    let addressable = u64::from(w).checked_mul(u64::from(h)).and_then(|texels| usize::try_from(texels).ok());
    if addressable.is_none() {
        return Err(EngineError::Other(format!("Not enough memory for a {w} x {h} texture set: lower the resolution or use fewer UV tiles")));
    }

    Ok(())
}

/// UDIM numbers of the UV tiles material `m` of `mesh` paints, ascending: `mode` as in
/// [`Session::new_project_tiled`]. Tiles outside 1001..=2000 are an error in UV tile mode and
/// leave an automatic set classic (with a note in `log`).
pub(crate) fn detect_uv_tiles(mesh: &Mesh, m: usize, mode: Option<bool>, log: &mut crate::log::SessionLog) -> std::result::Result<Vec<u32>, String> {
    if mode == Some(false) {
        return Ok(Vec::new());
    }

    let cells = mesh.uv_tiles(m);

    // Mesh v points down: UDIM row r is v in -r..1-r
    let udims: Option<Vec<u32>> =
        cells.iter().map(|&(u, v)| ((0..=9).contains(&u) && (-99..=0).contains(&v)).then(|| 1001 + u.unsigned_abs() + 10 * v.unsigned_abs())).collect();
    match (mode, udims) {
        (Some(true), Some(t)) if t.is_empty() => Ok(vec![1001]),
        (None, Some(t)) if t == [1001] || t.is_empty() => Ok(Vec::new()),
        (_, Some(mut t)) => {
            t.sort_unstable();
            Ok(t)
        }
        (Some(true), None) => Err("UVs lie outside UDIM tiles 1001..2000".into()),
        (None, None) => {
            log.warn("Importer", format!("material {m}: UVs outside UDIM tiles 1001..2000; painting tile 1001 only"));
            Ok(Vec::new())
        }
        (Some(false), _) => Ok(Vec::new()),
    }
}

/// Whether the mesh can keep its packed UV coordinates after a texture set edit.
pub(crate) fn same_uv_layout(before: &TextureSet, after: &TextureSet) -> bool {
    if before.material != after.material || before.uv_tiles != after.uv_tiles {
        return false;
    }

    if before.resolution == after.resolution && before.tile_resolutions == after.tile_resolutions {
        return true;
    }

    // A proportional resize preserves the UVs even when the block size changes
    before.block_scales().layout().2 == after.block_scales().layout().2
}

pub(crate) fn next_mesh_id() -> u64 {
    static NEXT_MESH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT_MESH.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Copy the mesh for operations on its working layout. Leave the additional UV arrays
/// on the source so splitting atlas vertices never duplicates those arrays.
pub(crate) fn working_mesh_copy(source: &Mesh) -> Mesh {
    Mesh {
        positions: source.positions.clone(),
        normals: source.normals.clone(),
        tangents: source.tangents.clone(),
        uvs: source.uvs.clone(),
        extra_uvs: Vec::new(),
        colors: source.colors.clone(),
        indices: source.indices.clone(),
        submeshes: source.submeshes.clone(),
        materials: source.materials.clone(),
        diagonals: source.diagonals.clone(),
    }
}

/// `source` with the UVs of each UV-tiled set's material mapped into its atlas (shared when no
/// set is UV-tiled). The mapped UVs keep the source's tangents.
fn tiled_mesh(source: &Arc<Mesh>, project: &Project) -> Result<Arc<Mesh>> {
    // A set can name a material the mesh does not have; it has no triangles to map
    let materials = source.materials.len().max(1);
    let tiled: Vec<_> = project.texture_sets.iter().filter(|ts| ts.material < materials).filter_map(|ts| Some((ts, ts.tile_grid()?))).collect();
    if tiled.is_empty() {
        return Ok(source.clone());
    }

    let mut mesh = working_mesh_copy(source);
    let mut done = BTreeSet::new();
    for (ts, grid) in tiled {
        if done.insert(ts.material) {
            mesh.map_material_uvs_with_options(ts.material, ATLAS_MAP, |c, uv| Vec2::from(ts.to_atlas(&grid, c.to_array(), uv.to_array())))?;
        }
    }
    Ok(Arc::new(mesh))
}

/// How UVs move into a UV-tiled set's atlas: tiles only move and scale, so the tangents stay valid
pub(crate) const ATLAS_MAP: UvMapOptions = UvMapOptions { keep_tangents: true, max_triangles: MAX_NUMBERED_TRIANGLES };

/// Tests make set caches fail from a chosen build on, as when memory runs out
#[cfg(test)]
mod failing_caches {
    use std::cell::Cell;

    thread_local! {
        /// Builds left before every further build fails (None: none fails)
        static BUILDS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
        static FAIL_NEXT_BUILD: Cell<bool> = const { Cell::new(false) };
    }

    /// Let `builds` more set caches build on this thread, then fail every one after them
    pub(super) fn fail_after(builds: usize) {
        BUILDS_LEFT.set(Some(builds));
    }

    pub(super) fn fail_next() {
        FAIL_NEXT_BUILD.set(true);
    }

    pub(super) fn fails_now() -> bool {
        if FAIL_NEXT_BUILD.take() {
            return true;
        }

        match BUILDS_LEFT.get() {
            Some(0) => true,
            Some(left) => {
                BUILDS_LEFT.set(Some(left - 1));
                false
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod uv_layout_tests {
    use super::*;
    use serde_json::json;
    use texturecraft_geom::glam::{Vec3, Vec4};

    #[test]
    fn triangles_sharing_vertices_on_a_tile_border_map_into_their_own_tiles_and_keep_their_tangents() {
        // The middle vertex column lies on the border of tiles 1001 and 1002, and both tiles use it
        let mut mesh = texturecraft_geom::primitives::plane(1.0, 2);
        for uv in &mut mesh.uvs {
            uv.x *= 2.0;
        }

        // Tangents a recomputation would not give
        mesh.tangents.fill(Vec4::new(0.0, 1.0, 0.0, -1.0));

        let mut session = Session::new_project("Two tiles", mesh, "builtin:test", None, 256).unwrap();
        crate::execute(&mut session, "textureSet.tile.resolution", &json!({"tile": 1002, "resolution": 128})).unwrap();

        let set = &session.doc.project.texture_sets[0];
        let grid = set.tile_grid().unwrap();
        assert_eq!(session.mesh.triangle_count(), session.source.triangle_count());
        for triangle in 0..session.source.triangle_count() {
            let uvs = session.source.tri(triangle).unwrap().map(|vertex| session.source.uvs[vertex]);
            let centroid = uvs.iter().sum::<Vec2>() / 3.0;
            let mapped = session.mesh.tri(triangle).unwrap().map(|vertex| session.mesh.uvs[vertex]);
            assert_eq!(mapped, uvs.map(|uv| Vec2::from(set.to_atlas(&grid, centroid.to_array(), uv.to_array()))), "triangle {triangle}");
        }
        assert!(session.mesh.tangents.iter().all(|tangent| *tangent == session.source.tangents[0]));
    }

    #[test]
    fn a_tiled_set_of_a_material_the_mesh_lacks_leaves_the_mesh_as_it_is() {
        let source = Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let mut project = Project::new("Missing", "builtin:test");
        let mut set = TextureSet::new("Missing", source.materials.len(), 256);
        set.uv_tiles = vec![1001, 1002];
        project.texture_sets.push(set);

        assert!(Arc::ptr_eq(&tiled_mesh(&source, &project).unwrap(), &source));
    }

    #[test]
    fn a_failed_tile_resize_leaves_tool_coordinates_in_the_restored_layout() {
        // Stretch a generated plane's UVs across two tiles
        let mut mesh = texturecraft_geom::primitives::plane(1.0, 2);
        for uv in &mut mesh.uvs {
            uv.x *= 2.0;
        }

        let mut session = Session::new_project("Two tiles", mesh, "builtin:test", None, 256).unwrap();
        let path_point = Vec3::new(0.75, 0.5, 0.0);
        let clone_source = CloneSource { uv: [0.75, 0.5], offset: Some([0.5, 0.25]) };
        session.tool.path.push(path_point, true);
        session.tool.clone_source = Some(clone_source);
        let resize = json!({"tile": 1002, "resolution": 128});

        failing_caches::fail_next();
        let error = crate::execute(&mut session, "textureSet.tile.resolution", &resize).unwrap_err();

        assert!(error.to_string().contains("Not enough memory (injected)"));
        assert_eq!(session.doc.project.texture_sets[0].tile_resolution(1002), 256);
        assert_eq!(
            (session.tool.path.points[0], session.tool.clone_source),
            (path_point, Some(clone_source)),
            "the failed resize must preserve both tool coordinates and the clone offset"
        );
        assert!(!session.can_undo(), "the failed resize did not add an undo step");

        crate::execute(&mut session, "textureSet.tile.resolution", &resize).unwrap();

        assert_eq!(session.tool.path.points[0], Vec3::new(0.625, 0.25, 0.0));
        assert_eq!(session.tool.clone_source, Some(CloneSource { uv: [0.625, 0.25], offset: Some([0.375, 0.0]) }));
    }

    #[test]
    fn failed_history_resize_preserves_saved_state_and_can_retry() {
        let mut session = Session::new_project("Resize", texturecraft_geom::primitives::cube(1.0).unwrap(), "builtin:cube", None, 128).unwrap();
        session
            .edit("Resize", |session| {
                session.doc.project.texture_set_mut(0)?.set_size(256, 256);
                Ok(())
            })
            .unwrap();
        session.modified = false;
        let revision = session.revision;

        failing_caches::fail_after(0);
        let result = session.undo();
        failing_caches::fail_after(usize::MAX);

        assert!(result.is_err());
        assert!(!session.modified, "the saved document is still current");
        assert_eq!(session.revision, revision);
        assert_eq!(session.caches[0].size, (256, 256));
        assert_eq!(session.undo().unwrap(), "Resize");
        assert_eq!(session.caches[0].size, (128, 128));
    }

    /// A set that runs out of memory after another set's new cache was built leaves the mesh and every cache as they were
    #[test]
    fn a_layout_change_that_runs_out_of_memory_keeps_the_old_mesh_and_caches() {
        let mut session =
            Session::new_project("Two sets", texturecraft_geom::primitives::material_ball().unwrap(), "builtin:material_ball", None, 128).unwrap();

        assert_eq!(session.caches.len(), 2);
        let before = session.doc.project.clone();
        let (mesh_id, old_buffers) = (session.mesh_id, session.caches.iter().map(|cache| cache.gbuf.clone()).collect::<Vec<_>>());
        for set in &mut session.doc.project.texture_sets {
            set.uv_tiles = vec![1001, 1002];
        }

        failing_caches::fail_after(1);
        let result = session.follow_uv_layouts(&before);
        failing_caches::fail_after(usize::MAX);

        assert!(result.is_err());
        assert_eq!(session.mesh_id, mesh_id, "the old mesh stays");
        assert!(session.caches.iter().zip(&old_buffers).all(|(cache, old)| Arc::ptr_eq(&cache.gbuf, old)), "every old cache stays");
    }
}
