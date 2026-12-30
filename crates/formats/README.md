# texturecraft-formats

File formats for TextureCraft: mesh import and export, texture export with presets, and the
`.tcraft` project file. Every reader takes untrusted bytes and returns `Result`; nothing panics on bad
input. Byte-based functions work on every target (the web build loads and saves through bytes);
path-based functions are native only (`#[cfg(not(target_arch = "wasm32"))]`).

## Public API

### Mesh import (`mesh_import`)

```rust
pub fn import_mesh_bytes(file_name: &str, bytes: &[u8]) -> Result<ImportedMesh>;
pub fn import_mesh(path: &Path) -> Result<ImportedMesh>;            // native, = read_mesh_file + import_mesh_bytes
pub fn self_contained_mesh(name: &str, bytes: Vec<u8>, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<MeshFile>;
pub fn read_mesh_file(path: &Path) -> Result<MeshFile>;             // native
pub struct MeshFile { pub name: String, pub bytes: Vec<u8>, pub warnings: Vec<String> }
pub struct ImportedMesh { pub mesh: Mesh, pub report: MeshReport }
pub struct MeshReport {
    pub triangles: usize, pub vertices: usize, pub materials: usize,
    pub uvs_generated: bool, pub uv_sets: usize, pub uv_out_of_range: usize, pub overlap_ratio: f32,
    pub zero_area_uv_triangles: usize, pub warnings: Vec<String>,
}
```

| Format | Notes |
|---|---|
| `.glb` / `.gltf` | Default scene's node tree flattened to world space; normals by inverse transpose; winding flipped under mirroring transforms; one submesh per material (`Default` for none, `Material_<i>` when unnamed); missing normals are flat (glTF rule). Bytes: GLB or data-URI buffers and images; `self_contained_mesh` folds a `.gltf`'s `.bin` files and images from its folder in as data URIs (files outside the folder are never read). The working layout uses TEXCOORD_0. Additional UV sets stay aligned with the vertices, with zero coordinates where a primitive lacks a set. Triangle primitives only; sparse accessors are refused. Cameras (perspective `yfov`, orthographic `ymag`) become `ImportedMesh::cameras`. |
| `.fbx` | FBX 6.x and 7.x, binary (32- and 64-bit node records, zlib arrays) and ASCII. Every `Mesh` geometry connected to a Model, with the Model hierarchy's transforms (`Lcl Translation/Rotation/Scaling`, `RotationOrder`, `Pre/PostRotation`, pivots and offsets, geometric transform); normals and UV set 0 from the layer elements (`ByPolygonVertex`, `ByControlPoint`, `ByPolygon`, `AllSame`; `Direct` / `IndexToDirect`); per-polygon materials named by the Materials connected to the Model. Units (`UnitScaleFactor`, cm by default) become meters and the axis system becomes Y up. Camera Models become cameras (looking down +X; lens from the Camera NodeAttribute or, in FBX 6, the Model: `FocalLength` over `FilmHeight`, else `FieldOfViewY` / `FieldOfView`; `CameraProjectionType` 1 orthographic); FBX 6's Producer views are skipped. Materials bring `DiffuseColor` × `DiffuseFactor` and the diffuse texture, embedded or a file: `self_contained_mesh` packages an FBX with the texture files it names (`RelativeFilename`, else the file name of `FileName`) found in its folder, a stored zip that still reads as `.fbx`. FBX 5 and older are refused. |
| `.dae` | COLLADA: `triangles`, `polylist`, `polygons` (holes ignored) with `VERTEX` / `NORMAL` / `TEXCOORD` inputs at any offset (lowest `set`); materials by `bind_material` symbol; the visual scene's node tree (`matrix`, `translate`, `rotate`, `scale`, `lookat`, `instance_node`, skinned `instance_controller` with its bind shape); `instance_camera` (perspective `yfov` or `xfov` + `aspect_ratio`, orthographic `ymag` or `xmag` + `aspect_ratio`) as cameras; `unit` to meters, `Z_UP` / `X_UP` to Y up. Lines and strips are skipped with a warning. |
| `.usda` / `.usdc` / `.usd` / `.usdz` | USD, text or Crate binary (0.4.0 and newer: LZ4 sections, compressed integer and float arrays, inlined values; `.usd` by magic) or a usdz package (its first layer). Every defined, active, non-guide, visible `Mesh` prim: points, faceVertexCounts/Indices (holes skipped, n-gons fanned), normals (`primvars:normals` or `normals`) and UVs (`primvars:st`, `st0`, `UVMap`, `uv` or the first `texCoord2f[]` primvar), indexed or not, any interpolation; `orientation = leftHanded`. Xform ops (`translate`, `scale`, `rotateX/Y/Z`, the six `rotateXYZ` orders, `orient`, `transform`, `!invert!`, `!resetXformStack!`) by `xformOpOrder`. Material names from `material:binding` (inherited) and `materialBind` GeomSubsets. Internal references compose (`class` prims are only drawn through them); time samples use the first sample. Stage `metersPerUnit` (fallback 0.01, as in USD) and `upAxis` become meters, Y up. `Camera` prims (`focalLength` over `verticalAperture`, `projection`) become cameras. Skipped with a warning: external references and payloads, variant sets, PointInstancers. Decoded data is capped at 2 GiB. `self_contained_mesh` packages a loose layer whose UsdPreviewSurface base color textures sit in its folder into a `.usdz` with them, so high polys keep their textures. |
| `.obj` | Triangulated, one vertex per unique `v/vt/vn`, **v flipped** (OBJ is bottom-left). Material names come from `usemtl` (MTL files are never read; they only carry shading data). |
| `.ply` | ascii, binary little/big endian; `x y z`, `nx ny nz`, `s t` / `u v` / `texture_u texture_v`; n-gons fan-triangulated. |
| `.stl` | ascii and binary (size-checked, so binary files whose header says `solid` work); flat normals; no UVs. |

