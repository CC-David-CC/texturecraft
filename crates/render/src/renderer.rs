//! The wgpu viewport renderer. Independent of any UI toolkit: the shell calls [`Renderer::prepare`]
//! with an encoder (offscreen render into per-view targets) and [`Renderer::blit`] inside its
//! own render pass.
//!
//! Per view and frame: the scene pass (MSAA, linear HDR premultiplied by scene coverage, resolved)
//! → the scene effects (only when on: a G-buffer pass, the screen-space subsurface blur and the
//! depth of field, see fx.wgsl) → the bloom pyramid (only when bloom is on) → the post pass (flat
//! studio backdrop, exposure,
//! tone mapping, effects, sRGB) into the view's RGBA8 target that [`Renderer::blit`] and
//! [`Renderer::read_view`] use. The key-light shadow map is re-rendered only when the mesh, the
//! light direction or the visible texture sets change.
//!
//! Temporal anti-aliasing (idle accumulation): while a 3D view's frame and the scene content stay
//! the same, each new frame renders with a sub-pixel jitter and is averaged into the view's
//! accumulation target, up to [`TAA_SAMPLES`] frames (4× MSAA each); then the view stops
//! rendering until something changes. [`Renderer::accumulating`] tells the shell to keep redrawing.
//!
//! Screen-space refraction (sets with a Transmission channel): the scene pass first renders
//! without the transmissive surfaces into the view's `behind` target (with mips for rough
//! glass), then transmissive surfaces refract that image, falling back to the environment where
//! the refracted ray leaves the view or shows nothing. Displacement draws a dense copy of the
//! mesh ([`crate::subdivide`]) moved along its normals by the height channel in the vertex shader.

mod environment_filter;
mod paint_retry;
mod prepared_environment;
mod uv_pipelines;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod viewport_composite_tests;
mod viewport_height;
pub use environment_filter::EnvironmentFilter;
use paint_retry::PaintRetry;
pub use prepared_environment::PreparedEnvironment;
use uv_pipelines::UvPipelines;
pub use viewport_height::ViewportHeight;

use crate::cached_pipelines::CachedPipelines as _;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use texturecraft_compose::{DisplayKind, ImageRes};
use texturecraft_core::project::LEGACY_DIELECTRIC_F0_SCALE;
use texturecraft_core::{Channel, DisplaySettings, EnvAlignment, Project, ToneMapping};
use texturecraft_geom::glam::{Mat4, Vec3};
use texturecraft_geom::{Mesh, OrbitCamera};
use texturecraft_texel::TILE;

use crate::bake_visualization::BakeVisualization;
use crate::cage_geometry::CageGeometry;
use crate::cage_gpu::CageGpu;
use crate::gpu_aux_view::{AuxSource, AuxViewGpu};
use crate::gpu_composite::{
    CompositeOutput, CompositeProgram, CompositeRegion, GPU_PIPELINES_PENDING, GPU_SURFACE_PENDING, GpuCompositor, MaterialCacheJob, MaterialCacheState,
};
use crate::gpu_quick_mask::{QuickMaskAlpha, QuickMaskGpu, QuickMaskOverlay};
use crate::gpu_trace::{Checked, checked};
use crate::high_poly_gpu::HighPolyGpu;
use crate::mips_dirty::MipsDirty;
use crate::missing_seam_gpu::MissingSeamGpu;
use crate::overlay_quad::OverlayQuad;
use crate::set_highlight::SetHighlight;
use crate::subdivide::{self, Vertex};

pub const MSAA: u32 = 4;
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Scene (pre tone mapping) format where float targets are renderable.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Prefiltered environment levels (roughness 0..1).
pub const ENV_LEVELS: u32 = 6;
const SHADOW_SIZE: u32 = 2048;

/// The plain background behind the scene at Environment Opacity 0: the top and the bottom color (linear RGB). The default is
/// #242425 at both ends; Settings > General > Background color sets them.
pub const DEFAULT_BACKGROUND: [[f32; 3]; 2] = [[0.01762, 0.01762, 0.01851]; 2];

/// The camera's turn about the vertical axis, in radians (the direction it looks from, whether it is constrained or free)
pub(crate) fn camera_yaw(camera: &OrbitCamera) -> f32 {
    let from_target = camera.eye() - camera.target;
    from_target.x.atan2(from_target.z)
}

/// The last channel index (base color, metallic, roughness, normal, height) a lit single-channel view can show; the others stay flat
const SOLO_LIT_LAST_CHANNEL: u32 = 4;

/// Bloom pyramid levels (1/2 .. 1/32 resolution).
pub(crate) const BLOOM_LEVELS: usize = 5;
/// Bright-pass threshold on the exposed scene value, and the glow gain at strength 1.
pub(crate) const BLOOM_THRESHOLD: f32 = 1.0;
pub(crate) const BLOOM_GAIN: f32 = 0.15;
/// Frames averaged by idle accumulation (temporal anti-aliasing).
pub const TAA_SAMPLES: u32 = 16;
/// Largest depth of field blur radius, as a fraction of the view height.
const MAX_COC: f32 = 0.03;
/// Mip levels of the refraction source (the roughest glass reads 1/64 resolution).
const BEHIND_LEVELS: u32 = 7;
/// How far refracted rays travel before they look up the scene behind, as a fraction of the
/// mesh's bounding radius (no thickness channel: a constant, like a thin shell).
const REFRACTION_DEPTH: f32 = 0.2;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalsRaw {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    env: [f32; 4],
    sh: [[f32; 4]; 9],
    mode: [f32; 4],
    bg: [f32; 4],
    uv_xform: [f32; 4],
    light: [f32; 4],
    light_vp: [[f32; 4]; 4],
    shadow: [f32; 4],
    material: [f32; 4],
    scatter: [f32; 4],
    fwd: [f32; 4],
    disp: [f32; 4],
    refr: [f32; 4],
    highlight: [f32; 4],
    highlight_shift: [f32; 4],
    set_hover: [f32; 4],
    bake_high: [f32; 4],
    bake_matching_error: [f32; 4],
    bake_cage: [f32; 4],
    bake_cage_wire: [f32; 4],
    bake_missing_seam: [f32; 4],
    bake_neutral_color: [f32; 4],
    bake_neutral: [f32; 4],
    bake_bent_normal: [f32; 4],
    uv_rotation: [f32; 4],
    height_slope: [f32; 4],
}

/// The post pass uniform (see `Post` in post.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostRaw {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    e: [f32; 4],
    back_top: [f32; 4],
    back_bottom: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlitRaw {
    rect: [f32; 4],
    dst: [f32; 4],
}

/// Width of the highlighted set's edge lines, in pixels
const HIGHLIGHT_WIDTH_PX: f32 = 1.5;

/// Opacity of the highlighted set's edge lines
const HIGHLIGHT_OPACITY: f32 = 0.9;

/// Opacity of the texture-set hover tint over the shaded material.
const SET_HOVER_OPACITY: f32 = 0.35;

/// Copies of each highlight line, shifted diagonally to the four corners of its extra width (`vs_wire_highlight`)
const HIGHLIGHT_SHIFTS: u32 = 4;

/// How the material is shaded (from the project's display settings and the view mode).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shade {
    /// Exposure in EV, applied in the post pass (not to data views).
    pub exposure_ev: f32,
    /// ACES filmic tone mapping (else linear, clipped).
    pub aces: bool,
    pub env_rotation_deg: f32,
    /// 0..1 → background blur level.
    pub env_blur: f32,
    pub env_opacity: f32,
    pub ao_intensity: f32,
    pub height_strength: f32,
    /// How much more the height slope tilts down the texture than across it ([`texturecraft_core::TextureSet::atlas_height_y_factor`])
    pub height_y_factor: f32,
    /// The height slope joins the shaded normal (normal mixing Combine; Replace leaves it out)
    pub height_in_normal: bool,
    /// How the height becomes normal slopes
    pub height_to_normal: texturecraft_core::HeightToNormalMethod,
    /// -1 for DirectX normal maps in the normal channel, 1 for OpenGL.
    pub normal_y: f32,
    /// 0 material, 1 channel, 2 mesh map (aux texture), 3 UV checker, 4 combined normal, 5 flat grey (2D view only)
    pub view_mode: u32,
    /// Channel index for view mode 1 (channel order, see the shader).
    pub channel: u32,
    /// Single-channel views of Base color, Metallic, Roughness, Normal and Height show the channel
    /// on a lit neutral material instead of flat (Display settings > "Display solo view without
    /// lighting (unlit)" off); 3D view only.
    pub solo_lit: bool,
    /// The background color at the top and at the bottom of the view (linear RGB), see [`DEFAULT_BACKGROUND`].
    pub background: [[f32; 3]; 2],
    /// Direction to an optional key light and its intensity (0 = off). The direction is in
    /// environment space: it turns with `env_rotation_deg` like the lights painted into the
    /// environment, so rotating the environment sweeps the key light and its shadows too.
    pub light: [f32; 4],
    /// Draw the UV wireframe in the 2D view.
    pub wireframe: bool,
    /// Key-light shadow map (needs `light[3] > 0`; 3D material view only). Shadows dim the key
    /// light, not the image-based lighting.
    pub shadows: bool,
    /// Edge of the shadow map in texels (the shadows' computation mode).
    pub shadow_size: u32,
    /// How dark the shadows are: 0 leaves the key light unshadowed, 1 blocks it fully.
    pub shadow_opacity: f32,
    /// The environment turns with the camera about the vertical axis (Environment Alignment: Camera), on top of `env_rotation_deg`.
    pub env_camera: bool,
    /// Master switch of the effects below ("Post effects"); off costs no extra pass.
    /// Effects never apply to data views (channels, mesh maps, UV checker, 2D view).
    pub post_effects: bool,
    /// Effect strengths, 0..1.
    pub bloom: f32,
    pub vignette: f32,
    pub sharpen: f32,
    pub grain: f32,
    /// Draw the mesh edges over the shaded 3D view (depth tested).
    pub wireframe_3d: bool,
    /// Opacity of the 3D wireframe and the UV wireframe, 0..1.
    pub wireframe_opacity: f32,
    /// One texture set's mesh edges in a highlight color over the 3D view (the set under a shelf drag)
    pub highlight: Option<SetHighlight>,
    /// The texture set whose visible surfaces are tinted in the 3D view.
    pub set_hover: Option<SetHighlight>,
    /// Specular/glossiness shading: base color is the diffuse color and the Specular channel the
    /// F0 color (roughness arrives as 1 - glossiness from the display conversion).
    pub spec_gloss: bool,
    /// Parallax occlusion mapping from the height channel (3D view).
    pub parallax: bool,
    /// Idle accumulation of jittered frames in the 3D view.
    pub taa: bool,
    /// Per-channel diffuse wrap where the scattering weight is 1 (0 = plain Lambert), see
    /// [`scatter_wrap`].
    pub scatter: [f32; 3],
    /// Index of refraction of the Transmission channel.
    pub ior: f32,
    /// Multiplier for Specular Level when shading a dielectric in Metallic/Roughness.
    pub dielectric_f0_scale: f32,
    /// Depth of field (3D material view): focus depth along the view axis (0: the orbit
    /// target) and lens radius as a fraction of the mesh's bounding radius.
    pub dof: Option<[f32; 2]>,
    /// Screen-space subsurface blur of the scattering diffuse light (3D material view): mean
    /// free path per color channel as a fraction of the mesh's bounding radius. Set by
    /// [`Shade::from_project`] for projects with a Scattering weight channel.
    pub sss_blur: Option<[f32; 3]>,
    /// Transmissive surfaces refract the scene behind them (3D material view; an extra pass).
    /// Set by [`Shade::from_project`] for projects with a Transmission channel.
    pub refraction: bool,
    /// Move the surface by the height channel (3D view): a dense copy of the mesh, displaced in
    /// the vertex shader at the height-to-normal strength.
    pub displacement: bool,
    /// Bake mode's high poly, cage and UV seams over the 3D view
    pub bake: Option<BakeVisualization>,
}

/// The viewport's subsurface scattering approximation: the diffuse lighting wraps around the
/// terminator by `min(1, 4 × radius × color)` per channel (radius as a fraction of the mesh
/// size, about the softening angle on mesh-scale curvature; the path tracer walks the real
/// distance).
pub fn scatter_wrap(d: &DisplaySettings) -> [f32; 3] {
    d.scatter_color.map(|c| (4.0 * d.scatter_radius.max(0.0) * c.max(0.0)).min(1.0))
}

impl Shade {
    /// The project-level shading (display and shader settings); the caller adds the view mode,
    /// channel, height strength and wireframe toggles.
    pub fn from_display(d: &DisplaySettings) -> Shade {
        Shade {
            exposure_ev: d.env_exposure,
            aces: d.tone_mapping == ToneMapping::AcesFilmic,
            env_rotation_deg: d.env_rotation,
            env_blur: d.env_blur,
            env_opacity: d.env_opacity,
            ao_intensity: d.ao_intensity,

            // The key light (on with shadows), in environment space
            light: if d.shadows { [0.5, 0.8, 0.4, 2.5] } else { [0.0; 4] },
            shadows: d.shadows,
            shadow_size: d.shadow_mode.map_size(),
            shadow_opacity: d.shadow_opacity,
            env_camera: d.env_alignment == EnvAlignment::Camera,
            post_effects: d.post_effects,
            bloom: d.bloom,
            vignette: d.vignette,
            sharpen: d.sharpen,
            grain: d.grain,
            spec_gloss: d.spec_gloss,
            parallax: d.parallax,
            taa: d.taa,
            scatter: scatter_wrap(d),
            ior: d.ior,
            dielectric_f0_scale: d.dielectric_f0_scale(),
            dof: d.dof.enabled.then_some([d.dof.focus_distance, d.dof.aperture]),
            displacement: d.displacement,
            solo_lit: !d.solo_unlit,
            ..Shade::default()
        }
    }

    /// [`Shade::from_display`] of the project's settings, plus the subsurface blur where a
    /// texture set has the Scattering weight channel and refraction where one has Transmission.
    pub fn from_project(p: &Project) -> Shade {
        let d = &p.display;
        let has = |c: Channel| p.texture_sets.iter().any(|t| t.has_channel(c));
        let scatters = d.scatter_radius > 0.0 && has(Channel::ScatterWeight);
        Shade {
            sss_blur: scatters.then(|| d.scatter_color.map(|c| c.max(0.0) * d.scatter_radius)),
            refraction: has(Channel::Transmission),
            ..Shade::from_display(d)
        }
    }
}

impl Default for Shade {
    fn default() -> Self {
        Shade {
            exposure_ev: 0.0,
            aces: true,
            env_rotation_deg: 0.0,
            env_blur: 0.35,
            env_opacity: 0.0,
            ao_intensity: 0.75,
            height_strength: 1.0,
            height_y_factor: 1.0,
            height_in_normal: true,
            height_to_normal: texturecraft_core::HeightToNormalMethod::Smooth,
            normal_y: 1.0,
            view_mode: 0,
            channel: 0,
            solo_lit: false,
            background: DEFAULT_BACKGROUND,
            light: [0.0; 4],
            wireframe: false,
            shadows: false,
            shadow_size: SHADOW_SIZE,
            shadow_opacity: 1.0,
            env_camera: false,
            post_effects: false,
            bloom: 0.0,
            vignette: 0.0,
            sharpen: 0.0,
            grain: 0.0,
            wireframe_3d: false,
            wireframe_opacity: 0.4,
            highlight: None,
            set_hover: None,
            spec_gloss: false,
            parallax: false,
            taa: false,
            scatter: scatter_wrap(&DisplaySettings::default()),
            ior: 1.5,
            dielectric_f0_scale: LEGACY_DIELECTRIC_F0_SCALE,
            dof: None,
            sss_blur: None,
            refraction: false,
            displacement: false,
            bake: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewKind {
    /// The 3D viewport.
    Scene,
    /// The 2D UV view of texture set `ts`: zoom (1 = fit), pan (clip-space offset) and rotation
    /// (radians, counter-clockwise on screen, turning the UV square about its centre before the pan).
    Uv { ts: usize, zoom: f32, pan: [f32; 2], rotation: f32 },
}

mod material_redraw;
pub use material_redraw::MaterialRedraw;

mod view_draw;
pub use view_draw::ViewDraw;

/// One view to render this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub view_id: u64,
    /// Target size in physical pixels.
    pub size: [u32; 2],
    pub kind: ViewKind,
    pub camera: OrbitCamera,
    pub shade: Shade,
    /// Visibility per texture set.
    pub visible: Vec<bool>,
    /// See-through quads in the 3D view, hidden behind the mesh
    pub overlay: Vec<OverlayQuad>,
}

#[derive(Clone)]
struct Tex {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    format: wgpu::TextureFormat,
    mips: u32,
}

/// A full redraw has more GPU work scheduled before its maps can be displayed.
pub const MATERIAL_REDRAW_PENDING: &str = "The GPU material update is still in progress.";

// Input setup can span the whole stack, even for a one-row strip
fn material_strip_rows((width, height): (u32, u32)) -> u32 {
    const REDRAW_STRIPS: u32 = 8;
    const MAX_STRIP_TEXELS: u32 = 8 * 1024 * 1024;

    height.div_ceil(REDRAW_STRIPS).min(MAX_STRIP_TEXELS / width.max(1)).max(1)
}

fn mip_count(size: u32) -> u32 {
    32 - size.max(1).leading_zeros()
}

/// Lowest 2D zoom: the UV tile shrinks to about 2 px, as in the reference app (about 62 wheel notches out)
pub const UV_VIEW_MIN_ZOOM: f32 = 0.0026;

/// Highest 2D zoom: about ×220 of the fit, as in the reference app (54 wheel notches in)
pub const UV_VIEW_MAX_ZOOM: f32 = 220.0;

/// Clip-space half extents of the 2D view's UV square in a view of `aspect` (width / height)
/// at `zoom`: fit into the view and stretched to the set's `size` (a UV tile atlas is wider or
/// taller), keeping texels square.
pub fn uv_view_scale(aspect: f32, zoom: f32, size: (u32, u32)) -> [f32; 2] {
    let z = zoom.clamp(UV_VIEW_MIN_ZOOM, UV_VIEW_MAX_ZOOM) * 0.92;
    let (sx, sy) = if aspect >= 1.0 { (z / aspect, z) } else { (z, z * aspect) };
    let a = size.0.max(1) as f32 / size.1.max(1) as f32;
    if a >= 1.0 { [sx, sy / a] } else { [sx * a, sy] }
}

/// Display texture size of a set of `size` texels halved `shift` times.
pub(crate) fn display_dims(size: (u32, u32), shift: u32) -> (u32, u32) {
    ((size.0 >> shift).max(1), (size.1 >> shift).max(1))
}

/// How many times a set of `size` texels is halved for display: the display shift
/// (`Renderer::set_display_shift`), or more where the device's textures cannot hold the set
/// (`max_side`: `max_texture_dimension_2d`).
pub fn set_shift(size: (u32, u32), display_shift: u32, max_side: u32) -> u32 {
    (0..=31).find(|s| size.0.max(size.1) >> s <= max_side.max(1)).unwrap_or(0).max(display_shift)
}

/// Width and height of the aux (mesh map / image / ID mask / quick mask / mask view) texture of
/// a set of `size` texels halved `shift` times ([`set_shift`]): the set's display size, so a set
/// of UV tiles shows each tile as the square its block is. Output texel (x, y) shows the set's
/// texel (x · width / aux width, y · height / aux height), as
/// `texturecraft_compose::mask_image_sized` samples it.
pub fn aux_extent(size: (u32, u32), shift: u32) -> (u32, u32) {
    display_dims(size, shift)
}

impl Tex {
    fn new(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat, mips: u32) -> Tex {
        // COPY_SRC: the GPU path tracer copies the display textures into its arrays.
        let usage =
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        Self::with_usage(device, label, w, h, format, mips, usage)
    }

    /// The environment map, uploaded from the CPU and sampled, never drawn into. As a render target
    /// it would need float color buffers, which GLES and WebGL2 may lack (see [`hdr_renderable`]).
    fn environment(device: &wgpu::Device, w: u32, h: u32) -> Tex {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        Self::with_usage(device, "tc_env", w, h, wgpu::TextureFormat::Rgba16Float, ENV_LEVELS, usage)
    }

    fn with_usage(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat, mips: u32, usage: wgpu::TextureUsages) -> Tex {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Tex { texture, view, format, mips }
    }
}

mod pending_display_seed;
mod seed_tile;

use pending_display_seed::PendingDisplaySeed;
use seed_tile::SeedTile;

struct SetGpu {
    /// Texels across and down (a UV-tiled set's whole atlas).
    size: (u32, u32),
    material: usize,
    /// Display textures hold the set at `size >> shift`: halved until they fit the device.
    shift: u32,
    /// The display textures in [`DisplayKind::ALL`] order, then the aux (mesh map) texture.
    /// Each starts as a 1×1 neutral placeholder and gets its full size with the first tile (or
    /// aux image) that holds something else, so a mesh with many materials costs no GPU memory
    /// until its sets are painted.
    tex: Vec<Tex>,
    bind_group: wgpu::BindGroup,
    height: ViewportHeight,
    height_uniform: wgpu::Buffer,
    mips_dirty: Vec<MipsDirty>,
    /// Textures whose full-size allocation failed (out of GPU memory): they keep their
    /// placeholder until the set is re-created, instead of retrying on every tile.
    failed: Vec<bool>,
    /// Full-size textures the browser's WebGPU has not yet confirmed: tiles go into them while
    /// the placeholder stays bound (see [`Renderer::resolve_pending`]).
    pending: Vec<Option<PendingTex>>,
    /// The overview we are waiting to bind, and detail tiles to apply over it.
    pending_seed: Option<PendingDisplaySeed>,
    /// A composite or a display tile wrote the textures since the set was created: a late
    /// overview ([`Renderer::seed_display_unless_written`]) would only hide it
    written: bool,
    /// The last complete material was the neutral one. A first local edit can grow
    /// its one-texel maps by clearing them on the GPU and drawing just the dirty region.
    neutral_material: bool,
    /// The maps are the previous size's material kept across a resize: even a one-texel map
    /// can hold a color other than the default texel
    retained_overview: bool,
    /// The composite's seam occlusion output (`CompositeProgram::writes_seam_occlusion`) at the
    /// display size, kept for partial updates like the maps
    seam_occlusion: Option<wgpu::Texture>,
}

/// A full-size texture waiting for WebGPU's verdict on its allocation.
struct PendingTex {
    tex: Tex,
    /// `None` for success, else what went wrong. (A mutex: the renderer is shared with the
    /// paint callback, so it must be `Sync`.)
    answer: std::sync::Mutex<std::sync::mpsc::Receiver<Option<String>>>,
}

/// Copy only ready mip levels so a resize never pins two full sets of maps.
fn resize_overview(device: &wgpu::Device, queue: &wgpu::Queue, old: &SetGpu, target: (u32, u32)) -> Option<Vec<Tex>> {
    const MAX_OVERVIEW_EDGE: u32 = 1024;

    let source = &old.tex[..DisplayKind::ALL.len()];
    let limit = target.0.max(target.1).div_ceil(2).clamp(1, MAX_OVERVIEW_EDGE);
    let levels: Vec<_> = source
        .iter()
        .zip(&old.mips_dirty)
        .map(|(tex, dirty)| {
            let longest = tex.texture.width().max(tex.texture.height());
            let level = longest.div_ceil(limit).next_power_of_two().ilog2();
            (level < tex.mips && (tex.mips == 1 || *dirty == MipsDirty::Clean)).then_some(level)
        })
        .collect::<Option<_>>()?;
    let copied = checked(device, "material resize overview", || {
        let mut encoder = device.create_command_encoder(&Default::default());
        let maps = source
            .iter()
            .zip(levels)
            .map(|(src, level)| {
                if level == 0 {
                    return src.clone();
                }

                let (w, h) = display_dims((src.texture.width(), src.texture.height()), level);
                let dst = Tex::new(device, "tc_resize_overview", w, h, src.format, 1);
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { mip_level: level, ..src.texture.as_image_copy() },
                    dst.texture.as_image_copy(),
                    dst.texture.size(),
                );
                dst
            })
            .collect();
        queue.submit([encoder.finish()]);
        maps
    });
    if let Checked::Done(Ok(maps)) = copied { Some(maps) } else { None }
}

/// Replace the material's textures while leaving its aux view in place.
fn install_display_seed(set: &mut SetGpu, textures: Vec<Tex>, device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler) {
    set.neutral_material = false;
    set.retained_overview = false;
    set.seam_occlusion = None;
    for (i, texture) in textures.into_iter().enumerate() {
        set.mips_dirty[i] = if texture.mips > 1 { MipsDirty::All } else { MipsDirty::Clean };
        set.tex[i] = texture;
        set.pending[i] = None;
        set.failed[i] = false;
    }
    set.bind_group = set_bind_group(device, layout, sampler, &set.tex, &set.height_uniform);
}

/// Swap `tex` in for slot `slot` of `set` (bound at once; its mips are rebuilt).
fn install(set: &mut SetGpu, slot: usize, tex: Tex, device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler) {
    if let Some(s) = set.tex.get_mut(slot) {
        *s = tex;
    }
    set.bind_group = set_bind_group(device, layout, sampler, &set.tex, &set.height_uniform);
    if let Some(d) = set.mips_dirty.get_mut(slot) {
        *d = MipsDirty::All;
    }
}

/// Give slot `slot` of `set` (texture set `ts`) the full-size texture `checked` allocated:
/// installed when wgpu accepted it, kept pending while WebGPU has not answered, or (out of GPU
/// memory) left as the placeholder with the failure recorded. False when there is nothing to
/// write into.
fn grow(
    set: &mut SetGpu,
    ts: usize,
    slot: usize,
    checked: Checked<Tex>,
    ctx: (&wgpu::Device, &wgpu::BindGroupLayout, &wgpu::Sampler),
    failures: &mut Vec<usize>,
) -> bool {
    match checked {
        Checked::Done(Ok(full)) => install(set, slot, full, ctx.0, ctx.1, ctx.2),
        Checked::Done(Err(e)) => {
            if let Some(f) = set.failed.get_mut(slot) {
                *f = true;
            }
            memory_failed(failures, ts, &e);
            return false;
        }
        Checked::Later(tex, answer) => {
            if let Some(p) = set.pending.get_mut(slot) {
                *p = Some(PendingTex { tex, answer: std::sync::Mutex::new(answer) });
            }
        }
    }
    true
}

/// Vertex and index buffers with their draws (first index, count, material).
struct Geometry {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    draws: Vec<(u32, u32, usize)>,
    triangles: usize,
}

struct MeshGpu {
    id: u64,
    geo: Geometry,
    uv_vertices: Option<wgpu::Buffer>,
    /// The vertices and indices of a mesh coarse enough to subdivide for displacement, until
    /// its dense copy is built.
    coarse: Option<(Vec<Vertex>, Vec<u32>)>,
    /// The subdivided copy displacement draws (built on first use; None: the mesh is dense).
    dense: Option<Geometry>,
    /// World length per UV unit (displacement scale).
    world_per_uv: f32,
    /// Unique UV edges as a line list, per material: (first index, count, material).
    lines: wgpu::Buffer,
    line_draws: Vec<(u32, u32, usize)>,
    /// Bounding sphere (center, radius) for fitting the shadow map.
    center: Vec3,
    radius: f32,
}

/// The scene effect targets of a view (full resolution unless noted), created the first time
/// depth of field or the subsurface blur is used.
struct Fx {
    /// G-buffer: scattering diffuse light, view depth (see `fs_gbuf`), and its depth buffer.
    gbuf: wgpu::TextureView,
    gbuf_depth: wgpu::TextureView,
    /// The horizontal subsurface pass, then the depth of field result.
    a: wgpu::TextureView,
    /// The scene with the subsurface blur.
    b: wgpu::TextureView,
    /// Half resolution: the gathered blur and the near-field coverage.
    half: wgpu::TextureView,
    near: wgpu::TextureView,
}

/// The bloom pyramid of a view, created the first time bloom is used.
struct Bloom {
    /// 1/2, 1/4, ... resolution targets.
    levels: Vec<wgpu::TextureView>,
    /// Per level: reads the level above (the HDR scene for level 0).
    down: Vec<wgpu::BindGroup>,
    /// Per level but the last: reads the level below, added onto this one.
    up: Vec<wgpu::BindGroup>,
}

/// What a view's transmissive surfaces refract: the scene without them, with mips.
struct Behind {
    /// Mip 0 (the scene pass resolves into it), the whole chain (`refr_bg`).
    level0: wgpu::TextureView,
    bg: wgpu::BindGroup,
    /// Per mip from 1: its view and the bind group reading the level above.
    mips: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
}

struct ViewTargets {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// The resolved HDR scene of a jittered accumulation frame.
    hdr: wgpu::TextureView,
    /// The HDR scene the post pass reads: resolved directly, or the running average of jittered
    /// frames (see [`TAA_SAMPLES`]).
    accum: wgpu::TextureView,
    /// Reads `hdr` for the accumulation blend.
    accum_bg: wgpu::BindGroup,
    /// The accumulated frame and content revision.
    history: Option<(Frame, u64)>,
    /// The per-set overrides used by the accumulated frame.
    set_heights: Vec<ViewportHeight>,
    samples: u32,
    /// The display image (RGBA8, sRGB-encoded): post pass output, blit and read-back source.
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    globals: wgpu::Buffer,
    globals_bg: Option<wgpu::BindGroup>,
    post_buf: wgpu::Buffer,
    post_bg: wgpu::BindGroup,
    bloom: Option<Bloom>,
    fx: Option<Fx>,
    behind: Option<Behind>,
    blit_buf: wgpu::Buffer,
    blit_bg: wgpu::BindGroup,
    /// The frame's overlay triangles and how many vertices of the buffer they use
    overlay: Option<wgpu::Buffer>,
    overlay_vertices: u32,
    /// Set by [`Renderer::prepare`]: the view has content to blit.
    ready: bool,
}

/// Key-light shadow map, shared by all views (1×1 until shadows are first used).
struct ShadowMap {
    view: wgpu::TextureView,
    size: u32,
    /// What the map was rendered for: mesh id, light direction bits, displacement (its
    /// parameters' bits and, when on, the content revision), visible sets.
    key: Option<(u64, [u32; 3], [u32; 4], u64)>,
    visible: Vec<bool>,
    vp: Mat4,
    buf: wgpu::Buffer,
    bg: wgpu::BindGroup,
}

pub struct Renderer {
    target_format: wgpu::TextureFormat,
    /// [`HDR_FORMAT`], or [`COLOR_FORMAT`] where float targets are not renderable (WebGL2
    /// without float color buffers).
    hdr_format: wgpu::TextureFormat,
    globals_bgl: wgpu::BindGroupLayout,
    set_bgl: wgpu::BindGroupLayout,
    blit_bgl: wgpu::BindGroupLayout,
    mip_bgl: wgpu::BindGroupLayout,
    fx_bgl: wgpu::BindGroupLayout,
    /// The refraction source of the mesh pipelines (group 2), and that bind group reading black.
    refr_bgl: wgpu::BindGroupLayout,
    refr_black: wgpu::BindGroup,
    mesh_pipeline: wgpu::RenderPipeline,
    /// The scene behind transmissive surfaces: `fs_mesh` without them.
    opaque_pipeline: wgpu::RenderPipeline,
    uv_pipelines: [UvPipelines; 2],
    wire3d_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    /// The highlighted set's mesh edges, wider and in the highlight color
    highlight_pipeline: wgpu::RenderPipeline,
    /// Bake mode: the high poly, the cage's faces and wireframe, the low poly's UV seams
    bake_high_pipeline: wgpu::RenderPipeline,
    cage_pipeline: wgpu::RenderPipeline,
    cage_wire_pipeline: wgpu::RenderPipeline,
    missing_seam_pipeline: wgpu::RenderPipeline,
    /// The missing seams along the cage, and in the 2D view
    cage_missing_seam_pipeline: wgpu::RenderPipeline,
    bg_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    post_pipeline: wgpu::RenderPipeline,
    /// Bright pass + first downsample, downsample, additive upsample.
    bloom_pipelines: [wgpu::RenderPipeline; 3],
    /// The G-buffer of the scene effects (`fs_gbuf`).
    gbuf_pipeline: wgpu::RenderPipeline,
    /// Subsurface blur (horizontal, vertical), depth of field gather and composite (fx.wgsl).
    sss_pipelines: [wgpu::RenderPipeline; 2],
    dof_gather_pipeline: wgpu::RenderPipeline,
    dof_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    compositor: Option<GpuCompositor>,
    composite_inputs_changed: bool,
    /// The material cache and warm upload bytes the last cache sample counted: a copy or a cancelled
    /// upload that finishes later on the GPU or a worker changes them without a renderer call
    sampled_async_bytes: u64,
    paint_retries: BTreeMap<(usize, CompositeOutput), PaintRetry>,
    /// How much GPU memory the compositor's cached inputs may hold (`set_memory_budget`)
    memory_budget: crate::gpu_memory::GpuMemoryBudget,
    /// Tests: this many next composite, mask preview, aux view or brush start attempts run out of GPU memory
    #[cfg(any(test, feature = "test-support"))]
    failing_gpu_attempts: u32,
    /// Tests: this many next compositor builds in a composite or mask preview run out of GPU memory
    #[cfg(any(test, feature = "test-support"))]
    failing_compositor_builds: u32,
    /// The compositor compiles new pipelines on worker threads (`set_asynchronous_compile`)
    asynchronous_compile: bool,
    /// A preview or thumbnail renderer (`set_preview`)
    preview: bool,
    /// The compositor takes the pipelines the tests on the shared device share
    /// (`Renderer::share_test_pipelines`)
    shared_test_pipelines: bool,
    /// One band of flatten output, reused while the width matches and the band fits
    capture_texture: Option<wgpu::Texture>,
    /// The compositor's compile round and pipeline cache (`Renderer::pipeline_compiles`)
    compiles: Arc<crate::PipelineCompiles>,
    /// Page buffers still resident or in flight, including copies from a replaced compositor.
    material_cache_accounting: Arc<crate::gpu_composite::MaterialCacheAccounting>,
    quick_mask: Option<QuickMaskGpu>,
    aux_view: Option<AuxViewGpu>,
    #[cfg(not(target_arch = "wasm32"))]
    brush: Option<crate::gpu_brush::BrushPipeline>,
    #[cfg(not(target_arch = "wasm32"))]
    brush_compiles: crate::gpu_brush::BrushCompiles,
    mip_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    util_module: wgpu::ShaderModule,
    sampler: wgpu::Sampler,
    env_sampler: wgpu::Sampler,
    shadow_sampler: wgpu::Sampler,
    shadow: ShadowMap,
    /// 1×1 black texture for unused effect inputs.
    black: wgpu::TextureView,
    /// [`DisplayKind::default_texel`] in [`DisplayKind::ALL`] order.
    default_texels: Vec<Vec<u8>>,
    /// Texture sets whose display textures could not be allocated (out of GPU memory) since
    /// [`Renderer::take_memory_failures`].
    memory_failures: Vec<usize>,
    accum_pipeline: wgpu::RenderPipeline,
    env: Tex,
    environment_filter: EnvironmentFilter,
    env_name: String,
    env_is_imported: bool,
    sh: [[f32; 4]; 9],
    /// Bumped by every change of what the views show (uploads, mesh, environment): restarts
    /// accumulation.
    content_rev: u64,
    defer_temporal_samples: bool,
    /// Consecutive tile writes that can share the last draw of a stationary viewport
    staged_tile_revisions: Option<std::ops::Range<u64>>,
    mesh: Option<MeshGpu>,
    bake_high: Option<HighPolyGpu>,
    /// Each texture set's cage, by set index
    cages: Vec<Option<CageGpu>>,
    missing_seams: Option<MissingSeamGpu>,
    sets: Vec<SetGpu>,
    /// Viewport texture resolution: display textures at 1/2^shift of each set's size (at least
    /// as reduced as the device's texture limit needs).
    display_shift: u32,
    /// Texture set index per mesh material.
    material_sets: Vec<Option<usize>>,
    views: HashMap<u64, ViewTargets>,
}

fn fragment_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None }
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    fragment_entry(
        binding,
        wgpu::BindingType::Texture {
            multisampled: false,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
        },
    )
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    fragment_entry(binding, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering))
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

