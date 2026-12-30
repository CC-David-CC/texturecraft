# Integration tests and CI

The CLI, compositor, engine and UI group their ordinary integration tests in
one `it` executable per crate. Each feature keeps its own helpers and tests,
and a crate’s dependencies link once for the group.
When adding a file under `tests/it/`, register it with `mod name;` in that
folder's `main.rs` so Cargo runs it.

Run a feature module with a test-name filter, for example:

```sh
cargo test -p texturecraft-engine --test it bake::
```

For faster optimized local verification, run the same workspace tests and doctests
with the `verify` profile:

```sh
cargo test --workspace --profile verify
```

`verify` inherits the release profile's optimization level and runtime checks, but
uses 16 codegen units and `lto = false`. Cargo retains thin LTO within each crate
without repeating cross-crate LTO for every test executable. The existing test
selection and ignore attributes still apply. Keep the target directory between
runs so Cargo can reuse unchanged build artifacts.

To compile the normal application binaries alongside the test binaries before
running them:

```sh
cargo build --workspace --bins --tests --profile verify
cargo test --workspace --profile verify
```

This profile is for local verification. Use `--release` for release validation and
performance measurements; its compiler settings remain unchanged. The regular
debug test profile and CI gates also remain unchanged.

The opt-in route probe compares CPU and GPU paths in a release build across workload sizes and device states. The refactor reports document the measured crossovers for each adapter and CPU worker count. [Review the optimization refactor](optimization-refactor/README.md) · [Calibration method](optimization-refactor/performance-routing.md)

The engine `session` and automation `perf` targets have
documented commands. The UI autosave, resource-limit and persistence suites
also need their own processes because they change global paths or limits.
Tests in the shared executable can run concurrently across modules. Give each
test its own temporary paths and keep process-wide settings out of that group.

CI uses the shared gate workflow and `cargo xtask ci` on Ubuntu and Windows
for formatting, layering, Clippy and workspace tests including doctests.
The Ubuntu gate also runs the isolated per-package WebAssembly checks.
Run `cargo xtask wasm` explicitly for that coverage on Windows. The caller disables the shared
workflow's optional tool installation because this gate uses `cargo test` and
does not use nextest.

## Targeted verification

Trace the changed operation across complete functions, including branches
the diff still relies on. Start with public operations that replace live
state or split work across calls. Check the contract at that boundary and
then trace its callers. A GUI may cancel work that an engine or automation
caller can still deliver. Classify a defect already present on the base
when the proposed feature depends on it.

Before ranking findings, check the cost of hot paths and the lifetime of
resources the changed operation owns, where applicable.
Give priority to writes into the wrong document, loss of a working resource
and overlapping document-sized allocations. For a regression test, run
each distinct input path independently against the old behavior and the
fix. One failing assertion can hide a later case that passes on both.
Check the actual platform and entry point behind each claim. Review changed
code against the repository style guide. In the PR, identify the workload,
path exercised, observed result and remaining gaps.

### Optimization targets

