# Architecture

TextureCraft is a 3D texture painter: import a mesh, paint PBR material channels on its surface
in layers with masks, bake mesh maps that drive procedural masks, and export game-ready textures.
This document explains how the pieces fit together.

## Crates and layers

```text
L0  core      document model: Project, TextureSet, Layer (paint / fill / group), Mask, Effect,
              Channel, 32 BlendModes with the CPU reference math (blend1/blend3)
L0  texel     TileImage (sparse copy-on-write 64x64 tiles of u16), DilationMap (UV padding),
              deterministic noise, sRGB transfer
L0  geom      SAH BVH, auto-unwrap and UV seams, over craft-mesh-ops from craft-libs: Mesh (+ MikkTSpace
              tangents), primitives, UvGBuffer, OrbitCamera
L1  compose   the layer-stack compositor (CPU, per tile, rayon), patterns, display conversion
L1  bake      AO, curvature, thickness, world normal, position, ID, normal and height bakers
              (rays batched through a Tracer: CPU oracle or the render crate's GPU baker)
L2  paint     strokes -> stamps, camera visibility, texture-space rasterization, commit
L2  formats   mesh import (glTF/GLB, OBJ, PLY, STL), texture export presets, .tcraft projects,
              image resources
L3  engine    Session (document + caches + history + tools), the command registry
L3  render    wgpu viewport renderer (PBR, IBL, post effects, UV view), headless renders,
              GPU path tracing and GPU mesh-map ray casts (compute)
L4  automation MCP server, JSON-lines RPC, bridge to the running app
L5  ui-egui   the egui shell (swappable)
    apps      texturecraft (desktop), texturecraft-cli, texturecraft-web
```

`cargo xtask layers` enforces that a crate depends only on lower layers and that nothing below
`ui-egui` touches egui, eframe, winit or rfd.

Features with both CPU and GPU paths can measure the cost of device startup, scene upload and resident execution at their caller boundary. The routing guide provides the calibration command and the measured brackets. [CPU/GPU routing measurements](optimization-refactor/performance-routing.md)

## The UV-space G-buffer: one source of truth

For every texture set (one per mesh material) `geom::UvGBuffer` rasterizes the mesh's UV layout
once: each texel knows which triangle covers its center and where on it (barycentrics). From that
every texel has a world position, a shading normal and a tangent frame. Painting, compositing,
procedural masks, baking and UV padding all read the same buffer, so they agree exactly on which
texel is which surface point. Texels whose centers fall outside UV islands are filled by padding
(`texel::DilationMap`, a multi-source BFS computed once per layout).

## Painting

1. A `paint::Stroke` turns pointer samples into world-space stamps: picking through the BVH,
   lazy mouse, spacing measured along the surface (re-projected and re-picked so stamps stay on
   the mesh, resampled in screen space across silhouettes), jitter and mirror symmetry.
2. `paint::rasterize` gathers the triangles within each stamp's volume (BVH box query) and
   accumulates the brush alpha into a texture-space stroke mask for every covered texel inside the
   stamp's oriented box. Because stamps live in 3D, strokes cross UV seams without gaps. A CPU
   eye-distance buffer (`EyeDepth`, rendered once per stroke) keeps paint off surfaces the camera
   can't see; angle fade and backface culling soften grazing surfaces.
3. While dragging, the compositor reads the stroke mask as a live preview. On release,
   `paint::commit` blends it into the layer's tiles with premultiplied "over" (or scales them down
   when erasing); only touched tiles are un-shared. Strokes in the 2D view use UV-space stamps.

## GPU pipeline cache

Create TextureCraft render and compute pipelines through the device's `CachedPipelines` methods.
The desktop opens the cache before it creates the viewport renderer. The viewport and its previews
share compiled compositor variants and spatial filter kernels on the same device. The native baker
and headless renderers open caches for their own devices. Devices with pipeline caches share one
wgpu instance because resource IDs belong to the instance. Each headless OpenGL adapter gets its
own instance so concurrent renders have independent EGL contexts.