pub(crate) fn display_format(k: DisplayKind) -> wgpu::TextureFormat {
    match k {
        DisplayKind::BaseColor | DisplayKind::Emissive | DisplayKind::Sheen => wgpu::TextureFormat::Rgba8UnormSrgb,
        DisplayKind::Orm | DisplayKind::Lobes | DisplayKind::Extra => wgpu::TextureFormat::Rgba8Unorm,
        // Baked normals are smooth high-precision data: 8 bits band the shading
        DisplayKind::Normal | DisplayKind::Height => wgpu::TextureFormat::Rgba16Float,
    }
}

/// Texel of the aux texture before a mesh map or mask is shown.
const AUX_NEUTRAL: [u8; 4] = [128, 128, 128, 255];

/// Render-pass clears take linear values, whereas the stored texel is already encoded.
fn neutral_clear_color(format: wgpu::TextureFormat, texel: &[u8]) -> Option<wgpu::Color> {
    let [r, g, b, a] = match format {
        wgpu::TextureFormat::Rgba16Float => {
            let bytes: &[u8; 8] = texel.try_into().ok()?;
            std::array::from_fn(|i| half::f16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]).to_f64())
        }
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => {
            let bytes: &[u8; 4] = texel.try_into().ok()?;
            std::array::from_fn(|i| {
                let v = f32::from(bytes[i]) / 255.0;
                f64::from(if format.is_srgb() && i < 3 { texturecraft_texel::srgb_to_linear(v) } else { v })
            })
        }
        _ => return None,
    };
    Some(wgpu::Color { r, g, b, a })
}

/// A `w × h` texture filled with `texel`.
fn neutral_tex(device: &wgpu::Device, queue: &wgpu::Queue, (w, h): (u32, u32), format: wgpu::TextureFormat, mips: u32, texel: &[u8]) -> Tex {
    let t = Tex::new(device, "tc_set", w, h, format, mips);
    if (w, h) != (1, 1)
        && let Some(color) = neutral_clear_color(format, texel)
    {
        let view = t.texture.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tc_clear_uniform_display"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(color), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        queue.submit([encoder.finish()]);
        return t;
    }

    // Other formats: one write for a small map, otherwise one aligned band copied on the device
    let row_bytes = w * texel.len() as u32;
    let extent = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
    if u64::from(row_bytes) * u64::from(h) <= u64::from(NEUTRAL_BAND_BYTES) {
        queue.write_texture(
            t.texture.as_image_copy(),
            &texel.repeat(w as usize * h as usize),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: None },
            extent,
        );
        return t;
    }

    // Reuse one aligned band so the full atlas never occupies host-visible staging
    let pitch = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let rows = (NEUTRAL_BAND_BYTES / pitch).clamp(1, h);
    let bytes = u64::from(pitch) * u64::from(rows);
    let band = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("tc_neutral_band"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&band, 0, &texel.repeat(bytes as usize / texel.len()));
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_neutral_fill") });
    for y in (0..h).step_by(rows as usize) {
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo { buffer: &band, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pitch), rows_per_image: None } },
            wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: 0, y, z: 0 }, ..t.texture.as_image_copy() },
            wgpu::Extent3d { height: rows.min(h - y), ..extent },
        );
    }
    queue.submit([encoder.finish()]);
    t
}

/// Record that texture set `ts` could not get a display texture (`error` says which).
fn memory_failed(failures: &mut Vec<usize>, ts: usize, error: &str) {
    log::warn!("cannot allocate the display texture of {error}");
    if !failures.contains(&ts) {
        failures.push(ts);
    }
}

/// Host staging per large neutral fill, independent of the atlas height.
const NEUTRAL_BAND_BYTES: u32 = 256 << 10;

/// A set's textures, sampler and draw-local height settings.
fn set_bind_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, tex: &[Tex], height: &wgpu::Buffer) -> wgpu::BindGroup {
    let mut entries: Vec<wgpu::BindGroupEntry> =
        tex.iter().enumerate().map(|(i, t)| wgpu::BindGroupEntry { binding: i as u32, resource: wgpu::BindingResource::TextureView(&t.view) }).collect();
    entries.push(wgpu::BindGroupEntry { binding: tex.len() as u32, resource: wgpu::BindingResource::Sampler(sampler) });
    entries.push(wgpu::BindGroupEntry { binding: tex.len() as u32 + 1, resource: height.as_entire_binding() });
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("tc_set"), layout, entries: &entries })
}

/// The color output of a pipeline: fragment entry point, format, blending. `fs_wire*` entry
/// points draw line lists.
type ColorOut<'a> = (&'a str, wgpu::TextureFormat, Option<wgpu::BlendState>);

const ADD: wgpu::BlendComponent =
    wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
const ADDITIVE: wgpu::BlendState = wgpu::BlendState { color: ADD, alpha: ADD };

#[allow(clippy::too_many_arguments)]
fn pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    vs: &str,
    buffers: &[Option<wgpu::VertexBufferLayout>],
    color: Option<ColorOut<'_>>,
    samples: u32,
    depth: Option<wgpu::DepthStencilState>,
) -> wgpu::RenderPipeline {
    let lines = color.is_some_and(|(fs, ..)| fs.starts_with("fs_wire"));
    let topology = if lines { wgpu::PrimitiveTopology::LineList } else { wgpu::PrimitiveTopology::TriangleList };
    let targets = color.map(|(_, format, blend)| [Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })]);
    device.cached_render_pipeline(wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some(vs), buffers, compilation_options: Default::default() },
        primitive: wgpu::PrimitiveState { topology, cull_mode: None, ..Default::default() },
        depth_stencil: depth,
        multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
        fragment: color.zip(targets.as_ref()).map(|((fs, ..), targets)| wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            targets,
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn depth_state(write: bool, compare: wgpu::CompareFunction) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// Whether [`HDR_FORMAT`] works as an MSAA render target. Guaranteed on WebGPU and the native
/// backends; WebGL2/GLES need float color buffer extensions, so probe there (wgpu-core reports the
/// validation error synchronously, so the future is ready at once).
fn hdr_renderable(device: &wgpu::Device) -> bool {
    if device.adapter_info().backend != wgpu::Backend::Gl {
        return true;
    }

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let _probe = texture(device, "tc_probe", [1, 1], HDR_FORMAT, MSAA, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let mut error = std::pin::pin!(scope.pop());
    matches!(error.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())), std::task::Poll::Ready(None))
}

fn texture(device: &wgpu::Device, label: &str, size: [u32; 2], format: wgpu::TextureFormat, samples: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn target_view(device: &wgpu::Device, label: &str, size: [u32; 2], format: wgpu::TextureFormat, samples: u32) -> wgpu::TextureView {
    let usage = if samples > 1 || format == DEPTH_FORMAT {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
    };
    texture(device, label, size, format, samples, usage).create_view(&Default::default())
}

fn shadow_view(device: &wgpu::Device, size: u32) -> wgpu::TextureView {
    texture(device, "tc_shadow", [size, size], DEPTH_FORMAT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
        .create_view(&Default::default())
}

/// A buffer of `usage` holding `data`.
fn upload_buffer(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, data: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (data.len() as u64).max(4).next_multiple_of(4),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buf, 0, data);
    buf
}

/// One fullscreen-triangle pass into `target`.
fn fullscreen(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    pipe: &wgpu::RenderPipeline,
    bg: &wgpu::BindGroup,
) {
    fullscreen_blend(encoder, label, target, load, pipe, bg, 1.0);
}

/// [`fullscreen`] with a blend constant (for pipelines that blend by it).
fn fullscreen_blend(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    pipe: &wgpu::RenderPipeline,
    bg: &wgpu::BindGroup,
    constant: f64,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, bg, &[]);
    pass.set_blend_constant(wgpu::Color { r: constant, g: constant, b: constant, a: constant });
    pass.draw(0..3, 0..1);
}

/// [`fullscreen`] over the `(x, y, w, h)` scissor rectangle only, keeping the rest of `target`
/// (with `None`: the whole target, cleared, as [`fullscreen`]).
fn mip_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    pipe: &wgpu::RenderPipeline,
    bg: &wgpu::BindGroup,
    regions: &[CompositeRegion],
) {
    if regions.is_empty() {
        return fullscreen(encoder, label, target, CLEAR, pipe, bg);
    }

    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, bg, &[]);
    for region in regions {
        pass.set_scissor_rect(region.min[0], region.min[1], region.max[0] - region.min[0], region.max[1] - region.min[1]);
        pass.draw(0..3, 0..1);
    }
}

/// Halton low-discrepancy value of `i` in `base` (0..1).
fn halton(mut i: u32, base: u32) -> f32 {
    let (mut f, mut r) = (1.0, 0.0);
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}

const CLEAR: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);

/// Depth bias of the shadow map, per unit of surface slope: keeps lit surfaces from shadowing themselves
const SHADOW_SLOPE_BIAS: f32 = 1.5;

/// Anisotropic filtering of the texture sets' sampler: the most wgpu takes
const MAX_ANISOTROPY: u16 = 16;

/// Size of the environment texture before the first environment loads
const PLACEHOLDER_ENV_SIZE: [u32; 2] = [512, 256];