On import and project reopen, additional glTF UV arrays share the native **Max RAM for file work**
allowance measured after decoding the scene. This includes padding on instances without those
sets and spare array capacity. Restoring or rebuilding the working layout also budgets for a
second copy split at every triangle corner. This is separate from the archive limit and does
not limit total process memory. The browser has no available RAM reading and relies on fallible
array reservations. UV-tiled projects keep additional layouts on the source mesh only.
When opening an existing project, exceeding the allowance for additional UV sets leaves
the working layout intact. The importer warns and `session.inspect` reports the number of omitted layouts. The
embedded file keeps them for a later reopen with more memory. Fresh imports and mesh
replacement still refuse over-budget layouts.

The glTF reader decodes up to eight consecutive UV sets per primitive. The importer warns
when it reaches this limit because the reader cannot tell whether another set was present.
High-poly and cage attachments keep their original bytes in the project. Baking uses the
first UV set. The importer drops the other decoded sets before flattening instances or
joining high-poly meshes, so those operations need no secondary UV arrays.

FBX and COLLADA polygons are fan-triangulated with one vertex per unique corner. Missing
normals (OBJ/PLY/FBX/COLLADA) are smooth over welded positions. Missing UVs run
`texturecraft_geom::unwrap::auto_unwrap` (charts within 60° of their seed normal, principal-axis
rotation, shelf packing per material with one texel density). Tangents are MikkTSpace. File size
and triangle count are bounded only by memory and the 32-bit vertex and triangle indices (USD
also by the USD reader's 2 GiB of decoded data); meshes
whose triangles are all degenerate are refused (MikkTSpace crashes on them).

### Mesh export (`mesh_export`)

```rust
pub fn obj_bytes(mesh: &Mesh, name: &str) -> Result<Vec<u8>>;
pub fn obj_with_mtl(mesh: &Mesh, name: &str, stem: &str, textures: &[Vec<ExportedFile>]) -> Result<(Vec<u8>, NamedFiles)>;
pub fn glb_bytes(mesh: &Mesh, name: &str, textures: &[GlbTextures]) -> Result<Vec<u8>>;
pub fn glb_export_options() -> ExportOptions;                     // render GlbTextures with these
pub struct GlbTextures { pub base_color, pub orm, pub normal, pub emissive: Option<Vec<u8>> }  // PNG
pub fn usd_bytes(mesh: &Mesh, name: &str, textures: &[Vec<ExportedFile>], format: UsdFormat) -> Result<UsdExport>;
pub fn usd_export_options() -> ExportOptions;                     // render each material's textures with these
pub enum UsdFormat { Usda, Usdc, Usdz }
pub struct UsdExport { pub bytes: Vec<u8>, pub textures: Vec<(String, Vec<u8>)> }  // textures: usda/usdc only
pub fn usd_texture_bindings(set: &TextureSet, opts: &ExportOptions, project_normal: NormalFormat, files: &[PlannedFile]) -> Vec<UsdTextureBinding>;  // which UsdPreviewSurface input reads which output of which exported file
pub fn usd_layer_with_textures(mesh: &Mesh, name: &str, bindings: &[Vec<UsdTextureBinding>]) -> Result<Vec<u8>>;  // binary `.usd` (Crate) only; material m reads bindings[m] as ./<file>
pub struct UsdTextureBinding { /* opaque */ }
```

OBJ export propagates shared writer validation and limit errors rather than returning empty bytes.
An unsuccessful OBJ export returns no material library or texture files.

USD: one `Mesh` prim (vertex normals and `primvars:st`, `subdivisionScheme = "none"`), one
`materialBind` GeomSubset per material when there are several, and a UsdPreviewSurface material
per material with a UsdUVTexture per map (base color and emissive sRGB; roughness, metallic,
OpenGL normal with scale 2 / bias -1, opacity, clear coat and clear coat roughness raw; black
emissive maps dropped, and both clear coat maps when the coat is black). Meters, Y up.
`.usdc` is a Crate 0.8.0 file; `.usdz` is that layer first plus the PNGs, stored uncompressed at
64-byte aligned offsets; `.usda` / `.usdc` reference `<name>_<material>_<slot>.png` next to the
layer.
`usd_layer_with_textures` writes the same scene as a binary `.usd` (Crate) whose materials read texture files the
caller already wrote (the Export textures window's USD asset): `usd_texture_bindings` binds base
color, roughness, metallic, normal (scale/bias for the file's green convention), emissive color,
opacity, clear coat and clear coat roughness by what each map of the template holds, each reading
the `rgb`, `r`, `g`, `b` or `a` output of its file; one texture shader per file, so packed maps work.

GLB: one primitive per submesh, one metallic-roughness material per mesh material with its
textures embedded in the binary chunk (base color sRGB, `alphaMode: BLEND` when it has alpha;
ORM as occlusion + metallic-roughness; OpenGL normal; emissive only when not black).

### Texture export (`export`, `presets`)

```rust
pub fn list_outputs(project: &Project, ts: usize, mesh_name: &str, opts: &ExportOptions) -> Result<Vec<PlannedFile>>;
pub fn render_maps(input: &ExportInput, opts: &ExportOptions) -> Result<Vec<ExportedFile>>;
pub fn write_files(files: &[ExportedFile], dir: &Path) -> Result<Vec<PathBuf>>;   // native, atomic
pub fn builtin_presets() -> Vec<ExportPreset>;
pub fn builtin_preset(name: &str) -> Option<ExportPreset>;
pub fn preset_from_json(json: &str) -> Result<ExportPreset>;
pub fn preset_to_json(preset: &ExportPreset) -> Result<String>;
```

- `ExportPreset { name, maps: Vec<MapSpec> }`, `MapSpec { file, format, bit_depth, channels: Vec<(Dest, SourceRef)>, inverted: Vec<Dest> }`
  (serde JSON, so presets can be user files).
- `Dest`: `R G B A` or `L` (gray; `L` + `A` = gray + alpha).
- `SourceRef`: `Channel { channel, component }` (`Normal` = the **final** normal in the export
  normal format), `Virtual { map, component }` (`NormalOpenGl`, `NormalDirectX`, `Glossiness` =
  1 − roughness, `AoMixed` = baked AO × AO channel, `F0` = 0.08 × specular level),
  `Baked { map, component }`, `Constant(f32)`.
- `ExportOptions::new(preset)` accepts format and bit-depth overrides, per-map settings in
  `maps`, dithering, padding, size and normal format.
  `Padding::{None, Dilation(n), DilationDefault(n), DilationDiffusion(n), Infinite}`; `size` must be a power of two
  (box filter down, bilinear up).
- File templates: `$project`, `$mesh`, `$textureSet`, `$channel`, `$colorSpace`; names are
  sanitized: ASCII keeps `[A-Za-z0-9_.-]`, other alphabets keep their characters except controls,
  spaces and text direction marks, and the rest becomes `_`. Each stem and folder component has a
  200-byte limit. Reserved device names get a `_` prefix. Within a set, names that differ only by
  canonical Unicode spelling or the case comparison get `_2`, `_3`, … plus a warning. The export
  keeps the original spelling in the names it writes. Full case folds such as `ß` to `ss` are
  outside this comparison.
- A map is written only when one of its sources has data in the texture set (channel present,
  map baked, …); alpha from a missing channel is dropped.
- Formats: PNG 8/16, JPEG 8 (q 95), JNG 8 (JPEG colour,
  deflate alpha), PGM 8/16 (gray; colour becomes luminance), TGA 8, TIFF 8/16/32f, BMP 8,
  WebP 8 (lossless), PSD 8/16, EXR 16f/32f (`Y`, `YA`, `RGB`, `RGBA`, ZIP), HDR 32f.
  PSD writes one file per texture set or UV tile, with each output map stored as a layer.
  For tiled sets, `ExportOptions::atlas` writes one document for the whole set. Smaller maps
  keep their sizes and align to the top left of the canvas. A `/` in a map
  name creates a layer group inside the PSD. 8-bit files can be dithered
  (`ExportOptions::dither`, an 8×8 ordered pattern). When `ExportOptions::color_space` is unset,
  color maps default to sRGB in integer files and linear Rec.709 in float files. An explicit
  override can select another supported space. PGM writes sRGB or linear Rec.709 luminance and
  falls back to linear Rec.709 when an ACES space is requested. Data maps are linear, and height
  is stored as `h · 0.5 + 0.5`.
- Final normal: Sobel normal from the height channel (strength = `height_strength`; with 1, a
  height change of 1 over 1/16 of the texture width tilts 45°; `+Y` up the image), combined with
  the normal channel, then with the baked normal map, by Reoriented Normal Mapping. DirectX
  flips green.

File names may hold folders: `/` separates folder names inside the output directory (each one
sanitized; a backslash, `..`, a leading `/` and empty folder names are refused), and the folders
are created when the files are written.

Built-in presets (each one lists the public specification its packing follows in `src/presets.rs`):

| Preset | Files (`$mesh_$textureSet_…`) |
|---|---|
| Document channels + Normal + AO (No Alpha) | one per document channel (`$channel`), plus `normal` and `ambientOcclusion` (mixed) |
| glTF PBR Metal Roughness | `BaseColor` (sRGB, A = opacity), `OcclusionRoughnessMetallic`, `Normal` (OpenGL), `Emissive` (if present) |
| Unreal Engine (Packed) | `BaseColor`, `OcclusionRoughnessMetallic`, `Normal` (DirectX) |
| Unity HDRP (Mask Map) | `BaseMap`, `MaskMap` (R metal, G AO, B detail = 0, A smoothness), `Normal` (OpenGL) |
| Unity Standard (Metallic Smoothness) | `Albedo`, `MetallicSmoothness` (R metal, A smoothness), `Normal` (OpenGL), `Occlusion` |
| Blender (Principled BSDF) | `BaseColor`, `Metallic`, `Roughness`, `Normal` (OpenGL), `Height` (16-bit), `Emission`, `Specular` |
| Godot 4 (ORM) | `albedo` (A = opacity), `orm` (R AO, G roughness, B metal), `normal` (OpenGL), `emission` |
| OpenPBR (separate maps) | one map per OpenPBR Surface input the set has: `base_color`, `base_metalness`, `specular_roughness`, `specular_roughness_anisotropy`, `coat_weight`, `coat_roughness`, `fuzz_weight`, `fuzz_color`, `fuzz_roughness`, `transmission_weight`, `subsurface_weight`, `emission_color`, `geometry_opacity`, `geometry_normal` (OpenGL), `height` (16-bit) |
| Unity URP Lit (Metallic Smoothness) | `BaseMap`, `MetallicMap` (R metal, A smoothness), `NormalMap` (OpenGL), `OcclusionMap`, `EmissionMap` |
| USD Preview Surface (separate maps) | one map per UsdPreviewSurface input the set has, named like it: `diffuseColor`, `emissiveColor`, `metallic`, `roughness`, `normal` (OpenGL), `occlusion`, `opacity`, `clearcoat`, `clearcoatRoughness` |
| Unreal Engine Subsurface Profile (Packed) | `BaseColor` (no alpha), `OcclusionRoughnessMetallic`, `Normal` (DirectX), `SubsurfaceMask` (scatter weight, for the Opacity input) |
| glTF Specular Glossiness (archived extension) | `Diffuse` (A = opacity), `SpecularGlossiness` (RGB specular, A glossiness, from the set's own channels), `Normal` (OpenGL), `Occlusion`, `Emissive` |
| Redshift Standard Material (separate maps) | separate maps for the listed inputs when the set supplies their sources: `BaseColor`, `Metalness`, `ReflectionRoughness`, `Normal` (OpenGL), `EmissionColor`, `Opacity`, `SubsurfaceWeight`, `CoatWeight`, `CoatRoughness`, `SheenWeight`, `SheenColor`, `SheenRoughness` |
| Roblox SurfaceAppearance (separate maps) | `Color` (A = opacity), `Normal` (OpenGL), `Metalness`, `Roughness` |
| Sketchfab Metalness (separate maps) | `BaseColor` (no alpha), `Metalness`, `Roughness`, `Normal` (DirectX), `AmbientOcclusion`, `Emission` |
| Separate maps | one file per channel, gray where scalar, height 16-bit |
| Mesh maps | every baked map (`$channel` = map id), 16-bit |

The preset column gives the stable automation and saved-setting names. When a user preset shares
a table name, that name selects the user preset so saved settings keep working. To select the
built-in through automation, pass the exact `name` from its `builtin: true` entry in
`export.presets`.

The export window describes four templates by their output. **Packed maps with a scattering mask**
targets Unreal Engine's subsurface input. **Separate coat, sheen and scattering maps** targets Redshift.
**Four maps with opacity in color** targets Roblox, and **Six maps with a negative-Y normal**
targets Sketchfab.

### Project file (`project_file`)

```rust
pub struct ProjectFile {
    pub project: Project, pub pixels: PixelStore, pub baked: BTreeMap<usize, BakedMaps>,
    pub mesh: Option<(String /* ext */, Vec<u8>)>, pub mesh_uvs: Option<Vec<Vec2>>,
    pub thumbnail: Option<Vec<u8>>,
    pub warnings: Vec<String>, // Import warnings, never saved
}
pub fn save_project_bytes(pf: &ProjectFile) -> Result<Vec<u8>>;
pub fn load_project_bytes(bytes: &[u8]) -> Result<ProjectFile>;
pub fn save_project(path: &Path, pf: &ProjectFile) -> Result<()>;   // native, atomic
pub fn load_project(path: &Path) -> Result<ProjectFile>;            // native
pub fn set_project_open_limit_gib(limit_gib: u32);                 // subsequent loads, minimum 1 GiB
pub fn project_open_limit_gib() -> u32;
```

`.tcraft` layout (zip, deflate):

| Entry | Content |
|---|---|
| `project.json` | serde JSON of `Project` |
| `mesh.<ext>` | the original mesh file bytes (absent for `builtin:<id>` meshes) |
| `uv_layout.bin` | generated UVs for an explicitly rebuilt mesh (format 4) |
| `pixels/layer_<id>_<channelId>.bin` | painted layer (or content paint effect) channel |
| `pixels/mask_<id>.bin` | painted mask effect |
| `baked/<ts>_<mapId>.bin` | baked mesh map of texture set `<ts>` |
| `thumbnail.png` | optional, stored |

Paint and bake `.bin` entries use a `TCTX` header with version, width, height, components and tile
count (u32 LE each), then per
allocated 64×64 tile `tx`, `ty` (u32 LE) and the raw `u16` LE components (sparse, lossless).
Baked maps: the same header with 0 tiles, then `width × height × components` f32 LE.

Project format version 2 stores baked maps in uniform UV tile blocks, independent of working
tile-resolution overrides. Older projects load their stored bake pixels as-is, without converting
the old layout; their appearance may change until rebaked. Painted layers and cage/skew correction
maps retain their working atlas layout.

Project format version 3 stores baked bent normal maps in tangent space (OpenGL green, like the
normal map). Version 2 and older files held them in world space: loading drops those maps, keeps
the bake settings and warns that the Bent Normals map needs a re-bake.

Project format version 4 saves rebuilt mesh UVs so reopening can use the same layout. The
`uv_layout.bin` entry starts with `TCUV`, followed by the layout version and corner count (u32 LE).
Each triangle corner has one little-endian f32 pair in imported index order.

Loading runs `Project::validate`, refuses a newer `format_version` (`FormatError::NewerVersion`),
checks every tile against its texture set's resolution and component count, rejects repeated or
out-of-range tiles and trailing data, and drops pixels of layers that are in no stack. Total
decompressed project data is limited to 8 GiB by default. Settings › Project › Max project size on
open changes this limit, in GiB, independently of the save CPU and RAM preferences. Each load keeps
the limit it started with; individual resource, mesh, image and entry-count limits still apply.
The limit counts file data, including binary headers and tile coordinates, rather than peak process
memory. Saves and autosaves are not refused by this open limit; raise it to reopen a larger project.

Opening checks the sum of all declared ZIP payload sizes before decompression, including unknown
entries, and checks actual reads against the same limit independently. Overlapping ZIP entries are
rejected. ZIP indexing is restricted to the final 32 MiB with a 64 MiB read allowance before the
100,000-entry limit can be checked. Baked-map dimensions must agree with the entry size; float data
is read in bounded chunks with fallible allocation. Nested archives are not recursively extracted
by the project reader. Subsequent image and mesh decoding has separate format-specific limits;
the project-open limit is not a combined budget for those decoded assets or the application's heap.

Native saves compress entries in parallel within the configured CPU allowance and an estimated
in-flight byte budget. Stored resources and entries larger than that budget stream directly into
the destination without a whole-entry temporary buffer. The save RAM percentage is an estimate,
excluding compressor, allocator and project-snapshot overhead; it is not a peak process memory cap.

Unreadable bake settings fall back to defaults field by field while readable settings and project
content are retained. Legacy baked-map filenames remain readable; unsupported baked-map types are
skipped. Recovery adds a warning to `ProjectFile::warnings`, displayed in the session log when the
project opens. Structural errors and corrupt pixel data still fail validation.