On native hardware, the compile queue gives the selected texture set and active brush priority
over background work. An interactive request for the same variant can move that compile ahead
in the queue. Pool workers take requested previews ahead of speculative compiles. The desktop
also prepares the Blur shelf material and a fill using a Dirt generator mask without rendering
their pixels. If painting starts
before its kernel is ready, the stroke can take its queued compile or wait for that kernel.

On Vulkan, TextureCraft stores driver pipeline data in the user's shader cache directory. A later
process on the same adapter, driver and app version can reuse it. New variants compile on first
use. Other backends use the caching facilities their drivers provide. This cache holds compiled
programs. Layer pixels and material previews have their own lifetimes and memory accounting.

## Compositing

`compose::composite_tiles` evaluates a texture set's stack per 64x64 tile in parallel. For each
covered texel it walks the stack bottom to top: paint layers are unpremultiplied from their
(value, coverage) tiles, fill layers evaluate uniform values, procedurals (through UV, tri-planar,
planar, spherical or cylindrical projections) or image resources; masks evaluate their effect
stack (painted bitmaps, fills, mesh-map generators, levels, filters, ID color selection,
compare); a layer's geometry mask (mesh part names) zeroes its mask on texels whose triangle, from
the UV G-buffer, lies in another part; each enabled channel blends with its mode and opacity. Only
dirty tiles are recomposited. Interactive CPU evaluation works in bounded groups when filters
need neighboring tiles. The viewport prioritizes touched tiles during display conversion and
limits the aligned payload it queues in one frame. On an eligible GPU layer stack, two distant
edits can use separate dispatches when their filter-expanded regions save enough work. Each
dispatch samples the same layer inputs and retains the surrounding display pixels.

Flatten layer, Flatten folder, Flatten all instances and Clone from layer work out their pixels on
the GPU while GPU compositing is on: `engine::flatten_device` is the hook, which the desktop app (its
viewport device) and the CLI and MCP server (`automation::headless_flattener`, a device of its own)
set. `render::gpu_flatten` runs the compositor's capture programs, which write four f32 per texel
instead of the display maps, in bands of rows. The renderer reuses a texture that holds one band.
A capture returns a layer's content times its mask over nothing (over
the stack below it, composited as usual, when it reads anchor points or the stack or lights its own
material), or one channel's composited value over the layers drawn before a folder, or over black or
white (every slot started again where the folder draws when a layer in it reads anchor points or the
stack). A folder's mask, with its geometry and height parts, is captured where its group opens, over
the stack composited below it. The probes draw copies of what they change (the folders holding the
target and the target's content; a paint layer's copy shares its tiles), so other instances keep
drawing the layers as they are. They draw the folders holding the target, and a flattened folder,
whole: their masks still publish their anchor points but hide nothing (`OPEN_GROUP`). The target and
the folders holding it are flattened as if shown, on the GPU and on the CPU. The CPU flattens only when
GPU compositing is off, the adapter cannot composite, or on the web (the result is read back with a
blocking wait). Otherwise a case the GPU cannot flatten (anything the GPU compositor does not compile)
stops the flatten with its reason. Out of GPU memory, a
capture frees its texture and the compositor's buffers and tries once more. Eligible native smudge
and clone strokes can have the GPU compositor prepare their pickup source. The CPU compositor
also supports pickup and serves layer thumbnails and export.

The CPU compositor is the reference for everything users see and export. Export
(`formats::export`) reads the same composite, adds height-to-normal (Sobel) combined with the
normal channel and baked normals by reoriented normal mapping, and packs channels per preset.

### Layer-panel thumbnails

The Layers panel shows each layer's content (in the displayed channel), its mask and every effect
stage as small pictures. `compose::thumb::render` runs the same compositor on a *cut* copy of the
project: the requested layer is forced visible at Normal / 100 %, without its mask for content,
and with its effect list truncated after the previewed effect (a hidden effect shows the result
it bypasses). Lower layers remain available when the preview reads anchor points; only the requested
layer is drawn. Instances use their source's channels. Paint and fill layers are flattened to
(value, coverage), so empty texels are transparent; folders composite their children. Colors are
encoded linear to sRGB, data channels raw. Everything is evaluated on a 64 px G-buffer of the mesh
(painted tiles are resampled), never at the set's resolution, and the main composite is never touched.