impl Renderer {
    /// `target_format`: the format of the pass [`Renderer::blit`] draws into.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target_format: wgpu::TextureFormat) -> Renderer {
        let compiles = Arc::new(crate::PipelineCompiles::default());
        compiles.accepts_device(device);
        Self::new_with_compiles(device, queue, target_format, compiles)
    }

    /// Open the desktop GPU cache before building even the initial viewport, shadow and post-processing pipelines.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_for_viewport(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Renderer {
        Self::new_with_compiles(device, queue, format, crate::pipeline_cache::for_device(device, ""))
    }

    /// Create the viewport and report pipeline setup errors before registering its handles.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_new_for_viewport(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Result<Renderer, String> {
        crate::gpu_trace::scoped(device, "viewport renderer setup", || Self::new_for_viewport(device, queue, format))
    }

    pub(crate) fn new_with_compiles(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        compiles: Arc<crate::PipelineCompiles>,
    ) -> Renderer {
        let shader = |label: &str, source: &str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source.into()) })
        };
        let module = shader(
            "tc_mesh",
            concat!(
                include_str!("shaders/displace.wgsl"),
                include_str!("shaders/viewport_height.wgsl"),
                include_str!("shaders/mesh.wgsl"),
                "\n",
                include_str!("shaders/bake_view.wgsl")
            ),
        );
        let util_module = shader("tc_util", include_str!("shaders/util.wgsl"));
        let post_module = shader("tc_post", concat!(include_str!("shaders/util.wgsl"), include_str!("shaders/post.wgsl"), include_str!("shaders/fx.wgsl")));
        let shadow_module = shader(
            "tc_shadow",
            concat!(include_str!("shaders/displace.wgsl"), include_str!("shaders/viewport_height.wgsl"), include_str!("shaders/shadow.wgsl")),
        );

        let bind_group_layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
        };
        let globals_bind_group_layout = bind_group_layout(
            "tc_globals",
            &[
                uniform_entry(0),
                tex_entry(1),
                sampler_entry(2),
                fragment_entry(
                    3,
                    wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                ),
                fragment_entry(4, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)),
            ],
        );

        // The display textures, aux texture, sampler and per-set height uniform
        let textures = DisplayKind::ALL.len() as u32 + 1;

        // Displacement reads the height (and the sampler) in the vertex shader
        let height = DisplayKind::ALL.iter().position(|kind| *kind == DisplayKind::Height).unwrap_or(0) as u32;
        let set_entries: Vec<_> = (0..textures)
            .map(tex_entry)
            .chain(std::iter::once(sampler_entry(textures)))
            .map(|mut entry| {
                if entry.binding == height || entry.binding == textures {
                    entry.visibility |= wgpu::ShaderStages::VERTEX;
                }
                entry
            })
            .chain(std::iter::once(uniform_entry(textures + 1)))
            .collect();
        let set_bind_group_layout = bind_group_layout("tc_set", &set_entries);
        let refraction_bind_group_layout = bind_group_layout("tc_refr", &[tex_entry(0)]);
        let blit_bind_group_layout = bind_group_layout("tc_blit", &[tex_entry(0), sampler_entry(1), uniform_entry(2)]);
        let mip_bind_group_layout = bind_group_layout("tc_mip", &[tex_entry(0), sampler_entry(1)]);
        let effect_bind_group_layout =
            bind_group_layout("tc_fx", &[tex_entry(0), sampler_entry(1), uniform_entry(3), tex_entry(4), tex_entry(5), tex_entry(6)]);
        let shadow_bind_group_layout = bind_group_layout("tc_shadow", &[uniform_entry(0)]);

        let pipeline_layout = |label: &str, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: groups, immediate_size: 0 })
        };
        let layout = pipeline_layout("tc_uv", &[Some(&globals_bind_group_layout), Some(&set_bind_group_layout)]);
        let mesh_layout = pipeline_layout("tc_mesh", &[Some(&globals_bind_group_layout), Some(&set_bind_group_layout), Some(&refraction_bind_group_layout)]);
        let background_layout = pipeline_layout("tc_bg", &[Some(&globals_bind_group_layout)]);
        let blit_layout = pipeline_layout("tc_blit", &[Some(&blit_bind_group_layout)]);
        let effect_layout = pipeline_layout("tc_fx", &[Some(&effect_bind_group_layout)]);
        let shadow_layout = pipeline_layout("tc_shadow", &[Some(&shadow_bind_group_layout), Some(&set_bind_group_layout)]);

        let vertex_layout = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x2],
        })];

        // RGBA8 fallback clips bright highlights and dark gradients
        let hdr_format = if hdr_renderable(device) { HDR_FORMAT } else { COLOR_FORMAT };
        let hdr_target = |fragment_entry_point, blend| Some((fragment_entry_point, hdr_format, blend));
        let always = || Some(depth_state(false, wgpu::CompareFunction::Always));
        let mesh_pipeline = pipeline(
            device,
            "tc_mesh",
            &mesh_layout,
            &module,
            "vs_mesh",
            &vertex_layout,
            hdr_target("fs_mesh", None),
            MSAA,
            Some(depth_state(true, wgpu::CompareFunction::Less)),
        );
        let opaque_pipeline = pipeline(
            device,
            "tc_opaque",
            &mesh_layout,
            &module,
            "vs_mesh",
            &vertex_layout,
            hdr_target("fs_opaque", None),
            MSAA,
            Some(depth_state(true, wgpu::CompareFunction::Less)),
        );
        let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
        let tiled_layout = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<[f32; 4]>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x4],
        })];
        let uv_pipelines = [("vs_uv", &vertex_layout), ("vs_uv_tiles", &tiled_layout)].map(|(vs, buffers)| {
            let make = |label, fs, blend| pipeline(device, label, &layout, &module, vs, buffers, hdr_target(fs, blend), MSAA, always());
            UvPipelines {
                surface: make("tc_uv", "fs_uv", None),
                wire: make("tc_wire", "fs_wire", blend),
                missing_seam: make("tc_uv_missing_seam", "fs_wire_missing_seam", blend),
            }
        });
        let wire3d_depth = Some(depth_state(false, wgpu::CompareFunction::LessEqual));
        let wire3d_pipeline =
            pipeline(device, "tc_wire3d", &layout, &module, "vs_wire3d", &vertex_layout, hdr_target("fs_wire3d", blend), MSAA, wire3d_depth.clone());
        let highlight_pipeline = pipeline(
            device,
            "tc_highlight",
            &layout,
            &module,
            "vs_wire_highlight",
            &vertex_layout,
            hdr_target("fs_wire_highlight", blend),
            MSAA,
            wire3d_depth.clone(),
        );

        let high_layout = [
            Some(wgpu::VertexBufferLayout {
                array_stride: HighPolyGpu::VERTEX_STRIDE,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<f32>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![4 => Float32],
            }),
        ];
        let bake_high_pipeline = pipeline(
            device,
            "tc_bake_high",
            &background_layout,
            &module,
            "vs_bake_high",
            &high_layout,
            hdr_target("fs_bake_high", None),
            MSAA,
            Some(depth_state(true, wgpu::CompareFunction::Less)),
        );
        let corner_layout = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<[f32; 3]>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        })];
        let cage_pipeline = pipeline(
            device,
            "tc_cage",
            &background_layout,
            &module,
            "vs_bake_cage",
            &corner_layout,
            hdr_target("fs_bake_cage", blend),
            MSAA,
            wire3d_depth.clone(),
        );
        let cage_wire_pipeline = pipeline(
            device,
            "tc_cage_wire",
            &background_layout,
            &module,
            "vs_bake_cage_wire",
            &corner_layout,
            hdr_target("fs_wire_bake_cage", blend),
            MSAA,
            wire3d_depth.clone(),
        );
        let cage_missing_seam_pipeline = pipeline(
            device,
            "tc_cage_missing_seam",
            &background_layout,
            &module,
            "vs_bake_cage_wire",
            &corner_layout,
            hdr_target("fs_wire_cage_missing_seam", blend),
            MSAA,
            wire3d_depth.clone(),
        );
        let missing_seam_pipeline = pipeline(
            device,
            "tc_missing_seam",
            &layout,
            &module,
            "vs_wire3d",
            &vertex_layout,
            hdr_target("fs_wire_missing_seam", blend),
            MSAA,
            wire3d_depth.clone(),
        );
        let bg_pipeline = pipeline(device, "tc_bg", &background_layout, &module, "vs_bg", &[], hdr_target("fs_bg", None), MSAA, always());
        let overlay_pipeline =
            pipeline(device, "tc_overlay", &background_layout, &module, "vs_overlay", &vertex_layout, hdr_target("fs_overlay", blend), MSAA, wire3d_depth);
        let blit_pipeline = pipeline(device, "tc_blit", &blit_layout, &util_module, "vs_blit", &[], Some(("fs_blit", target_format, None)), 1, None);
        let post_pipeline = pipeline(device, "tc_post", &effect_layout, &post_module, "vs_full", &[], Some(("fs_post", COLOR_FORMAT, None)), 1, None);
        let bloom_pipelines = [("fs_bloom_pre", None), ("fs_bloom_down", None), ("fs_bloom_up", Some(ADDITIVE))].map(|(fragment_entry_point, blend)| {
            pipeline(device, "tc_bloom", &effect_layout, &post_module, "vs_full", &[], hdr_target(fragment_entry_point, blend), 1, None)
        });
        let gbuffer_pipeline = pipeline(
            device,
            "tc_gbuf",
            &mesh_layout,
            &module,
            "vs_mesh",
            &vertex_layout,
            hdr_target("fs_gbuf", None),
            1,
            Some(depth_state(true, wgpu::CompareFunction::Less)),
        );
        let sss_pipelines = ["fs_sss_h", "fs_sss_v"].map(|fragment_entry_point| {
            pipeline(device, "tc_sss", &effect_layout, &post_module, "vs_full", &[], hdr_target(fragment_entry_point, None), 1, None)
        });
        let dof_pipeline = pipeline(device, "tc_dof", &effect_layout, &post_module, "vs_full", &[], hdr_target("fs_dof", None), 1, None);
        let dof_target = Some(wgpu::ColorTargetState { format: hdr_format, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let dof_gather_pipeline = device.cached_render_pipeline(wgpu::RenderPipelineDescriptor {
            label: Some("tc_dof_gather"),
            layout: Some(&effect_layout),
            vertex: wgpu::VertexState { module: &post_module, entry_point: Some("vs_full"), buffers: &[], compilation_options: Default::default() },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &post_module,
                entry_point: Some("fs_dof_gather"),
                targets: &[dof_target.clone(), dof_target],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });

        let shadow_depth = wgpu::DepthStencilState {
            bias: wgpu::DepthBiasState { constant: 0, slope_scale: SHADOW_SLOPE_BIAS, clamp: 0.0 },
            ..depth_state(true, wgpu::CompareFunction::Less)
        };
        let shadow_pipeline = pipeline(device, "tc_shadow", &shadow_layout, &shadow_module, "vs_shadow", &vertex_layout, None, 1, Some(shadow_depth));

        // accum = hdr_target * k + accum * (1 - k) with k = 1 / (sample + 1): a running average
        let average = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            dst_factor: wgpu::BlendFactor::OneMinusConstant,
            operation: wgpu::BlendOperation::Add,
        };
        let accum_layout = pipeline_layout("tc_accum", &[Some(&mip_bind_group_layout)]);
        let accum_blend = Some(wgpu::BlendState { color: average, alpha: average });
        let accum_pipeline = pipeline(device, "tc_accum", &accum_layout, &util_module, "vs_full", &[], hdr_target("fs_copy", accum_blend), 1, None);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tc_tex"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: MAX_ANISOTROPY,
            ..Default::default()
        });
        let env_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tc_env"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tc_shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let shadow_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tc_shadow"),
            size: std::mem::size_of::<[[f32; 4]; 5]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow = ShadowMap {
            view: shadow_view(device, 1),
            size: 1,
            key: None,
            visible: Vec::new(),
            vp: Mat4::IDENTITY,
            bg: device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tc_shadow"),
                layout: &shadow_bind_group_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: shadow_buffer.as_entire_binding() }],
            }),
            buf: shadow_buffer,
        };

        let black = Tex::new(device, "tc_black", 1, 1, COLOR_FORMAT, 1).view;
        let refraction_black = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_refr_black"),
            layout: &refraction_bind_group_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&black) }],
        });
        let env = Tex::environment(device, PLACEHOLDER_ENV_SIZE[0], PLACEHOLDER_ENV_SIZE[1]);

        let mut renderer = Renderer {
            target_format,
            hdr_format,
            globals_bgl: globals_bind_group_layout,
            set_bgl: set_bind_group_layout,
            blit_bgl: blit_bind_group_layout,
            mip_bgl: mip_bind_group_layout,
            fx_bgl: effect_bind_group_layout,
            refr_bgl: refraction_bind_group_layout,
            refr_black: refraction_black,
            mesh_pipeline,
            opaque_pipeline,
            uv_pipelines,
            wire3d_pipeline,
            overlay_pipeline,
            highlight_pipeline,
            bake_high_pipeline,
            cage_pipeline,
            cage_wire_pipeline,
            missing_seam_pipeline,
            cage_missing_seam_pipeline,
            bg_pipeline,
            blit_pipeline,
            post_pipeline,
            bloom_pipelines,
            gbuf_pipeline: gbuffer_pipeline,
            sss_pipelines,
            dof_gather_pipeline,
            dof_pipeline,
            shadow_pipeline,
            accum_pipeline,
            mip_pipelines: HashMap::new(),
            compositor: None,
            composite_inputs_changed: true,
            sampled_async_bytes: 0,
            paint_retries: BTreeMap::new(),
            memory_budget: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            failing_gpu_attempts: 0,
            #[cfg(any(test, feature = "test-support"))]
            failing_compositor_builds: 0,
            asynchronous_compile: false,
            preview: false,
            shared_test_pipelines: false,
            capture_texture: None,
            compiles,
            material_cache_accounting: Arc::default(),
            quick_mask: None,
            aux_view: None,
            #[cfg(not(target_arch = "wasm32"))]
            brush: None,
            #[cfg(not(target_arch = "wasm32"))]
            brush_compiles: Default::default(),
            util_module,
            sampler,
            env_sampler,
            shadow_sampler,
            shadow,
            black,
            default_texels: DisplayKind::ALL.map(DisplayKind::default_texel).to_vec(),
            memory_failures: Vec::new(),
            env,
            environment_filter: EnvironmentFilter::default(),
            env_name: String::new(),
            env_is_imported: false,
            sh: [[0.0; 4]; 9],
            content_rev: 0,
            defer_temporal_samples: false,
            staged_tile_revisions: None,
            mesh: None,
            bake_high: None,
            cages: Vec::new(),
            missing_seams: None,
            sets: Vec::new(),
            display_shift: 0,
            material_sets: Vec::new(),
            views: HashMap::new(),
        };
        renderer.set_environment(device, queue, "Studio Soft", None);
        renderer
    }

    pub fn environment_name(&self) -> &str {
        &self.env_name
    }

    /// Each texture set's display textures in [`DisplayKind::ALL`] order (lazy kinds may still be
    /// 1×1 placeholders), for the GPU path tracer.
    pub fn display_textures(&self) -> Vec<Vec<&wgpu::Texture>> {
        self.sets.iter().map(|s| s.tex.iter().take(DisplayKind::ALL.len()).map(|t| &t.texture).collect()).collect()
    }

    /// Changes whenever what the views show changes (uploads, mesh, environment).
    pub fn content_rev(&self) -> u64 {
        self.content_rev
    }

    /// Use environment `name`: with `image`, that equirect image (an imported `.hdr`/`.exr`, or
    /// any image, linearized), synchronously prepared on the selected backend; otherwise the built-in of that
    /// name (no-op when already current; unknown names give the default studio).
    pub fn set_environment(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, name: &str, image: Option<&ImageRes>) {
        if image.is_none() && self.environment_is_current(name) {
            return;
        }

        if let Some(light) = self.environment_filter.prepare(device, queue, name, image, self.environment_filter.prefer_compute(image), || false) {
            self.install_environment(light);
        }
    }

    pub fn environment_is_current(&self, name: &str) -> bool {
        !self.env_is_imported && self.env_name == name
    }

    pub fn environment_filter(&self) -> EnvironmentFilter {
        self.environment_filter.clone()
    }

    pub fn install_environment(&mut self, light: PreparedEnvironment) {
        self.env = light.texture;
        self.sh = light.irradiance.map(|c| [c[0], c[1], c[2], 0.0]);
        self.env_name = light.name;
        self.env_is_imported = light.imported;
        self.content_rev += 1;
        for v in self.views.values_mut() {
            v.globals_bg = None;
        }
    }

    /// Upload the mesh when `id` changed.
    pub fn set_mesh(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &Mesh, id: u64) {
        self.set_mesh_with_uv_view(device, queue, mesh, id, None);
    }

    /// Like set_mesh, with optional (view u, view v, atlas u, atlas v) per vertex for mixed UV tile sizes.
    pub fn set_mesh_with_uv_view(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &Mesh, id: u64, uv: Option<&[[f32; 4]]>) {
        if self.mesh.as_ref().is_some_and(|m| m.id == id) {
            return;
        }

        self.retain_pending_composites(std::iter::empty());
        self.quick_mask = None;

        // Discard overviews arriving after their mesh has been replaced
        for set in &mut self.sets {
            set.pending_seed = None;
            set.written = false;
            set.neutral_material = false;
            set.retained_overview = false;
            set.pending.iter_mut().take(DisplayKind::ALL.len()).for_each(|slot| *slot = None);
        }
        if let Some(compositor) = &mut self.compositor {
            compositor.clear_baked_inputs();
            compositor.release_unused_surfaces();
            self.composite_inputs_changed = true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(brush) = &mut self.brush {
            brush.clear_visibility();
        }

        let vertices = subdivide::vertices(mesh);
        let upload = |label: &str, data: &[u8], usage: wgpu::BufferUsages| upload_buffer(device, queue, label, data, usage);
        let vb = upload("tc_vb", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX);
        let ib = upload("tc_ib", bytemuck::cast_slice(&mesh.indices), wgpu::BufferUsages::INDEX);
        let draws: Vec<(u32, u32, usize)> = mesh.submeshes.iter().map(|s| (s.start, s.count, s.material)).collect();

        // Use polygon edges for each material's wireframe
        let mut line_indices: Vec<u32> = Vec::new();
        let mut line_draws = Vec::new();
        for (material, edges) in mesh.wire_edges().into_iter().enumerate() {
            let start = line_indices.len() as u32;
            line_indices.extend(edges.into_iter().flat_map(|(a, b)| [a, b]));
            line_draws.push((start, line_indices.len() as u32 - start, material));
        }
        let lines = upload("tc_lines", bytemuck::cast_slice(&line_indices), wgpu::BufferUsages::INDEX);
        let (lo, hi) = mesh.bounds();
        let (center, radius) = ((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
        let triangles = mesh.indices.len() / 3;
        let world_per_uv = subdivide::world_per_uv(&vertices, &mesh.indices).unwrap_or(radius);
        let coarse = (subdivide::level_for(triangles) > 0).then(|| (vertices, mesh.indices.clone()));
        let geo = Geometry { vb, ib, draws, triangles };
        let uv_vertices = uv.filter(|v| v.len() == mesh.positions.len()).map(|v| upload("tc_uv_vertices", bytemuck::cast_slice(v), wgpu::BufferUsages::VERTEX));
        self.mesh = Some(MeshGpu { id, geo, uv_vertices, coarse, dense: None, world_per_uv, lines, line_draws, center, radius });
        self.content_rev += 1;
    }

    /// Upload the high poly when `id` changes; remove it on `None` or when its buffers exceed the device limit
    pub fn set_bake_high(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: Option<&Mesh>, id: u64) -> Result<(), String> {
        if self.bake_high.as_ref().map(|high| high.id) == mesh.map(|_| id) {
            return Ok(());
        }

        self.bake_high = None;
        self.content_rev += 1;
        if let Some(mesh) = mesh {
            self.bake_high = Some(HighPolyGpu::upload(device, queue, mesh, id)?);
        }
        Ok(())
    }

    /// Which vertices of high poly `id` the bake's rays miss (1) or reach (0); ignored for another mesh or vertex count
    pub fn set_bake_high_missed(&mut self, queue: &wgpu::Queue, id: u64, missed: &[f32]) -> Result<(), String> {
        let Some(high) = self.bake_high.as_ref().filter(|high| high.id == id && high.vertex_count == missed.len()) else { return Ok(()) };
        let result = high.update_missed(queue, missed);
        if result.is_err() {
            // A partial update would draw misleading matching errors
            self.bake_high = None;
        }
        self.content_rev += 1;
        result
    }

    /// Texture set `texture_set`'s cage; `None` removes it. The same `topology` as before only rewrites the corners
    pub fn set_bake_cage(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, texture_set: usize, cage: Option<CageGeometry<'_>>, topology: u64) {
        if self.cages.len() <= texture_set {
            self.cages.resize_with(texture_set + 1, || None);
        }
        let Some(slot) = self.cages.get_mut(texture_set) else { return };

        match (cage, slot.as_mut()) {
            (None, _) => *slot = None,
            (Some(cage), Some(gpu)) if gpu.topology == topology && gpu.corner_count as usize == cage.corners.len() => {
                queue.write_buffer(&gpu.corners, 0, bytemuck::cast_slice(cage.corners));
            }
            (Some(cage), _) => {
                *slot = Some(CageGpu {
                    topology,
                    corners: upload_buffer(device, queue, "tc_cage_vb", bytemuck::cast_slice(cage.corners), wgpu::BufferUsages::VERTEX),
                    corner_count: cage.corners.len() as u32,
                    edges: upload_buffer(device, queue, "tc_cage_ib", bytemuck::cast_slice(cage.edges), wgpu::BufferUsages::INDEX),
                    edge_index_count: (cage.edges.len() * 2) as u32,
                    missing_seams: upload_buffer(device, queue, "tc_cage_seam_ib", bytemuck::cast_slice(cage.missing_seams), wgpu::BufferUsages::INDEX),
                    missing_seam_index_count: (cage.missing_seams.len() * 2) as u32,
                });
            }
        }
        self.content_rev += 1;
    }

    /// Forget the cages of texture sets from `count` on (sets that were removed)
    pub fn truncate_bake_cages(&mut self, count: usize) {
        if self.cages.len() > count {
            self.cages.truncate(count);
            self.content_rev += 1;
        }
    }

    /// The low poly's hard edges without a UV seam as vertex pairs per material ([`Mesh::missing_seam_edges`]) for mesh `mesh_id`
    pub fn set_missing_seams(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh_id: u64, seams: &[Vec<(u32, u32)>]) {
        let mut line_indices: Vec<u32> = Vec::new();
        let mut line_draws = Vec::new();
        for (material, edges) in seams.iter().enumerate() {
            let start = line_indices.len() as u32;
            line_indices.extend(edges.iter().flat_map(|&(from, to)| [from, to]));
            line_draws.push((start, line_indices.len() as u32 - start, material));
        }

        let lines = upload_buffer(device, queue, "tc_missing_seams", bytemuck::cast_slice(&line_indices), wgpu::BufferUsages::INDEX);
        self.missing_seams = Some(MissingSeamGpu { mesh_id, lines, line_draws });
        self.content_rev += 1;
    }

    /// Build the mesh's dense copy for displacement (once per mesh).
    fn ensure_dense(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(m) = self.mesh.as_mut() else { return };
        let Some((verts, indices)) = m.coarse.take() else { return };
        let (v, i, draws) = subdivide::subdivide(&verts, &indices, &m.geo.draws, subdivide::level_for(m.geo.triangles));
        let vb = upload_buffer(device, queue, "tc_dense_vb", bytemuck::cast_slice(&v), wgpu::BufferUsages::VERTEX);
        let ib = upload_buffer(device, queue, "tc_dense_ib", bytemuck::cast_slice(&i), wgpu::BufferUsages::INDEX);
        m.dense = Some(Geometry { vb, ib, draws, triangles: i.len() / 3 });
    }

    /// Show texture sets at 1/2^`shift` of their size (0 = full, 1 = half, 2 = quarter…) from the
    /// next [`Renderer::set_texture_sets`], which re-creates the sets that change.
    pub fn set_display_shift(&mut self, shift: u32) {
        self.display_shift = shift.min(6);
    }

    /// Make the per-texture-set textures match `sets` (texels across and down per set: a
    /// UV-tiled set's atlas) and map mesh materials to sets. Re-created textures start neutral;
    /// returns the sets that were reset (the caller must upload all their tiles).
    pub fn set_texture_sets(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, sets: &[((u32, u32), usize)], material_count: usize) -> Vec<usize> {
        self.update_texture_sets(device, queue, sets, material_count, false)
    }

    /// During a resolution-only update in the same scene, keep a material overview
    /// sampled from its published mip chain until the new detail arrives.
    pub fn update_texture_sets(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sets: &[((u32, u32), usize)],
        material_count: usize,
        keep_material: bool,
    ) -> Vec<usize> {
        let mut reset = Vec::new();
        self.content_rev += 1;
        self.sets.truncate(sets.len());
        self.paint_retries.retain(|&(ts, _), _| ts < sets.len());

        // New or resized sets (another project): their earlier variants are not what a stroke prewarms
        if let Some(compositor) = &mut self.compositor {
            compositor.forget_variants();
        }
        if let Some(quick_mask) = &mut self.quick_mask {
            quick_mask.retain_texture_sets(sets.len());
        }
        if let Some(compositor) = &mut self.compositor {
            compositor.retain_texture_sets(sets.len());
            self.composite_inputs_changed = true;
        }
        let max = device.limits().max_texture_dimension_2d.max(1);
        for (i, &(size, material)) in sets.iter().enumerate() {
            // Downscale sets that exceed the device's texture dimension limit
            let shift = set_shift(size, self.display_shift, max);
            if self.sets.get(i).is_some_and(|s| s.size == size && s.shift == shift && s.material == material) {
                continue;
            }

            self.cancel_pending_composites(i);

            // Allocate full-size textures on the first non-neutral upload
            let mut tex: Vec<Tex> =
                DisplayKind::ALL.iter().zip(&self.default_texels).map(|(k, texel)| neutral_tex(device, queue, (1, 1), display_format(*k), 1, texel)).collect();
            tex.push(neutral_tex(device, queue, (1, 1), wgpu::TextureFormat::Rgba8Unorm, 1, &AUX_NEUTRAL));
            let mut retained = false;
            if keep_material
                && let Some(old) = self.sets.get(i)
                && old.material == material
                && old.written
                && !old.neutral_material
                && u64::from(old.size.0) * u64::from(size.1) == u64::from(old.size.1) * u64::from(size.0)
                && let Some(maps) = resize_overview(device, queue, old, display_dims(size, shift))
            {
                tex[..DisplayKind::ALL.len()].clone_from_slice(&maps);
                retained = true;
            }
            let height = ViewportHeight::from_shade(&Shade::default());
            let height_uniform = height.uniform(device);
            let bind_group = set_bind_group(device, &self.set_bgl, &self.sampler, &tex, &height_uniform);
            let n = tex.len();
            let gpu = SetGpu {
                size,
                material,
                shift,
                tex,
                bind_group,
                height,
                height_uniform,
                mips_dirty: if retained { vec![MipsDirty::Clean; n] } else { vec![MipsDirty::All; n] },
                failed: vec![false; n],
                pending: (0..n).map(|_| None).collect(),
                pending_seed: None,
                written: retained,
                neutral_material: false,
                retained_overview: retained,
                seam_occlusion: None,
            };
            if i < self.sets.len() {
                self.sets[i] = gpu;
            } else {
                self.sets.push(gpu);
            }
            reset.push(i);
        }
        self.material_sets = vec![None; material_count];
        for (i, &(_, m)) in sets.iter().enumerate() {
            if let Some(slot) = self.material_sets.get_mut(m) {
                *slot = Some(i);
            }
        }
        reset
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn supports_gpu_brush(device: &wgpu::Device) -> bool {
        // The brush binds one storage buffer more than the compositor (surface covers)
        GpuCompositor::supports(device) && device.limits().max_storage_buffers_per_shader_stage >= 7
    }

    /// Prepare the selected brush kernels in the background, ahead of speculative work when a
    /// shown view uses them (`shown`). True when the handles are ready.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prewarm_gpu_brush(&mut self, device: &wgpu::Device, key: crate::gpu_brush::BrushPipelineKey, shown: bool) -> bool {
        use crate::compile_queue::Priority;

        let priority = if shown { Priority::Interactive } else { Priority::Background };
        self.asynchronous_compile
            && Self::supports_gpu_brush(device)
            && self.brush_compiles.get(device, &self.compiles, key, Some(priority)).is_ok_and(|ready| ready.is_some())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_gpu_brush(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: crate::gpu_brush::BrushInput,
    ) -> Result<crate::gpu_brush::GpuBrushStroke, String> {
        self.start_gpu_brush_for_view(device, queue, input, false)
    }

    /// UV dabs without a stencil only sample coverage. World dabs and projected paint need the full surface.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_gpu_brush_for_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: crate::gpu_brush::BrushInput,
        uv_only: bool,
    ) -> Result<crate::gpu_brush::GpuBrushStroke, String> {
        if !Self::supports_gpu_brush(device) {
            return Err("adapter limits do not support the GPU brush".into());
        }

        let coverage_bytes = u64::from(input.uv.width.div_ceil(32)) * u64::from(input.uv.height) * 4;
        let limits = device.limits();
        let uv_coverage_only = uv_only && input.stencil.is_none() && coverage_bytes <= limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);

        // A coverage-only stroke evaluates no other surfaces sharing its UVs, so it uses that kernel
        let shared_surfaces = !uv_coverage_only && input.uv.shared_surfaces;
        let key = crate::gpu_brush::BrushPipelineKey::from_settings(&input.settings, input.alpha_image.is_some(), shared_surfaces, input.smudge.is_some());
        let pipelines = self.brush_compiles.get(device, &self.compiles, key, None)?.ok_or("The GPU brush pipelines are unavailable.")?;
        let compile = (self.asynchronous_compile, self.shared_test_pipelines, &self.compiles, &self.material_cache_accounting);
        let mut compositor = Self::take_compositor(&mut self.compositor, device, compile, self.preview)?;
        self.composite_inputs_changed = true;
        compositor.memory_budget = self.memory_budget.bytes();
        let mut brush = match Self::take_brush(&mut self.brush, device) {
            Ok(brush) => brush,
            Err(error) => {
                // The compositor is fine: keep it for the retry
                self.compositor = Some(compositor);
                return Err(error);
            }
        };
        let stroke = crate::gpu_trace::scoped(device, "GPU brush startup", || {
            let (surface, coverage) = if uv_coverage_only {
                (compositor.empty_surface_inputs(), Some(compositor.coverage_buffer(device, Some(&input.uv))?))
            } else {
                (compositor.uv_surface(device, queue, &input.mesh, &input.uv)?, None)
            };
            let source_maps = crate::gpu_brush::composite_pickup_source(&mut compositor, (device, queue), &input)?;
            brush.begin(device, queue, input, (surface, coverage), source_maps, pipelines)
        });

        // Tests: the simulated failure drops the stroke that did start
        #[cfg(any(test, feature = "test-support"))]
        let stroke = match self.failing_gpu_attempts.checked_sub(1) {
            Some(left) => {
                self.failing_gpu_attempts = left;
                Err(crate::gpu_memory::out_of_memory_error("a test brush start", "simulated"))
            }
            None => stroke,
        };

        // Keep retryable compositor inputs and discard brush resources the device may have invalidated
        if !matches!(stroke, Ok(Ok(_))) {
            brush.forget_failed_start();
        }

        // The failed pickup may have left its micro atlas or field arrays uninitialized
        if stroke.is_err() {
            compositor.release_all_inputs();
        }
        self.compositor = Some(compositor);
        self.brush = Some(brush);
        stroke?
    }

    /// Release draw inputs while a temporary CPU or uniform foreground covers a still-live cache.
    pub fn release_composite_draw_inputs(&mut self, ts: usize) {
        if let Some(compositor) = &mut self.compositor {
            self.composite_inputs_changed |= compositor.release_draw_inputs(ts);
        }
    }

    /// Advance a UV upload started by a brush that fell back to CPU
    pub fn advance_pending_surface(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<bool, String> {
        let result = self.compositor.as_mut().map_or(Ok(false), |compositor| compositor.advance_pending_surface(device, queue));
        self.composite_inputs_changed |= result.is_err();
        result
    }

    /// Drop the inputs a texture set no longer needs for GPU compositing.
    pub fn release_composite_inputs(&mut self, ts: usize) {
        self.cancel_pending_composites(ts);
        if let Some(set) = self.sets.get_mut(ts) {
            set.seam_occlusion = None;
        }
        if let Some(compositor) = &mut self.compositor {
            compositor.release_inputs(ts);
            self.composite_inputs_changed = true;
        }
    }

    fn cancel_pending_composites(&mut self, ts: usize) {
        self.paint_retries.retain(|&(set, _), _| set != ts);
        if let Some(compositor) = &mut self.compositor {
            compositor.cancel_set_surfaces(ts);
            self.composite_inputs_changed = true;
        }
    }

    /// Let the cache evict abandoned uploads and discard the retries of jobs removed from the queue.
    pub fn retain_pending_composites<'a>(&mut self, jobs: impl Iterator<Item = (usize, &'a CompositeProgram)> + Clone) {
        self.paint_retries.retain(|&(ts, output), retry| jobs.clone().any(|(set, program)| ts == set && output == program.output() && retry.matches(program)));
        if let Some(compositor) = &mut self.compositor {
            self.composite_inputs_changed |= compositor.retain_pending_surfaces(jobs);
        }
    }

    /// Free the paint tiles the GPU kept for a stroke that has ended
    pub fn release_paint_tiles(&mut self) {
        if let Some(compositor) = &mut self.compositor {
            self.composite_inputs_changed |= compositor.release_paint_tiles();
        }
    }

    #[cfg(test)]
    pub(crate) fn paint_tile_buffer(&self) -> Option<wgpu::Buffer> {
        self.compositor.as_ref().and_then(|compositor| compositor.paint_tile_buffer().cloned())
    }

    /// Free every texture set's cached compositor inputs, keeping the compiled pipelines: room
    /// for other GPU work that ran out of memory.
    pub fn release_all_composite_inputs(&mut self) {
        if let Some(compositor) = &mut self.compositor {
            compositor.release_all_inputs();
            self.composite_inputs_changed = true;
        }
    }

    /// Whether a viewport cache report is due. Callers can limit how often they count the inputs.
    pub fn composite_inputs_changed(&self) -> bool {
        self.composite_inputs_changed || self.async_cache_bytes() != self.sampled_async_bytes
    }

    /// Whether the viewport should drive queue completion to refresh its cache sample.
    pub fn has_pending_material_cache_work(&self) -> bool {
        self.material_cache_accounting.has_pending_submissions()
    }

    /// The bytes that other threads or GPU callbacks release without a renderer call
    fn async_cache_bytes(&self) -> u64 {
        self.compositor.as_ref().map_or_else(|| self.material_cache_accounting.detached_bytes(), GpuCompositor::async_input_bytes)
    }

    /// Bytes counted by the compositor's input-cache eviction, excluding other GPU allocations.
    pub fn sample_composite_input_bytes(&mut self) -> u64 {
        let (held_bytes, async_bytes) = self.compositor.as_ref().map_or_else(
            || {
                let bytes = self.async_cache_bytes();
                (bytes, bytes)
            },
            GpuCompositor::held_and_async_bytes,
        );

        self.composite_inputs_changed = false;
        self.sampled_async_bytes = async_bytes;
        held_bytes
    }

    /// Prepare a batch of committed lower material without modifying the display textures.
    pub fn warm_material_below(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, program: &Arc<CompositeProgram>, job: &MaterialCacheJob) {
        let Some(set) = self.sets.get(ts) else {
            job.set(MaterialCacheState::Retry);
            return;
        };

        if job.state() != MaterialCacheState::Pending {
            return;
        }

        if cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            job.set(MaterialCacheState::Refused);
            return;
        }

        let compile = (self.asynchronous_compile, self.shared_test_pipelines, &self.compiles, &self.material_cache_accounting);
        let mut compositor = match Self::take_compositor(&mut self.compositor, device, compile, self.preview) {
            Ok(compositor) => compositor,
            Err(error) => {
                log::warn!("Texture set {ts}: {error}");
                job.set(if crate::gpu_memory::is_out_of_memory(&error) { MaterialCacheState::Retry } else { MaterialCacheState::Refused });
                return;
            }
        };
        self.composite_inputs_changed = true;
        compositor.memory_budget = self.memory_budget.bytes();
        compositor.make_room(ts);
        let result = crate::gpu_trace::scoped(device, "GPU paint cache preparation", || {
            compositor.prepare_material_below((device, queue), program, (ts, set.size, set.shift), job)
        });
        match Self::keep_compositor_unless_gpu_failed(&mut self.compositor, compositor, result) {
            Ok(()) => {}
            Err(error) if matches!(error.as_str(), GPU_PIPELINES_PENDING | GPU_SURFACE_PENDING) => {}
            Err(error) => {
                log::warn!("Texture set {ts}: {error}");
                let retryable = error == crate::gpu_composite::MATERIAL_CACHE_BUDGET_BUSY || crate::gpu_memory::is_out_of_memory(&error);
                let state = if retryable { MaterialCacheState::Retry } else { MaterialCacheState::Refused };
                job.set(state);
            }
        }
    }

    /// Allocated lower-layer cache storage and the cache path of the last material update.
    pub fn material_cache_diagnostics(&self) -> (u64, crate::gpu_composite::MaterialCacheUse) {
        self.compositor.as_ref().map_or((0, crate::gpu_composite::MaterialCacheUse::Ineligible), GpuCompositor::material_cache_diagnostics)
    }

    /// Reclaim unused reservation bytes on the GPU during an idle viewport update.
    pub fn reclaim_material_cache_capacity(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if let Some(compositor) = &mut self.compositor {
            self.composite_inputs_changed |= compositor.reclaim_material_cache_capacity(device, queue);
        }
    }

    /// Tests: the compositor the next GPU work takes, with its caches
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn compositor_slot(&mut self) -> &mut Option<GpuCompositor> {
        &mut self.compositor
    }

    /// Bytes of the GPU compositor's last update: its working buffer and its paint upload buffer.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn composite_update_bytes(&self) -> [u64; 2] {
        self.compositor.as_ref().map_or([0; 2], |compositor| compositor.update_bytes())
    }

    /// The cached compositor, or a new one built inside an error scope: its buffers are created
    /// without a panic on failure ([`crate::buffer_init`]), so a lack of memory or a refusal
    /// while building it comes back here and no compositor holding an invalid buffer is kept.
    fn take_compositor(
        slot: &mut Option<GpuCompositor>,
        device: &wgpu::Device,
        compile: (bool, bool, &Arc<crate::PipelineCompiles>, &Arc<crate::gpu_composite::MaterialCacheAccounting>),
        preview: bool,
    ) -> Result<GpuCompositor, String> {
        match slot.take() {
            Some(compositor) => Ok(compositor),
            None => crate::gpu_trace::scoped(device, "GPU compositor setup", || Self::new_compositor(device, compile, preview)),
        }
    }

    /// The GPU brush pipeline in `slot`, or a new one built inside an error scope: one whose
    /// allocation failed is dropped with the error, so the brush's memory retry builds it again
    #[cfg(not(target_arch = "wasm32"))]
    fn take_brush(slot: &mut Option<crate::gpu_brush::BrushPipeline>, device: &wgpu::Device) -> Result<crate::gpu_brush::BrushPipeline, String> {
        match slot.take() {
            Some(brush) => Ok(brush),
            None => crate::gpu_trace::scoped(device, "GPU brush setup", || crate::gpu_brush::BrushPipeline::new(device)),
        }
    }

    /// Tests: a compositor build that runs out of GPU memory (`fail_next_compositor_builds`)
    fn refuse_build_in_tests(&mut self) -> Result<(), String> {
        #[cfg(any(test, feature = "test-support"))]
        if self.compositor.is_none()
            && let Some(left) = self.failing_compositor_builds.checked_sub(1)
        {
            self.failing_compositor_builds = left;
            return Err(crate::gpu_memory::out_of_memory_error("a test compositor setup", "simulated"));
        }

        Ok(())
    }

    /// [`Self::take_compositor`] for the composite and mask preview loops
    fn take_retrying_compositor(
        &mut self,
        device: &wgpu::Device,
        compile: (bool, bool, &Arc<crate::PipelineCompiles>, &Arc<crate::gpu_composite::MaterialCacheAccounting>),
    ) -> Result<GpuCompositor, String> {
        self.refuse_build_in_tests()?;
        Self::take_compositor(&mut self.compositor, device, compile, self.preview)
    }

    /// Whether a compositor that could not be built is tried once more: only a lack of memory is,
    /// and only once. No compositor exists to release, so the renderer frees what it holds beside it.
    fn retry_compositor_build(&mut self, error: &str, program: &CompositeProgram, retry: &mut Option<PaintRetry>) -> bool {
        let failed = Err::<Result<(), String>, String>(error.to_string());
        let Some(next) = PaintRetry::after_oom(&failed, program, 0).filter(|_| retry.is_none() && self.compositor.is_none()) else { return false };

        *retry = Some(next);
        self.capture_texture = None;
        true
    }

    /// [`Self::take_compositor`], leaving the compositor in `slot`
    fn ensure_compositor<'a>(
        slot: &'a mut Option<GpuCompositor>,
        device: &wgpu::Device,
        compile: (bool, bool, &Arc<crate::PipelineCompiles>, &Arc<crate::gpu_composite::MaterialCacheAccounting>),
        preview: bool,
    ) -> Result<&'a mut GpuCompositor, String> {
        if slot.is_none() {
            *slot = Some(Self::take_compositor(slot, device, compile, preview)?);
        }

        slot.as_mut().ok_or_else(|| "The GPU compositor is missing.".to_string())
    }

    /// A compositor compiling on worker threads when `asynchronous`, and taking the tests' shared
    /// pipelines when `shared`
    fn new_compositor(
        device: &wgpu::Device,
        (asynchronous, shared, compiles, accounting): (bool, bool, &Arc<crate::PipelineCompiles>, &Arc<crate::gpu_composite::MaterialCacheAccounting>),
        preview: bool,
    ) -> GpuCompositor {
        let mut compositor = GpuCompositor::new_with(device, shared, compiles.clone(), accounting.clone());
        compositor.set_asynchronous_compile(asynchronous);
        compositor.set_preview(preview);
        compositor
    }

    /// The composite pipelines compiling now (the viewport's notice) and the pipeline cache they use
    pub fn pipeline_compiles(&self) -> Arc<crate::PipelineCompiles> {
        self.compiles.clone()
    }

    /// Keep the composite pipelines in a file in `folder` for this device, its driver and
    /// `app_version`, reading what an earlier start kept (Vulkan only: other backends rely on
    /// their driver's cache). Pipelines compiled before this call do not go into the file.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_pipeline_cache(&mut self, device: &wgpu::Device, folder: &std::path::Path, app_version: &str) -> bool {
        self.compiles.open_cache(device, folder, app_version)
    }

    /// Let the compositor take the compiled pipelines the tests on the shared device share
    /// ([`crate::headless::Headless::for_tests`])
    #[cfg(all(any(test, feature = "test-support"), not(target_arch = "wasm32")))]
    pub(crate) fn share_test_pipelines(&mut self) {
        self.shared_test_pipelines = true;
    }

    /// Compile new composite pipelines on worker threads: `composite_on_gpu` then answers
    /// [`crate::gpu_composite::GPU_PIPELINES_PENDING`] until they are ready, leaving the set's
    /// textures as they are. Off by default (tests); never on wasm.
    pub fn set_asynchronous_compile(&mut self, asynchronous: bool) {
        self.asynchronous_compile = asynchronous;
        if let Some(compositor) = &mut self.compositor {
            compositor.set_asynchronous_compile(asynchronous);
        }
    }

    /// A preview or thumbnail renderer: its new composite pipelines queue behind the viewport's,
    /// the brush's and the selected material's, and it never holds the device in a GPU wait.
    /// Off by default.
    pub fn set_preview(&mut self, preview: bool) {
        self.preview = preview;
        if let Some(compositor) = &mut self.compositor {
            compositor.set_preview(preview);
        }
    }

    /// Start compiling `program`'s pipelines on worker threads (the current project's variants
    /// at load), so its first composite does not wait for them.
    pub fn prewarm_composite(&mut self, device: &wgpu::Device, program: &CompositeProgram) {
        self.prewarm_program(device, program, crate::compile_queue::Priority::Background);
    }

    /// Start or promote the selected set's actual variants ahead of other sets in the project.
    pub fn prewarm_interactive_composite(&mut self, device: &wgpu::Device, program: &CompositeProgram) {
        self.prewarm_program(device, program, crate::compile_queue::Priority::Interactive);
    }

    fn prewarm_program(&mut self, device: &wgpu::Device, program: &CompositeProgram, priority: crate::compile_queue::Priority) {
        // Only with asynchronous compiles (the viewport): tests and wasm compile in place
        if !self.asynchronous_compile || cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            return;
        }

        let compile = (self.asynchronous_compile, self.shared_test_pipelines, &self.compiles, &self.material_cache_accounting);
        match Self::ensure_compositor(&mut self.compositor, device, compile, self.preview) {
            Ok(compositor) => compositor.prewarm(device, program, priority),
            Err(error) => log::warn!("The composite pipelines are not prewarmed: {error}"),
        }
    }

    /// Start compiling, on worker threads, the pipelines a live clone or smudge stroke on texture
    /// set `ts` composites with (its last composite's variant with the brush package), so the
    /// stroke's first preview does not wait for them. True once they are compiled.
    pub fn prewarm_pickup_composite(&mut self, device: &wgpu::Device, ts: usize) -> bool {
        if !self.asynchronous_compile || cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            return false;
        }

        self.compositor.as_mut().is_some_and(|compositor| compositor.prewarm_pickup(device, ts))
    }

    /// Start or poll a background pipeline compile without changing how this renderer uploads surfaces
    pub(crate) fn composite_pipelines_ready(&mut self, device: &wgpu::Device, program: &CompositeProgram) -> Result<bool, String> {
        if program.is_neutral() || cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            return Ok(true);
        }

        self.refuse_build_in_tests()?;
        let compile = (self.asynchronous_compile, self.shared_test_pipelines, &self.compiles, &self.material_cache_accounting);
        let (ready, released_inputs) = Self::ensure_compositor(&mut self.compositor, device, compile, self.preview)?.pipelines_ready(device, program);
        self.composite_inputs_changed |= released_inputs;
        ready
    }

    /// How much GPU memory the compositor's cached inputs may hold: the setting, or automatic
    pub fn set_memory_budget(&mut self, budget: crate::gpu_memory::GpuMemoryBudget) {
        self.memory_budget = budget;
        if let Some(compositor) = &mut self.compositor {
            self.composite_inputs_changed |= compositor.update_memory_budget(budget.bytes());
        }
    }

    /// Composite a supported layer stack or standalone mask into the viewport's textures.
    /// Scratch holds one band. The final maps stay on the adapter for shading and mip generation.
    /// A caller replacing queued work between frames releases it with [`Self::retain_pending_composites`].
    pub fn composite_on_gpu(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, program: &CompositeProgram) -> Result<(), String> {
        self.composite_step(device, queue, ts, program, None, || {})
    }

    /// Submit at most one strip per call. Reuse the same job only for the same
    /// immutable program and set. A pending result requests another viewport frame.
    pub fn composite_step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        program: &CompositeProgram,
        mut redraw: Option<&mut MaterialRedraw>,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        if let Some(job) = redraw.as_deref_mut()
            && let Some(submission) = &job.submission
        {
            // Check this strip, even when other views or workers are using the queue
            match device.poll(wgpu::PollType::Wait { submission_index: Some(submission.clone()), timeout: Some(std::time::Duration::ZERO) }) {
                Ok(_) => job.submission = None,
                Err(wgpu::PollError::Timeout) => return Err(MATERIAL_REDRAW_PENDING.into()),
                Err(error) => return Err(crate::gpu_memory::device_error("material redraw", &error.to_string())),
            }
        }
        let output = program.output();
        let mut retry = self.paint_retries.remove(&(ts, output)).filter(|retry| retry.matches(program));

        // A whole-set material draw or a retry with smaller windows ends a stroke's moving region
        if output == CompositeOutput::Material && (program.region.is_none() || retry.is_some()) {
            self.release_paint_tiles();
        }
        let result = self.composite_with_retry((device, queue), ts, program, &mut retry, redraw, wake);

        // A staged redraw keeps its retry and its surface upload until the last strip
        if matches!(&result, Err(reason) if matches!(reason.as_str(), GPU_PIPELINES_PENDING | GPU_SURFACE_PENDING | MATERIAL_REDRAW_PENDING)) {
            if let Some(retry) = retry {
                self.paint_retries.insert((ts, output), retry);
            }
        } else if let Some(compositor) = &mut self.compositor {
            self.composite_inputs_changed |= compositor.finish_surface(ts, output);
        }
        result
    }

    /// Whether `program` writes a display map whose texture is not the set's display size
    fn redraw_resized(&self, ts: usize, program: &CompositeProgram) -> bool {
        let Some(set) = self.sets.get(ts) else { return false };

        let size = display_dims(set.size, set.shift);
        DisplayKind::ALL.iter().zip(&set.tex).any(|(&kind, old)| program.writes_display(kind) && (old.texture.width(), old.texture.height()) != size)
    }

    fn composite_with_retry(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        ts: usize,
        program: &CompositeProgram,
        retry: &mut Option<PaintRetry>,
        mut redraw: Option<&mut MaterialRedraw>,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        // New pipelines compile on worker threads: the set keeps its textures meanwhile
        if self.asynchronous_compile {
            let mut ready = self.composite_pipelines_ready(device, program);

            // The first check builds the compositor: a lack of memory there is retried once, like the composite's
            if let Err(error) = &ready
                && self.retry_compositor_build(error, program, retry)
            {
                // Release staged maps before retrying their rows in the next frame
                if let Some(job) = redraw.as_deref_mut() {
                    let resized = self.redraw_resized(ts, program);
                    job.maps.clear();
                    job.next_row = 0;
                    job.submission = None;
                    job.in_place = !resized;
                    wake();
                    return Err(MATERIAL_REDRAW_PENDING.into());
                }

                ready = self.composite_pipelines_ready(device, program);
            }
            if !ready? {
                return Err(crate::gpu_composite::GPU_PIPELINES_PENDING.into());
            }
        }

        self.composite_inputs_changed = true;

        // A viewport program's variant is what a live clone or smudge stroke prewarms from
        if !program.is_neutral()
            && program.output() == CompositeOutput::Material
            && let Some(compositor) = &mut self.compositor
        {
            compositor.remember_variant(ts, program);
        }

        // A layer thumbnail is one RGBA8 view, as the mask preview is
        if program.output() != CompositeOutput::Material {
            return self.composite_mask_preview(device, queue, ts, program, retry);
        }

        let set = self.sets.get(ts).ok_or("texture set does not exist")?;
        if program.is_neutral() {
            // A mask or effect added to this uniform foreground can reveal the retained lower material
            self.release_composite_draw_inputs(ts);
            let textures = crate::gpu_trace::scoped(device, "empty GPU material", || {
                let textures = DisplayKind::ALL
                    .iter()
                    .zip(&self.default_texels)
                    .map(|(&kind, neutral)| neutral_tex(device, queue, (1, 1), display_format(kind), 1, neutral))
                    .collect::<Vec<_>>();
                queue.submit([]);
                textures
            })?;
            let set = &mut self.sets[ts];
            set.pending_seed = None;
            set.written = true;
            set.neutral_material = true;
            set.seam_occlusion = None;
            set.retained_overview = false;

            // A replaced slot's earlier allocation failure no longer holds: later tiles may grow it
            for (i, texture) in textures.into_iter().enumerate() {
                set.tex[i] = texture;
                set.pending[i] = None;
                set.failed[i] = false;
                set.mips_dirty[i] = MipsDirty::Clean;
            }
            set.bind_group = set_bind_group(device, &self.set_bgl, &self.sampler, &set.tex, &set.height_uniform);
            self.content_rev += 1;
            return Ok(());
        }

        let size = display_dims(set.size, set.shift);
        if cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            return Err("GPU composition is unavailable on this device or for this layout".into());
        }

        // Recompose the whole set when a placeholder or overview texture needs replacement
        let resized =
            DisplayKind::ALL.iter().zip(&set.tex).any(|(&kind, old)| program.writes_display(kind) && (old.texture.width(), old.texture.height()) != size);

        // The seam occlusion output keeps the last composite's texels outside a partial update, so a new one is drawn whole
        let wants_occlusion = program.writes_seam_occlusion();
        let mut occlusion = set.seam_occlusion.clone().filter(|texture| wants_occlusion && (texture.width(), texture.height()) == size);
        let fresh_occlusion = wants_occlusion && occlusion.is_none();
        let region = if (resized && !set.neutral_material) || fresh_occlusion { None } else { program.region };
        let strip = redraw.as_ref().map(|job| {
            // Bound the command encoding and queued GPU work between two UI frames
            let rows = material_strip_rows(size);
            let end = (job.next_row + rows).min(size.1);
            (CompositeRegion::from_pixels([0, job.next_row << set.shift], [set.size.0, end << set.shift]), end)
        });
        let region = strip.map(|(region, _)| region).or(region);

        let mut submitted = MipsDirty::Clean;
        let mut in_place = [false; DisplayKind::ALL.len()];

        // Owned, so the retry below can borrow the renderer mutably
        let compiles = self.compiles.clone();
        let accounting = self.material_cache_accounting.clone();
        let compile = (self.asynchronous_compile, self.shared_test_pipelines, &compiles, &accounting);
        let budget = self.memory_budget.bytes();
        let textures = loop {
            let mut compositor = match self.take_retrying_compositor(device, compile) {
                Ok(compositor) => compositor,
                Err(error) => {
                    if !self.retry_compositor_build(&error, program, retry) {
                        return Err(error);
                    }

                    // Nothing was submitted yet, so no written texture needs invalidating
                    if let Some(job) = redraw.as_deref_mut() {
                        job.maps.clear();
                        job.next_row = 0;
                        job.submission = None;
                        job.in_place = !resized;
                        wake();
                        return Err(MATERIAL_REDRAW_PENDING.into());
                    }

                    continue;
                }
            };
            let set = self.sets.get(ts).ok_or("texture set does not exist")?;
            compositor.memory_budget = budget;
            compositor.paint_word_limit = retry.as_ref().and_then(|retry| retry.word_limit);
            compositor.largest_paint_words = 0;
            compositor.make_room(ts);
            let result = crate::gpu_trace::scoped(device, "viewport GPU composite", || {
                compositor.prewarm_surface(device, queue, ts, program)?;

                // Allocated in the attempt, so running out of memory here is retried like the other allocations
                if wants_occlusion && occlusion.is_none() {
                    occlusion = Some(device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("tc_seam_occlusion"),
                        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rg32Uint,
                        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    }));
                }
                let staged = redraw.as_ref().filter(|job| !job.maps.is_empty());
                let in_place_redraw = redraw.as_ref().is_some_and(|job| job.in_place);
                let prior = staged.map_or(&set.tex, |job| &job.maps);
                let mut maps: Vec<_> = DisplayKind::ALL
                    .iter()
                    .zip(&self.default_texels)
                    .zip(prior)
                    .map(|((&kind, neutral), old)| {
                        let composed = program.writes_display(kind);
                        let extent = if composed { size } else { (1, 1) };

                        // A 1×1 inactive map can still hold a painted texel
                        if composed && redraw.is_some() && staged.is_none() && !in_place_redraw {
                            Tex::new(device, "tc_material_update", extent.0, extent.1, display_format(kind), mip_count(extent.0.max(extent.1)))
                        } else if extent == (old.texture.width(), old.texture.height()) && (composed || size != (1, 1)) {
                            in_place[kind as usize] = composed && (redraw.is_none() || in_place_redraw);
                            old.clone()
                        } else if composed && region.is_none() {
                            Tex::new(device, "tc_composite", extent.0, extent.1, display_format(kind), mip_count(extent.0.max(extent.1)))
                        } else {
                            neutral_tex(device, queue, extent, display_format(kind), mip_count(extent.0.max(extent.1)), neutral)
                        }
                    })
                    .collect();
                let targets: &[Tex; DisplayKind::ALL.len()] = maps.as_slice().try_into().map_err(|_| "The GPU display textures are missing.")?;
                let textures: Vec<&wgpu::Texture> = targets.iter().map(|target| &target.texture).chain(occlusion.as_ref()).collect();
                compositor.compose((device, queue), program, (ts, set.size, set.shift, region), &textures, &mut submitted)?;
                compositor.pad_across_seams((device, queue), (ts, set.shift), program, region, &textures, &mut submitted)?;
                maps.extend(set.tex.last().cloned());
                compositor.make_room(ts);
                Ok::<_, String>(maps)
            });
            #[cfg(any(test, feature = "test-support"))]
            let result = match self.failing_gpu_attempts.checked_sub(1) {
                Some(left) => {
                    self.failing_gpu_attempts = left;
                    Err(crate::gpu_memory::out_of_memory_error("a test composite", "simulated"))
                }
                None => result,
            };
            if let Some(job) = redraw.as_deref_mut()
                && submitted != MipsDirty::Clean
                && in_place.contains(&true)
            {
                job.displayed_rows_written = true;
            }

            compositor.paint_word_limit = None;
            let result = unsplittable_paint_is_out_of_memory(result, retry.as_ref());

            // Keep compiled pipelines while retrying with half the paint window
            if retry.is_none()
                && let Some(next) = PaintRetry::after_oom(&result, program, compositor.largest_paint_words)
            {
                *retry = Some(next);
                let slots = in_place.into_iter().enumerate().filter_map(|(slot, reused)| reused.then_some(slot));
                self.invalidate_gpu_writes(ts, std::mem::take(&mut submitted), slots);
                compositor.release_all_inputs();
                self.compositor = Some(compositor);

                // A texture this attempt allocated may be invalid or half drawn: the next one allocates it again
                if fresh_occlusion {
                    occlusion = None;
                }

                // Restart at the first strip so releasing the failed staging maps leaves no skipped rows
                // Retry in the displayed maps when their size matches to avoid a second full set
                if let Some(job) = redraw.as_deref_mut() {
                    job.maps.clear();
                    job.next_row = 0;
                    job.submission = None;
                    job.in_place = !resized;

                    // No strip is in flight to request the frame that runs the retry
                    wake();
                    return Err(MATERIAL_REDRAW_PENDING.into());
                }

                in_place = [false; DisplayKind::ALL.len()];
                continue;
            }

            match Self::keep_compositor_unless_gpu_failed(&mut self.compositor, compositor, result) {
                Ok(textures) => break textures,
                Err(error) => {
                    let slots = in_place.into_iter().enumerate().filter_map(|(slot, reused)| reused.then_some(slot));
                    self.invalidate_gpu_writes(ts, std::mem::take(&mut submitted), slots);

                    // A failed composite may have left the seam occlusion output partly written
                    if let Some(set) = self.sets.get_mut(ts) {
                        set.seam_occlusion = None;
                    }
                    return Err(error);
                }
            }
        };
        let mut unfinished = false;
        if let Some((job, (_, end))) = redraw.as_mut().zip(strip)
            && end < size.1
        {
            job.next_row = end;
            job.submission = Some(queue.submit([]));
            queue.on_submitted_work_done(wake);
            if !job.in_place {
                job.maps = textures;
                return Err(MATERIAL_REDRAW_PENDING.into());
            }

            // An in-place strip is displayed now, with its mips; the interrupted planner redraws the whole set
            unfinished = true;
        } else if let Some(job) = redraw {
            job.next_row = size.1;
            job.in_place = false;
            job.displayed_rows_written = false;
        }
        if let Some(set) = self.sets.get_mut(ts) {
            for ((mips, old), new) in set.mips_dirty.iter_mut().zip(&set.tex).zip(&textures).take(DisplayKind::ALL.len()) {
                if region.is_some() && old.texture == new.texture {
                    if new.mips > 1 {
                        mips.merge(submitted);
                    }
                } else {
                    *mips = MipsDirty::All;
                }
            }
            set.tex = textures;
            set.seam_occlusion = occlusion;
            set.pending.iter_mut().take(DisplayKind::ALL.len()).for_each(|slot| *slot = None);
            set.failed.iter_mut().take(DisplayKind::ALL.len()).for_each(|failed| *failed = false);
            set.pending_seed = None;
            set.written = true;
            set.neutral_material = false;
            set.retained_overview = false;
            set.bind_group = set_bind_group(device, &self.set_bgl, &self.sampler, &set.tex, &set.height_uniform);
            self.content_rev += 1;
        }
        if unfinished {
            return Err(MATERIAL_REDRAW_PENDING.into());
        }

        Ok(())
    }

    /// Run flatten capture `program` ([`CompositeProgram::set_capture`]) over rows `rows` of
    /// texture set `ts` of `size` texels and read their four f32 per texel back, row by row. Its
    /// pipelines compile now: the command that asked waits for the result. Out of GPU memory, it
    /// frees the capture texture and the compositor's buffers and tries once more.
    pub fn capture_on_gpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        (ts, size): (usize, (u32, u32)),
        rows: std::ops::Range<u32>,
        program: &CompositeProgram,
    ) -> Result<Vec<f32>, String> {
        if cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            return Err("GPU flattening is unavailable on this device".into());
        }

        if !program.is_capture() {
            return Err("The program is not a flatten capture.".into());
        }

        if rows.is_empty() || rows.end > size.1 || size.0 == 0 {
            return Err("The flatten capture is outside the texture set.".into());
        }

        match self.capture_once((device, queue), (ts, size), rows.clone(), program) {
            Err((reason, true)) => {
                log::warn!("{reason}: the flatten tries once more with its GPU memory freed");
                self.capture_texture = None;
                self.compositor = None;
                self.capture_once((device, queue), (ts, size), rows, program).map_err(|(reason, _)| reason)
            }
            result => result.map_err(|(reason, _)| reason),
        }
    }

    /// One try of [`Self::capture_on_gpu`]: the error and whether the GPU ran out of memory
    fn capture_once(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        (ts, size): (usize, (u32, u32)),
        rows: std::ops::Range<u32>,
        program: &CompositeProgram,
    ) -> Result<Vec<f32>, (String, bool)> {
        let compile = (false, self.shared_test_pipelines, &self.compiles, &self.material_cache_accounting);
        let mut compositor = Self::take_compositor(&mut self.compositor, device, compile, self.preview).map_err(|error| {
            let out_of_memory = crate::gpu_memory::is_out_of_memory(&error);
            (error, out_of_memory)
        })?;
        self.composite_inputs_changed = true;
        compositor.set_asynchronous_compile(false);
        let band_height = rows.end - rows.start;
        let reused = self.capture_texture.take().filter(|texture| texture.width() == size.0 && texture.height() >= band_height);
        let region = CompositeRegion { min: [0, rows.start], max: [size.0, rows.end] };
        let mut submitted = MipsDirty::Clean;
        let result = crate::gpu_trace::scoped_memory(device, "GPU flatten", || {
            let texture = reused.unwrap_or_else(|| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("tc_flatten_capture"),
                    size: wgpu::Extent3d { width: size.0, height: band_height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba32Float,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                })
            });
            compositor.compose((device, queue), program, (ts, size, 0, Some(region)), &[&texture], &mut submitted).map(|()| texture)
        });
        compositor.set_asynchronous_compile(self.asynchronous_compile);

        // A GPU error drops the compositor; a refusal keeps it
        let composed = result?;
        self.compositor = Some(compositor);
        let texture = composed.map_err(|reason| {
            let oom = crate::gpu_memory::is_out_of_memory(&reason);
            (reason, oom)
        })?;
        let read = crate::gpu_trace::scoped_memory(device, "GPU flatten readback", || {
            crate::readback::Readback::blocking_rows(device, queue, &texture, 0..band_height)
        });
        self.capture_texture = Some(texture);
        let (_, _, bytes) = read?.ok_or(("The GPU flatten result could not be read back.".to_string(), false))?;
        Ok(bytes.as_chunks::<4>().0.iter().map(|word| f32::from_le_bytes(*word)).collect())
    }

    fn composite_mask_preview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        program: &CompositeProgram,
        retry: &mut Option<PaintRetry>,
    ) -> Result<(), String> {
        if cfg!(target_arch = "wasm32") || !GpuCompositor::supports(device) {
            return Err("GPU mask preview is unavailable on this device".into());
        }

        let set = self.sets.get(ts).ok_or("texture set does not exist")?;
        let slot = DisplayKind::ALL.len();
        let old = set.tex.get(slot).ok_or("The GPU aux texture is missing.")?;
        let shift = set.shift;
        let (width, height) = aux_extent(set.size, shift);

        // The GPU reads every 2^shift-th texel: the CPU's nearest texel only when both sides divide
        if (width << shift, height << shift) != set.size {
            return Err("The mask preview layout uses CPU compositing.".into());
        }

        let mut reuse = retry.is_none() && (old.texture.width(), old.texture.height()) == (width, height);
        let region = if reuse { program.region } else { None };
        let mut submitted = MipsDirty::Clean;

        // Owned, so the retry below can borrow the renderer mutably
        let compiles = self.compiles.clone();
        let accounting = self.material_cache_accounting.clone();
        let compile = (self.asynchronous_compile, self.shared_test_pipelines, &compiles, &accounting);
        let budget = self.memory_budget.bytes();

        // Budget eviction spares the active set but an allocation retry releases all cached inputs
        let tex = loop {
            let mut compositor = match self.take_retrying_compositor(device, compile) {
                Ok(compositor) => compositor,
                Err(error) => {
                    if !self.retry_compositor_build(&error, program, retry) {
                        return Err(error);
                    }

                    reuse = false;
                    continue;
                }
            };
            let set = self.sets.get(ts).ok_or("texture set does not exist")?;
            let old = set.tex.get(slot).ok_or("The GPU aux texture is missing.")?;
            self.composite_inputs_changed = true;
            compositor.memory_budget = budget;
            compositor.paint_word_limit = retry.as_ref().and_then(|retry| retry.word_limit);

            // A retry after running out of memory keeps no paint tiles
            if retry.is_some() {
                compositor.release_paint_tiles();
            }
            compositor.largest_paint_words = 0;
            compositor.make_room(ts);
            let result = crate::gpu_trace::scoped(device, "viewport GPU mask preview", || {
                compositor.prewarm_surface(device, queue, ts, program)?;
                let tex = if reuse {
                    old.clone()
                } else {
                    Tex::new(device, "tc_gpu_mask_preview", width, height, wgpu::TextureFormat::Rgba8Unorm, mip_count(width.max(height)))
                };
                compositor.compose((device, queue), program, (ts, set.size, shift, region.filter(|_| reuse)), &[&tex.texture], &mut submitted)?;
                compositor.make_room(ts);
                Ok::<_, String>(tex)
            });
            #[cfg(any(test, feature = "test-support"))]
            let result = match self.failing_gpu_attempts.checked_sub(1) {
                Some(left) => {
                    self.failing_gpu_attempts = left;
                    Err(crate::gpu_memory::out_of_memory_error("a test mask preview", "simulated"))
                }
                None => result,
            };
            compositor.paint_word_limit = None;
            let result = unsplittable_paint_is_out_of_memory(result, retry.as_ref());
            if retry.is_none()
                && let Some(next) = PaintRetry::after_oom(&result, program, compositor.largest_paint_words)
            {
                *retry = Some(next);
                self.invalidate_gpu_writes(ts, std::mem::take(&mut submitted), reuse.then_some(slot));
                compositor.release_all_inputs();
                self.compositor = Some(compositor);

                // The aux texture may hold a partial write: compose the whole preview into a new one
                reuse = false;
                continue;
            }

            match Self::keep_compositor_unless_gpu_failed(&mut self.compositor, compositor, result) {
                Ok(tex) => break tex,
                Err(error) => {
                    self.invalidate_gpu_writes(ts, submitted, reuse.then_some(slot));
                    return Err(error);
                }
            }
        };
        let set = &mut self.sets[ts];
        set.pending[slot] = None;
        set.failed[slot] = false;
        if reuse {
            let dirty = &mut set.mips_dirty[slot];
            if region.is_some() {
                if tex.mips > 1 {
                    dirty.merge(submitted);
                }
            } else {
                *dirty = MipsDirty::All;
            }
        } else {
            install(set, slot, tex, device, &self.set_bgl, &self.sampler);
        }
        self.content_rev += 1;
        Ok(())
    }

    /// Put the compositor back after a composite unless the device reported an error during it.
    /// A refusal (a layout for the CPU, a budget the program exceeds) leaves its caches valid, and
    /// every texture set shares them with their compiled pipelines; only a GPU error (out of
    /// memory, validation) may have left an invalid object in a cache, so only that resets it.
    fn keep_compositor_unless_gpu_failed<T>(
        slot: &mut Option<GpuCompositor>,
        compositor: GpuCompositor,
        result: Result<Result<T, String>, String>,
    ) -> Result<T, String> {
        match result {
            Ok(output) => {
                *slot = Some(compositor);
                output
            }
            Err(gpu_error) => Err(gpu_error),
        }
    }

    // A later submission can fail after an earlier window wrote the bound texture
    fn invalidate_gpu_writes(&mut self, ts: usize, submitted: MipsDirty, slots: impl IntoIterator<Item = usize>) {
        if submitted == MipsDirty::Clean {
            return;
        }

        let set = &mut self.sets[ts];
        let mut changed = false;
        for slot in slots {
            if set.tex[slot].mips > 1 {
                set.mips_dirty[slot].merge(submitted);
            }
            changed = true;
        }
        if changed {
            self.content_rev += 1;
        }
    }

    /// Present a bounded image of the entire material until the detailed tiles arrive.
    /// Retire old project textures even when the next project has the same dimensions.
    pub fn seed_display(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, size: (u32, u32), maps: &[(DisplayKind, Vec<u8>)]) {
        let Some(set) = self.sets.get(ts) else { return };
        let target = display_dims(set.size, set.shift);
        if size.0 == 0 || size.1 == 0 || size.0.max(size.1) > 256 || size.0 > target.0 || size.1 > target.1 {
            return;
        }

        if maps.is_empty() {
            // Clearing the scene must bind neutral placeholders even without an overview
            self.replace_display_seed(device, queue, ts, None);
            return;
        }

        for (kind, _) in maps {
            self.ensure_mip_pipeline(device, display_format(*kind));
        }
        let textures = checked(device, "material overview", || {
            DisplayKind::ALL
                .iter()
                .zip(&self.default_texels)
                .map(|(&kind, neutral)| {
                    let stride = kind.bytes_per_texel();
                    let pixels = maps
                        .iter()
                        .find(|(k, _)| *k == kind)
                        .map(|(_, v)| v.as_slice())
                        .filter(|v| v.len() == size.0 as usize * size.1 as usize * stride && !v.chunks_exact(stride).all(|p| p == neutral));
                    let (w, h) = if pixels.is_some() { size } else { (1, 1) };
                    let levels = if (w, h) == target { mip_count(w.max(h)) } else { 1 };
                    let tex = Tex::new(device, "tc_overview", w, h, display_format(kind), levels);
                    queue.write_texture(
                        tex.texture.as_image_copy(),
                        pixels.unwrap_or(neutral),
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * stride as u32), rows_per_image: None },
                        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    );
                    tex
                })
                .collect::<Vec<_>>()
        });
        self.replace_display_seed(device, queue, ts, Some(textures));
    }

    /// [`Self::seed_display`] for an overview made off the UI thread: only while no composite
    /// or display tile has written the set's textures since it was created (newer content wins)
    pub fn seed_display_unless_written(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, size: (u32, u32), maps: &[(DisplayKind, Vec<u8>)]) {
        if self.sets.get(ts).is_some_and(|set| !set.written) {
            self.seed_display(device, queue, ts, size, maps);
        }
    }

    fn replace_display_seed(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, textures: Option<Checked<Vec<Tex>>>) {
        let Some(set) = self.sets.get_mut(ts) else { return };
        let pending = match textures {
            Some(Checked::Later(textures, answer)) => Some(PendingDisplaySeed { textures, answer: std::sync::Mutex::new(answer), tiles: Default::default() }),
            Some(Checked::Done(Ok(textures))) => {
                set.pending_seed = None;
                install_display_seed(set, textures, device, &self.set_bgl, &self.sampler);
                self.content_rev += 1;
                return;
            }

            Some(Checked::Done(Err(_))) | None => None,
        };
        let neutral = DisplayKind::ALL
            .iter()
            .zip(&self.default_texels)
            .map(|(&kind, neutral)| neutral_tex(device, queue, (1, 1), display_format(kind), 1, neutral))
            .collect();
        install_display_seed(set, neutral, device, &self.set_bgl, &self.sampler);
        set.pending_seed = pending;
        self.content_rev += 1;
    }

    /// Upload one 64×64 tile of a display texture (bytes from `compose::tile_bytes`).
    #[allow(clippy::too_many_arguments)]
    pub fn upload_tile(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, texture_set: usize, kind: DisplayKind, tile_x: u32, tile_y: u32, bytes: &[u8]) {
        self.upload_display_tile(device, queue, texture_set, kind, tile_x, tile_y, bytes, 0);
    }

    /// Upload one viewport batch. Stationary views can keep their overview across partial
    /// batches. Camera changes, focused edits and a completed material can draw immediately.
    pub fn upload_display_tiles(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tiles: &[(usize, DisplayKind, u32, u32, Vec<u8>)],
        shift: u32,
        keep_overview: bool,
    ) {
        self.defer_temporal_samples(keep_overview);
        let before = self.content_rev;
        for (set, kind, x, y, bytes) in tiles {
            self.upload_display_tile(device, queue, *set, *kind, *x, *y, bytes, shift);
        }
        if keep_overview {
            // Four 1K display maps took four WebGL batches. Show intermediate detail on larger transfers
            const MAX_STAGED_TILE_WRITES: u64 = 1024;
            let first = self.staged_tile_revisions.as_ref().filter(|range| range.end == before).map_or(before, |range| range.start);
            self.staged_tile_revisions = (self.content_rev - first < MAX_STAGED_TILE_WRITES).then_some(first..self.content_rev);
        }
    }

    /// Upload a tile already sampled at the UI's display shift. The adapter's dimension
    /// limit may require another reduction for this particular set.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_display_tile(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture_set: usize,
        kind: DisplayKind,
        tile_x: u32,
        tile_y: u32,
        bytes: &[u8],
        source_shift: u32,
    ) {
        let Some(set) = self.sets.get_mut(texture_set) else { return };
        let Some(kind_index) = DisplayKind::ALL.iter().position(|k| *k == kind) else { return };
        let (Some(texture), Some(texel)) = (set.tex.get(kind_index), self.default_texels.get(kind_index)) else { return };
        let bytes_per_texel = kind.bytes_per_texel() as u32;

        // Reject overflowing coordinates before a GPU origin can wrap to another tile
        let (Some(x), Some(y)) = (tile_x.checked_mul(TILE), tile_y.checked_mul(TILE)) else { return };
        let shift = set.shift.min(TILE.ilog2());
        if source_shift > shift {
            return;
        }

        let source_side = TILE >> source_shift;
        let bytes_needed = (source_side * source_side * bytes_per_texel) as usize;
        if x >= set.size.0 || y >= set.size.1 || bytes.len() < bytes_needed {
            return;
        }

        if let Some(seed) = &mut set.pending_seed {
            // Only the latest detail for each target origin must survive the overview allocation
            let tile = seed.tiles.entry((kind, x >> set.shift, y >> set.shift)).or_insert_with(|| SeedTile {
                kind,
                x: tile_x,
                y: tile_y,
                bytes: Vec::new(),
                shift: source_shift,
            });
            tile.x = tile_x;
            tile.y = tile_y;
            tile.shift = source_shift;
            tile.bytes.clear();
            tile.bytes.extend_from_slice(&bytes[..bytes_needed]);
            return;
        }

        let display_size = display_dims(set.size, set.shift);
        let allocation_pending = set.pending.get(kind_index).is_some_and(Option::is_some);
        if !allocation_pending && (texture.texture.width() < display_size.0 || texture.texture.height() < display_size.1) {
            // A neutral tile can still replace non-neutral pixels from the overview
            let has_overview = texture.texture.width() > 1 || texture.texture.height() > 1 || set.retained_overview;
            if set.failed.get(kind_index).copied().unwrap_or(true) || (!has_overview && bytes.chunks_exact(texel.len()).all(|px| px == texel.as_slice())) {
                return;
            }

            let allocation_label = format!("texture set {} ({kind:?}, {}×{})", texture_set + 1, display_size.0, display_size.1);
            let full_texture = checked(device, &allocation_label, || {
                let format = display_format(kind);
                let mips = mip_count(display_size.0.max(display_size.1));
                if has_overview && let Some(pipe) = self.mip_pipelines.get(&format) {
                    let full = Tex::new(device, "tc_set", display_size.0, display_size.1, format, mips);
                    let dst = full.texture.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("tc_overview_enlarge"),
                        layout: &self.mip_bgl,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&texture.view) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        ],
                    });
                    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                    mip_pass(&mut encoder, "tc_overview_enlarge", &dst, pipe, &group, &[]);
                    queue.submit([encoder.finish()]);
                    full
                } else {
                    neutral_tex(device, queue, display_size, format, mips, texel)
                }
            });
            if !grow(set, texture_set, kind_index, full_texture, (device, &self.set_bgl, &self.sampler), &mut self.memory_failures) {
                return;
            }
        }

        // Keep pending texture writes inside their allocation error scopes
        let pending = set.pending.get(kind_index).and_then(Option::as_ref).map(|p| &p.tex);
        let Some(texture) = pending.or(set.tex.get(kind_index)) else { return };
        let out_of_memory_scope = pending.is_some().then(|| device.push_error_scope(wgpu::ErrorFilter::OutOfMemory));
        let validation_scope = pending.is_some().then(|| device.push_error_scope(wgpu::ErrorFilter::Validation));

        // Downscaled sets take every `step`-th texel of the tile
        let (step, tile_extent) = (1usize << (shift - source_shift), TILE >> shift);
        let downscaled_bytes: Vec<u8>;
        let upload_bytes = if step == 1 {
            bytes
        } else {
            let texel = |row: usize, column: usize| {
                bytes.get((row * source_side as usize + column) * bytes_per_texel as usize..).unwrap_or_default().iter().take(bytes_per_texel as usize)
            };
            downscaled_bytes =
                (0..tile_extent as usize).flat_map(|row| (0..tile_extent as usize).flat_map(move |column| texel(row * step, column * step))).copied().collect();
            &downscaled_bytes
        };
        let (origin_x, origin_y) = (x >> set.shift, y >> set.shift);
        let (w, h) = (tile_extent.min(display_size.0.saturating_sub(origin_x)), tile_extent.min(display_size.1.saturating_sub(origin_y)));
        if w == 0 || h == 0 {
            return;
        }

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: origin_x, y: origin_y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            upload_bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(tile_extent * bytes_per_texel), rows_per_image: Some(tile_extent) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );

        // Drop the innermost error scope first
        drop(validation_scope);
        drop(out_of_memory_scope);
        self.content_rev += 1;
        set.written = true;
        set.neutral_material = false;
        set.retained_overview = false;

        // The seam occlusion output describes a GPU composite this tile replaces
        set.seam_occlusion = None;
        if let Some(d) = set.mips_dirty.get_mut(kind_index) {
            d.include(CompositeRegion { min: [origin_x, origin_y], max: [origin_x + w, origin_y + h] });
        }
    }

    /// Release uploaded Quick Mask coverage when the overlay is no longer using the GPU.
    pub fn release_quick_mask_inputs(&mut self) {
        if let Some(quick_mask) = &mut self.quick_mask {
            quick_mask.clear_coverage();
        }
    }

    /// Draw the red Quick Mask overlay from the material texture already on the device.
    pub fn draw_quick_mask(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, overlay: &QuickMaskOverlay) -> Result<(), String> {
        let set = self.sets.get(ts).ok_or("texture set does not exist")?;
        let matches_set = |mask: &texturecraft_texel::TileImage| (mask.width(), mask.height()) == set.size && mask.comps() == 1;
        if !matches_set(&overlay.mask)
            || overlay.stroke.as_ref().is_some_and(|(alpha, ..)| match alpha {
                QuickMaskAlpha::Gpu(view) => {
                    let texture = view.texture();
                    (texture.width(), texture.height()) != set.size || texture.format() != wgpu::TextureFormat::R16Uint
                }
                QuickMaskAlpha::Cpu(mask) => !matches_set(mask),
            })
        {
            return Err("The Quick Mask coverage does not match the texture set.".into());
        }

        let extent = aux_extent(set.size, set.shift);
        let slot = DisplayKind::ALL.len();
        let mut retried = false;

        // Release coverage and compositor inputs before retrying the GPU allocation
        let (gpu, tex, reused) = loop {
            let set = self.sets.get(ts).ok_or("texture set does not exist")?;
            let old = set.tex.get(slot).ok_or("The GPU aux texture is missing.")?;
            let reused = (old.texture.width(), old.texture.height()) == extent;
            let result = crate::gpu_trace::scoped(device, "GPU Quick Mask overlay", || {
                let mut gpu = self.quick_mask.take().unwrap_or_else(|| QuickMaskGpu::new(device));
                let aux = if reused {
                    old.clone()
                } else {
                    Tex::new(device, "tc_quick_mask", extent.0, extent.1, wgpu::TextureFormat::Rgba8Unorm, mip_count(extent.0.max(extent.1)))
                };
                let view = aux.texture.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
                let bindings = gpu.bindings((device, queue), ts, extent, &set.tex[DisplayKind::BaseColor as usize].view, overlay);
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_quick_mask") });
                fullscreen(&mut encoder, "tc_quick_mask", &view, CLEAR, &gpu.pipeline, &bindings);
                queue.submit([encoder.finish()]);
                (gpu, aux)
            });
            #[cfg(any(test, feature = "test-support"))]
            let result = match self.failing_gpu_attempts.checked_sub(1) {
                Some(left) => {
                    self.failing_gpu_attempts = left;
                    Err(crate::gpu_memory::out_of_memory_error("a test Quick Mask overlay", "simulated"))
                }
                None => result,
            };
            match result {
                Ok((gpu, tex)) => break (gpu, tex, reused),
                Err(error) if crate::gpu_memory::is_out_of_memory(&error) && !retried => {
                    self.quick_mask = None;
                    self.release_all_composite_inputs();
                    retried = true;
                }
                Err(error) => return Err(error),
            }
        };
        self.quick_mask = Some(gpu);
        let set = &mut self.sets[ts];
        set.pending[slot] = None;
        set.failed[slot] = false;
        if reused {
            set.mips_dirty[slot] = MipsDirty::All;
        } else {
            install(set, slot, tex, device, &self.set_bgl, &self.sampler);
        }
        self.content_rev += 1;
        Ok(())
    }

    /// Draw `source` into the aux texture of set `ts` at its [`aux_extent`] on the GPU: the
    /// mesh-map, image and ID-mask views where layers composite on the GPU. Running out of GPU
    /// memory frees the uploaded view sources and the compositor's cached inputs and tries once
    /// more; another failure is returned.
    pub fn draw_aux_view(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize, source: &AuxSource) -> Result<(), String> {
        let set = self.sets.get(ts).ok_or("texture set does not exist")?;
        let (extent, working) = (aux_extent(set.size, set.shift), set.size);
        let slot = DisplayKind::ALL.len();
        let mut retried = false;
        let tex = loop {
            let set = self.sets.get(ts).ok_or("texture set does not exist")?;
            let old = set.tex.get(slot).ok_or("The GPU aux texture is missing.")?;

            // The pass overwrites every texel, so even the retry draws into the installed texture
            let reuse = (old.texture.width(), old.texture.height()) == extent;
            let mut gpu = self.aux_view.take().unwrap_or_else(|| AuxViewGpu::new(device));
            let result = crate::gpu_trace::scoped(device, "GPU aux view", || {
                let aux = if reuse {
                    old.clone()
                } else {
                    Tex::new(device, "tc_aux_view", extent.0, extent.1, wgpu::TextureFormat::Rgba8Unorm, mip_count(extent.0.max(extent.1)))
                };
                let view = aux.texture.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_aux_view") });
                match (source, gpu.bindings((device, queue), source, extent, working)) {
                    (_, Some(bindings)) => fullscreen(&mut encoder, "tc_aux_view", &view, CLEAR, &gpu.pipeline, &bindings),
                    (AuxSource::Fill(rgba), None) => {
                        let channel = |k: usize| f64::from(rgba[k]) / 255.0;
                        let color = wgpu::Color { r: channel(0), g: channel(1), b: channel(2), a: channel(3) };
                        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("tc_aux_view_fill"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &view,
                                resolve_target: None,
                                depth_slice: None,
                                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(color), store: wgpu::StoreOp::Store },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                    }
                    (_, None) => {}
                }
                queue.submit([encoder.finish()]);
                aux
            });
            #[cfg(any(test, feature = "test-support"))]
            let result = match self.failing_gpu_attempts.checked_sub(1) {
                Some(left) => {
                    self.failing_gpu_attempts = left;
                    Err(crate::gpu_memory::out_of_memory_error("a test aux view", "simulated"))
                }
                None => result,
            };
            match result {
                Ok(tex) => {
                    self.aux_view = Some(gpu);
                    break (tex, reuse);
                }
                Err(error) if crate::gpu_memory::is_out_of_memory(&error) && !retried => {
                    gpu.release_sources();
                    self.aux_view = Some(gpu);
                    self.release_all_composite_inputs();
                    retried = true;
                }

                // The caller reports the error; no CPU view replaces it
                Err(error) => {
                    gpu.release_sources();
                    self.aux_view = Some(gpu);
                    return Err(error);
                }
            }
        };
        let (tex, reused) = tex;
        let set = &mut self.sets[ts];
        set.pending[slot] = None;
        set.failed[slot] = false;
        if reused {
            set.mips_dirty[slot] = MipsDirty::All;
        } else {
            install(set, slot, tex, device, &self.set_bgl, &self.sampler);
        }
        self.content_rev += 1;
        Ok(())
    }

    /// Tests: whether the GPU brush keeps surface covers
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn has_brush_covers(&self) -> bool {
        self.brush.as_ref().is_some_and(crate::gpu_brush::BrushPipeline::has_covers)
    }

    /// Tests: whether the GPU brush keeps its mesh (BVH) buffers
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn has_brush_rays(&self) -> bool {
        self.brush.as_ref().is_some_and(crate::gpu_brush::BrushPipeline::has_rays)
    }

    /// Tests: the side of the library alpha the GPU brush generated last
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn library_tip_side(&self) -> Option<u32> {
        self.brush.as_ref().and_then(crate::gpu_brush::BrushPipeline::library_tip_side)
    }

    /// Tests: make the next `attempts` composites, mask previews, aux views or GPU brush starts
    /// run out of GPU memory (two outlast the one retry)
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_gpu_attempts(&mut self, attempts: u32) {
        self.failing_gpu_attempts = attempts;
    }

    /// Tests: make the next `builds` compositor builds of a composite or mask preview run out of GPU
    /// memory (two outlast the one retry)
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_compositor_builds(&mut self, builds: u32) {
        self.failing_compositor_builds = builds;
    }

    /// Drop the view sources [`Renderer::draw_aux_view`] uploaded (the aux view is no longer shown).
    pub fn release_aux_view_sources(&mut self) {
        if let Some(gpu) = &mut self.aux_view {
            gpu.release_sources();
        }
    }

    /// Upload the aux (mesh map / mask / debug) texture of a set produced on the CPU: RGBA8 at
    /// its [`aux_extent`]. The first upload allocates it.
    pub fn upload_aux(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, texture_set: usize, extent: (u32, u32), rgba: &[u8]) {
        let Some(set) = self.sets.get_mut(texture_set) else { return };
        let aux_index = set.tex.len().saturating_sub(1);
        let Some(texture) = set.tex.last() else { return };
        let (width, height) = extent;
        let known = extent == aux_extent(set.size, set.shift);
        if !known || rgba.len() < (width as usize) * (height as usize) * 4 {
            return;
        }

        // Retire pending mesh-map allocations when a mask takes the slot at another extent
        let pending_extent = set.pending.get(aux_index).and_then(Option::as_ref).map(|p| (p.tex.texture.width(), p.tex.texture.height()));
        if pending_extent.is_some_and(|pending| pending != extent) {
            set.pending[aux_index] = None;
        }
        let allocation_pending = set.pending.get(aux_index).is_some_and(Option::is_some);
        if !allocation_pending && (texture.texture.width(), texture.texture.height()) != extent {
            if set.failed.get(aux_index).copied().unwrap_or(true) {
                return;
            }

            let allocation_label = format!("texture set {} (mesh map view, {width}×{height})", texture_set + 1);
            let full_texture = checked(device, &allocation_label, || {
                neutral_tex(device, queue, extent, wgpu::TextureFormat::Rgba8Unorm, mip_count(width.max(height)), &AUX_NEUTRAL)
            });
            if !grow(set, texture_set, aux_index, full_texture, (device, &self.set_bgl, &self.sampler), &mut self.memory_failures) {
                return;
            }
        }

        let pending = set.pending.get(aux_index).and_then(Option::as_ref).map(|p| &p.tex);
        let Some(texture) = pending.or(set.tex.last()) else { return };
        let (w, h) = (texture.texture.width(), texture.texture.height());
        let out_of_memory_scope = pending.is_some().then(|| device.push_error_scope(wgpu::ErrorFilter::OutOfMemory));
        let validation_scope = pending.is_some().then(|| device.push_error_scope(wgpu::ErrorFilter::Validation));
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        drop(validation_scope);
        drop(out_of_memory_scope);
        self.content_rev += 1;
        if let Some(d) = set.mips_dirty.last_mut() {
            *d = MipsDirty::All;
        }
    }

    /// Texture sets whose display textures could not be allocated since the last call (out of
    /// GPU memory: they show neutral values where they could not be allocated).
    pub fn take_memory_failures(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.memory_failures)
    }

    /// Whether a texture still waits for WebGPU's verdict: keep drawing frames until
    /// [`Renderer::prepare`] can apply the result.
    pub fn awaiting_gpu(&self) -> bool {
        self.sets.iter().any(|s| s.pending_seed.is_some() || s.pending.iter().any(Option::is_some))
    }

    /// Install the pending full-size textures WebGPU accepted; drop the ones it rejected (their
    /// placeholder stays and the failure is reported).
    fn resolve_pending(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        for ts in 0..self.sets.len() {
            self.resolve_display_seed(device, queue, ts);
            let set = &mut self.sets[ts];
            for slot in 0..set.pending.len() {
                let poll = |p: &PendingTex| p.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).try_recv();
                let verdict = match set.pending.get(slot).and_then(Option::as_ref).map(poll) {
                    None | Some(Err(std::sync::mpsc::TryRecvError::Empty)) => continue,
                    Some(Ok(v)) => v,
                    Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => Some(format!("texture set {}: the GPU never answered", ts + 1)),
                };
                let Some(p) = set.pending.get_mut(slot).and_then(Option::take) else { continue };
                match verdict {
                    None => {
                        install(set, slot, p.tex, device, &self.set_bgl, &self.sampler);
                        self.content_rev += 1;
                    }
                    Some(e) => {
                        if let Some(f) = set.failed.get_mut(slot) {
                            *f = true;
                        }
                        memory_failed(&mut self.memory_failures, ts, &e);
                    }
                }
            }
        }
    }

    fn resolve_display_seed(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ts: usize) {
        let set = &mut self.sets[ts];
        let Some(seed) = set.pending_seed.as_ref() else { return };
        let verdict = seed.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).try_recv();
        if matches!(verdict, Err(std::sync::mpsc::TryRecvError::Empty)) {
            return;
        }

        let Some(seed) = set.pending_seed.take() else { return };
        if matches!(verdict, Ok(None)) {
            install_display_seed(set, seed.textures, device, &self.set_bgl, &self.sampler);
            self.content_rev += 1;
        }

        // Replay the details even when the overview is rejected
        for tile in seed.tiles.into_values() {
            self.upload_display_tile(device, queue, ts, tile.kind, tile.x, tile.y, &tile.bytes, tile.shift);
        }
    }

    /// The display size of texture set `ts`: its size halved by its display shift
    pub fn display_extent(&self, ts: usize) -> Option<(u32, u32)> {
        self.sets.get(ts).map(|set| display_dims(set.size, set.shift))
    }

    /// Width and height of the aux texture of a set ((1, 1) until a mesh map or mask was shown).
    pub fn aux_extent(&self, ts: usize) -> Option<(u32, u32)> {
        self.aux_texture(ts).map(|texture| (texture.width(), texture.height()))
    }

    pub fn aux_texture(&self, ts: usize) -> Option<&wgpu::Texture> {
        self.sets.get(ts).and_then(|s| s.tex.last()).map(|t| &t.texture)
    }

    fn generate_mips(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        for set_index in 0..self.sets.len() {
            for texture_index in 0..self.sets[set_index].tex.len() {
                let dirty = self.sets[set_index].mips_dirty.get(texture_index).copied().unwrap_or(MipsDirty::Clean);
                if dirty == MipsDirty::Clean {
                    continue;
                }

                let format = self.sets[set_index].tex[texture_index].format;
                self.ensure_mip_pipeline(device, format);
                let Some(pipeline) = self.mip_pipelines.get(&format) else { continue };
                let texture = &self.sets[set_index].tex[texture_index];

                let mut dirty = dirty;
                for level in 1..texture.mips {
                    dirty = dirty.next_level((texture.texture.width() >> level).max(1), (texture.texture.height() >> level).max(1));

                    let src =
                        texture.texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: level - 1, mip_level_count: Some(1), ..Default::default() });
                    let dst =
                        texture.texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: level, mip_level_count: Some(1), ..Default::default() });
                    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("tc_mip"),
                        layout: &self.mip_bgl,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        ],
                    });
                    mip_pass(encoder, "tc_mip", &dst, pipeline, &bind_group, dirty.regions());
                }

                if let Some(d) = self.sets[set_index].mips_dirty.get_mut(texture_index) {
                    *d = MipsDirty::Clean;
                }
            }
        }
    }

    /// The pipeline that downsamples one mip level of `format` into the next.
    fn ensure_mip_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if !self.mip_pipelines.contains_key(&format) {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("tc_mip"),
                bind_group_layouts: &[Some(&self.mip_bgl)],
                immediate_size: 0,
            });
            let p = pipeline(device, "tc_mip", &layout, &self.util_module, "vs_full", &[], Some(("fs_mip", format, None)), 1, None);
            self.mip_pipelines.insert(format, p);
        }
    }

    /// The refraction source of a view of `size`: the scene without transmissive surfaces, with
    /// a short mip chain (rough glass reads blurrier levels).
    fn create_behind(&self, device: &wgpu::Device, size: [u32; 2]) -> Behind {
        let levels = mip_count(size[0].max(size[1])).min(BEHIND_LEVELS);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("tc_behind"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.hdr_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let level = |l: u32| texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: l, mip_level_count: Some(1), ..Default::default() });
        let mip_bg = |src: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tc_behind_mip"),
                layout: &self.mip_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            })
        };
        let mips = (1..levels).map(|l| (level(l), mip_bg(&level(l - 1)))).collect();
        let all = texture.create_view(&Default::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_refr"),
            layout: &self.refr_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&all) }],
        });
        Behind { level0: level(0), bg, mips }
    }

    /// Effect bind group (`fx_bgl`): source texture, the post uniform, up to three extra
    /// textures (`fx_a`, `fx_b`, `fx_c`; missing ones read black).
    fn fx_bind_group(&self, device: &wgpu::Device, src: &wgpu::TextureView, extra: &[&wgpu::TextureView], post: &wgpu::Buffer) -> wgpu::BindGroup {
        let tex = |i: usize| wgpu::BindingResource::TextureView(extra.get(i).copied().unwrap_or(&self.black));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_fx"),
            layout: &self.fx_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: post.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: tex(0) },
                wgpu::BindGroupEntry { binding: 5, resource: tex(1) },
                wgpu::BindGroupEntry { binding: 6, resource: tex(2) },
            ],
        })
    }

    fn create_targets(&self, device: &wgpu::Device, size: [u32; 2]) -> ViewTargets {
        let hdr = target_view(device, "tc_hdr", size, self.hdr_format, 1);
        let accum = target_view(device, "tc_accum", size, self.hdr_format, 1);
        let accum_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_accum"),
            layout: &self.mip_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&hdr) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC;
        let resolve = texture(device, "tc_resolve", size, COLOR_FORMAT, 1, usage);
        let resolve_view = resolve.create_view(&Default::default());
        let uniform = |label: &str, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let post_buf = uniform("tc_post", std::mem::size_of::<PostRaw>());
        let blit_buf = uniform("tc_blit", std::mem::size_of::<BlitRaw>());
        let blit_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tc_blit"),
            layout: &self.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&resolve_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: blit_buf.as_entire_binding() },
            ],
        });
        ViewTargets {
            size,
            msaa: target_view(device, "tc_msaa", size, self.hdr_format, MSAA),
            depth: target_view(device, "tc_depth", size, DEPTH_FORMAT, MSAA),
            post_bg: self.fx_bind_group(device, &accum, &[], &post_buf),
            hdr,
            accum,
            accum_bg,
            history: None,
            set_heights: Vec::new(),
            samples: 0,
            resolve,
            resolve_view,
            globals: uniform("tc_globals", std::mem::size_of::<GlobalsRaw>()),
            globals_bg: None,
            post_buf,
            bloom: None,
            fx: None,
            behind: None,
            blit_buf,
            blit_bg,
            overlay: None,
            overlay_vertices: 0,
            ready: false,
        }
    }

    /// The bloom pyramid of `v`, and the post bind group that reads it.
    fn create_bloom(&self, device: &wgpu::Device, v: &ViewTargets) -> (Bloom, wgpu::BindGroup) {
        let levels: Vec<wgpu::TextureView> =
            (1..=BLOOM_LEVELS).map(|i| target_view(device, "tc_bloom", [(v.size[0] >> i).max(1), (v.size[1] >> i).max(1)], self.hdr_format, 1)).collect();
        let fx = |src: &wgpu::TextureView| self.fx_bind_group(device, src, &[], &v.post_buf);
        let down = std::iter::once(&v.accum).chain(&levels).take(levels.len()).map(fx).collect();
        let up = levels.iter().skip(1).map(fx).collect();
        let post_bg = self.fx_bind_group(device, &v.accum, &levels.iter().take(1).collect::<Vec<_>>(), &v.post_buf);
        (Bloom { levels, down, up }, post_bg)
    }

    fn create_fx(&self, device: &wgpu::Device, size: [u32; 2]) -> Fx {
        let full = |label| target_view(device, label, size, self.hdr_format, 1);
        let half_size = [(size[0] / 2).max(1), (size[1] / 2).max(1)];
        Fx {
            gbuf: full("tc_gbuf"),
            gbuf_depth: target_view(device, "tc_gbuf_depth", size, DEPTH_FORMAT, 1),
            a: full("tc_fx_a"),
            b: full("tc_fx_b"),
            half: target_view(device, "tc_dof_half", half_size, self.hdr_format, 1),
            near: target_view(device, "tc_dof_near", half_size, self.hdr_format, 1),
        }
    }

    fn targets(&mut self, device: &wgpu::Device, id: u64, size: [u32; 2], bloom: bool, fx: bool, refraction: bool) -> Option<&mut ViewTargets> {
        let side = device.limits().max_texture_dimension_2d;
        let size = [size[0].clamp(1, side), size[1].clamp(1, side)];
        if self.views.get(&id).is_none_or(|targets| targets.size != size) {
            let targets = self.create_targets(device, size);
            self.views.insert(id, targets);
        }
        if refraction && self.views.get(&id).is_some_and(|targets| targets.behind.is_none()) {
            self.ensure_mip_pipeline(device, self.hdr_format);
            let behind = self.create_behind(device, size);
            self.views.get_mut(&id)?.behind = Some(behind);
        }
        if fx && self.views.get(&id).is_some_and(|targets| targets.fx.is_none()) {
            let effects = self.create_fx(device, size);
            self.views.get_mut(&id)?.fx = Some(effects);
        }
        if bloom
            && let Some(targets) = self.views.get(&id)
            && targets.bloom.is_none()
        {
            let (bloom_targets, post_bg) = self.create_bloom(device, targets);
            let targets = self.views.get_mut(&id)?;
            targets.bloom = Some(bloom_targets);
            targets.post_bg = post_bg;
        }
        let (env_view, shadow_view) = (&self.env.view, &self.shadow.view);
        let (bgl, env_sampler, shadow_sampler) = (&self.globals_bgl, &self.env_sampler, &self.shadow_sampler);
        let targets = self.views.get_mut(&id)?;
        if targets.globals_bg.is_none() {
            targets.globals_bg = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("tc_globals"),
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: targets.globals.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(env_view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(env_sampler) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(shadow_view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(shadow_sampler) },
                ],
            }));
        }
        Some(targets)
    }

    /// Index ranges of `ranges` (first, count, material) whose texture set is visible (and is
    /// `only`, when given), with that set.
    fn drawable<'a>(
        &'a self,
        ranges: &'a [(u32, u32, usize)],
        visible: &'a [bool],
        only: Option<usize>,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, usize, &'a SetGpu)> + 'a {
        drawable_ranges(ranges, &self.material_sets, visible, only).filter_map(|(range, texture_set)| Some((range, texture_set, self.sets.get(texture_set)?)))
    }

    /// Keep the key-light shadow map current; returns its view-projection. `light` points to
    /// the light (world space), `disp` is the shadow pass's displacement (see shadow.wgsl).
    /// Re-renders only when the mesh, light, displacement or visible sets changed (and, when it
    /// displaces, the set textures).
    /// shortcut: casters are fully opaque (the dithered opacity cut-out is ignored) and the map is
    /// one shared buffer, so two 3D views with different lights in one frame would share the last
    /// light; upgrade to a per-view map if split 3D views get their own lights.
    #[allow(clippy::too_many_arguments)]
    fn update_shadow(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        light: Vec3,
        disp: [f32; 4],
        visible: &[bool],
        size: u32,
    ) -> Option<Mat4> {
        let l = light.try_normalize()?;
        let (id, center, radius) = self.mesh.as_ref().map(|m| (m.id, m.center, m.radius))?;
        if self.shadow.size != size {
            self.shadow.view = shadow_view(device, size);
            self.shadow.size = size;
            self.shadow.key = None;
            for v in self.views.values_mut() {
                v.globals_bg = None;
            }
        }
        let displacing = disp[0] > 0.5;
        let key = (id, l.to_array().map(f32::to_bits), disp.map(f32::to_bits), if displacing { self.content_rev } else { 0 });
        if self.shadow.key == Some(key) && self.shadow.visible == visible {
            return Some(self.shadow.vp);
        }

        // An orthographic light frustum around the mesh's bounding sphere.
        let up = if l.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
        let vp = Mat4::orthographic_rh(-radius, radius, -radius, radius, radius * 0.5, radius * 3.5) * Mat4::look_at_rh(center + l * radius * 2.0, center, up);
        let mut raw = [[0.0f32; 4]; 5];
        raw[..4].copy_from_slice(&vp.to_cols_array_2d());
        raw[4] = disp;
        queue.write_buffer(&self.shadow.buf, 0, bytemuck::bytes_of(&raw));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tc_shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadow.view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.shadow_pipeline);
        pass.set_bind_group(0, &self.shadow.bg, &[]);
        if let Some(m) = &self.mesh {
            let geo = m.dense.as_ref().filter(|_| displacing).unwrap_or(&m.geo);
            pass.set_vertex_buffer(0, geo.vb.slice(..));
            pass.set_index_buffer(geo.ib.slice(..), wgpu::IndexFormat::Uint32);
            for (range, _, set) in self.drawable(&geo.draws, visible, None) {
                pass.set_bind_group(1, &set.bind_group, &[]);
                pass.draw_indexed(range, 0, 0..1);
            }
        }
        drop(pass);
        self.shadow.key = Some(key);
        self.shadow.visible = visible.to_vec();
        self.shadow.vp = vp;
        Some(vp)
    }

    /// Keep drawing new content and camera changes, but reuse an unchanged view while its
    /// temporary material overview is being replaced. Accumulation resumes from its last sample.
    pub fn defer_temporal_samples(&mut self, defer: bool) {
        self.defer_temporal_samples = defer;
        if !defer {
            self.staged_tile_revisions = None;
        }
    }

    /// Whether view `id` is still accumulating anti-aliasing samples: the shell should draw it
    /// again even though nothing changed.
    pub fn accumulating(&self, id: u64) -> bool {
        self.views.get(&id).is_some_and(|v| v.history.as_ref().is_some_and(|(f, _)| f.shade.taa && f.kind == ViewKind::Scene) && v.samples + 1 < TAA_SAMPLES)
    }

    /// Record a viewport update. The caller must submit this encoder before reusing the view.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, frame: &Frame) {
        self.prepare_frame(device, queue, frame, &[], || encoder);
    }

    /// Submit offscreen work independently of presentation. A failed swapchain acquisition can
    /// discard the UI encoder after prepare. The next frame can still reuse this view and its mips.
    /// The result classifies the view's work for performance diagnostics.
    pub fn submit_view(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &Frame) -> ViewDraw {
        self.submit_view_with_heights(device, queue, frame, &[])
    }

    /// Submit a view with height settings in texture-set order for 3D draws.
    /// A set without an entry uses the frame's shade settings.
    pub fn submit_view_with_heights(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &Frame, set_heights: &[ViewportHeight]) -> ViewDraw {
        let mut encoder = None;
        let slot = &mut encoder;
        let draw = self.prepare_frame(device, queue, frame, set_heights, move || {
            slot.insert(device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_view") }))
        });
        if let Some(encoder) = encoder {
            queue.submit([encoder.finish()]);
        }
        draw
    }

    fn bind_viewport_heights(&mut self, device: &wgpu::Device, set_heights: &[ViewportHeight], fallback: ViewportHeight) {
        let cached_shadow_displaces = self.shadow.key.is_some_and(|(_, _, displacement, _)| f32::from_bits(displacement[0]) > 0.5);
        for (index, set) in self.sets.iter_mut().enumerate() {
            let height = set_heights.get(index).copied().unwrap_or(fallback);
            if set.height == height {
                continue;
            }

            if cached_shadow_displaces && set.height.strength != height.strength {
                self.shadow.key = None;
            }

            // Recorded draws can still reference the old uniform
            set.height = height;
            set.height_uniform = height.uniform(device);
            set.bind_group = set_bind_group(device, &self.set_bgl, &self.sampler, &set.tex, &set.height_uniform);
        }
    }

    fn prepare_frame<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &Frame,
        set_heights: &[ViewportHeight],
        encoder: impl FnOnce() -> &'a mut wgpu::CommandEncoder,
    ) -> ViewDraw {
        self.resolve_pending(device, queue);
        let rev = self.content_rev;
        let scene = frame.kind == ViewKind::Scene;
        let set_heights = if scene { set_heights } else { &[] };
        let taa = frame.shade.taa && scene;

        let staged = self.staged_tile_revisions.as_ref().filter(|range| range.end == rev);
        let previous = self.views.get(&frame.view_id).and_then(|view| {
            let (previous_frame, revision) = view.history.as_ref()?;
            let reusable = *revision == rev || staged.is_some_and(|range| range.contains(revision));
            let matches = reusable && previous_frame == frame && view.set_heights.as_slice() == set_heights;
            Some((*revision, view.samples, matches))
        });
        let changed_view = previous.is_some_and(|(revision, _, matches)| revision == rev && !matches);
        let history = previous.and_then(|(revision, samples, matches)| matches.then_some((revision, samples)));
        let (sample, draw) = match history {
            Some((revision, _)) if revision != rev => return ViewDraw::Reused,
            Some((_, samples)) => {
                let sample = (!self.defer_temporal_samples && taa && samples + 1 < TAA_SAMPLES).then_some(samples + 1);
                let draw = if sample.is_some() {
                    ViewDraw::Accumulating
                } else if taa {
                    ViewDraw::Reused
                } else {
                    ViewDraw::Unchanged
                };
                (sample, draw)
            }
            None => (Some(0), if changed_view { ViewDraw::ChangedView } else { ViewDraw::ChangedContent }),
        };
        if sample.is_none() && self.sets.iter().all(|set| set.mips_dirty.iter().all(|dirty| *dirty == MipsDirty::Clean)) {
            return draw;
        }

        let encoder = encoder();
        self.generate_mips(device, encoder);
        let Some(sample) = sample else { return draw };

        let s = &frame.shade;
        if scene {
            self.bind_viewport_heights(device, set_heights, ViewportHeight::from_shade(s));
        }

        let aspect = frame.size[0].max(1) as f32 / frame.size[1].max(1) as f32;
        let mut vp = frame.camera.view_proj(aspect);
        if sample > 0 {
            // Sub-pixel jitter averages into a box filter
            let (jx, jy) = (halton(sample, 2) - 0.5, halton(sample, 3) - 0.5);
            vp = Mat4::from_translation(Vec3::new(2.0 * jx / frame.size[0].max(1) as f32, 2.0 * jy / frame.size[1].max(1) as f32, 0.0)) * vp;
        }
        let (uv_view, uv_xform, uv_rotation) = match frame.kind {
            ViewKind::Scene => (0.0, [1.0, 1.0, 0.0, 0.0], [1.0, 0.0, 1.0, 0.0]),
            ViewKind::Uv { ts, zoom, pan, rotation } => {
                let [sx, sy] = uv_view_scale(aspect, zoom, self.sets.get(ts).map_or((1, 1), |s| s.size));
                let (sin, cos) = rotation.sin_cos();
                (1.0, [sx, sy, pan[0], pan[1]], [cos, sin, aspect, 0.0])
            }
        };

        // Only a lit channel uses material lighting and post effects in a data view
        let solo_lit = s.solo_lit && s.view_mode == 1 && s.channel <= SOLO_LIT_LAST_CHANNEL && uv_view < 0.5;
        let data = uv_view > 0.5 || (s.view_mode != 0 && !solo_lit);
        let fx = |v: f32| if s.post_effects && !data { v.clamp(0.0, 1.0) } else { 0.0 };
        let bloom = fx(s.bloom) > 0.0;

        // Turn the key light with the environment, which follows the camera's turn about the vertical axis when aligned to it
        let env_radians = s.env_rotation_deg.to_radians() + if s.env_camera { camera_yaw(&frame.camera) } else { 0.0 };
        let (sin, cos) = env_radians.sin_cos();
        let [lx, ly, lz, lw] = s.light;
        let light = Vec3::new(cos * lx + sin * lz, ly, cos * lz - sin * lx);
        let displace = s.displacement && frame.kind == ViewKind::Scene;
        if displace {
            self.ensure_dense(device, queue);
        }
        let disp = match self.mesh.as_ref().filter(|_| displace) {
            // A unit height across 1/16 of UV space tilts 45°; use the mip nearest vertex spacing
            Some(m) => [1.0, m.world_per_uv / 16.0, 1.0 / (m.dense.as_ref().unwrap_or(&m.geo).triangles.max(1) as f32 * 0.5).sqrt(), 0.0],
            None => [0.0; 4],
        };
        let shadow_vp =
            if !data && s.shadows && lw > 0.0 { self.update_shadow(device, queue, encoder, light, disp, &frame.visible, s.shadow_size) } else { None };
        let radius = self.mesh.as_ref().map_or(1.0, |m| m.radius);

        // Perspective background rays prevent flat color in orthographic views
        let bg_vp = OrbitCamera { ortho: false, ..frame.camera }.view_proj(aspect);
        let e = frame.camera.eye();

        // Scene effects need float targets for depths and signed light
        let scene_fx = !data && frame.kind == ViewKind::Scene && self.hdr_format == HDR_FORMAT && self.mesh.is_some();
        let dof = s.dof.filter(|_| scene_fx);
        let sss = s.sss_blur.filter(|m| scene_fx && m.iter().any(|v| *v > 0.0));
        let fx_on = dof.is_some() || sss.is_some();
        let refraction = s.refraction && !data && frame.kind == ViewKind::Scene && self.mesh.is_some();
        let cam = &frame.camera;

        // Match the camera projection and keep the focal scale finite near the eye
        const MIN_DEPTH: f32 = 1e-6;
        const MIN_FOV_DEGREES: f32 = 5.0;
        const MAX_FOV_DEGREES: f32 = 150.0;

        let half_fov_tangent = (cam.fov.clamp(MIN_FOV_DEGREES, MAX_FOV_DEGREES).to_radians() * 0.5).tan();
        let height = frame.size[1].max(1) as f32;

        // Perspective pixels per world unit vary with depth
        let projection_scale = if cam.ortho { height / (2.0 * cam.distance.max(MIN_DEPTH) * half_fov_tangent) } else { height / (2.0 * half_fov_tangent) };
        let pixels_per_world_unit = |z: f32| if cam.ortho { projection_scale } else { projection_scale / z.max(MIN_DEPTH) };
        let dof_c = dof.map_or([0.0; 4], |[focus, aperture]| {
            let focus_distance = if focus > 0.0 { focus } else { cam.distance };
            [aperture.max(0.0) * radius * pixels_per_world_unit(focus_distance), focus_distance, MAX_COC * height, sample as f32]
        });
        let sss_d = sss.map_or([0.0; 4], |m| [m[0] * radius, m[1] * radius, m[2] * radius, projection_scale]);

        let fwd = cam.forward();
        let raw = GlobalsRaw {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: bg_vp.inverse().to_cols_array_2d(),
            eye: [e.x, e.y, e.z, 0.0],
            env: [env_radians, (ENV_LEVELS - 1) as f32, s.ao_intensity, if solo_lit { 1.0 } else { 0.0 }],
            sh: self.sh,
            mode: [s.view_mode as f32, s.channel as f32, s.height_strength, s.normal_y],
            bg: [s.env_opacity, s.env_blur * (ENV_LEVELS - 1) as f32, uv_view, s.wireframe_opacity.clamp(0.0, 1.0)],
            uv_xform,
            uv_rotation: [
                uv_rotation[0],
                uv_rotation[1],
                uv_rotation[2],
                f32::from(u8::from(s.height_to_normal == texturecraft_core::HeightToNormalMethod::Smooth)),
            ],
            light: [light.x, light.y, light.z, lw],
            light_vp: shadow_vp.unwrap_or(Mat4::IDENTITY).to_cols_array_2d(),

            // Offset by 1.5 shadow texels to avoid self-shadowing
            shadow: [
                if shadow_vp.is_some() { 1.0 } else { 0.0 },
                1.0 / s.shadow_size as f32,
                radius * 3.0 / s.shadow_size as f32,
                s.shadow_opacity.clamp(0.0, 1.0),
            ],
            material: [if s.spec_gloss { 1.0 } else { 0.0 }, if s.parallax { 1.0 } else { 0.0 }, sample as f32, s.ior],
            scatter: [s.scatter[0], s.scatter[1], s.scatter[2], if sss.is_some() { 1.0 } else { 0.0 }],
            fwd: [fwd.x, fwd.y, fwd.z, 0.0],
            disp: [disp[0], disp[1], disp[2], if s.height_in_normal { 1.0 } else { 0.0 }],
            height_slope: [1.0, s.height_y_factor, 0.0, 0.0],
            refr: [if refraction { 1.0 } else { 0.0 }, (BEHIND_LEVELS - 1) as f32, REFRACTION_DEPTH * radius, s.dielectric_f0_scale],
            highlight: highlight_globals(s.highlight, HIGHLIGHT_OPACITY, s, data),
            highlight_shift: highlight_shift(frame.size),
            set_hover: highlight_globals(s.set_hover, SET_HOVER_OPACITY, s, data),
            ..bake_globals(s.bake)
        };
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        let post = PostRaw {
            a: [2f32.powf(s.exposure_ev), flag(s.aces), flag(data), fx(s.bloom) * BLOOM_GAIN],
            b: [fx(s.vignette), fx(s.sharpen), fx(s.grain), BLOOM_THRESHOLD],
            c: dof_c,
            d: sss_d,
            e: [flag(cam.ortho), sample as f32, raw.set_hover[3], 0.0],
            back_top: [s.background[0][0], s.background[0][1], s.background[0][2], 0.0],
            back_bottom: [s.background[1][0], s.background[1][1], s.background[1][2], 0.0],
        };
        let Some(v) = self.targets(device, frame.view_id, frame.size, bloom, fx_on, refraction) else { return ViewDraw::Unavailable };

        queue.write_buffer(&v.globals, 0, bytemuck::bytes_of(&raw));
        queue.write_buffer(&v.post_buf, 0, bytemuck::bytes_of(&post));
        upload_overlay(device, queue, v, &frame.overlay, (!data).then_some(s.exposure_ev));
        v.ready = true;
        v.history = Some((frame.clone(), rev));
        v.set_heights.clear();
        v.set_heights.extend_from_slice(set_heights);
        v.samples = sample;
        let Some(v) = self.views.get(&frame.view_id) else { return ViewDraw::Unavailable };
        let Some(globals_bg) = v.globals_bg.as_ref() else { return ViewDraw::Unavailable };
        if refraction && let Some(b) = &v.behind {
            self.behind_pass(encoder, v, b, globals_bg, frame);
        }
        let weight = 1.0 / f64::from(sample + 1);
        match v.fx.as_ref().filter(|_| fx_on) {
            // Effects run before averaging; the unjittered G-buffer remains valid
            Some(f) => {
                self.scene_pass(encoder, v, &v.hdr, globals_bg, frame);
                if sample == 0 {
                    self.gbuf_pass(encoder, f, globals_bg, frame);
                }
                let out = self.scene_fx(device, encoder, v, f, sss.is_some(), dof.is_some());
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tc_accum_fx"),
                    layout: &self.mip_bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(out) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                });
                fullscreen_blend(encoder, "tc_accum", &v.accum, wgpu::LoadOp::Load, &self.accum_pipeline, &bg, weight);
            }
            None if sample == 0 => self.scene_pass(encoder, v, &v.accum, globals_bg, frame),
            None => {
                self.scene_pass(encoder, v, &v.hdr, globals_bg, frame);
                fullscreen_blend(encoder, "tc_accum", &v.accum, wgpu::LoadOp::Load, &self.accum_pipeline, &v.accum_bg, weight);
            }
        }
        if bloom && let Some(b) = &v.bloom {
            let [pre, down, up] = &self.bloom_pipelines;
            for (i, (level, bg)) in b.levels.iter().zip(&b.down).enumerate() {
                fullscreen(encoder, "tc_bloom_down", level, CLEAR, if i == 0 { pre } else { down }, bg);
            }
            for (level, bg) in b.levels.iter().zip(&b.up).rev() {
                fullscreen(encoder, "tc_bloom_up", level, wgpu::LoadOp::Load, up, bg);
            }
        }
        fullscreen(encoder, "tc_post", &v.resolve_view, CLEAR, &self.post_pipeline, &v.post_bg);
        draw
    }

    /// The scene effects' G-buffer: the mesh again, single-sampled, into `f.gbuf`.
    fn gbuf_pass(&self, encoder: &mut wgpu::CommandEncoder, f: &Fx, globals_bg: &wgpu::BindGroup, frame: &Frame) {
        let Some(m) = &self.mesh else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tc_gbuf"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &f.gbuf,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations { load: CLEAR, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &f.gbuf_depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.gbuf_pipeline);
        pass.set_bind_group(0, globals_bg, &[]);
        pass.set_bind_group(2, &self.refr_black, &[]);
        let geo = self.geometry(m, frame);
        pass.set_vertex_buffer(0, geo.vb.slice(..));
        pass.set_index_buffer(geo.ib.slice(..), wgpu::IndexFormat::Uint32);

        // Instance index 1 lets the G-buffer mark the hovered set for the scattering composite
        let hover_set = frame.shade.set_hover.filter(|_| frame.kind == ViewKind::Scene).map(|hover| hover.set);
        for (range, texture_set, set) in self.drawable(&geo.draws, &frame.visible, None) {
            pass.set_bind_group(1, &set.bind_group, &[]);
            let first_instance = u32::from(hover_set == Some(texture_set));
            pass.draw_indexed(range, 0, first_instance..first_instance + 1);
        }
    }

    /// The triangles a frame draws: the dense copy when it displaces.
    fn geometry<'a>(&self, m: &'a MeshGpu, frame: &Frame) -> &'a Geometry {
        m.dense.as_ref().filter(|_| frame.shade.displacement && frame.kind == ViewKind::Scene).unwrap_or(&m.geo)
    }

    /// The scene without transmissive surfaces into `b` (MSAA resolved into mip 0), then its mips.
    fn behind_pass(&self, encoder: &mut wgpu::CommandEncoder, v: &ViewTargets, b: &Behind, globals_bg: &wgpu::BindGroup, frame: &Frame) {
        self.draw_scene(encoder, v, &b.level0, globals_bg, frame, &self.opaque_pipeline, None, None, &self.refr_black);
        let Some(pipe) = self.mip_pipelines.get(&self.hdr_format) else { return };
        for (dst, bg) in &b.mips {
            fullscreen(encoder, "tc_behind_mip", dst, CLEAR, pipe, bg);
        }
    }

    /// Subsurface blur and depth of field over this frame's scene (`v.hdr`); returns the result.
    fn scene_fx<'a>(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        v: &'a ViewTargets,
        f: &'a Fx,
        sss: bool,
        dof: bool,
    ) -> &'a wgpu::TextureView {
        let bg = |src: &wgpu::TextureView, extra: &[&wgpu::TextureView]| self.fx_bind_group(device, src, extra, &v.post_buf);
        let mut scene = &v.hdr;
        if sss {
            let [h, vert] = &self.sss_pipelines;
            fullscreen(encoder, "tc_sss_h", &f.a, CLEAR, h, &bg(&f.gbuf, &[]));
            fullscreen(encoder, "tc_sss_v", &f.b, CLEAR, vert, &bg(&f.a, &[&v.hdr]));
            scene = &f.b;
        }
        if dof {
            let target = |view| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: CLEAR, store: wgpu::StoreOp::Store },
                })
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("tc_dof_gather"),
                color_attachments: &[target(&f.half), target(&f.near)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.dof_gather_pipeline);
            pass.set_bind_group(0, &bg(scene, &[&f.gbuf]), &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            fullscreen(encoder, "tc_dof", &f.a, CLEAR, &self.dof_pipeline, &bg(scene, &[&f.half, &f.gbuf, &f.near]));
            scene = &f.a;
        }
        scene
    }

    /// Background, mesh and wireframe into the view's MSAA HDR target, resolved to `resolve`.
    fn scene_pass(&self, encoder: &mut wgpu::CommandEncoder, v: &ViewTargets, resolve: &wgpu::TextureView, globals_bg: &wgpu::BindGroup, frame: &Frame) {
        let uv_ts = match frame.kind {
            ViewKind::Scene => None,
            ViewKind::Uv { ts, .. } => Some(ts),
        };
        let (pipe, wire) = match uv_ts {
            None => (&self.mesh_pipeline, frame.shade.wireframe_3d.then_some(&self.wire3d_pipeline)),
            Some(_) => {
                let pipelines = &self.uv_pipelines[usize::from(self.mesh.as_ref().is_some_and(|mesh| mesh.uv_vertices.is_some()))];
                (&pipelines.surface, frame.shade.wireframe.then_some(&pipelines.wire))
            }
        };

        // Transmissive surfaces refract the current behind pass
        let refr = v.behind.as_ref().filter(|_| frame.shade.refraction).map_or(&self.refr_black, |b| &b.bg);
        let highlight = frame.shade.highlight.filter(|_| uv_ts.is_none()).map(|highlight| (&self.highlight_pipeline, highlight.set));
        self.draw_scene(encoder, v, resolve, globals_bg, frame, pipe, wire, highlight, refr);
    }

    /// One scene pass: background, then the mesh with `mesh_pipeline`, the wireframe with `wire` and one set's highlighted edges with `highlight`
    #[allow(clippy::too_many_arguments)]
    fn draw_scene(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        targets: &ViewTargets,
        resolve: &wgpu::TextureView,
        globals_bind_group: &wgpu::BindGroup,
        frame: &Frame,
        mesh_pipeline: &wgpu::RenderPipeline,
        wire: Option<&wgpu::RenderPipeline>,
        highlight: Option<(&wgpu::RenderPipeline, usize)>,
        refraction_source: &wgpu::BindGroup,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tc_view"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.msaa,
                resolve_target: Some(resolve),
                depth_slice: None,
                ops: wgpu::Operations { load: CLEAR, store: wgpu::StoreOp::Discard },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, globals_bind_group, &[]);
        pass.set_pipeline(&self.bg_pipeline);
        pass.draw(0..3, 0..1);
        let Some(mesh) = &self.mesh else { return };

        let uv_set = match frame.kind {
            ViewKind::Scene => None,
            ViewKind::Uv { ts, .. } => Some(ts),
        };
        pass.set_bind_group(2, refraction_source, &[]);
        let geometry = self.geometry(mesh, frame);
        let bake = frame.shade.bake.filter(|_| uv_set.is_none());
        let low_poly_shown = bake.is_none_or(|bake| bake.low_poly.shown);
        let (highlight, highlight_set) = highlight.filter(|(_, set)| low_poly_shown && uv_set.is_none_or(|only| only == *set)).unzip();
        let hover_set = frame.shade.set_hover.filter(|_| uv_set.is_none()).map(|hover| hover.set);

        // The wireframe and the highlight draw the mesh's own edges (displaced in the vertex shader too)
        let uv_vertices = uv_set.and(mesh.uv_vertices.as_ref());
        let passes = [
            (low_poly_shown.then_some(mesh_pipeline), uv_vertices.unwrap_or(&geometry.vb), &geometry.ib, &geometry.draws, uv_set, 1, hover_set),
            (wire.filter(|_| low_poly_shown), uv_vertices.unwrap_or(&mesh.geo.vb), &mesh.lines, &mesh.line_draws, uv_set, 1, None),
            (highlight, &mesh.geo.vb, &mesh.lines, &mesh.line_draws, highlight_set, HIGHLIGHT_SHIFTS, None),
        ];
        for (pipeline, vertices, indices, ranges, only_set, instances, hover_set) in passes {
            let Some(pipeline) = pipeline else { continue };

            pass.set_pipeline(pipeline);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            for (range, texture_set, set) in self.drawable(ranges, &frame.visible, only_set) {
                // Instance index 1 lets the mesh shader tint the hovered draw
                let first_instance = u32::from(hover_set == Some(texture_set));
                pass.set_bind_group(1, &set.bind_group, &[]);
                pass.draw_indexed(range, 0, first_instance..first_instance + instances);
            }
        }

        if let Some(bake) = bake {
            self.draw_bake(&mut pass, mesh, frame, bake);
        }
        if let Some(texture_set) = uv_set
            && frame.shade.bake.is_some_and(|bake| bake.missing_seams.shown)
            && let Some(seams) = self.missing_seams.as_ref().filter(|seams| seams.mesh_id == mesh.id)
        {
            pass.set_pipeline(&self.uv_pipelines[usize::from(uv_vertices.is_some())].missing_seam);
            pass.set_vertex_buffer(0, uv_vertices.unwrap_or(&mesh.geo.vb).slice(..));
            pass.set_index_buffer(seams.lines.slice(..), wgpu::IndexFormat::Uint32);
            for (range, _, set) in self.drawable(&seams.line_draws, &frame.visible, Some(texture_set)) {
                pass.set_bind_group(1, &set.bind_group, &[]);
                pass.draw_indexed(range, 0, 0..1);
            }
        }

        // Overlay quads last, so the mesh's depth hides what is behind it
        if uv_set.is_none()
            && let Some(overlay) = targets.overlay.as_ref().filter(|_| targets.overlay_vertices > 0)
        {
            pass.set_pipeline(&self.overlay_pipeline);
            pass.set_vertex_buffer(0, overlay.slice(..));
            pass.draw(0..targets.overlay_vertices, 0..1);
        }
    }

    /// Bake mode's high poly, missing seams and cages over the low poly `low_poly`
    fn draw_bake(&self, pass: &mut wgpu::RenderPass<'_>, low_poly: &MeshGpu, frame: &Frame, bake: BakeVisualization) {
        if bake.high_poly.shown
            && let Some(high) = &self.bake_high
        {
            pass.set_pipeline(&self.bake_high_pipeline);
            pass.set_vertex_buffer(0, high.vertices.slice(..));
            pass.set_vertex_buffer(1, high.missed.slice(..));
            pass.set_index_buffer(high.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..high.index_count, 0, 0..1);
        }

        if bake.missing_seams.shown
            && let Some(seams) = self.missing_seams.as_ref().filter(|seams| seams.mesh_id == low_poly.id)
        {
            pass.set_pipeline(&self.missing_seam_pipeline);
            pass.set_vertex_buffer(0, low_poly.geo.vb.slice(..));
            pass.set_index_buffer(seams.lines.slice(..), wgpu::IndexFormat::Uint32);
            for (range, _, set) in self.drawable(&seams.line_draws, &frame.visible, None) {
                pass.set_bind_group(1, &set.bind_group, &[]);
                pass.draw_indexed(range, 0, 0..1);
            }
        }

        let shown = |texture_set: usize| bake.only_set.is_none_or(|only| only == texture_set) && frame.visible.get(texture_set).copied().unwrap_or(true);
        let cages = || self.cages.iter().enumerate().filter(move |(texture_set, _)| shown(*texture_set)).filter_map(|(_, cage)| cage.as_ref());

        // The translucent faces first, then the wireframe over them
        if bake.cage_surface.shown {
            pass.set_pipeline(&self.cage_pipeline);
            for cage in cages() {
                pass.set_vertex_buffer(0, cage.corners.slice(..));
                pass.draw(0..cage.corner_count, 0..1);
            }
        }

        if bake.cage_wire.shown {
            pass.set_pipeline(&self.cage_wire_pipeline);
            for cage in cages() {
                pass.set_vertex_buffer(0, cage.corners.slice(..));
                pass.set_index_buffer(cage.edges.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..cage.edge_index_count, 0, 0..1);
            }
        }

        if bake.missing_seams.shown && bake.cage_shown() {
            pass.set_pipeline(&self.cage_missing_seam_pipeline);
            for cage in cages() {
                pass.set_vertex_buffer(0, cage.corners.slice(..));
                pass.set_index_buffer(cage.missing_seams.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..cage.missing_seam_index_count, 0, 0..1);
            }
        }
    }

    /// Draw view `id` into the current pass at `rect` (target pixels: x, y, w, h).
    pub fn blit(&self, queue: &wgpu::Queue, pass: &mut wgpu::RenderPass<'_>, id: u64, rect: [f32; 4], target_size: [u32; 2]) {
        let Some(v) = self.views.get(&id).filter(|v| v.ready) else { return };
        let raw = BlitRaw { rect, dst: [target_size[0] as f32, target_size[1] as f32, if self.target_format.is_srgb() { 1.0 } else { 0.0 }, 0.0] };
        queue.write_buffer(&v.blit_buf, 0, bytemuck::bytes_of(&raw));
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, &v.blit_bg, &[]);
        pass.draw(0..6, 0..1);
    }

    /// Write the blit rectangle for view `id` (call from `prepare` when the pass can't write
    /// buffers itself).
    pub fn set_blit_rect(&self, queue: &wgpu::Queue, id: u64, rect: [f32; 4], target_size: [u32; 2]) {
        if let Some(v) = self.views.get(&id) {
            let raw = BlitRaw { rect, dst: [target_size[0] as f32, target_size[1] as f32, if self.target_format.is_srgb() { 1.0 } else { 0.0 }, 0.0] };
            queue.write_buffer(&v.blit_buf, 0, bytemuck::bytes_of(&raw));
        }
    }

    /// Draw view `id` with the rectangle set by [`Renderer::set_blit_rect`].
    pub fn blit_prepared(&self, pass: &mut wgpu::RenderPass<'_>, id: u64) {
        let Some(v) = self.views.get(&id).filter(|v| v.ready) else { return };
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, &v.blit_bg, &[]);
        pass.draw(0..6, 0..1);
    }

    /// Read back the rendered view as tightly packed RGBA8 (sRGB-encoded), blocking.
    pub fn read_view(&self, device: &wgpu::Device, queue: &wgpu::Queue, id: u64) -> Option<(u32, u32, Vec<u8>)> {
        crate::readback::Readback::blocking(device, queue, &self.views.get(&id)?.resolve)
    }

    /// Forget a view's targets (e.g. a closed panel).
    pub fn drop_view(&mut self, id: u64) {
        self.views.remove(&id);
    }
}

