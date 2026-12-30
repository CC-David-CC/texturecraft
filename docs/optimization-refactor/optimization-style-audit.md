# Rust style and optimization audit

The earlier pass reviewed performance across all 15 workspace packages. This audit found style defects in its own changes and two gaps in the bake implementation. The branch still uses the existing crate set, pinned craft-libs revision and egui framework. [Style guide](../../CODE_STYLE.md) · [Previous performance measurements](optimization-followthrough.md)

## Retroactive style coverage

The initial inventory parsed 1,650 Rust files under `apps/`, `crates/` and `xtask/`, including tests, examples and build scripts. In added or edited lines it found 34 missing blank lines after multiline guards, two adjacent function declarations and 21 ordinary comments ending in periods. File moves from the earlier test consolidation were matched against their original contents. Rustfmt had passed with those cases present.

The final scan parsed 1,658 workspace Rust files. It found zero missing separators after the multiline guards it checked or between adjacent function declarations. It recognized `let … else` and `if` blocks ending in `return`, `break` or `continue` whose closing brace is on its own line. It inspected local functions, methods, traits and inline modules. Attributes and documentation stayed attached to their declarations. In 108 tracked Rust files, removing only blank lines produced a byte-for-byte match with the branch base. Macro input tokens and generated code were outside the scan. Review of the edited algorithms also named the filtered-chunk and lookahead limits, distant-edit area threshold, ray-intersection tolerance and calibration tolerances. [Scheduler](../../crates/engine/src/session.rs) · [GPU dirty regions](../../crates/render/src/gpu_composite/composite_program.rs) · [Ray intersections](../../crates/geom/src/bvh.rs)

A separate pass covered all eight Rust source files in the standalone benchmark directory. It fixed spacing between probe functions and moved the scene-counting benchmark wrapper into its own file. These sources pass the repository rustfmt settings. The reorganized probe reproduced the previously recorded CPU and GPU output digests, actual routes and scene counts for a seven-map 64 × 64 bake.

The six GPU bake types now have individual source files. The environment image and scene-counting test tracer also live with their implementations. Existing callers still use `gpu_bake::GpuBaker` and `ibl::EnvImage`. The bake readback helper now writes into its caller's result and returns completion directly. All 16 top-level struct or enum declarations on added or edited lines were in a matching type-named file at the final scan. [GPU bake module](../../crates/render/src/gpu_bake.rs) · [GPU scene](../../crates/render/src/gpu_bake/gpu_scene.rs) · [Environment image](../../crates/render/src/ibl/env_image.rs)

| Remaining source-organization or comment item | Workspace inventory | Disposition |
| --- | ---: | --- |
| Files containing multiple top-level structs or enums | 66 | The largest include 24 types in the core layer model, 21 in CLI arguments, 20 in the automation server, 18 in compositor evaluation and 17 in the viewport renderer. Split each domain when it is revised, retaining public paths, serialized tags and command registration. |
| Files containing one top-level type with a different filename | 50 | Conventional `lib.rs`, `main.rs` and `mod.rs` were excluded. Some files are named for an operation and contain one private helper, so each case needs an ownership decision. |
| Ordinary line comments ending in a period | 623 in 133 files | This count excludes Rust documentation. The branch corrected the comments it added or rewrote. Wrapped explanations, abbreviations and examples in older comments need editorial review. |

These counts distinguish a completed spacing pass from the remaining work on naming, comments and file ownership. The guide limits source moves to relevant types and modules. The inventory lists each affected path, its types and the comment counts by file. Names, tuning constants, whether a comment earns its place and where a test changes from setup to action still require reading the code. [Core layer model](../../crates/core/src/layer.rs) · [CLI arguments](../../apps/texturecraft-cli/src/args.rs) · [Automation parameters](../../crates/automation/src/server.rs)

## Bake findings

