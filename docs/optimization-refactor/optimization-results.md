# TextureCraft optimization results

This local refactor targets paint history, UV geometry, baking, image import and GPU scene preparation. The reference is public main at `40f898b2438bb3560edc77484cedc5c46c346d3f`, including #971. TextureCraft #991 and craft-contrib #110 were still open when the branch was created. This pass follows their proposed testing guidance. It uses the existing Rust dependencies, wgpu, egui/eframe and craft-libs revision. [Reviewed plan](optimization-refactor.md)

## What changed for users

- **4K mask history.** Undo dropped from 653.36 to 3.27 ms and redo from 652.39 to 3.57 ms when the first dab under a blur created or removed a sparse image. All seven pairs improved. Both restored composites matched full recomposition. An ordinary 25-sample 2K drag took 31.51 ms on main and 31.82 ms on the branch.
- **UV padding, baking and import.** With eight workers, 4K UV padding dropped from 206.34 to 66.38 ms. The 4K world-normal and curvature bake saved 177 MiB of peak process memory. Importing an 8K RGBA16 PNG saved 512 MiB at peak and 16.6% of decode time. Its staged growth requested about 512 MiB more memory cumulatively.
- **GPU setup and dispatch.** Preparing three 131,072-triangle meshes took 24.78 ms on the allocator-matched control and 15.19 ms on the branch. The driver reported 233 MiB resident on unmodified main and 77 MiB on the branch at the same completed upload. A cold device through its first hit took 103 ms in the matched series on this RTX 3070. With the meshes resident, four rays took 0.033 ms on the CPU and 0.105 ms on the GPU. For 65,536 rays the times were 3.11 and 1.17 ms, including GPU readback.
- **Full bake and frame times.** The seven-map CPU bake measured 43.86 and 45.84 s across revisions. On the GPU it measured 4.37 and 4.66 s. The corrected CPU thickness map reduced the mean error against the GPU by a factor of about 79,000. A 2K-to-8K resize measured 215.79 and 215.46 ms, and a 3D offscreen drag’s P95 measured 12.11 and 11.45 ms.

## Changes affecting the measurements