/// Index ranges of `ranges` (first, count, material) whose texture set (from `material_sets`) is visible and is `only`, when given, with that set's index
fn drawable_ranges<'a>(
    ranges: &'a [(u32, u32, usize)],
    material_sets: &'a [Option<usize>],
    visible: &'a [bool],
    only: Option<usize>,
) -> impl Iterator<Item = (std::ops::Range<u32>, usize)> + 'a {
    ranges.iter().filter_map(move |&(start, count, material)| {
        let ts = material_sets.get(material).copied().flatten()?;
        if only.is_some_and(|o| o != ts) || !visible.get(ts).copied().unwrap_or(true) {
            return None;
        }

        Some((start..start + count, ts))
    })
}

/// A quad's two triangles, as corner indices
const QUAD_TRIANGLES: [usize; 6] = [0, 1, 2, 0, 2, 3];

/// Write `quads` into the view's overlay buffer, colors divided by the exposure only (undoing ACES makes saturated colors overshoot)
fn upload_overlay(device: &wgpu::Device, queue: &wgpu::Queue, view: &mut ViewTargets, quads: &[OverlayQuad], exposure_ev: Option<f32>) {
    view.overlay_vertices = 0;
    let Some(vertex_count) = quads.len().checked_mul(QUAD_TRIANGLES.len()).and_then(|count| u32::try_from(count).ok()) else {
        log::warn!("Symmetry overlay has too many vertices; hide the intersection or use a simpler mesh");
        return;
    };

    // A valid imported mesh can produce more intersection vertices than the GPU accepts
    let byte_count = u64::from(vertex_count) * std::mem::size_of::<Vertex>() as u64;
    if byte_count > device.limits().max_buffer_size {
        log::warn!("Symmetry overlay exceeds the GPU buffer limit; hide the intersection or use a simpler mesh");
        return;
    }

    if vertex_count == 0 {
        return;
    }

    let vertices: Vec<Vertex> = quads
        .iter()
        .flat_map(|quad| {
            let [r, g, b] = exposure_ev.map_or(quad.color, |exposure_ev| crate::set_highlight::scene_color_showing(quad.color, exposure_ev, false));
            let vertex = |corner: Vec3| Vertex { pos: corner.to_array(), nrm: [0.0; 3], tan: [r, g, b, quad.opacity], uv: [0.0; 2] };
            QUAD_TRIANGLES.map(|corner| vertex(quad.corners[corner]))
        })
        .collect();
    let bytes: &[u8] = bytemuck::cast_slice(&vertices);
    if view.overlay.as_ref().is_none_or(|buffer| buffer.size() < bytes.len() as u64) {
        view.overlay = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tc_overlay"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    if let Some(buffer) = &view.overlay {
        queue.write_buffer(buffer, 0, bytes);
        view.overlay_vertices = vertex_count;
    }
}