The streamed baker checked the complete low mesh, optional high mesh, cage and cage-paint data before constructing the iterator and again for every selected map. Seven maps therefore triggered eight validations of the same immutable inputs. The scan walks indices, positions, normals and UVs. The baker now validates this geometry once per prepared request, validates exclusions for each new call and still checks cancellation and each map's settings as that map starts. A later map with invalid ray settings can still fail after an earlier valid map is emitted. A subsequent request with an invalid tile exclusion still fails after the geometry is cached. [Streamed bake](../../crates/bake/src/bake_passes.rs) · [Mesh validation](https://github.com/storytold/craft-libs/blob/d8847631a8/crates/mesh-ops/src/mesh.rs) · [Regression cases](../../crates/bake/src/tests.rs)

On the RTX 3070, requesting two hemisphere passes with zero queries returned two empty result rows on CPU and zero rows on GPU. The public GPU scene now preserves one empty row per requested pass without submitting work. The regression compares both routes. [Tracing contract](../../crates/bake/src/tracing/ray_scene.rs) · [GPU implementation](../../crates/render/src/gpu_bake/gpu_scene.rs) · [Hardware regression](../../crates/render/src/gpu_bake.rs)

The two new regression cases exercise the streamed-bake and tracing contracts. The benchmark records timing separately from correctness assertions. The earlier test review also documents which existing assertions guard independent behaviors and how the integration binaries were consolidated. [Retrospective test decisions](optimization-results.md#test-decisions-for-the-changed-behavior)

## Measured cost of repeated mesh validation

Nine alternating release process pairs per size streamed seven 16 × 16 maps on a generated regular grid. The small output exposes input-side work on a dense mesh. Timing starts after grid and BVH construction and includes every emitted float in the output digest. The host was a Ryzen 9 5950X with eight Rayon workers on eight physical cores. All 36 jobs produced the expected map count, and the before and after digests matched in every pair.

| Input triangles | Before, median ms | After, median ms | Change in median time | Faster pairs |
| ---: | ---: | ---: | ---: | ---: |
| 32,768 | 9.28 | 8.26 | -11.0% | 8/9 |
| 524,288 | 135.31 | 125.98 | -6.9% | 9/9 |

Whole-process median peak RSS in the smaller case was 18.5 MiB before and 18.5 MiB after. On the larger case it was 159.7 and 159.2 MiB. These peaks include grid and BVH construction.

## CPU and GPU routing on the audited build

A batch of 32,768 closest-hit rays illustrates the cost of preparing the GPU. Each state used the same mesh, eight CPU workers and a physical RTX 3070. The timings below are medians of nine paired release observations through returned hits.

| GPU starting state | CPU ms | GPU ms | Supported choice at 32,768 rays |
| --- | ---: | ---: | --- |
| Cold device and pipelines | 1.86 | 145.42 | CPU |
| Device ready, scene requires upload | 2.09 | 7.81 | CPU |
| Scene and working buffers resident | 1.60 | 0.44 | GPU |

On this host the resident series supported CPU from 4 to 1,536 rays and GPU from 4,096 to 65,536 rays. The local lookup returned `measure` at 3,072 and 131,072 rays.

The 8K mixed-resolution smudge replay also changes winner by phase. Five fresh processes per route used a 96-pixel brush and verified the requested route through commit. The first-feedback row starts with the display ready. The open-to-first row also charges each route for creating its display.

| 96-pixel smudge on an 8K display | CPU ms | GPU ms | Supported choice |
| --- | ---: | ---: | --- |
| Display setup through first feedback | 1,597.05 | 757.22 | GPU |
| First feedback on a prepared display | 7.37 | 189.36 | CPU |
| P95 during dragging | 4.12 | 1.52 | GPU |
| Commit | 0.14 | 10.59 | CPU |

Across the 80 clone and smudge strokes, the largest difference between stored CPU and GPU pixels was one 16-bit channel level for clone and two for smudge. The twelve local lookups include all three bake residency states, each stroke phase, the crossover gap and sizes beyond the calibrated range. The bake and brush profiles are opt-in developer measurements. [Using a profile](performance-routing.md)

## Performance work still open

The table records the starting point for the next pass. The implementation, paired reruns, device-memory measurements and outstanding limits are in the [interactive performance report](optimization-performance-targets.md).

| Workload | Evidence and remaining decision |
| --- | --- |
| Browser project opening | The earlier software-rendered Chromium runs stalled for 6.83 s on WebGPU and 7.65 s on WebGL. The file handler calls session decoding and construction synchronously. Measure time to a usable frame around archive decoding, mesh construction and cache setup before moving work to a worker or spreading it over frames. [File handler](../../crates/ui-egui/src/web_files.rs) · [Session construction](../../crates/engine/src/file_cmds.rs) · [Browser measurements](optimization-followthrough.md#browser-frame-stalls-and-memory) |
| Filtered painting | The 4K CPU blur's worst slice was 46.44 ms against a 30 ms budget. For filtered stacks the expanded regions must save at least one third of the joined area and at least one tile. Pointwise stacks require a saving of at least half the joined area. The distant-corner comparison verified a large saving. The break-even area for nearby edits, and the CPU/GPU crossover on the same stack and transfer boundary, still need paired trials. [CPU measurements](optimization-followthrough.md#end-to-end-cpu-slices) · [GPU measurements](optimization-followthrough.md#distant-edits-on-the-gpu) |
| Pickup routing | First feedback, dragging and release favored different routes. The replay coupled brush and display selection. Switching only the brush requires a hybrid replay that includes transfers, commit fidelity and VRAM. The existing bake and brush profiles support developer lookups. The native imported-lighting threshold operates at runtime. [Measured brush phases](optimization-followthrough.md#clone-and-smudge-on-mixed-resolution-uv-tiles) · [Lookup guide](performance-routing.md) |
| Large inputs and numerical robustness | The 138 MiB archive and 524,288-triangle import showed no time or memory improvement in the earlier comparison. The 8K PNG decoder traded lower peak memory for more cumulative allocation. Robust shared-edge intersections increased seven-map CPU bake time. Profiling those stages and maintaining the existing image and ray oracles are the next useful comparisons. [Large inputs](optimization-followthrough.md#large-projects-and-mesh-import) · [Allocation measurements](optimization-results.md#cumulative-allocation-traffic) · [CPU bake fidelity](optimization-results.md#full-resolution-bake-fidelity) · [craft-libs candidates](craft-libs-optimization.md) |

Physical Vulkan measurements cover one discrete GPU. Integrated graphics, Metal, DX12, a hardware-accelerated browser and pen-to-display latency require independent measurements. The calibration tool returns `measure` for an unknown environment or work outside a supported interval. [Calibration contract](performance-routing.md)

## Verification on the audited build

| Check | Result |
| --- | --- |
| Workspace gate | All five stages of `cargo xtask ci` passed. The top-level harnesses reported 4,617 passed and 146 ignored. Two tests also reran themselves in child processes. The gate included all-target Clippy with warnings denied and isolated Wasm checks. |
| Release suites | Bake, compose, engine, formats, geometry, render and egui UI ran 4,186 passing top-level tests, with zero failures and 133 ignored. Both engine hostile-input sweeps passed. The release counts overlap the workspace gate. [Repository checks](../testing-ci.md) |
| Physical Vulkan | Eight render cases and four UI cases passed on the RTX 3070. A separate executable reproduced the empty-pass mismatch with the previous build and observed matching row counts on the audited build. |
| Browser release | The pinned-font and translation release produced 25,042,389 Wasm bytes against a 25,165,824-byte budget. Fresh SwiftShader WebGPU and WebGL round trips each preserved all 14 project payloads. |
| Routing and benchmarks | Both machine profiles rebuilt from 1,188 verified ray/AO pairs and 160 verified brush phase pairs across 80 actual strokes. Seven calibration-tool tests passed. This build has new executable digests. |
| Public Rust paths | Rustdoc generated the original public paths for `GpuBaker` and `EnvImage`. It reported two pre-existing links to private renderer items. Both references are also present in the branch base. |
