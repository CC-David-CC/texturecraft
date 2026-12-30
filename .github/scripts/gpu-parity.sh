#!/usr/bin/env bash
set -euo pipefail

export RUST_MIN_STACK=8388608

log=$(mktemp)
trap 'rm -f "$log"' EXIT

run_tests() {
    local package=$1
    shift
    cargo test --locked -p "$package" --lib -- --exact --nocapture --test-threads=1 "$@" 2>&1 | tee "$log"
    if ! grep -Eq "^test result: ok\. $# passed; 0 failed; 0 ignored;" "$log" ||
       grep -Eq 'skipping GPU assertions|skipping: no GPU adapter' "$log"; then
        printf 'The focused GPU tests did not all run in %s\n' "$package" >&2
        exit 1
    fi
}

# The hosted Windows runner uses the system software adapter with FXC
if [[ ${1:-} == --dx12-fxc && $# == 1 ]]; then
    unset TC_CI_LAVAPIPE
    export WGPU_BACKEND=dx12
    export WGPU_ADAPTER_NAME='Microsoft Basic Render Driver'
    export WGPU_DX12_COMPILER=Fxc
    export TC_CI_DX12_FXC=1

    # Require the folder test's completion record before the next group overwrites the log
    run_tests texturecraft-render gpu_composite::stack::tests::layer_comparisons_in_transformed_nested_folders_match_the_cpu_for_owner_and_instance
    if ! grep -Eq 'DX12/FXC folder parity passed on .*Microsoft Basic Render Driver.*device_type: Cpu.*backend: Dx12' "$log"; then
        printf 'The folder comparisons did not report success on the DX12 software adapter with FXC\n' >&2
        exit 1
    fi

    run_tests texturecraft-render \
        gpu_orm_export::tests::orm_export_packs_native_tiles_defaults_bake_and_updated_inputs \
        gpu_orm_export::export_tests::orm_export_streams_the_same_png_with_coverage_seam_padding_or_device_fallback
    exit 0
fi

if (( $# != 0 )); then
    printf 'Expected no arguments or --dx12-fxc\n' >&2
    exit 1
fi

# A single Lavapipe manifest keeps the required adapter unambiguous
shopt -s nullglob
icds=(/usr/share/vulkan/icd.d/lvp_icd*.json)
if (( ${#icds[@]} != 1 )); then
    printf 'Expected one Lavapipe ICD manifest, found %s\n' "${#icds[@]}" >&2
    exit 1
fi

export VK_DRIVER_FILES="${icds[0]}"
unset VK_ICD_FILENAMES
export WGPU_BACKEND=vulkan
export WGPU_ADAPTER_NAME=llvmpipe
export TC_CI_LAVAPIPE=1
unset TC_CI_DX12_FXC

run_tests texturecraft-render headless::tests::ci_uses_lavapipe
if ! grep -Eq 'CI renderer adapter: .*llvmpipe.*backend: Vulkan' "$log"; then
    printf 'The adapter check did not report Vulkan on llvmpipe\n' >&2
    exit 1
fi

# Lavapipe retains compiled pipelines until each shader group's process exits
run_tests texturecraft-render \
    gpu_composite::brush::tests::a_live_erase_matches_the_cpu_on_layers_and_masks \
    gpu_composite::brush::tests::a_live_mask_image_stroke_matches_the_cpu
run_tests texturecraft-render \
    gpu_composite::udim::tests::a_live_layer_stroke_on_uv_tiles_matches_the_cpu \
    gpu_composite::udim::tests::a_live_mask_stroke_on_uv_tiles_matches_the_cpu
run_tests texturecraft-render gpu_composite::point::tests::gradient_curve_presets_match_the_cpu
run_tests texturecraft-render gpu_composite::stack::tests::layer_comparisons_in_transformed_nested_folders_match_the_cpu_for_owner_and_instance
run_tests texturecraft-render gpu_composite::fill_projection::tests::nearest_image_fills_match_the_cpu
run_tests texturecraft-render \
    gpu_orm_export::tests::orm_export_packs_native_tiles_defaults_bake_and_updated_inputs \
    gpu_orm_export::export_tests::orm_export_streams_the_same_png_with_coverage_seam_padding_or_device_fallback
run_tests texturecraft-render renderer::tests::a_regional_gpu_update_populates_the_whole_texture_when_replacing_an_overview
run_tests texturecraft-render \
    gpu_neighbourhood::box_family::tests::distance_maps_scale_bevel_smooth_and_directional_distance_like_the_cpu \
    gpu_neighbourhood::box_family::tests::wrapping_and_mixed_distance_filters_match_the_cpu
run_tests texturecraft-ui-egui \
    gpu::tests::a_smart_mask_preset_renders_its_mask_view_on_the_gpu \
    gpu::tests::an_earlier_model_dirt_generator_renders_its_mask_view_on_the_gpu