/// The highlight's color and opacity. Data views take the color as it is.
fn highlight_globals(highlight: Option<SetHighlight>, opacity: f32, shade: &Shade, data: bool) -> [f32; 4] {
    let Some(highlight) = highlight else { return [0.0; 4] };

    let [r, g, b] = if data { highlight.color } else { highlight.scene_color(shade.exposure_ev, shade.aces) };
    [r, g, b, opacity]
}

/// The globals of bake mode's overlays and neutral material for `bake` (all zero without it)
fn bake_globals(bake: Option<BakeVisualization>) -> GlobalsRaw {
    let Some(bake) = bake else { return GlobalsRaw::zeroed() };

    let [red, green, blue] = bake.low_poly.color;
    let neutral = bake.shown_neutral();
    let samples_per_frame = neutral.map_or(0, |neutral| neutral.samples_per_frame());
    GlobalsRaw {
        bake_high: bake.high_poly.globals(),
        bake_matching_error: bake.matching_error.globals(),
        bake_cage: bake.cage_surface.globals(),
        bake_cage_wire: bake.cage_wire.globals(),
        bake_missing_seam: bake.missing_seams.globals(),
        bake_neutral_color: [red, green, blue, samples_per_frame as f32],
        bake_neutral: neutral.map_or([0.0; 4], |neutral| neutral.globals()),
        bake_bent_normal: neutral.map_or([0.0; 4], |neutral| neutral.bent_normal_globals()),
        ..GlobalsRaw::zeroed()
    }
}