`engine::thumbs::ThumbSnapshots` keeps the inputs: an immutable `ThumbSnapshot` (the project,
copy-on-write pixel tiles, baked maps, images and the cached 64 px G-buffer) is rebuilt only when
the document really differs (compared at most every 120 ms while it keeps changing, and not while a
stroke runs). A rebuild for paint alone moves only the revisions of the pictures that read the
painted layers, so the other pictures stay. The UI's framework thumbnail store renders the pictures
as jobs off the UI thread (stepped inline on wasm32), keeps the out-of-date picture on screen until
its replacement arrives, asks only for rows on screen and drops the jobs of rows that scrolled away;
a replaced snapshot cancels its running renders. Baked-map changes are checked by shared buffer
identity, without scanning full-resolution float arrays on the UI thread. Run `perf::bench_layer_thumbs_4k` in release mode to measure snapshot
construction and content, mask and stage rendering on a ten-layer 4096 set. Run
`thumbs::tests::benchmark_unchanged_4k_baked_snapshot` to measure comparisons with 256 MiB of baked maps.

## Undo

`Session::edit` snapshots the `Document` (project + pixels + baked maps + resources) before a
change and restores it if the change fails. Pixel images are copy-on-write at two levels: an
image's tile table and each 64×64 tile are `Arc`-shared, so cloning an image costs one
reference-count bump. Unchanged tables and tiles stay shared across undo steps; the
first write to a cloned image copies its table. Mutable access to an existing shared tile also
copies that tile's texels.

## Rendering

`render::Renderer` draws the mesh with metal/roughness PBR, GGX specular with height-correlated
Smith visibility, Lambert diffuse, the analytic split-sum environment BRDF, horizon fading, baked
AO, height-to-normal and the painted normal channel. The environment supplies a prefiltered mip
chain for specular and nine spherical-harmonic coefficients for diffuse. A native viewport prepares
lighting changes on a worker and shows the previous environment until both parts are ready. Large
imported HDRs can use compute on the existing device. The CPU path also serves small imports,
procedural skies, software renderers and the browser. Headless lighting changes complete synchronously.

Debug views show any channel, any baked mesh map or a UV checker. The 2D view draws the UV layout
with the material and a wireframe. The drawing passes support Vulkan, Metal, DX12, WebGPU and
WebGL2. `render::headless` renders without a window for the CLI, MCP and tests.

Displacement draws a dense, flat subdivision of the mesh (wgpu has no tessellation stage) and moves
it along the normals by the height channel in the vertex shader of the 3D view and of the
key-light shadow pass (`shaders/displace.wgsl`, shared by both). Rendering mode's path tracers
(`render::trace` on the CPU, `render::gpu_trace` on the GPU) trace the same displaced copy, built
on the CPU by `render::displace` from the composited height.

## MaterialCraft materials

A fill can carry a `MaterialLink` (`core::layer`): a MaterialCraft graph whose cooked maps are the
fill's image sources. `engine::link_cmds` imports a procedural MCMAT v3 by asking MaterialCraft to bake the entry graph. It keeps the archive and the interface reported by the CLI with the layer. Parameter edits can re-cook at the texture set's resolution. After a bake or a resize, run `material.link.cook` to use the new mesh maps or resolution. Each bake installs fresh map resources so duplicates, undo and redo preserve their own results. Both apps use the shared `craft-mcmat` library and communicate through the CLI.

## Commands and automation

Every action is a `CommandSpec` in `engine::commands` (id, label, menu path, shortcut, params doc,
enabled predicate, run). The menus, shortcuts, the desktop app's control channel
(`--control <port>`), the CLI and the MCP server all execute commands by id, so an agent can do
anything a user can and verify it through `project.inspect`. See
[`control-protocol.md`](control-protocol.md).