- Undoing the first dab can remove an entire sparse paint image. The compositor now considers the populated images in the render tree, identifies changed tiles by copy-on-write identity and expands the affected area using the existing filter margins. Incompatible source grids and structural edits still request a full composite. Path replay and cache comparison share the texel implementation. The mask regression compares undo and redo with full recomposition. [Compositor keys](../../crates/compose/src/below.rs) · [Tile comparison](../../crates/texel/src/tile.rs) · [Regression](../../crates/engine/tests/it/undo_mask_then_stroke.rs)
- UV padding locates island borders with a sliding three-column window inside each atlas block. The breadth-first propagation keeps the same sources for distance ties. Zero-radius padding writes covered identities directly. UV rasterization skips empty bands and avoids a reduction when overlap is already known to be zero. [Padding](../../crates/texel/src/dilate.rs) · [UV rasterization at the time](https://github.com/storytold/texturecraft/blob/b7ce09a0476635466e057dc75b9cc1540ddce437/crates/geom/src/gbuffer.rs)
- The baker reuses strip UV storage, copies single-sample coverage in a contiguous pass and borrows the world-normal pixels while deriving curvature. Keeping both output maps now needs one instance of the world-normal buffer. [Baker](../../crates/bake/src/lib.rs)
- Ordinary PNGs stream into the final RGBA float representation through the pinned codec. Storage grows as validated rows arrive. Adam7, animation and pre-image non-upright orientation metadata use the full-frame path. The checks cover integer rounding, transparent colours and cook limits. [Image import](../../crates/formats/src/image_res.rs) · [Upstream disposition](craft-libs-optimization.md)
- GPU baking, path tracing and brush visibility share BVH packing. The baker checks depth on the geometry, checks the combined buffer sizes, then writes the final shader rows directly. Discrete Vulkan adapters use smaller allocation blocks. The previous policy left too little room in the RTX 3070’s host-visible heap for a 1 MiB upload. [GPU baking](../../crates/render/src/gpu_bake.rs) · [BVH packing](../../crates/render/src/gpu_trace.rs) · [Device policy](../../crates/render/src/gpu_memory.rs)
- CLI subprocess and in-process tests share one integration binary and one scratch-directory helper. Each subprocess uses the same executable lookup, including nextest’s runtime remapping. [Harness](../../apps/texturecraft-cli/tests/it/main.rs) · [Real-process tests](../../apps/texturecraft-cli/tests/it/process.rs)
- Moving-render, settled and layout-restart snapshots now capture the frame and its accessibility tree together. Settled captures still wait for material previews. [Snapshot harness](../../crates/ui-egui/tests/ui_snapshots.rs)
- The export-window snapshot built a two-set session, expanded its project directly to 60 sets and rendered with two engine caches. The third set triggered an out-of-bounds panic on main and on the first refactor build. The fixture now calls the engine’s existing cache synchronization after populating the set list. [Export snapshot](../../crates/ui-egui/tests/ui_snapshots.rs) · [Cache synchronization](../../crates/engine/src/session.rs)
- The separate restart snapshot retained both earlier renderers while creating the session that simulates an unreadable settings file. On the RTX 3070 its third device failed to map a bake buffer. The fixture releases the two completed sessions before starting the third and uses a private temporary directory for the settings fault. The rerun passed on that adapter, including the original persistent-warning and restored-layout assertions. Each of the five images has its control tree. [Restart fixture](../../crates/ui-egui/tests/ui_state_persistence.rs)
- Verification with both the release fonts and translation catalogs reproduced an oversized browser package on main. Its WebAssembly file occupied 25,518,118 bytes against the existing 25,165,824-byte limit. A build without the optional assets fit, which explains why the normal local build missed it. The full-assets package is the comparison used here. [Browser package check](../../packaging/web/package.sh)
- Wasm-target Clippy exposed mesh and UV limits expressed as comparisons against the maximum value of a 32-bit `usize`. The writer and mesh reader now use checked conversions to their actual `u32` representation. The UV reader validates the byte count from the header. The settings window builds the applicable library-location list in display order on each platform. [UV format](../../crates/formats/src/project_file/uv_layout.rs) · [Mesh limits](../../crates/formats/src/mesh_import/mod.rs) · [Library locations](../../crates/ui-egui/src/settings_window.rs)

## Measurement conditions

The original comparison recorded 602 timed process runs and 60 dedicated memory runs. A separate six-run diagnostic records the cost of the first precision fix. The timing series cover CPU stages, edit history, GPU setup and ray batches, real CLI rendering, project I/O, multi-set export and interactive offscreen frames. Each correctness fingerprint is checked before the driver advances to the next case.

Linux x86-64, Ryzen 9 5950X (16 cores, 32 hardware threads), 125 GiB RAM, GeForce RTX 3070 (8 GiB), NVIDIA 620.73.04 and Vulkan. Software Vulkan used llvmpipe (LLVM 23.1.5). Release builds used rustc 1.99.0, locked dependencies and separate target directories for main, the candidate and the allocator-matched control. The timing processes used the system allocator and logical CPUs 0–7, eight separate physical cores. Other validation jobs used the other CCD. Shared memory bandwidth, the desktop and driver caches can influence the results.

Times are medians. Time saved compares the median of each revision, with positive values indicating a shorter branch time. Faster pairs counts individual pairs in which the branch finished first. The driver alternates execution order across pairs. A cold GPU run creates a fresh device in a fresh process with the OS file and driver shader caches available. Peak RSS measures the process’s resident host memory high-water mark, including setup. The GPU scene probe reads it after the first three mesh readbacks and before the separate ray-batch sweep. Cumulative heap allocation counts include storage subsequently freed.

During the initial raster and path-trace runs, main hit a Vulkan host-visible allocation limit. The driver reported 129,368,064 bytes already used against a 128,581,632-byte budget before a 1 MiB request. Later the same baseline executable completed all 20 timed real-GPU renders. All 20 candidate renders also completed. The two GPU scene comparisons quantify the allocation policy under ordinary conditions and isolate the benefit of packing geometry directly. Driver headroom varied during testing.

## CPU stages and memory

Seven pairs at each size and Rayon thread count. Dilation uses one column window per row and a deterministic frontier. The thread setting also measures how the same serial stage behaves in the two process configurations. Geometry uses the Material Ball’s first material. The two-map bake uses a sphere with 64 × 32 subdivisions. PNG time excludes reading the encoded file and hashing the floats.

| Workload | Side | Threads | Main ms | Branch ms | Time saved | Faster pairs | Main MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| UV padding, radius 8 | 512 | 1 | 3.75 | 1.09 | +70.8% | 7/7 | 5.0 | 5.1 |
| UV padding, radius 8 | 2048 | 1 | 50.50 | 15.29 | +69.7% | 7/7 | 24.2 | 24.3 |
| UV padding, radius 8 | 4096 | 1 | 209.44 | 70.24 | +66.5% | 7/7 | 85.0 | 85.0 |
| UV G-buffer | 1024 | 1 | 9.82 | 8.93 | +9.0% | 6/7 | 19.3 | 19.5 |
| UV G-buffer | 4096 | 1 | 159.20 | 154.17 | +3.2% | 7/7 | 199.8 | 199.9 |
| World normal + curvature | 1024 | 1 | 182.17 | 171.29 | +6.0% | 7/7 | 60.3 | 60.6 |
| World normal + curvature | 2048 | 1 | 651.90 | 609.89 | +6.4% | 7/7 | 223.2 | 175.4 |
| World normal + curvature | 4096 | 1 | 2,496.78 | 2,305.62 | +7.7% | 7/7 | 747.5 | 555.6 |
| UV padding, radius 8 | 512 | 8 | 3.55 | 1.27 | +64.2% | 7/7 | 5.1 | 5.2 |
| UV padding, radius 8 | 2048 | 8 | 50.69 | 15.05 | +70.3% | 7/7 | 24.2 | 24.3 |
| UV padding, radius 8 | 4096 | 8 | 206.34 | 66.38 | +67.8% | 7/7 | 85.0 | 85.0 |
| UV G-buffer | 1024 | 8 | 3.58 | 3.71 | -3.4% | 4/7 | 20.7 | 20.9 |
| UV G-buffer | 4096 | 8 | 49.64 | 49.75 | -0.2% | 5/7 | 204.4 | 204.6 |
| World normal + curvature | 1024 | 8 | 44.46 | 42.10 | +5.3% | 7/7 | 60.3 | 60.2 |
| World normal + curvature | 2048 | 8 | 157.94 | 149.47 | +5.4% | 7/7 | 207.0 | 160.3 |
| World normal + curvature | 4096 | 8 | 642.56 | 577.59 | +10.1% | 7/7 | 734.1 | 556.8 |
| RGBA16 PNG import | 2048 | 1 | 98.19 | 82.66 | +15.8% | 7/7 | 130.6 | 99.2 |
| RGBA16 PNG import | 8192 | 1 | 1,498.29 | 1,250.24 | +16.6% | 7/7 | 2,080.6 | 1,569.1 |

## Full seven-map bake

Three alternating pairs per backend, at 2048² with 64 rays and eight CPU workers. Each fresh process builds the scene, bakes the maps and writes 240 MiB of floats to a memory-backed filesystem. The GPU route also creates the device and reads its results back. All seven files were hashed after timing and matched the recorded output for that backend and revision.

| Backend | Reference | Reference s | Branch s | Time saved | Faster pairs | Reference MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| CPU | Main | 43.86 | 45.84 | -4.5% | 0/3 | 379.4 | 379.3 |
| Physical GPU | Main | 4.37 | 4.66 | -6.4% | 0/3 | 607.1 | 512.4 |
| Physical GPU | Main with matched allocator | 4.53 | 4.64 | -2.5% | 0/3 | 511.5 | 513.2 |

## Edit history and resizing

Seven pairs with eight Rayon threads. The 2K stroke issues 25 viewport samples through the engine. The 4K mask case adds a paint effect under a blur, then checks every stored paint tile and the full composited channels before the dab, on undo and on redo. Resize grows a painted cube from 2K to 8K. Reject runs the producer, then attempts to apply its output to a new 128² project and verifies rejection. RSS is per process and repeats across its stages.

| Workload | Main ms | Branch ms | Time saved | Faster pairs | Main MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- |
| 25-sample 2K drag | 31.51 | 31.82 | -1.0% | 2/7 | 160.1 | 160.2 |
| 2K stroke commit | 1.04 | 1.08 | -3.7% | 2/7 | 160.1 | 160.2 |
| 4K mask preview | 3.71 | 3.87 | -4.4% | 2/7 | 1,262.7 | 1,211.1 |
| 4K mask commit | 2.56 | 2.59 | -1.1% | 4/7 | 1,262.7 | 1,211.1 |
| 4K mask undo | 653.36 | 3.27 | +99.5% | 7/7 | 1,262.7 | 1,211.1 |
| 4K mask redo | 652.39 | 3.57 | +99.5% | 7/7 | 1,262.7 | 1,211.1 |
| 2K → 8K resize | 215.79 | 215.46 | +0.2% | 6/7 | 844.1 | 843.5 |
| 8K same-project retry | 408.84 | 400.94 | +1.9% | 7/7 | 851.8 | 850.2 |
| 8K replacement-project rejection | 204.76 | 204.57 | +0.1% | 5/7 | 844.1 | 843.7 |

## GPU scene creation and upload

The first table uses public main with only the Vulkan allocation hint adjusted, isolating host-side BVH preparation. Each process first creates a device, compiles the pipelines and completes one tiny hit. Warm setup measures packing and uploading three meshes. The completion time starts before packing and ends after all three filtered-hit readbacks. The different keys distinguish the three roots. RSS is sampled at this completed scene boundary and repeats across its three timing rows.

| Triangles per mesh | Stage | Control ms | Branch ms | Time saved | Faster pairs | Control MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 512 | Cold device through first hit | 101.55 | 105.23 | -3.6% | 1/7 | 111.4 | 112.9 |
| 512 | Warm setup | 0.274 | 0.242 | +11.7% | 6/7 | 111.4 | 112.9 |
| 512 | Warm setup through readback | 0.548 | 0.516 | +5.8% | 6/7 | 111.4 | 112.9 |
| 8,192 | Cold device through first hit | 102.46 | 102.55 | -0.1% | 5/7 | 115.3 | 115.6 |
| 8,192 | Warm setup | 2.15 | 1.51 | +29.7% | 7/7 | 115.3 | 115.6 |
| 8,192 | Warm setup through readback | 2.48 | 1.90 | +23.4% | 7/7 | 115.3 | 115.6 |
| 32,768 | Cold device through first hit | 100.90 | 106.10 | -5.1% | 1/7 | 125.5 | 122.6 |
| 32,768 | Warm setup | 9.08 | 4.99 | +45.1% | 7/7 | 125.5 | 122.6 |
| 32,768 | Warm setup through readback | 10.02 | 6.05 | +39.6% | 7/7 | 125.5 | 122.6 |
| 131,072 | Cold device through first hit | 102.58 | 102.82 | -0.2% | 3/7 | 174.9 | 156.5 |
| 131,072 | Warm setup | 24.78 | 15.19 | +38.7% | 7/7 | 174.9 | 156.5 |
| 131,072 | Warm setup through readback | 26.20 | 16.68 | +36.3% | 7/7 | 174.9 | 156.5 |

A separate seven-pair run compares the two shipping device policies directly. It includes the effect of the new discrete Vulkan allocation hint on host residency.

| Triangles per mesh | Stage | Main ms | Branch ms | Time saved | Faster pairs | Main MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 512 | Cold device through first hit | 118.99 | 103.87 | +12.7% | 7/7 | 231.4 | 112.9 |
| 512 | Warm setup through readback | 0.552 | 0.527 | +4.5% | 6/7 | 231.4 | 112.9 |
| 8,192 | Cold device through first hit | 118.72 | 100.61 | +15.3% | 7/7 | 235.3 | 115.7 |
| 8,192 | Warm setup through readback | 2.47 | 1.71 | +31.1% | 7/7 | 235.3 | 115.7 |
| 32,768 | Cold device through first hit | 116.74 | 100.24 | +14.1% | 7/7 | 245.5 | 123.0 |
| 32,768 | Warm setup through readback | 8.39 | 5.59 | +33.3% | 7/7 | 245.5 | 123.0 |
| 131,072 | Cold device through first hit | 121.75 | 101.34 | +16.8% | 7/7 | 294.9 | 156.7 |
| 131,072 | Warm setup through readback | 25.71 | 17.21 | +33.1% | 7/7 | 294.9 | 156.7 |

The CPU tracer also serves as the correctness oracle. These are the CPU timings for the same 65,536 interior rays on the two revisions, including the branch’s adaptive precision check. The next table compares execution backends.

| Triangles per mesh | Main CPU ms | Branch CPU ms | Time saved | Faster pairs |
| --- | --- | --- | --- | --- |
| 512 | 1.24 | 1.33 | -7.5% | 3/7 |
| 8,192 | 2.13 | 2.24 | -5.3% | 0/7 |
| 32,768 | 2.50 | 2.61 | -4.5% | 0/7 |
| 131,072 | 3.39 | 3.12 | +8.1% | 7/7 |

## CPU versus resident GPU ray batches

Each row compares the CPU oracle with the physical GPU on the branch. CPU time includes producing the hit array. GPU time also includes ray upload, dispatch, synchronization and readback. The scene is already resident. Four rays, then 512, then 65,536 are issued in that order. The first batch can pay for growing query buffers at that size. The probe validates every hit triangle and distance.

| Triangles per mesh | Rays | CPU ms | GPU ms | CPU time / GPU time |
| --- | --- | --- | --- | --- |
| 512 | 4 | 0.023 | 0.085 | 0.27× |
| 512 | 512 | 0.041 | 0.136 | 0.30× |
| 512 | 65,536 | 1.25 | 0.794 | 1.57× |
| 8,192 | 4 | 0.023 | 0.090 | 0.25× |
| 8,192 | 512 | 0.052 | 0.167 | 0.31× |
| 8,192 | 65,536 | 2.24 | 0.622 | 3.61× |
| 32,768 | 4 | 0.024 | 0.097 | 0.24× |
| 32,768 | 512 | 0.057 | 0.169 | 0.34× |
| 32,768 | 65,536 | 2.60 | 0.637 | 4.07× |
| 131,072 | 4 | 0.033 | 0.105 | 0.32× |
| 131,072 | 512 | 0.079 | 0.168 | 0.47× |
| 131,072 | 65,536 | 3.11 | 1.17 | 2.65× |

## Whole-process CLI rendering

Five pairs per case. Wall time includes process launch, project loading, device and pipeline creation where applicable, rendering, readback and PNG writing. Each process reports its backend. 90 of 90 renders completed. All successful renders at a given size, sample count and backend produced identical PNG bytes.

| Route | Output | Samples | Main ms | Branch ms | Time saved | Faster pairs | Main MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| CPU tracer | 128x96 | 1 | 872.69 | 867.21 | +0.6% | 2/5 | 153.3 | 153.0 |
| CPU tracer | 256x192 | 4 | 889.14 | 880.23 | +1.0% | 5/5 | 156.6 | 155.7 |
| CPU tracer | 512x384 | 16 | 1,114.00 | 1,143.43 | -2.6% | 4/5 | 166.0 | 166.1 |
| llvmpipe | 256x192 | raster | 1,464.64 | 1,451.90 | +0.9% | 3/5 | 460.0 | 459.2 |
| llvmpipe | 256x192 | 4 | 1,603.34 | 1,590.60 | +0.8% | 3/5 | 537.9 | 537.4 |
| Physical Vulkan GPU | 256x192 | raster | 341.16 | 326.93 | +4.2% | 4/5 | 299.7 | 179.4 |
| Physical Vulkan GPU | 128x96 | 1 | 372.33 | 354.60 | +4.8% | 5/5 | 316.3 | 195.6 |
| Physical Vulkan GPU | 256x192 | 4 | 368.42 | 345.53 | +6.2% | 5/5 | 315.2 | 195.7 |
| Physical Vulkan GPU | 512x384 | 16 | 364.26 | 364.96 | -0.2% | 4/5 | 315.8 | 195.6 |

## Project I/O and multi-set export

Five pairs through the public CLI. The open case reads the shipped project and prints its inspection. The save case opens the same project, inspects and writes it. Outside the timer each result is reopened and its complete inspection compared with the source, excluding the two file location fields. Export opens the three-material built-in crate and writes five PNG maps per material. Each filename and every output byte contribute to the export fingerprint.

| Operation | Input or side | Main ms | Branch ms | Time saved | Faster pairs | Main MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Open and inspect | Material Ball | 100.99 | 99.79 | +1.2% | 5/5 | 78.3 | 77.6 |
| Open, inspect and save | Material Ball | 119.13 | 118.79 | +0.3% | 3/5 | 78.0 | 77.9 |
| Three-set PNG export | 512 | 468.61 | 421.73 | +10.0% | 5/5 | 194.1 | 187.0 |
| Three-set PNG export | 1024 | 522.56 | 468.31 | +10.4% | 5/5 | 195.0 | 194.5 |

## Offscreen egui painting

Five pairs per layout at 1280 × 800, with a 2048² painted sphere. Both revisions use the same discrete Vulkan allocator. Each measured frame includes egui layout, wgpu rendering and synchronous image readback. Each capture also checks the accessibility tree. The 24 drag frames yield one median and nearest-rank P95 per process. The table reports the median of five process values. The committed document tiles are fingerprinted. These timings measure an offscreen frame and exclude OS presentation and physical pen latency.

| View | Stage | Main with matched allocator ms | Branch ms | Time saved | Faster pairs | Main MiB | Branch MiB |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 2D | Cold through first frame | 288.54 | 281.88 | +2.3% | 4/5 | 253.0 | 253.3 |
| 2D | First dab frame | 7.13 | 7.02 | +1.7% | 3/5 | 253.0 | 253.3 |
| 2D | Drag frame median | 9.55 | 9.52 | +0.3% | 3/5 | 253.0 | 253.3 |
| 2D | Drag frame P95 | 12.12 | 11.81 | +2.5% | 4/5 | 253.0 | 253.3 |
| 2D | Release through commit | 11.15 | 11.07 | +0.7% | 3/5 | 253.0 | 253.3 |
| 3D | Cold through first frame | 285.74 | 279.46 | +2.2% | 4/5 | 253.6 | 254.1 |
| 3D | First dab frame | 7.08 | 7.19 | -1.6% | 1/5 | 253.6 | 254.1 |
| 3D | Drag frame median | 9.66 | 9.63 | +0.2% | 4/5 | 253.6 | 254.1 |
| 3D | Drag frame P95 | 12.11 | 11.45 | +5.5% | 3/5 | 253.6 | 254.1 |
| 3D | Release through commit | 11.53 | 11.06 | +4.1% | 3/5 | 253.6 | 254.1 |

## Cumulative allocation traffic

Three separate gperftools runs per row. These process-lifetime counts include the fixture setup and output checks. The streaming PNG decoder lowers peak residency while making more cumulative allocation requests as validated rows accumulate. GPU rows compare the allocator-matched control with the branch.

| Workload | Size | Reference allocations | Branch allocations | Reference MiB allocated | Branch MiB allocated | MiB avoided |
| --- | --- | --- | --- | --- | --- | --- |
| World normal + curvature | 2048 | 38,255 | 38,254 | 1,086.7 | 1,038.7 | +48.0 |
| World normal + curvature | 4096 | 66,175 | 66,174 | 4,338.3 | 4,146.3 | +192.0 |
| RGBA16 PNG | 2048 | 34 | 45 | 126.5 | 158.5 | -32.0 |
| RGBA16 PNG | 8192 | 35 | 48 | 2,076.8 | 2,588.7 | -511.9 |
| Three GPU BVHs + ray checks | 32,768 triangles each | 155,616 | 155,604 | 84.3 | 65.4 | +19.0 |
| Three GPU BVHs + ray checks | 131,072 triangles each | 499,971 | 499,959 | 226.3 | 150.3 | +76.0 |

## GPU memory at a completed upload

Each probe process is suspended immediately after it reports the completed ray readbacks from the three resident BVHs. Three NVIDIA driver queries read that PID’s allocation in each of three fresh processes. These are resident framebuffer readings at a defined point. Transient GPU peaks between operations are outside this measurement.

| Triangles per mesh | Control resident MiB, range | Branch resident MiB, range |
| --- | --- | --- |
| 32,768 | 73–73 | 73–73 |
| 131,072 | 77–77 | 77–77 |

The direct comparison uses the default allocator on main and the discrete Vulkan policy on the branch.

| Triangles per mesh | Main resident MiB, range | Branch resident MiB, range |
| --- | --- | --- |
| 32,768 | 233–233 | 73–73 |
| 131,072 | 233–233 | 77–77 |

## Output comparisons across renderers

The branch produced matching bytes across revisions within each render backend. Across different backends, the table measures absolute differences in the red, green and blue channels of the finished 8-bit PNGs. P99 is the 99th percentile over all three channels and every pixel. Pixel agreement requires all three channels to match.

| Render | Reference and comparison | Mean channel difference, 0–255 | P99 | Maximum | Identical pixels |
| --- | --- | --- | --- | --- | --- |
| 256 × 192 raster | llvmpipe and RTX 3070 | 0.0995 | 2 | 15 | 87.63% |
| 256 × 192, 4 samples | llvmpipe and RTX 3070 | 0.0285 | 1 | 50 | 93.37% |
| 256 × 192, 4 samples | CPU tracer and RTX 3070 | 0.0347 | 1 | 43 | 91.94% |
| 512 × 384, 16 samples | CPU tracer and RTX 3070 | 0.0310 | 1 | 7 | 92.50% |

### Full-resolution bake fidelity

Before the geometry fix, the seven-map Material Ball benchmark at 2048² and 64 rays failed the thickness agreement check on main and on the first optimization build. Both reported mean absolute error 0.013946182 against a 0.002 limit and P99 0.015681148. All seven CPU maps initially matched main byte for byte, as did all seven GPU maps. Each backend produced 240 MiB of float pixels. [Agreement check](../../crates/render/src/gpu_bake.rs)

The largest raw thickness was set by a ray from pixel (1892, 429). Its intersection fell inside a thin triangle at a shared edge. In single precision both adjacent triangles rejected it on the CPU, producing a miss distance of 2.32 instead of the surface distance of 0.65548. Min/max normalization then changed nearly the entire map. The CPU now rechecks edge rejections in double precision when cancellation in the barycentric calculation could account for the miss. The regression uses the generated Material Ball and the actual ray. [BVH intersection and regression](../../crates/geom/src/bvh.rs)

The first correction computed the numerical error bound for every rejected triangle. In three pairs it raised the CPU seven-map median from 43.27 to 48.94 s. The final implementation bounds the ray-origin offset once per BVH query and the triangle edges once per leaf. Every leaf contains its triangles and the root contains all their vertices, so this bound also covers the original per-triangle estimate. Only ambiguous rejections enter the double-precision test. All seven CPU map hashes matched the first correction. [Intersection implementation](../../crates/geom/src/bvh.rs)

After the fix all seven maps passed the CPU/GPU comparison in the full-resolution fingerprint probe. The thickness mean fell to 0.000000177 and P99 to 0.000000358. Every GPU output retained its original SHA-256. On CPU only thickness and ambient occlusion changed, both of which cast rays. The other five CPU maps retained their original SHA-256. The CSV includes the actual digests, component errors and share exceeding 0.05 for each map and revision.

The repository’s opt-in `gpu_bake_speed` test also passed on the RTX 3070 at its original thresholds for mean error, P99 and outlier fraction. In the final validation run it timed the branch at 72.12 s on the CPU and 5.12 s on the GPU, then 5.13 s with warm GPU clocks. Its timings include concurrent validation load. The paired release measurements above use dedicated benchmark cores. [Repository bake test](../../crates/render/src/gpu_bake.rs)

## Browser release size and startup

Public main exceeded the 24 MiB Wasm gate with the pinned release fonts and all catalogs. Extra Binaryen size passes on the branch still exceeded the limit with the original WebAssembly feature set. The browser now preloads the existing icon font and material-preview studio image alongside the Wasm. The packaging command checks that both files match their sources. The browser validates their sizes and releases the HDR bytes after building the lighting data. [Browser startup](../../apps/texturecraft-web/src/web.rs) · [Packaging](../../packaging/web/package.sh)

| Full-assets release | Main | Branch |
| --- | ---: | ---: |
| Wasm bytes | 25,518,118 | 25,024,344 |
| Margin against the 25,165,824-byte cap | 352,294 over | 141,480 under |
| Complete static site, uncompressed bytes | 25,694,941 | 26,100,730 |
| Sum of individual files at gzip level 9, bytes | 11,134,722 | 11,134,970 |

The branch’s Wasm shrank 493,774 bytes. On a host serving every file uncompressed, the full site is 405,789 bytes larger. With every file gzipped, the difference was 248 bytes. These are artifact sizes. Transfer size on a deployed host depends on its encoding and cache headers. The generated release ZIP occupied 11,169,116 bytes, passed its integrity check and contained the original font and HDR bytes. The Wasm advertises the same eight target features as main.

The font and HDR together occupy 898,503 bytes. With GNU `gzip -n -9` they total 514,480 bytes (199,568 for the font and 314,912 for the HDR). Serving just those two files uncompressed adds 384,023 bytes to a first load compared with serving their gzip copies.

| First load, font and HDR response bodies combined | Previous hosting example | Updated example with the server's default gzip level |
| --- | ---: | ---: |
| nginx | 898,503 bytes | 547,037 bytes |
| Apache | 898,503 bytes | 515,441 bytes |

Both servers served the original bytes to clients requesting `identity`. The gzip responses decompressed to the same files, kept `Cache-Control: no-cache` and returned HTTP 304 on revalidation. [Hosting and verification](../../packaging/web/README.md#required-server-settings)

A fresh Chromium-based browser reached a rendered canvas through WebGPU and forced WebGL2 on a nested URL. Each route fetched both companion assets once from the site’s own directory. On this initial build, an HDR returning HTTP 404 stopped startup and the loading region displayed the filename. The package check rejected missing and stale copies of either asset.

On the review build, Chromium started with procedural studio lighting when the HDR returned HTTP 404 or arrived truncated. With the HDR missing, opening and saving Material Ball preserved all 14 binary archive entries. A missing icon font produced a startup error naming the file in the loading region. With both assets available, a reload revalidated the font and HDR and received HTTP 304 for both. [Browser hosting contract](../../packaging/web/README.md)

On both browser backends, dropping the shipped Material Ball project onto the canvas, saving with Ctrl+S and reopening the downloaded file in the native CLI retained two texture sets, three layers and the 22,016-triangle mesh. All 15 decompressed archive entries, including the updated manifest, matched a native CLI save of the same fixture byte for byte. The 14 binary payloads also matched the original sample. [Sample project](../../assets/samples/README.md)

## Where execution belongs

The follow-up sweep measures the CPU/GPU crossover at finer work sizes, with one and eight CPU workers, fresh versus resident GPU state, and a complete ambient-occlusion bake. It includes a queryable per-feature profile. [Crossover results and next optimizations](routing-results.md)

| Operation | Routing in this pass | Cost that determines the choice |
| --- | --- | --- |
| Sparse stroke history, snapshot comparison, file decode | CPU | The document, undo snapshots and imported pixels are CPU-owned. Comparing tile handles avoids moving pixels in either direction. PNG rows can feed the caller’s final allocation. |
| UV lookup, coverage and deterministic padding | CPU for CPU bake, export and editor caches | These consumers immediately read the source-index or triangle grids. A separate dispatch would have to return the grids to the CPU. The existing GPU compositor keeps its own eligible resident work. |
| Viewport composition, eligible brush work and GPU rendering | Existing GPU and hybrid paths | Cached textures and programs can serve successive frames. The CPU oracle, software adapter behavior, device limits and existing fallback/reporting rules remain available. |
| Bake rays and path tracing | GPU on an eligible device, CPU with the existing CPU selection or when the operation requires it | Packing and temporary memory are lower. The ray table measures how many queries can amortize dispatch and readback. Non-ray bake maps do not initialize a GPU tracer. An invalid tree depth is rejected before requesting the baking device. |

The crossover is specific to this adapter, mesh and ray distribution. A fresh device or a re-upload of the BVH adds the separate costs measured above. These results support keeping tiny CPU-owned jobs local and batching large resident workloads. A universal numeric cutoff would need measurements on other adapters and representative production batches. The CPU loop changes use safe contiguous data and existing Rayon scheduling. This pass introduces no target-specific intrinsics or new shader variant.

The x86-64 release disassembly of `append_png_pixels` contains packed integer-to-float conversion (`cvtdq2ps`) and four-wide normalization (`divps` and `mulps`). The safe Rust row conversion therefore uses SIMD on this build while retaining exact grayscale rounding. At 4K the branch’s two-map bake fell from 2,306 ms with one Rayon worker to 578 ms with eight. Padding took 70 and 66 ms respectively, consistent with its serial frontier. On the GPU, the existing 64-invocation WGSL workgroups distribute hemisphere rays across lanes and reduce their partials in workgroup memory. The measured packing change removes host copies before that dispatch. [PNG row conversion](../../crates/formats/src/image_res.rs) · [Compute shader](../../crates/render/src/shaders/bake.wgsl)

## Workspace review

| Area | Review and disposition |
| --- | --- |
| Core | Channel semantics, display settings and bake parameters continue to define the CPU and GPU contracts. The image and render comparisons exercise the affected conversions. |
| Texel and geometry | The dilation oracle covers short coverage arrays, rectangular blocks, zero radius and deterministic source ties. Geometry tests cover overlapping interiors and ordinary shared edges. |
| Compose and engine | The first-dab regression and full-composite fingerprint exercise mask undo and redo through the session. The resize cases separately exercise public apply, stale same-project retry and rejection by a replacement project. |
| Bake and paint | The two-map bake and hardware comparisons exercise world normals, curvature, occlusion, bent normals and thickness. Ordered dabs, cancellation, existing brush eligibility and visibility semantics stay with their existing owners. |
| Formats | The PNG change operates at both import and MaterialCraft cook entry points. Tests include precision, limits, malformed input and the first frame of an animation. Project and mesh file representations are unchanged. |
| Render | The checks cover GPU mesh upload and readback, physical and software Vulkan, and the CPU tracer. Hardware timing on DX12, Metal, integrated graphics and a second discrete architecture remains open. |
| Automation and CLI | The public render command opens a project and writes real PNGs along each available route. The integration consolidation retains file effects, exit status, stdout, and the MCP and JSON-lines subprocess cases. |
| UI and desktop | The native app supplies the Vulkan memory policy in its device descriptor. The browser compilation also exposed a native-only clipboard import, which is now scoped to its caller’s platform. UI commands and framework ownership are preserved. |
| Web and xtask | Backend eligibility, browser packaging and the crate layering gate use the existing project entry points. CI workflows and deployment are outside the implementation changes. |

Cargo metadata lists 15 packages and 26 integration-test executables on main. This branch links 16. Ten standalone groups containing 82 tests moved into their crate’s existing integration target. The BVH depth test also moved with its owner. The test inventory retains every case.

| Crate | Integration binaries on main | On the branch | Tests moved into the shared binary |
| --- | ---: | ---: | ---: |
| Compose | 2 | 1 | 30 cache, instance and mask cases |
| Engine | 3 | 2 | 15 streamed bake-preview cases |
| CLI | 2 | 1 | 9 real-process cases |
| egui UI | 14 | 7 | 28 bake preview, brush cursor, display, packaging, catalog and panel cases |
| Eleven other packages | 5 | 5 | 0 |

The three autosave tests set a process-wide data root, the project-limits test changes the process-wide resource limit, and the restart test sets a write-once persistence path. They keep isolated processes. The UI snapshot, automation performance and engine crash-input suites retain their documented commands. [Workspace test conventions](../testing-ci.md)

The subsequent pass measured on-device lighting preparation. Material-program compilation tracked in #983 and shader workgroup tuning on further adapters remain open. [Lighting results](optimization-followthrough.md#environment-lighting) · [Subsystem experiments](optimization-workstreams.md) · [Upstream leads](craft-libs-optimization.md)

### Test decisions for the changed behavior

| Coverage | Decision and behavior guarded |
| --- | --- |
| Mask history | Added an engine regression. A dab at a tile boundary under a blur must undo and redo with regional dirtiness and produce the same channels as a full recomposition. The test failed its regional-dirtiness assertion on unmodified main. [Session regression](../../crates/engine/tests/it/undo_mask_then_stroke.rs) |
| Sparse image comparison | Extended the existing changed-tile case in both directions between an absent image and a populated one. The compositor also checks structural changes and identical documents. [Compositor tests](../../crates/compose/src/below.rs) |
| UV padding and coverage | Extended the independent breadth-first oracle for a short coverage mask and rectangular blocks, including zero radius. Retained edge-sharing and overlapping-interior tests for raster coverage. [Padding oracle](../../crates/texel/src/dilate.rs) · [Coverage tests](https://github.com/storytold/craft-libs/blob/d8847631a8/crates/mesh-ops/src/gbuffer.rs) |
| GPU traversal | Moved the depth and cycle case with its implementation. Retained multi-map CPU comparisons and secondary-ray filter tests to catch wrong offsets or lost per-triangle metadata. [Depth test](../../crates/geom/src/bvh.rs) · [GPU agreement tests](../../crates/render/src/gpu_bake.rs) |
| CPU ray intersection | Added a captured shared-edge ray from the generated closed ball. Main misses its first exit. The regression checks that the CPU finds the nearby surface, and the full seven-map bake checks the effect on normalized thickness. [Ray regression](../../crates/geom/src/bvh.rs) |
| PNG import | Added first-frame APNG coverage with hidden colour in a transparent pixel. Retained the exhaustive Gray16 round trip, ordinary RGB precision tests and cook-budget checks. [Resource decode tests](../../crates/formats/src/image_res.rs) |
| CLI process boundary | Moved all nine tests as a group. They check exit status, UV inspection, bake, batch, export, real output files, explicit CPU tracing and GPU unavailability. [CLI process tests](../../apps/texturecraft-cli/tests/it/process.rs) |

The four tests singled out in the original audit each protect a distinct behavior. The compositor’s equality checks cover individual tiles, partially warm and fully warm caches, and edits above and below the cached region. The resize test rejects output from an old project and checks the replacement document and undo state. The CLI tests distinguish invalid `open` and `save` fields from a valid batch that creates a project. The renderer’s allocation-refusal test checks that the old set releases its cached GPU inputs and the requested set finishes on the retry. All four remain in the test gate. [Compositor](../../crates/compose/tests/it/cache_and_instances.rs) · [Resize](../../crates/engine/tests/session.rs) · [Batch](../../apps/texturecraft-cli/tests/it/process.rs) · [GPU retry](../../crates/render/src/renderer.rs)

## Verification

| Check | Result |
| --- | --- |
| `cargo xtask ci` | All five steps passed on the final tree. Workspace formatting, crate layers, all-target native Clippy with warnings denied, workspace tests and doctests, and isolated Wasm checks ran. The top-level test harnesses reported 4,609 passed and 144 opt-in cases ignored. Two tests also ran a nested copy of a test process. [Gate implementation](../../xtask/src/main.rs) |
| Release suites | The nine-package native release run passed 2,542 top-level cases. The release UI suite with the pinned fonts and catalogs passed 1,763. After the final geometry and harness changes, the geometry, bake and formats library suites passed 492 cases and the consolidated compose, engine and UI integration targets passed 2,002. These selections overlap. [Test commands](../testing-ci.md) |
| Engine hostile-input sweep | Both `panic_hunt` and `panic_hunt_frames_and_transforms` passed at the normal case budget. The first-dab and shared-edge regressions also failed on main for their intended reasons and passed on the branch. [Engine sweeps](../../crates/engine/tests/session.rs) |
| Native GPU and software rendering | The required software Vulkan parity script passed 13 cases in nine groups on llvmpipe. The RTX 3070 passed both hardware bake comparisons and the separately invoked full seven-map check. All 45 CLI render pairs matched byte for byte within their own route. [Software parity script](../../.github/scripts/gpu-parity.sh) · [Bake checks](../../crates/render/src/gpu_bake.rs) |
| UI snapshots and persistence | All 54 opt-in snapshot tests passed with release fonts and catalogs. All 371 PNGs decoded and had a populated accessibility tree. The separate RTX restart test passed and produced five more verified image/tree pairs, including the persisted layout and settings-read warning. [Snapshot suite](../../crates/ui-egui/tests/ui_snapshots.rs) · [Restart suite](../../crates/ui-egui/tests/ui_state_persistence.rs) |
| Browser release | Wasm-target Clippy passed with warnings denied. The full-assets release ZIP passed the size and archive checks. WebGPU and WebGL2 reached the canvas at both the site root and a nested path, then opened and saved the sample project on the nested path. [Browser round trip](#browser-release-size-and-startup) |
| Benchmark artifacts | All 602 timed process rows and 60 memory rows are present. The saved CSVs reproduce the tables. All 30 changed production, manifest and packaging files in the measured checkout matched the local branch byte for byte. |

The physical GPU timings in this report cover one NVIDIA architecture under Linux Vulkan. Windows DX12, macOS Metal and integrated GPUs still need paired performance measurements. The interactive measurements cover input processing through offscreen readback. Physical pen, compositor presentation and display scanout latency were outside the timed interval. [Measurement method](optimization-verification.md)

### macOS verification on Apple M5 Max

A contributor tested TextureCraft 0.6.1 at `42b4e84f` on an Apple M5 Max Mac Studio running macOS 27.3 (26C5047e) with Metal 4. They built the arm64 package locally in release mode with LTO disabled, verified its ad-hoc signature, and installed and launched the application. [Original hardware report](https://github.com/storytold/texturecraft/pull/1000#issuecomment-7451269346)

| Check | Result on the Mac |
| --- | --- |
| Packaged CLI | Created and reopened a 512 px Material Ball, rendered an 800 × 600 PNG, added a fill layer, and saved to a separate archive. Reopening that archive produced a valid second PNG with a different hash. |
| Engine mask history | All 11 tests passed, including undo and redo of the first sparse mask dab through blur with a full recomposition comparison. |
| Packed UV brush | The word- and tile-boundary test passed with Metal selected and the GPU assertions active. |
| Live GPU compositor | One of six tests passed. Five failed during compilation of `tc_gpu_composite` with `cannot have global constructors (llvm.global_ctors) in program_source`. The same six tests on the PR base (`a5ebd728`) gave the same counts and compiler error on the same machine and settings. |

The live tests used four distinct compositor shaders. On Linux, Naga 30.0.1 translated each previous shader to Metal with a program-scope `Surface` that initialized a `packed_float3` normal from a `float3`. The updated shader constructs that same missing-surface value inside a function. Translating the same four programs to MSL 3.2 and 4.0 confirmed that the global initializer disappeared in all eight comparisons. [Surface lookup](../../crates/render/src/shaders/composite.wgsl) · [Projection neighbours](../../crates/render/src/shaders/composite_projection.wgsl)

With RTX 3070 Vulkan selected, the six live cases, the packed UV brush case and the projection checks for uncovered texels and high-quality bilinear sampling passed. The adapter-independent shader suite also validated the WGSL and emitted GLES 3.1 and desktop GLSL 4.3. [Projection checks](../../crates/render/src/gpu_composite_projection.rs) · [Shader suite](../../crates/render/src/composite_pipeline/mod.rs)

For the hardware retest, run the six live compositor cases on the updated PR revision on the same Mac. Record the commit, adapter, pass/fail counts, any GPU skips and the first compiler error if one remains.

```sh
WGPU_BACKEND=metal CARGO_PROFILE_RELEASE_LTO=false cargo test --release --locked -p texturecraft-render --lib '::tests::a_live_' -- --test-threads=1 --nocapture
```

Live compositor parity on this Metal configuration awaits that run. The low-memory replay still needs cold-open, mid-upload set-switch and preview-recovery results. Paired performance benchmarks and manual pen and screen-reader checks also remain open. [Desktop replay](windows.md#low-memory-desktop-replay-on-dx12-and-metal)

## Remaining optimization work

This section records the audit and experiments proposed at the end of the first pass. The [follow-through report](optimization-followthrough.md) has the implemented changes, current thresholds, brush timings and outstanding hardware coverage.

The review covered all 15 workspace packages. Three costs justify another pass on this branch. The bake calibration exposed a GPU allocation limit, the viewport prepares large lighting changes in its render callback, and interactive filtering costs tens of milliseconds on both tested routes. The table gives current-branch timings on the Ryzen 9 5950X with eight workers and the RTX 3070 under Linux Vulkan. Each value is the median of five fresh release processes. For a P95 or longest slice, each process supplies one such observation. These 30 benchmark invocations all passed.

| Workload | Measured on the branch | What it tells us |
| --- | --- | --- |
| 2,048 × 1,024 environment lighting, six mip levels and diffuse coefficients | **473 ms**, range 472–527 ms | This step alone can hold up a viewport lighting change for nearly half a second. The benchmark begins with generated HDR pixels in memory. Import conversion and GPU upload add separate costs. [CPU prefilter](../../crates/render/src/ibl.rs) · [Viewport callback](../../crates/ui-egui/src/gpu.rs) |
| 4K CPU composite with a 30 ms slice budget | Longest slice **30.85 ms** without the blur and **62.23 ms** with a radius-8 mask blur. Blurred slices took **1.05 s** in total, compared with **889.38 ms** in one call. | Track which chunks overrun and how much filter work repeats between slices. All five blurred runs had a longest slice between 59.92 and 62.66 ms. The time covers engine work before drawing. [Filter benchmark](../../crates/engine/tests/it/perf.rs) · [Slice scheduling](../../crates/engine/src/session.rs) |
| Warm GPU composite of a 2K blur/invert/blur stack | A 128 × 128 paint region took **14.0 ms** on the uniform atlas and **26.8 ms** across a junction of mixed-resolution UV tiles. Full-atlas work took **554.7 ms** and **1,122.6 ms** respectively. | Restricting work to a paint region already helps. The mixed-resolution case merits a per-pass profile of the neighbouring texels the filters read and the temporary textures they allocate. The timer ends after GPU completion, with the result on-device. This stack differs from the CPU mask case. [GPU fixture and timed submission](../../crates/render/src/gpu_composite_udim.rs) |
| First CPU material overview after resizing a procedural stack to 4K | First 128² evaluation **6.89 ms**, first 256² **23.09 ms**, full 4K composite **5.06 s** | The existing 128² overview delivers an inexpensive first image while detail settles. This benchmark times the engine evaluations individually. [Overview implementation](../../crates/engine/src/material_overview.rs) |
| Warm 1K brush, first verified offscreen pixel | P50/P95 **1.19/1.42 ms** with an empty queue and **4.44/4.99 ms** with every upload tile pending. Both had a one-frame median in all five runs. | This CPU-brush-to-GPU-display path prioritizes the touched tile. A separate four-tile test packed 512 KiB in **0.139 ms** at P50 and **0.175 ms** at P95. Larger pickup brushes and sustained input are the next latency measurements. [Brush and packing probes](../../crates/ui-egui/src/gpu.rs) |

1. **Bound GPU ray buffers.** At 4,194,304 rays the full-batch GPU route completed 0/18 attempts. Reusing one scene with 65,536-ray chunks returned matching outputs in 18/18. With eight workers the cold medians were 165.96 ms on CPU and 166.71 ms on GPU. Size buffers against device limits, preserve result ordering and cancellation, and compare several chunk sizes before using one in production. Scene reuse across streamed maps and avoiding the second host copy of hemisphere queries belong in the same bake measurements. [Bake measurements and follow-ups](routing-results.md#other-optimization-candidates)
2. **Move lighting preparation off the interactive frame.** Environment identity already suppresses ordinary repeat frames. Start with a cancellable CPU preparation job for changes, keep displaying the previous light until the new one is ready, and test rapid switches and device loss. The sharpest mip currently clones the source RGB buffer, which is **24 MiB** at the measured size. Compare moving or borrowing that level against the current peak. Benchmark a GPU prefilter on an already-live renderer over several input sizes, including conversion, transfer and time through the first correctly lit frame. Preserve the CPU path and compare highlights, seams and diffuse coefficients. [Environment change detection](../../crates/ui-egui/src/gpu.rs) · [Upload and lighting state](../../crates/render/src/renderer.rs) · [Mip ownership](../../crates/render/src/ibl.rs)
3. **Reduce the longest filtered update.** On CPU, record per-chunk filter-field construction, dirty tiles scanned for lookahead, populated halo tiles and padding time. The scheduler already adapts chunk size. Its lookahead scans the remaining dirty set and sorts matching tiles, making it one specific place to instrument. On GPU, count submitted pixels and scratch bytes per pass for a dab within one tile and the same dab across a junction. Compare the slowest update, full completion time and final channel pixels at and outside the edited region. [Tile scheduling](../../crates/engine/src/session.rs) · [Compositor cache](../../crates/compose/src/below.rs) · [GPU UV-tile comparisons](../../crates/render/src/gpu_composite_udim.rs)

**A concrete GPU case is a pair of distant dabs.** When the viewport can reuse the last composite, it passes the changed stroke tiles to `CompositeRegion::from_tiles`. A direct call with tile coordinates `(0, 0)` and `(31, 31)` returned a 2,048 × 2,048 rectangle. The two 64 × 64 tiles cover 8,192 texels. Their bounding rectangle covers 4,194,304, a 512-fold difference in area before filter expansion. Time a single rectangle against two on the same mirrored stroke, including command submission, temporary storage and first visible result. Keep one rectangle for nearby edits when it wins. Check filter neighbourhoods, wrapping and untouched pixels against the full composite. The two-corner case has a verified area count and still needs its own timed comparison. [Viewport caller](../../crates/ui-egui/src/gpu/set_compositor.rs) · [Region bounds](../../crates/render/src/gpu_composite/composite_region.rs) · [Filter expansion](../../crates/render/src/gpu_composite/filter_plan.rs)

The next routing experiment should replay 4K and 8K smudge and clone strokes across mixed-resolution UV tiles, with a dependent layer reading the result. Use the same strokes and verified final pixels for CPU and GPU wherever both support the operation. Record touched texels, first visible dab, drag P95, release time, peak memory and data ownership at the next consumer. Calibrate cold and resident cases separately. The current CPU/GPU performance bands cover ray tracing and AO on this host. [Calibration guide](performance-routing.md) · [Original workload matrix](optimization-verification.md)

Other coverage gaps are large resource-heavy archives and high-poly imports, browser frame stalls and heap growth, and physical pen-to-display latency. Integrated graphics, Metal and DX12 also need measured profiles. The 8K PNG allocation traffic and the seven-map bake slowdown remain recorded with their before/after comparisons and correctness checks. [I/O measurements](#project-io-and-multi-set-export) · [Seven-map bake](#full-seven-map-bake) · [Allocation measurements](#cumulative-allocation-traffic) · [Shared-library candidates](craft-libs-optimization.md)