/// Globals `highlight_shift`: how far each of the highlight's line copies moves sideways, in clip units of a `size` pixel target
fn highlight_shift(size: [u32; 2]) -> [f32; 4] {
    let half_extra_width = (HIGHLIGHT_WIDTH_PX - 1.0) * 0.5;
    let clip_per_pixel = size.map(|pixels| 2.0 / pixels.max(1) as f32);

    [half_extra_width * clip_per_pixel[0], half_extra_width * clip_per_pixel[1], 0.0, 0.0]
}

/// The memory retry's error when its halved paint window cannot split one texel's or one
/// row's paint (a refusal would send the set to the CPU for what was a memory error)
fn unsplittable_paint_is_out_of_memory<T>(result: Result<Result<T, String>, String>, retry: Option<&PaintRetry>) -> Result<Result<T, String>, String> {
    let unsplittable =
        |error: &String| error.starts_with("Paint inputs for one GPU texel exceed") || error.starts_with("Paint inputs of the whole-set filter exceed");
    match (result, retry) {
        (Err(error), Some(retry)) if unsplittable(&error) => Err(retry.error.clone()),
        (Ok(Err(error)), Some(retry)) if unsplittable(&error) => Ok(Err(retry.error.clone())),
        (result, _) => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headless::Headless;

    #[test]
    fn neutral_texture_repeats_exact_texels_through_the_final_partial_band() {
        let Some(h) = Headless::for_required_tests() else { return };
        for (format, pixel) in [
            (wgpu::TextureFormat::Rgba8UnormSrgb, &[5, 106, 179, 255][..]),
            (wgpu::TextureFormat::Rgba16Float, &[0, 56, 0, 56, 0, 60, 0, 60]),
            // No clear colour: the band copy, with a partial final band
            (wgpu::TextureFormat::Rgba32Float, &[0, 0, 128, 62, 0, 0, 0, 63, 0, 0, 64, 63, 0, 0, 128, 63]),
        ] {
            let texture = neutral_tex(&h.device, &h.queue, (1027, 131), format, 1, pixel);
            let (_, _, bytes) = crate::readback::Readback::blocking(&h.device, &h.queue, &texture.texture).unwrap();
            assert!(bytes.chunks(pixel.len()).all(|rgba| rgba == pixel));
        }
    }

    /// A composite or mask preview that runs out of GPU memory frees the compositor's caches and
    /// composites again on the GPU instead of failing
    #[test]
    fn a_composite_out_of_gpu_memory_frees_caches_and_retries() {
        let Some(mut h) = Headless::for_required_tests() else { return };
        let mut project = texturecraft_core::Project::new("Memory retry", "builtin:plane");
        project.texture_sets.push(texturecraft_core::TextureSet::new("Plane", 0, 64));
        let id = project.alloc_id();
        let color = texturecraft_core::Source::Uniform([0.6, 0.3, 0.2]);
        let fill = texturecraft_core::Fill { sources: [(texturecraft_core::Channel::BaseColor, color)].into(), ..Default::default() };
        let mut layer = texturecraft_core::Layer::new(id, "Fill", texturecraft_core::LayerKind::Fill(fill), &[texturecraft_core::Channel::BaseColor]);
        layer.mask = Some(texturecraft_core::Mask::new(texturecraft_core::MaskBackground::White));
        project.insert_layer(0, layer, None, false).unwrap();
        let material = crate::gpu_composite::CompositeProgram::try_compile_region(&project, &Default::default(), 0, None).unwrap();
        let mask = crate::gpu_composite::CompositeProgram::try_compile_mask_preview(&project, &Default::default(), 0, id, None, None).unwrap();
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((64, 64), 0), ((64, 64), 0)], 1);
        for (label, program) in [("composite", &material), ("mask preview", &mask)] {
            h.renderer.composite_on_gpu(&h.device, &h.queue, 1, program).unwrap();

            h.renderer.fail_next_gpu_attempts(1);
            let result = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, program);

            assert_eq!(result, Ok(()), "the {label} retries on the GPU");
            assert_eq!(h.renderer.failing_gpu_attempts, 0, "the {label} met the refusal");
            let compositor = h.renderer.compositor.as_ref().unwrap();
            assert!(!compositor.last_use.contains_key(&1), "the {label} freed the other set's cached inputs");
            assert!(compositor.last_use.contains_key(&0), "the {label} counts toward the budget");
        }
    }

    /// A material page copy that finishes on the GPU after the frame lowers the held bytes with no renderer call
    #[test]
    fn a_material_cache_change_from_a_gpu_callback_makes_the_cache_report_due() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        gpu.renderer.sample_composite_input_bytes();
        assert!(!gpu.renderer.composite_inputs_changed());

        gpu.renderer.material_cache_accounting.bytes.store(4096, std::sync::atomic::Ordering::Relaxed);
        assert!(gpu.renderer.composite_inputs_changed());
        assert_eq!(gpu.renderer.sample_composite_input_bytes(), 4096);
        assert!(!gpu.renderer.composite_inputs_changed());

        gpu.renderer.material_cache_accounting.bytes.store(0, std::sync::atomic::Ordering::Relaxed);
        assert!(gpu.renderer.composite_inputs_changed());
        assert_eq!(gpu.renderer.sample_composite_input_bytes(), 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn asynchronous_pipeline_oom_releases_inputs_and_retries_both_preview_modes() {
        use std::time::{Duration, Instant};
        use texturecraft_core::{Channel, Fill, Layer, LayerKind, Mask, MaskBackground, Project, Source, TextureSet};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        gpu.renderer.shared_test_pipelines = false;
        let mut project = Project::new("Compile retry", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 64));
        let id = project.alloc_id();
        let fill = Fill { sources: [(Channel::BaseColor, Source::Uniform([0.6, 0.3, 0.2]))].into(), ..Default::default() };
        let mut layer = Layer::new(id, "Fill", LayerKind::Fill(fill), &[Channel::BaseColor]);
        layer.mask = Some(Mask::new(MaskBackground::White));
        project.insert_layer(0, layer, None, false).unwrap();
        let mut material = CompositeProgram::try_compile_region(&project, &Default::default(), 0, None).unwrap();
        let mut mask = CompositeProgram::try_compile_mask_preview(&project, &Default::default(), 0, id, None, None).unwrap();
        let mesh = texturecraft_geom::primitives::plane(2.0, 1);
        let coverage = Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, 64, 64).unwrap());
        material.set_coverage(coverage.clone(), 0);
        mask.set_coverage(coverage, 0);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((64, 64), 0), ((64, 64), 0)], 1);

        for program in [&material, &mask] {
            gpu.renderer.set_asynchronous_compile(false);
            gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 1, program).unwrap();
            assert!(gpu.renderer.compositor.as_ref().unwrap().last_use.contains_key(&1));
            assert!(gpu.renderer.sample_composite_input_bytes() > 0);
            gpu.renderer.set_asynchronous_compile(true);
            assert!(gpu.renderer.composite_pipelines_ready(&gpu.device, program).unwrap());
            assert!(!gpu.renderer.composite_inputs_changed(), "a readiness check with no release keeps the sample current");
            gpu.renderer.compositor.as_mut().unwrap().simulate_viewport_compile_oom(program).unwrap();
            gpu.renderer.composite_pipelines_ready(&gpu.device, program).unwrap();
            assert!(gpu.renderer.composite_inputs_changed(), "a readiness retry updates the sample even before compositing");
            assert_eq!(gpu.renderer.sample_composite_input_bytes(), 0);

            let started = Instant::now();
            let result = loop {
                let result = gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, program);
                if result.as_ref().err().map(String::as_str) != Some(crate::gpu_composite::GPU_PIPELINES_PENDING) {
                    break result;
                }

                assert!(started.elapsed() < Duration::from_secs(30), "the compile retry never finished");
                std::thread::sleep(Duration::from_millis(5));
            };

            assert_eq!(result, Ok(()), "a compile refusal must retry for mask mode {}", program.is_mask_preview());
            let compositor = gpu.renderer.compositor.as_ref().unwrap();
            assert!(!compositor.last_use.contains_key(&1), "the retry released the other set's cached inputs");
            assert!(compositor.last_use.contains_key(&0), "the requested set composited after the retry");
        }
    }

    /// A picked clone or smudge tool starts compiling the variant its live stroke composites
    /// with: the set's last composite's, with the brush package (`brush::uses_shader`, which a
    /// stroke's carried values turn on, is the only feature they change)
    #[test]
    fn a_pickup_prewarm_compiles_the_live_brush_variant_of_the_last_composite() {
        use texturecraft_core::{Channel, Layer, LayerKind, Project, TextureSet};
        let Some(mut h) = Headless::for_required_tests() else { return };
        let size = 64;
        let mut project = Project::new("Pickup prewarm", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, size));
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "Paint", LayerKind::Paint, &[Channel::BaseColor]), None, false).unwrap();
        let mut pixels = texturecraft_compose::PixelStore::default();
        pixels.layer_mut(id, Channel::BaseColor, (size, size)).set(3, 4, &[40_000, 20_000, 10_000, 65_535]);
        let mesh = std::sync::Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let gbuf = std::sync::Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let mut program = crate::gpu_composite::CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();

        // The app's renderer: its own pipelines, compiled on worker threads
        h.renderer.shared_test_pipelines = false;
        h.renderer.set_asynchronous_compile(true);
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((size, size), 0)], 1);
        let mut composited = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, &program);
        for _ in 0..6000 {
            if composited.as_ref().err().map(String::as_str) != Some(crate::gpu_composite::GPU_PIPELINES_PENDING) {
                break;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
            composited = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, &program);
        }
        assert_eq!(composited, Ok(()));
        assert!(!h.renderer.compositor.as_ref().unwrap().has_pickup_variant(0));

        let mut ready = h.renderer.prewarm_pickup_composite(&h.device, 0);
        assert!(h.renderer.compositor.as_ref().unwrap().has_pickup_variant(0), "the live clone/smudge variant compiles ahead");

        // Its worker finishes before the device goes away
        for _ in 0..6000 {
            if ready {
                break;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
            ready = h.renderer.prewarm_pickup_composite(&h.device, 0);
        }
        assert!(ready);
    }

    /// The memory retry uploads paint in windows of half the size the failed attempt used,
    /// instead of asking for the same window again
    /// A composite or mask preview that runs out of GPU memory frees the compositor's caches and
    /// composites again on the GPU instead of failing
    #[test]
    fn a_composite_out_of_gpu_memory_retries_with_half_the_paint_window() {
        use texturecraft_core::{Channel, Layer, LayerKind, Project, TextureSet};
        let Some(mut h) = Headless::for_required_tests() else { return };
        let size = 256;
        let mut project = Project::new("Paint window retry", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, size));
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "Paint", LayerKind::Paint, &[Channel::BaseColor]), None, false).unwrap();
        let mut pixels = texturecraft_compose::PixelStore::default();
        for y in 0..size {
            for x in 0..size {
                pixels.layer_mut(id, Channel::BaseColor, (size, size)).set(x, y, &[40_000, 20_000, 10_000, 65_535]);
            }
        }
        let mesh = std::sync::Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let gbuf = std::sync::Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let mut program = crate::gpu_composite::CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, None).unwrap();
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((size, size), 0)], 1);
        h.renderer.composite_on_gpu(&h.device, &h.queue, 0, &program).unwrap();
        let whole = h.renderer.compositor.as_ref().unwrap().largest_paint_words;
        assert!(whole > 0);

        h.renderer.fail_next_gpu_attempts(1);
        let result = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, &program);

        assert_eq!(result, Ok(()));
        let retried = h.renderer.compositor.as_ref().unwrap().largest_paint_words;
        assert!(retried > 0 && retried <= whole / 2, "the retry's window {retried} is not half of {whole}");
        h.renderer.composite_on_gpu(&h.device, &h.queue, 0, &program).unwrap();
        assert_eq!(h.renderer.compositor.as_ref().unwrap().largest_paint_words, whole, "the next composite binds what the device binds again");
    }

    /// A compositor that runs out of memory while it is built is built once more, as a composite
    /// that runs out of memory is composited once more; a second refusal is the error
    #[test]
    fn a_compositor_build_out_of_gpu_memory_is_retried_once() {
        let Some(mut h) = Headless::for_required_tests() else { return };
        let mut project = texturecraft_core::Project::new("Build retry", "builtin:plane");
        project.texture_sets.push(texturecraft_core::TextureSet::new("Plane", 0, 64));
        let id = project.alloc_id();
        let color = texturecraft_core::Source::Uniform([0.6, 0.3, 0.2]);
        let fill = texturecraft_core::Fill { sources: [(texturecraft_core::Channel::BaseColor, color)].into(), ..Default::default() };
        let mut layer = texturecraft_core::Layer::new(id, "Fill", texturecraft_core::LayerKind::Fill(fill), &[texturecraft_core::Channel::BaseColor]);
        layer.mask = Some(texturecraft_core::Mask::new(texturecraft_core::MaskBackground::White));
        project.insert_layer(0, layer, None, false).unwrap();
        let material = crate::gpu_composite::CompositeProgram::try_compile_region(&project, &Default::default(), 0, None).unwrap();
        let mask = crate::gpu_composite::CompositeProgram::try_compile_mask_preview(&project, &Default::default(), 0, id, None, None).unwrap();
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((64, 64), 0)], 1);
        for (label, program) in [("composite", &material), ("mask preview", &mask)] {
            *h.renderer.compositor_slot() = None;
            h.renderer.fail_next_compositor_builds(1);

            let result = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, program);

            assert_eq!(result, Ok(()), "the {label} builds its compositor again");
            assert_eq!(h.renderer.failing_compositor_builds, 0, "the {label} met the refusal");
            assert!(h.renderer.compositor.is_some());

            *h.renderer.compositor_slot() = None;
            h.renderer.fail_next_compositor_builds(2);

            let error = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, program).unwrap_err();

            assert!(crate::gpu_memory::is_out_of_memory(&error), "the {label}: {error}");
            assert!(h.renderer.compositor.is_none(), "the {label} keeps no compositor it could not build");

            // The viewport checks its pipelines first, which builds the compositor
            h.renderer.set_asynchronous_compile(true);
            h.renderer.fail_next_compositor_builds(1);
            let started = std::time::Instant::now();
            let result = loop {
                let result = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, program);
                if result.as_ref().err().map(String::as_str) != Some(crate::gpu_composite::GPU_PIPELINES_PENDING) {
                    break result;
                }

                assert!(started.elapsed() < std::time::Duration::from_secs(30), "the {label} never finished compiling");
                std::thread::sleep(std::time::Duration::from_millis(5));
            };

            assert_eq!(result, Ok(()), "the {label} checks its pipelines with a compositor built again");
            assert_eq!(h.renderer.failing_compositor_builds, 0, "the {label} met the refusal");

            *h.renderer.compositor_slot() = None;
            h.renderer.fail_next_compositor_builds(2);
            let error = h.renderer.composite_on_gpu(&h.device, &h.queue, 0, program).unwrap_err();

            assert!(crate::gpu_memory::is_out_of_memory(&error), "the {label}: {error}");
            h.renderer.set_asynchronous_compile(false);
        }
    }

    /// A staged redraw that resumes without a compositor frees its staged maps before the build is
    /// retried, and draws its rows again on the next frame
    #[test]
    fn a_compositor_build_retry_releases_the_staged_redraw() {
        let Some(mut h) = Headless::for_required_tests() else { return };
        let mut project = texturecraft_core::Project::new("Staged build retry", "builtin:plane");
        project.texture_sets.push(texturecraft_core::TextureSet::new("Plane", 0, 64));
        let id = project.alloc_id();
        let color = texturecraft_core::Source::Uniform([0.6, 0.3, 0.2]);
        let fill = texturecraft_core::Fill { sources: [(texturecraft_core::Channel::BaseColor, color)].into(), ..Default::default() };
        let layer = texturecraft_core::Layer::new(id, "Fill", texturecraft_core::LayerKind::Fill(fill), &[texturecraft_core::Channel::BaseColor]);
        project.insert_layer(0, layer, None, false).unwrap();
        let program = crate::gpu_composite::CompositeProgram::try_compile_region(&project, &Default::default(), 0, None).unwrap();
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((64, 64), 0)], 1);
        h.renderer.set_asynchronous_compile(true);
        let mut job = MaterialRedraw::default();
        job.maps = vec![Tex::new(&h.device, "tc_staged_test", 64, 64, display_format(DisplayKind::BaseColor), 1)];
        job.next_row = 32;
        *h.renderer.compositor_slot() = None;
        h.renderer.fail_next_compositor_builds(1);
        let woken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wake = woken.clone();

        let result =
            h.renderer.composite_step(&h.device, &h.queue, 0, &program, Some(&mut job), move || wake.store(true, std::sync::atomic::Ordering::Relaxed));

        assert_eq!(result, Err(MATERIAL_REDRAW_PENDING.to_string()));
        assert!(job.maps.is_empty(), "the staged maps are released before the build is retried");
        assert_eq!(job.next_row, 0, "the redraw starts again at its first row");
        assert!(woken.load(std::sync::atomic::Ordering::Relaxed), "the next frame is requested");
        h.renderer.set_asynchronous_compile(false);
    }

    /// A compositor whose buffers the device refuses is an error of its own, and none is kept
    #[test]
    fn a_compositor_whose_allocations_fail_is_reported_and_not_kept() {
        let Some(_gpu) = Headless::for_required_tests() else { return };

        // Drop the private device before releasing the shared GPU test turn
        // Its buffer limit prevents allocation of the compositor's 16 KiB sRGB lookup
        let adapter = crate::headless::adapter().unwrap();
        let limits = wgpu::Limits { max_buffer_size: 4096, max_storage_buffer_binding_size: 4096, ..adapter.limits() };
        let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() })).unwrap();
        let (compiles, cache_bytes) = (Arc::new(crate::PipelineCompiles::default()), Arc::default());
        let mut slot = None;

        let error = Renderer::take_compositor(&mut slot, &device, (false, false, &compiles, &cache_bytes), false).err().unwrap();

        assert!(crate::gpu_memory::is_device_error(&error), "{error}");
        assert!(slot.is_none());
    }

    /// A brush pipeline whose buffers the device refuses is an error of its own, and none is kept
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_brush_pipeline_whose_allocations_fail_is_reported_and_not_kept() {
        let Some(_gpu) = Headless::for_required_tests() else { return };

        // Drop the private device before releasing the shared GPU test turn
        // Its buffer limit prevents allocation of the pipeline's 12-byte empty cover list
        let adapter = crate::headless::adapter().unwrap();
        let limits = wgpu::Limits { max_buffer_size: 8, max_storage_buffer_binding_size: 8, ..adapter.limits() };
        let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() })).unwrap();
        let mut slot = None;

        let error = Renderer::take_brush(&mut slot, &device).err().unwrap();

        assert!(crate::gpu_memory::is_device_error(&error), "{error}");
        assert!(slot.is_none());
    }

    /// The mask view shows a large set at its display size, halved only by the display shift or
    /// the device's texture limit: every 2^shift-th texel, as the CPU samples it, in the set's shape.
    #[test]
    fn the_mask_view_keeps_the_display_size() {
        for (size, display_shift, max_side, shift) in [((8192, 8192), 0, 16384, 0), ((6144, 4096), 1, 16384, 1), ((16384, 8192), 0, 8192, 1)] {
            assert_eq!(set_shift(size, display_shift, max_side), shift, "{size:?}");
            let extent = aux_extent(size, shift);
            assert_eq!((extent.0 << shift, extent.1 << shift), size, "{size:?}: every 2^shift-th texel, as the CPU samples it");
        }
        assert_eq!(set_shift((u32::MAX, 1), 0, 1), 31, "the last shift that fits counts too");
    }

    #[test]
    fn oversized_overlays_leave_the_view_usable() {
        let Ok(mut headless) = Headless::new() else { return };
        let limit = headless.device.limits().max_buffer_size as usize;
        let count = limit / (QUAD_TRIANGLES.len() * std::mem::size_of::<Vertex>()) + 1;
        let quad = OverlayQuad { corners: [Vec3::ZERO; 4], color: [1.0, 0.0, 0.0], opacity: 0.5 };
        let quads = vec![quad; count];
        let view = headless.renderer.targets(&headless.device, 1, [32, 32], false, false, false).unwrap();
        upload_overlay(&headless.device, &headless.queue, view, &[quad], None);

        upload_overlay(&headless.device, &headless.queue, view, &quads, None);

        assert_eq!(view.overlay_vertices, 0, "skip overlays beyond the device limit");
        upload_overlay(&headless.device, &headless.queue, view, &[quad], None);
        assert_eq!(view.overlay_vertices, 6, "the next frame can draw its overlay");
    }

    /// A headless renderer with one 256² texture set, and the base color slot's full-size
    /// texture handed over as WebGPU would: allocated, with its verdict still to come.
    fn awaiting() -> Option<(Headless, std::sync::mpsc::Sender<Option<String>>)> {
        let Ok(mut h) = Headless::new() else {
            eprintln!("skipping: no GPU adapter");
            return None;
        };

        h.renderer.set_texture_sets(&h.device, &h.queue, &[((256, 256), 0)], 1);
        let (tx, rx) = std::sync::mpsc::channel();
        let full = neutral_tex(&h.device, &h.queue, (256, 256), display_format(DisplayKind::BaseColor), mip_count(256), &[0, 0, 0, 255]);
        let r = &mut h.renderer;
        let set = r.sets.get_mut(0).unwrap();
        assert!(grow(set, 0, 0, Checked::Later(full, rx), (&h.device, &r.set_bgl, &r.sampler), &mut r.memory_failures));
        Some((h, tx))
    }

    fn base_width(h: &Headless) -> u32 {
        h.renderer.display_textures()[0][0].width()
    }

    /// The environment map is only uploaded and sampled. A render target usage would ask for float
    /// color buffers, which GLES and WebGL2 adapters may not have.
    #[test]
    fn the_environment_map_is_not_a_render_target() {
        let Ok(mut h) = Headless::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        assert_eq!(h.renderer.env.texture.usage(), usage, "the built-in environment");
        // An imported image of another size makes a new texture.
        let image = ImageRes::new(256, 128, vec![[0.5, 0.5, 0.5, 1.0]; 256 * 128], false);
        h.renderer.set_environment(&h.device, &h.queue, "resource:grey", Some(&image));
        assert_eq!(h.renderer.env.texture.width(), 256);
        assert_eq!(h.renderer.env.texture.usage(), usage, "an imported environment");
    }

    fn prepare(h: &mut Headless) {
        let mut enc = h.device.create_command_encoder(&Default::default());
        h.renderer.resolve_pending(&h.device, &h.queue);
        h.renderer.generate_mips(&h.device, &mut enc);
        h.queue.submit([enc.finish()]);
    }

    #[test]
    fn a_late_texture_stays_unbound_until_accepted() {
        let Some((mut h, tx)) = awaiting() else { return };
        assert!(h.renderer.awaiting_gpu());
        // Tiles go into the pending texture; the placeholder stays bound and nothing is retried.
        h.renderer.upload_tile(&h.device, &h.queue, 0, DisplayKind::BaseColor, 0, 0, &[200, 30, 30, 255].repeat(64 * 64));
        prepare(&mut h);
        assert_eq!(base_width(&h), 1, "no verdict yet: the placeholder stays bound");
        assert!(h.renderer.awaiting_gpu());
        tx.send(None).unwrap();
        prepare(&mut h);
        assert_eq!(base_width(&h), 256, "accepted: installed");
        assert!(!h.renderer.awaiting_gpu());
        assert!(h.renderer.take_memory_failures().is_empty());
        // The tile went in while the placeholder's (one-level) chain was rebuilt: installing
        // must rebuild the new texture's whole chain.
        let installed = mip_levels(&h, DisplayKind::BaseColor);
        h.renderer.sets[0].mips_dirty[0] = MipsDirty::All;
        prepare(&mut h);
        assert_eq!(installed, mip_levels(&h, DisplayKind::BaseColor), "the installed texture's mips are complete");
    }

    #[test]
    fn a_late_rejection_keeps_the_placeholder_and_is_reported() {
        let Some((mut h, tx)) = awaiting() else { return };
        tx.send(Some("texture set 1 (BaseColor, 256×256): Out of Memory".into())).unwrap();
        prepare(&mut h);
        assert_eq!(base_width(&h), 1);
        assert!(!h.renderer.awaiting_gpu());
        assert_eq!(h.renderer.take_memory_failures(), vec![0]);
        // The failed kind is not allocated again by later tiles.
        h.renderer.upload_tile(&h.device, &h.queue, 0, DisplayKind::BaseColor, 1, 0, &[200, 30, 30, 255].repeat(64 * 64));
        prepare(&mut h);
        assert_eq!(base_width(&h), 1);
        assert!(!h.renderer.awaiting_gpu());
    }

    fn pending_overview(h: &mut Headless, texture_set: usize) -> std::sync::mpsc::Sender<Option<String>> {
        let maps = [(DisplayKind::BaseColor, [255, 0, 0, 255].repeat(64 * 64))];
        h.renderer.seed_display(&h.device, &h.queue, texture_set, (64, 64), &maps);
        let textures = h.renderer.sets[texture_set].tex[..DisplayKind::ALL.len()].to_vec();
        let (tx, rx) = std::sync::mpsc::channel();
        h.renderer.replace_display_seed(&h.device, &h.queue, texture_set, Some(Checked::Later(textures, rx)));
        tx
    }

    fn base_pixel(h: &Headless, x: usize, y: usize) -> [u8; 4] {
        let texture = h.renderer.display_textures()[0][0];
        let (width, _, bytes) = crate::readback::Readback::blocking_level(&h.device, &h.queue, texture, 0).unwrap();
        let offset = (y * width as usize + x) * 4;
        bytes[offset..offset + 4].try_into().unwrap()
    }

    #[test]
    fn late_overview_keeps_detail_tiles_over_the_coarse_background() {
        let Ok(mut h) = Headless::new() else { return };
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((256, 256), 0)], 1);
        let tx = pending_overview(&mut h, 0);
        let kind = DisplayKind::BaseColor;
        let neutral = kind.default_texel();
        let green = [0, 255, 0, 255];
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 0, 0, &neutral.repeat(64 * 64));
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 1, 0, &green.repeat(64 * 64));
        prepare(&mut h);
        assert!(h.renderer.awaiting_gpu());
        assert_eq!(base_width(&h), 1, "the overview stays unbound until approved");

        tx.send(None).unwrap();
        prepare(&mut h);
        assert!(!h.renderer.awaiting_gpu());
        assert_eq!(base_pixel(&h, 32, 32).as_slice(), neutral.as_slice(), "even a neutral tile replaces coarse color");
        assert_eq!(base_pixel(&h, 96, 32), green, "the color uploaded while waiting is preserved");
        assert_eq!(base_pixel(&h, 160, 32), [255, 0, 0, 255], "untouched tiles still show the overview");
    }

    #[test]
    fn rejected_overview_still_applies_detail_tiles() {
        let Ok(mut h) = Headless::new() else { return };
        let kind = DisplayKind::BaseColor;
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((256, 256), 0)], 1);
        let tx = pending_overview(&mut h, 0);
        let green = [0, 255, 0, 255];
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 1, 0, &green.repeat(64 * 64));
        tx.send(Some("overview allocation rejected".into())).unwrap();
        prepare(&mut h);
        assert_eq!(base_pixel(&h, 96, 32), green);
        assert_eq!(base_pixel(&h, 160, 32).as_slice(), kind.default_texel().as_slice());
    }

    #[test]
    fn resized_material_keeps_its_colour_until_detail_arrives_but_a_new_scene_starts_neutral() {
        let Some(mut h) = Headless::for_required_tests() else { return };
        let kind = DisplayKind::BaseColor;
        let green = [0, 255, 0, 255];
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((256, 256), 0)], 1);
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 0, 0, &green.repeat(64 * 64));
        prepare(&mut h);
        h.renderer.update_texture_sets(&h.device, &h.queue, &[((128, 128), 0)], 1, true);
        let seed = h.renderer.display_textures()[0][0];
        let width = seed.width() as usize;

        assert!(width > 1 && width < 128);
        h.renderer.seed_display_unless_written(&h.device, &h.queue, 0, (1, 1), &[]);

        assert_eq!(base_pixel(&h, width / 8, width / 8), green);
        h.renderer.update_texture_sets(&h.device, &h.queue, &[((512, 512), 0)], 1, true);

        assert_eq!(base_pixel(&h, width / 8, width / 8), green);
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((256, 256), 0)], 1);

        assert_eq!(base_pixel(&h, 0, 0).as_slice(), kind.default_texel().as_slice());
    }

    #[test]
    fn clearing_an_overview_discards_old_tiles_even_at_the_same_size() {
        let Ok(mut h) = Headless::new() else { return };
        let kind = DisplayKind::BaseColor;
        let layout = [((256, 256), 0)];
        h.renderer.set_texture_sets(&h.device, &h.queue, &layout, 1);
        let tx = pending_overview(&mut h, 0);
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 1, 0, &[255, 0, 0, 255].repeat(64 * 64));
        assert!(h.renderer.set_texture_sets(&h.device, &h.queue, &layout, 1).is_empty());

        // This is the explicit clear used before submitting details for the new view
        h.renderer.seed_display(&h.device, &h.queue, 0, (1, 1), &[]);
        assert!(tx.send(None).is_err(), "the old overview can no longer be accepted");
        let green = [0, 255, 0, 255];
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 0, 0, &green.repeat(64 * 64));
        prepare(&mut h);
        assert_eq!(base_pixel(&h, 32, 32), green);
        assert_eq!(base_pixel(&h, 96, 32).as_slice(), kind.default_texel().as_slice());
    }

    #[test]
    fn waiting_for_overviews_keeps_only_the_latest_upload_of_each_detail_tile() {
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        const SET_COUNT: usize = 2;
        const UPDATE_COUNT: u8 = 16;
        let kind = DisplayKind::BaseColor;
        let extent = (4 * TILE, 4 * TILE);
        let texels = (TILE * TILE) as usize;
        let sets = [(extent, 0), (extent, 1)];
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &sets, SET_COUNT);
        let [accept, reject] = std::array::from_fn(|set| pending_overview(&mut gpu, set));
        let detail = |round: u8, set: usize, x: u32| [round, set as u8 + 1, x as u8 + 1, 255];

        for round in 1..=UPDATE_COUNT {
            for set in 0..SET_COUNT {
                for x in 0..2 {
                    let bytes = detail(round, set, x).repeat(texels);
                    gpu.renderer.upload_tile(&gpu.device, &gpu.queue, set, kind, x, 0, &bytes);
                }
            }
        }
        let queued_tiles: usize = gpu.renderer.sets.iter().map(|set| set.pending_seed.as_ref().unwrap().tiles.len()).sum();
        eprintln!("retained detail tiles: {queued_tiles}; payload bytes: {}", queued_tiles * texels * kind.bytes_per_texel());

        accept.send(None).unwrap();
        reject.send(Some("overview allocation rejected".into())).unwrap();
        prepare(&mut gpu);

        assert!(!gpu.renderer.awaiting_gpu());
        let maps = gpu.renderer.display_textures();
        for (set, maps) in maps.iter().enumerate() {
            let (_, _, bytes) = crate::readback::Readback::blocking_level(&gpu.device, &gpu.queue, maps[kind as usize], 0).unwrap();
            for x in 0..2 {
                let index = (x * TILE) as usize * kind.bytes_per_texel();
                assert_eq!(bytes[index..index + 4], detail(UPDATE_COUNT, set, x), "the newest upload wins for each tile");
            }
        }
        assert_eq!(queued_tiles, SET_COUNT * 2, "each distinct tile needs only one queued upload");
    }

    #[test]
    fn the_highlight_draws_only_the_highlighted_sets_edges() {
        let line_draws = [(0, 4, 0), (4, 6, 1), (10, 2, 2)];
        let material_sets = [Some(0), Some(1), Some(2)];
        let highlighted = |visible: &[bool]| drawable_ranges(&line_draws, &material_sets, visible, Some(1)).collect::<Vec<_>>();

        assert_eq!(highlighted(&[true; 3]), vec![(4..10, 1)]);
        assert_eq!(highlighted(&[true, false, true]), vec![], "a hidden set shows no highlight");
    }

    #[test]
    fn a_data_view_takes_the_highlight_color_as_it_is() {
        let color = [0.8, 0.25, 0.08];
        let shade = Shade { highlight: Some(SetHighlight { set: 0, color }), exposure_ev: 1.0, ..Shade::default() };

        assert_eq!(highlight_globals(shade.highlight, HIGHLIGHT_OPACITY, &shade, true), [0.8, 0.25, 0.08, HIGHLIGHT_OPACITY]);
        assert_ne!(highlight_globals(shade.highlight, HIGHLIGHT_OPACITY, &shade, false)[..3], color, "the material view undoes exposure and tone mapping");
    }

    #[test]
    fn a_verdict_that_never_comes_counts_as_a_failure() {
        let Some((mut h, tx)) = awaiting() else { return };
        drop(tx);
        prepare(&mut h);
        assert_eq!(base_width(&h), 1);
        assert_eq!(h.renderer.take_memory_failures(), vec![0]);
    }

    /// Compare regional and full mip work after one tile upload on an 8K set.
    #[test]
    #[ignore = "benchmark"]
    fn bench_mips() {
        let Ok(mut h) = Headless::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        h.renderer.set_texture_sets(&h.device, &h.queue, &[((8192, 8192), 0)], 1);
        let tile = [200, 30, 30, 255].repeat(64 * 64);
        h.renderer.upload_tile(&h.device, &h.queue, 0, DisplayKind::BaseColor, 0, 0, &tile);
        prepare(&mut h);
        let _ = h.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let mut regional_times = Vec::new();
        let mut full_times = Vec::new();
        for iteration in 0..10u32 {
            for full in [iteration % 2 == 0, iteration % 2 != 0] {
                h.renderer.upload_tile(&h.device, &h.queue, 0, DisplayKind::BaseColor, 10 + iteration, 10, &tile);
                if full {
                    h.renderer.sets[0].mips_dirty[0] = MipsDirty::All;
                }

                let start = std::time::Instant::now();
                prepare(&mut h);
                let _ = h.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
                let times = if full { &mut full_times } else { &mut regional_times };
                times.push(start.elapsed());
            }
        }
        regional_times.sort_unstable();
        full_times.sort_unstable();
        let median = |times: &[std::time::Duration]| (times[4] + times[5]) / 2;
        eprintln!(
            "bench_mips [{}] 8192^2, 10 paired tiles: regional median {:?}, range {:?}..{:?}; full median {:?}, range {:?}..{:?}",
            h.adapter_name,
            median(&regional_times),
            regional_times[0],
            regional_times[9],
            median(&full_times),
            full_times[0],
            full_times[9]
        );
    }

    #[test]
    fn overflowing_tile_coordinates_do_not_upload_into_the_first_tile() {
        let Ok(mut headless) = Headless::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        headless.renderer.set_texture_sets(&headless.device, &headless.queue, &[((64, 64), 0)], 1);
        let revision = headless.renderer.content_rev;
        let tile = [200, 30, 30, 255].repeat(64 * 64);
        let overflowing_tile = u32::MAX / TILE + 1;

        headless.renderer.upload_tile(&headless.device, &headless.queue, 0, DisplayKind::BaseColor, overflowing_tile, 0, &tile);
        headless.renderer.upload_tile(&headless.device, &headless.queue, 0, DisplayKind::BaseColor, 0, overflowing_tile, &tile);

        assert_eq!(headless.renderer.content_rev, revision);
        assert_eq!(headless.renderer.display_textures()[0][0].width(), 1);
    }

    #[test]
    fn growing_a_uniform_map_preserves_its_encoded_texel_on_the_gpu() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        for kind in DisplayKind::ALL {
            let pixel = kind.default_texel();
            let texture = neutral_tex(&gpu.device, &gpu.queue, (64, 32), display_format(kind), 1, &pixel);
            let (_, _, bytes) = crate::readback::Readback::blocking(&gpu.device, &gpu.queue, &texture.texture).unwrap();
            assert!(bytes.chunks_exact(pixel.len()).all(|value| value == pixel), "{kind:?}");
        }
    }

    #[test]
    fn a_staged_redraw_out_of_memory_restarts_in_the_displayed_maps_and_draws_every_row() {
        use texturecraft_core::{Channel, Layer, LayerKind, Project, TextureSet};
        let Some(mut gpu) = Headless::for_required_tests() else { return };

        // The released UV surface uploads over several viewport frames before the retry can draw
        let size = 2048;
        let mut project = Project::new("Redraw retry", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, size));
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "Paint", LayerKind::Paint, &[Channel::BaseColor]), None, false).unwrap();
        let mesh = Arc::new(texturecraft_geom::primitives::plane(1.0, 1));
        let grid = Arc::new(texturecraft_geom::UvGBuffer::new(&mesh, 0, size, size).unwrap());
        let program = |texel: &[u16; 4]| {
            let mut pixels = texturecraft_compose::PixelStore::default();
            for y in 0..size {
                pixels.layer_mut(id, Channel::BaseColor, (size, size)).set(0, y, texel);
            }
            let mut program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
            program.set_surface_inputs(&mesh, &grid, None).unwrap();
            program
        };

        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((size, size), 0)], 1);

        // Viewport frames until the composite finishes; `frame` runs after each pending one
        fn draw(
            gpu: &mut Headless,
            program: &CompositeProgram,
            mut job: Option<&mut MaterialRedraw>,
            mut frame: impl FnMut(&mut Renderer, Option<&MaterialRedraw>, bool),
        ) {
            for _ in 0..10_000 {
                // Whether the step itself asked for a frame (a strip's wake comes with its fence)
                let woken = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let wake = woken.clone();
                let wake = move || wake.store(true, std::sync::atomic::Ordering::Relaxed);
                match gpu.renderer.composite_step(&gpu.device, &gpu.queue, 0, program, job.as_deref_mut(), wake) {
                    Ok(()) => return,
                    Err(error) => assert!(matches!(error.as_str(), GPU_PIPELINES_PENDING | GPU_SURFACE_PENDING | MATERIAL_REDRAW_PENDING), "{error}"),
                }
                frame(&mut gpu.renderer, job.as_deref(), woken.load(std::sync::atomic::Ordering::Relaxed));
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
            panic!("the composite never finished");
        }
        draw(&mut gpu, &program(&[0, 0, 60_000, u16::MAX]), None, |_, _, _| {});
        gpu.renderer.set_asynchronous_compile(true);
        let displayed = gpu.renderer.display_textures()[0][0].clone();

        let mut job = MaterialRedraw::default();
        let mut failed = false;
        let mut retried = false;
        draw(&mut gpu, &program(&[60_000, 0, 0, u16::MAX]), Some(&mut job), |renderer, job, woken| {
            let job = job.unwrap();
            if failed {
                assert!(job.maps.is_empty(), "no second set of maps after running out of memory");
                if !retried {
                    assert!(woken, "the reset redraw requests the frame that retries it");
                    retried = true;
                }
            } else if job.completed_rows() > 0 {
                renderer.failing_gpu_attempts = 1;
                failed = true;
            }
        });

        assert!(failed, "the redraw ran out of memory after its first strip");
        assert_eq!(job.completed_rows(), size);
        assert!(!job.shows_partial_rows());
        assert_eq!(&displayed, gpu.renderer.display_textures()[0][0], "the strips drew into the displayed maps");

        let (width, _, bytes) = crate::readback::Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
        let row_bytes = width as usize * 4;

        assert!(bytes.chunks(row_bytes).all(|row| row[0] > row[2].saturating_add(64)), "every row of the published map is drawn");
    }

    /// A one-texel map kept across a resize holds the old material, not the default texel: a
    /// neutral tile still replaces it
    #[test]
    fn a_neutral_tile_replaces_a_retained_one_texel_overview() {
        use texturecraft_core::{Channel, Fill, Layer, LayerKind, Project, Source, TextureSet};
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let (device, queue) = (&gpu.device, &gpu.queue);
        let mut project = Project::new("Retained overview", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, 64));
        let id = project.alloc_id();
        let fill = Fill { sources: BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.9, 0.1, 0.1]))]), ..Fill::default() };
        project.insert_layer(0, Layer::new(id, "Red", LayerKind::Fill(fill), &[Channel::BaseColor]), None, false).unwrap();
        let program = CompositeProgram::try_compile_region(&project, &texturecraft_compose::PixelStore::default(), 0, None).unwrap();

        // At display shift 6 the 64 x 64 set shows as one texel, which a compatible resize keeps
        gpu.renderer.set_display_shift(6);
        gpu.renderer.update_texture_sets(device, queue, &[((64, 64), 0)], 1, false);
        gpu.renderer.composite_on_gpu(device, queue, 0, &program).unwrap();
        gpu.renderer.update_texture_sets(device, queue, &[((128, 128), 0)], 1, true);

        assert_eq!(gpu.renderer.display_textures()[0][0].width(), 1);

        let kind = DisplayKind::BaseColor;
        let texel = gpu.renderer.default_texels[kind as usize].clone();
        let tile = texel.repeat((TILE * TILE) as usize);
        gpu.renderer.upload_display_tile(device, queue, 0, kind, 0, 0, &tile, 0);

        assert_eq!(gpu.renderer.display_textures()[0][0].width(), 2, "the neutral tile replaced the retained red texel");
    }

    #[test]
    fn cancelled_material_strips_leave_the_last_display_intact_and_completed_strips_match_a_full_draw() {
        use texturecraft_core::{Channel, Effect, EffectKind, Filter, Layer, LayerKind, Project, TextureSet};
        let Some(mut gpu) = Headless::for_required_tests() else { return };
        let size = 256;
        let mut project = Project::new("Strip boundaries", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, size));
        let id = project.alloc_id();
        let mut layer = Layer::new(id, "Paint", LayerKind::Paint, &[Channel::BaseColor]);
        layer.content_effects.push(Effect::new(project.alloc_id(), EffectKind::Filter(Filter::Blur { radius: 32.0, wrap: false })));
        project.insert_layer(0, layer, None, false).unwrap();
        let mut pixels = texturecraft_compose::PixelStore::default();
        for y in 27..201 {
            for x in 41..193 {
                pixels.layer_mut(id, Channel::BaseColor, (size, size)).set(x, y, &[40000, 0, 18000, u16::MAX]);
            }
        }
        let program = CompositeProgram::try_compile_region(&project, &pixels, 0, None).unwrap();
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((size, size), 0)], 1);
        let blank = gpu.renderer.display_textures()[0][0].clone();
        for cancel in [true, false] {
            let mut job = MaterialRedraw::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let result = gpu.renderer.composite_step(&gpu.device, &gpu.queue, 0, &program, Some(&mut job), || {});
                if result.is_ok() {
                    assert!(!cancel);
                    break;
                }

                assert_eq!(result.unwrap_err(), MATERIAL_REDRAW_PENDING);
                assert_eq!(&blank, gpu.renderer.display_textures()[0][0]);
                assert!(std::time::Instant::now() < deadline, "the redraw stopped advancing in an idle viewport");
                std::thread::yield_now();
                if cancel {
                    break;
                }
            }
        }
        let read = |gpu: &Headless| crate::readback::Readback::blocking(&gpu.device, &gpu.queue, gpu.renderer.display_textures()[0][0]).unwrap();
        let sliced = read(&gpu).2;
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let reference = read(&gpu).2;

        assert!(reference.as_chunks::<4>().0.iter().any(|p| p[0] > 64));
        assert!(sliced.iter().zip(reference).all(|(&a, b)| a.abs_diff(b) <= 1));

        // The first in-place submission can fail after the GPU has written displayed texels
        let mut job = MaterialRedraw::drawn_in_place(0);
        gpu.renderer.failing_gpu_attempts = 1;
        let result = gpu.renderer.composite_step(&gpu.device, &gpu.queue, 0, &program, Some(&mut job), || {});

        assert!(result.is_err());
        assert_eq!(job.completed_rows(), 0);
        assert!(job.shows_partial_rows(), "a replacement must repair the displayed rows even before the first strip completes");
    }

    #[test]
    fn a_regional_gpu_update_populates_the_whole_texture_when_replacing_an_overview() {
        use crate::gpu_composite::CompositeRegion;
        use crate::readback::Readback;
        use std::collections::BTreeMap;
        use texturecraft_compose::PixelStore;
        use texturecraft_core::{Channel, Fill, Layer, LayerKind, Project, Source, TextureSet};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        const DETAIL_SIDE: u32 = 2 * TILE;
        const OVERVIEW_SIDE: u32 = TILE / 2;
        let mut project = Project::new("Regional overview replacement", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, DETAIL_SIDE));
        let id = project.alloc_id();
        let sources = BTreeMap::from([(Channel::BaseColor, Source::Uniform([0.8, 0.2, 0.1]))]);
        let fill = Layer::new(id, "Color", LayerKind::Fill(Fill { sources, ..Fill::default() }), &[Channel::BaseColor]);
        project.insert_layer(0, fill, None, false).unwrap();
        let region = CompositeRegion { min: [0, 0], max: [TILE, TILE] };
        let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, Some(region)).unwrap();
        let kind = DisplayKind::BaseColor;
        let overview = [0, 0, 255, 255].repeat((OVERVIEW_SIDE * OVERVIEW_SIDE) as usize);
        gpu.renderer.set_texture_sets(&gpu.device, &gpu.queue, &[((DETAIL_SIDE, DETAIL_SIDE), 0)], 1);
        gpu.renderer.seed_display(&gpu.device, &gpu.queue, 0, (OVERVIEW_SIDE, OVERVIEW_SIDE), &[(kind, overview)]);
        assert_eq!(base_width(&gpu), OVERVIEW_SIDE, "the regional update starts from an installed overview");

        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let read_detail = |gpu: &Headless| {
            let texture = gpu.renderer.display_textures()[0][kind as usize];
            let (width, height, pixels) = Readback::blocking_level(&gpu.device, &gpu.queue, texture, 0).unwrap();
            assert_eq!((width, height), (DETAIL_SIDE, DETAIL_SIDE));
            pixels
        };
        let regional = read_detail(&gpu);

        program.region = None;
        gpu.renderer.composite_on_gpu(&gpu.device, &gpu.queue, 0, &program).unwrap();
        let full = read_detail(&gpu);
        let outside = ((DETAIL_SIDE * DETAIL_SIDE - 1) as usize) * kind.bytes_per_texel();
        assert_ne!(&full[outside..], kind.default_texel(), "the material reaches outside the requested region");
        assert_eq!(&regional[outside..], &full[outside..], "the replacement must populate the far corner");
        assert!(regional == full, "the replacement matches a full composite");
    }

    #[test]
    fn a_flatten_capture_reuses_one_band_and_preserves_source_rows() {
        use crate::gpu_composite::{FlattenCapture, channel_slot};
        use texturecraft_compose::PixelStore;
        use texturecraft_core::{Channel, Layer, LayerKind, Project, TextureSet};

        let Some(mut gpu) = Headless::for_required_tests() else { return };
        const BAND_ROWS: u32 = 8 * TILE;
        let side = 2 * BAND_ROWS;
        let size = (side, side);
        let channel = Channel::BaseColor;
        let mut project = Project::new("Banded capture", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, side));
        let id = project.alloc_id();
        project.insert_layer(0, Layer::new(id, "Two bands", LayerKind::Paint, &[channel]), None, false).unwrap();
        let mut pixels = PixelStore::default();
        let image = pixels.layer_mut(id, channel, size);
        image.set(0, 0, &[u16::MAX, 0, 0, u16::MAX]);
        image.set(0, BAND_ROWS, &[0, u16::MAX, 0, u16::MAX]);
        let mut program = CompositeProgram::try_compile_flatten(&project, &pixels, 0, &[]).unwrap();
        program.set_capture(FlattenCapture { slot: channel_slot(channel), alone: true, ..FlattenCapture::default() });

        let first = gpu.renderer.capture_on_gpu(&gpu.device, &gpu.queue, (0, size), 0..BAND_ROWS, &program).unwrap();
        let texture = gpu.renderer.capture_texture.clone().unwrap();
        let second = gpu.renderer.capture_on_gpu(&gpu.device, &gpu.queue, (0, size), BAND_ROWS..BAND_ROWS + TILE, &program).unwrap();

        assert_eq!(&first[..4], &[1.0, 0.0, 0.0, 1.0]);
        assert_eq!(&second[..4], &[0.0, 1.0, 0.0, 1.0]);
        assert_eq!(second.len(), (size.0 * TILE * 4) as usize);
        assert_eq!(gpu.renderer.capture_texture.as_ref(), Some(&texture));
        eprintln!("capture texture {} × {} ({} bytes)", texture.width(), texture.height(), u64::from(texture.width()) * u64::from(texture.height()) * 16);
        assert_eq!(texture.height(), BAND_ROWS);
    }

    #[test]
    fn a_neutral_detail_tile_replaces_only_its_part_of_the_material_overview() {
        let Ok(mut h) = Headless::new() else { return };
        let kind = DisplayKind::BaseColor;
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let mut preview = red.repeat(64 * 32);
        preview.extend(blue.repeat(64 * 32));
        h.renderer.set_texture_sets(&h.device, &h.queue, &[((256, 256), 0)], 1);
        h.renderer.seed_display(&h.device, &h.queue, 0, (64, 64), &[(kind, preview)]);
        let neutral = kind.default_texel();
        h.renderer.upload_tile(&h.device, &h.queue, 0, kind, 0, 0, &neutral.repeat(64 * 64));
        let index = DisplayKind::ALL.iter().position(|k| *k == kind).unwrap();
        let tex = h.renderer.display_textures()[0][index];
        let (w, height, pixels) = crate::readback::Readback::blocking_level(&h.device, &h.queue, tex, 0).unwrap();
        assert_eq!((w, height), (256, 256));
        let pixel = |x: usize, y: usize| &pixels[(y * 256 + x) * 4..(y * 256 + x + 1) * 4];
        assert_eq!(pixel(32, 32), neutral);
        assert_eq!(pixel(128, 32), red);
        assert_eq!(pixel(128, 224), blue);
    }

    /// Every mip level below 0 of the `kind` texture of set 0.
    fn mip_levels(h: &Headless, kind: DisplayKind) -> Vec<Vec<u8>> {
        let ki = DisplayKind::ALL.iter().position(|k| *k == kind).unwrap();
        let tex = h.renderer.display_textures()[0][ki];
        let last = mip_count(tex.width().max(tex.height())) - 1;
        (1..=last).map(|l| crate::readback::Readback::blocking_level(&h.device, &h.queue, tex, l).unwrap().2).collect()
    }

    /// Paint `first` tiles of `kind` (an RGBA8 format), settle, then upload each frame of `later`
    /// (its tiles all before one prepare) regionally and compare every level against a forced
    /// full regeneration.
    fn assert_regional_equals_full(kind: DisplayKind, size: (u32, u32), first: &[(u32, u32)], later: &[&[(u32, u32)]]) {
        let Ok(mut h) = Headless::new() else {
            eprintln!("skipping: no GPU adapter");
            return;
        };

        let ki = DisplayKind::ALL.iter().position(|k| *k == kind).unwrap();
        h.renderer.set_texture_sets(&h.device, &h.queue, &[(size, 0)], 1);
        let colour = |i: u32| [(37 * i % 200 + 40) as u8, (91 * i % 200 + 40) as u8, (151 * i % 200 + 40) as u8, 255];
        let up = |h: &mut Headless, i: u32, (tx, ty): (u32, u32)| {
            h.renderer.upload_tile(&h.device, &h.queue, 0, kind, tx, ty, &colour(i).repeat(64 * 64));
        };
        assert!(h.renderer.sets[0].mips_dirty.iter().all(|d| *d == MipsDirty::All), "new textures: every chain stale");
        for (i, t) in (0..).zip(first) {
            up(&mut h, i, *t);
        }
        prepare(&mut h);
        assert!(h.renderer.sets[0].mips_dirty.iter().all(|d| *d == MipsDirty::Clean));
        for (i, frame) in (10..).step_by(10).zip(later) {
            for (j, t) in (i..).zip(*frame) {
                up(&mut h, j, *t);
            }
            assert!(matches!(h.renderer.sets[0].mips_dirty[ki], MipsDirty::Region(_) | MipsDirty::Separate(_)));
            prepare(&mut h);
            assert_eq!(h.renderer.sets[0].mips_dirty[ki], MipsDirty::Clean);
            let regional = mip_levels(&h, kind);
            h.renderer.sets[0].mips_dirty[ki] = MipsDirty::All;
            prepare(&mut h);
            let full = mip_levels(&h, kind);
            for (level, (a, b)) in regional.iter().zip(&full).enumerate() {
                assert_eq!(a, b, "{kind:?} {size:?}, tiles {frame:?}: regional and full mips differ at level {}", level + 1);
            }
        }
    }

    #[test]
    fn regional_mips_match_full() {
        // Include the last column and row to exercise edge clamping
        assert_regional_equals_full(DisplayKind::BaseColor, (512, 512), &[(0, 0), (4, 4), (7, 2)], &[&[(3, 5)], &[(7, 7)]]);
    }

    #[test]
    fn regional_mips_match_full_in_a_linear_format() {
        // Orm uses a linear mip pipeline distinct from base color
        assert_regional_equals_full(DisplayKind::Orm, (512, 512), &[(0, 0), (4, 4)], &[&[(3, 5)], &[(7, 0)]]);
    }

    #[test]
    fn regional_mips_match_full_for_several_tiles_in_one_frame() {
        // Separated regions meet as the mip levels shrink
        assert_regional_equals_full(DisplayKind::BaseColor, (512, 512), &[(2, 2)], &[&[(0, 7), (6, 1), (3, 3)], &[(7, 7), (0, 0)]]);
        assert_regional_equals_full(DisplayKind::Orm, (192, 192), &[(0, 0)], &[&[(2, 0), (0, 2)]]);
    }

    #[test]
    fn regional_mips_match_full_on_non_power_of_two_sets() {
        // Three tiles make odd widths further down the chain
        assert_regional_equals_full(DisplayKind::BaseColor, (192, 64), &[(0, 0)], &[&[(1, 0)], &[(2, 0)]]);
        // Exercise odd dimensions on both axes
        assert_regional_equals_full(DisplayKind::BaseColor, (192, 192), &[(0, 0)], &[&[(1, 1)], &[(2, 2)], &[(0, 2)]]);
    }
}