A project-wide refactor starts with a retrospective audit of the existing
workspace, including crates, apps, shaders, public commands, portability
paths, tests and build tooling outside the current diff. Record what was
investigated and give each subsystem a disposition. Use the portable playbook
for the pass and the TextureCraft baseline workloads for concrete replays.
Use the PR #1000 reports as the model for the outputs. Include a coverage
inventory, a review guide, replay instructions and raw results or a recipe
to reproduce them, paired measurements and output checks, and verification by
revision and environment. Identify earlier-revision results, checks that
did not exercise the expected path, and hardware that remains unmeasured.
Give the calculation for headline results so a reviewer can reproduce them
from the per-run observations, including which runs formed each pair.
[Project-wide playbook](optimization-playbook/README.md) · [Evidence expectations](optimization-playbook/evidence-package.md#deliverables) · [TextureCraft baseline workloads](optimization-refactor/optimization-verification.md#baseline-workloads) · [PR #1000 reports](optimization-refactor/README.md)

| Target | Evidence to collect where the path applies |
| --- | --- |
| CPU, algorithms and scaling | Profile engine operations in release. Count work for the same edit as unrelated layers, sets or geometry grow. Compare small and large bake, brush or composite workloads. [CPU and GPU checks](#cpu-and-gpu-performance) |
| GPU and execution routing | Compare CPU, GPU and hybrid paths through completed output, including preparation, compilation, uploads, synchronization and readback. Confirm the active backend and fallback. [Routing measurements](optimization-refactor/performance-routing.md) |
| Caching and incremental work | Record cold, warm, partially warm, invalidated, pressured and restarted states where supported. Verify actual reuse, output parity, fallbacks, and live and retained bytes. [Cache checks](#cache-effectiveness-and-startup) |
| Deep memory and ownership | Measure allocations, peak live and process memory, device allocations where available, and the post-drain floor. Exercise large open, resize, replacement, retry and cleanup. [Memory checks](#memory-optimization-and-leak-detection) |
| I/O, formats and data movement | Time open, import, save and export through a usable or committed result. Count bytes read or written and verify reopened metadata and payloads. [I/O checks](#io-and-interactive-completion) |
| Shared dependencies | Use local profiles and inspection to identify worthwhile craft-libs or other upstream recommendations. [Shared dependency boundaries](#shared-dependency-boundaries) |
| Responsiveness and concurrency | Measure input-to-visible, worst stalls and full completion during browser opening, edits and competing background work. Verify ordering, progress and recovery. [Completion checks](#io-and-interactive-completion) |
| Startup, build and distribution | Time launch and first real use separately, with cold and restored shader state. For web or package changes record relevant release size and startup on affected backends. For tooling work compare clean, incremental and test builds. [Web packaging](../packaging/web/README.md) |

Use workload-specific budgets. The 4K filtered-mask replay measured CPU
slices against a 30 ms budget, and the web packager defaults to a 24 MiB
Wasm limit. The headless performance harness has separate stage budgets.
Report the exact workload, backend and measurement boundary for each target.
[4K CPU replay](optimization-refactor/optimization-performance-targets.md#cpu-filter-slices) · [Web size gate](../packaging/web/package.sh) · [Headless stage budgets](../crates/automation/tests/perf.rs)

### CPU and GPU performance

For a hot-path change, compare base and branch in `--release` on the same
workload and hardware. Match the cache state (cold or warm) and confirm
the outputs agree. Alternate runs and report sample counts and spread.
Measure crossover points under workloads and residency states the caller
can identify before choosing a route. Replay a sequence near a crossover
and include the transfers incurred if the route switches between updates.

When adding a GPU operation during a refactor, capture the original CPU
output first. Compare the refactored CPU route with that baseline, measure
CPU and verified GPU execution on the same candidate, then replay normal
routing through the affected caller. [Combined GPU and refactor checks](optimization-playbook/gpu-and-accelerators.md#attribute-the-combined-result)

When a feature would force an accelerated operation back to the CPU, or
profiling shows a CPU bottleneck with work that can run in parallel,
prototype a GPU path. Compare the full operation with the CPU path,
including uploads, dispatch, synchronization and readback. Keep the GPU
path when it reduces end-to-end time on representative inputs and matches
the CPU reference. Exercise the CPU fallback with acceleration unavailable.

For CPU work, use a profile or stage timings to find the expensive step.
Keep the thread count fixed when comparing parallel workloads. For work
repeated on each update, trace what happens when distinct inputs resolve to
the same work. Count costly calls and copies. The [CPU paint benchmark](../crates/paint/src/raster.rs)
checks brush coverage and reports median rasterization time.

```sh
cargo test --locked -p texturecraft-paint --release --lib -- --ignored --exact raster::tests::benchmark_silhouette_stamps --nocapture
```

For a viewport compositor change, trace live preview and commit through GPU
eligibility and CPU fallback. The viewport compositor status shows the active
route and gives a reason for fallback. Compare the affected output with the
CPU reference and exercise any fallback the change relies on.

The [GPU parity script](../.github/scripts/gpu-parity.sh) checks that its named
cases actually exercise GPU assertions. Run `bash .github/scripts/gpu-parity.sh`
on Linux with Mesa's Lavapipe installed. The Linux run exits before testing
unless exactly one manifest matches `/usr/share/vulkan/icd.d/lvp_icd*.json`.
On Windows, pass `--dx12-fxc` to run the folder parity case on the Microsoft
Basic Render Driver. For a GPU speed claim, measure on physical hardware and
record the adapter and backend.

For changes to rendering, record relevant work such as tiles recomposited
or bytes uploaded when those counts are available. This filter benchmark
prints GPU and CPU times at 2K and 4K. Look for its `BENCH` output to
confirm the measurements were collected.

```sh
cargo test -p texturecraft-render --release --lib bench_gather_filters -- --ignored --nocapture --test-threads=1
```

The [headless benchmarks](../crates/automation/tests/perf.rs) cover bake and
composite stages used by the CLI and MCP.

### Cache effectiveness and startup

During discovery, inventory reuse in the engine, compositor, previews,
renderer and headless or browser paths. Check repeated work through a
public entry point. For a layer or tile result, replay the first draw,
a warm edit, an unrelated edit and a relevant mutation. Revisit a region
after eviction when a budget applies. Compare the visible and committed
output to fresh computation, including precision-sensitive operations,
undo or redo, and transitions to a replacement document. Record the actual
hits, recomputed tiles or pipeline creations, uploads and retained bytes.
[Cache playbook](optimization-playbook/caching.md) · [8K layer-cache investigation](https://github.com/storytold/texturecraft/pull/1002)

Match readiness for a warm comparison and measure the cost of warming
separately. Replay the first edit while preparation is still in progress.
For a cache hit, check that the caller also avoids redundant uploads,
readback or repeated filter work. Trace all affected pipeline creation
sites, including those called before the viewport is usable and by shelf
previews, baking or headless rendering. Recheck any new factories on the
integrated revision for coverage and intended bypasses.

For a persisted shader cache, compare separate processes with an isolated
empty cache and with a compatible snapshot from a completed run. Hold the
driver cache state fixed and show that the measured process accepted and
reused the snapshot. Record any rejected snapshot or fallback, the adapter,
driver and backend, and the pipeline preparation time separately from
first useful output. Cover unsupported persistence where it affects the
route or claim. [Pipeline-cache investigation](https://github.com/storytold/texturecraft/pull/1004)

### I/O and interactive completion

Use the same inputs, storage and cache conditions to compare open, import,
save or export paths. Isolate outputs per trial. Time a native save through
its promised write, sync and replacement and validate the new file in a
fresh session after success. Compare parsed project metadata, supported
migrations and binary payloads. Record peak memory and bytes read or
written alongside latency. [Project I/O workloads](optimization-refactor/optimization-verification.md#baseline-workloads)

To exercise Windows SMB writes, point the test process's `TMP` and `TEMP` at a disposable
directory on a writable share. Run the `texturecraft-formats` tests `save_and_load_through_files`,
`write_files_is_atomic_and_refuses_paths` and `folder_templates_write_their_folders_inside_the_output_directory`.
Run them once using the UNC path and again using its mapped drive letter. They exercise project
replacement and reopen, export publication, nested folders and temporary-file cleanup.

During a large open, repaint or filter change, replay the same input with
background work idle and busy. Record the longest stall and time to first
visible feedback. For browser frame budgets, check on the target backend
that the clock advances during a long rebuild and work yields across frames.
In a mixed 8K and 4K project, verify when both sets reach their full dimensions
and intended output. If a save follows a stroke while detail is loading,
time it separately and verify that the reopened file contains the stroke.
For thumbnails or histograms, count
requests when the panel or item is hidden. Exercise a direct command that
needs the data while it is hidden, then show the panel and check its result.
[Browser replay](optimization-refactor/optimization-performance-targets.md#browser-project-opening) · [8K preview and paint replay](https://github.com/storytold/texturecraft/pull/1002)

### Shared dependency boundaries

Use evidence from representative open, import, save and export replays to
spot opportunities in pinned craft-libs codecs, archives, or mesh and scene
readers. Include other shared libraries when the project audit points to
them. Check for an existing bounded reader, row decoder or streaming writer
that may already address the cost. Summarize each upstream recommendation
with the dependency, affected workload, available evidence, anticipated
benefit and any relevant format, error or resource constraints. Mark
unmeasured opportunities as hypotheses.
[Upstream recommendations](optimization-playbook/dependencies-and-upstream.md) · [TextureCraft craft-libs candidates](optimization-refactor/craft-libs-optimization.md)

### Memory optimization and leak detection

When a change allocates on a hot path, handles large buffers or changes
resource ownership, compare the same workload on base and branch. Measure
peak live memory during the operation and what stays live after cleanup.
For repeated work, count allocations per update. Check the ordinary success
path even for a small edit inside a larger operation. Follow each large
intermediate to its last use and check whether it can be released before
the next stage allocates. Verify that the optimized path produces the same
result.

To check for leaks, repeat the operation and its cleanup. Use a weak
reference, drop probe or live allocation counter to verify that resources
are released when their owner is done with them. For GPU resources, wait
for submitted work to finish before checking device allocations.

For each changed path that installs, caches or replaces a result, check
the boundaries it crosses.

- **Fallible replacement.** Start with a working resource. Find a normal
  input that the replacement must reject, such as an unsupported size or
  option. Submit it, then use the previous resource again through its
  caller. Check its contents, bindings and ability to keep working.
  Trace each early return against the first mutation of live state. This
  check also applies when the requested change is a performance improvement.
- **Cache identity.** Show what keeps the key unique until eviction. Drop
  the last external owner and look up distinguishable replacement data with
  the same visible identity. An address, slot or local ID can be reused.
  Exercise the cache lookup itself so another invalidation cannot mask a
  false hit. When live clients share a cache, interleave work from a second
  client while the first still needs its entry. Check that advancing or
  releasing one leaves the other's result intact. A reference-lifetime
  probe can demonstrate the risk when reuse is nondeterministic.
- **Work completed later.** Start work through its public producer and keep
  its result. First edit the same owner and deliver the result. Then repeat
  with a fresh owner using the same local key, and deliver the old result
  through the public consumer. Give the owners distinguishable data and
  inspect both outcomes, including any retry. A revision tells whether one
  owner changed. Identify what proves it is still the owner that started
  the work.
- **Peak during replacement or retry.** At the call that builds the next
  result, account for every large input, discarded output and cache from
  the first attempt. Follow their actual release points. In Rust, the
  returned expression runs before still-owned arguments and locals drop.
  Exercise a stale result and observe live allocations or use a drop probe
  at the next build.

The Linux preview soak tracks tile buffers with weak references and checks
undo history after each cancellation. It also logs process resident memory.
Allocators can retain pages after buffers are freed.

```sh
cargo test -p texturecraft-engine --release --test it -- --ignored --exact path_perf::path_preview_memory_soak --nocapture
```

### User data and state transitions

Give a rejected operation an observable side effect. Check that a valid
control produces it and that the rejected call leaves the original document
or file intact.

For state kept by a view, trace cleanup through model changes made while the
view is absent. Hold an uncommitted edit, remove its target through another
entry point, restore it through history, then show the view and perform the
next action. Observe the restored value and undo history. Repeat across
document replacement when identifiers are local to a document.

For saved data, reopen distinctive content in a fresh session. Where GUI and
automation promise the same result, compare their observable outputs.
The [CLI integration tests](../apps/texturecraft-cli/tests/it/process.rs),
[engine session tests](../crates/engine/tests/session.rs) and
[UI integration tests](../crates/ui-egui/tests/it) exercise the normal entry
points.
