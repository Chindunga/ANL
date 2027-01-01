#!/usr/bin/env bash
# Linux host integration: require a real loader, ICD and validation layer.
set -euo pipefail
cd "$(dirname "$0")/.."
api=${1:-1.3}
device=${2:-cpu}
mode=${3:-wsi}
case "$api" in 1.3|1.4) ;; *) exit 2;; esac
case "$device" in any|cpu|intel|amd|nvidia|mtt) ;; *) exit 2;; esac
case "$mode" in wsi|offscreen) ;; *) exit 2;; esac
out="$PWD/target/agx-vulkan/$api-$device"
if [[ "$mode" == offscreen ]]; then out="$out-offscreen"; fi
mkdir -p "$out"
for stage in vert frag comp; do
    src="tools/agx-vulkan/scene.$stage"
    glslangValidator -V --target-env vulkan1.3 "$src" -o "$out/scene.$stage.spv"
    spirv-val --target-env vulkan1.3 "$out/scene.$stage.spv"
done
# An incomplete module must never reach a Vulkan driver.
head -c 21 "$out/scene.comp.spv" > "$out/incomplete.spv"
if spirv-val --target-env vulkan1.3 "$out/incomplete.spv" >"$out/negative.log" 2>&1; then
    echo "Truncated SPIR-V accepted" >&2
    exit 1
fi
"${CXX:-c++}" -std=c++17 -Wall -Wextra -Werror -Wno-missing-field-initializers \
    tools/agx-vulkan/main.cpp -l:libvulkan.so.1 -o "$out/runner"
reference=(cargo run --locked -p aurora-gfx --example agx_vk_reference -- "$out")
"${reference[@]}"
(
    cd "$out"
    rm -f 0.readback 1.readback
    vulkaninfo --summary >devices.txt
    grep -q 'VK_LAYER_KHRONOS_validation' devices.txt
    export VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation
    export VK_LAYER_ENABLES=VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT
    timeout 60 ./runner "$api" "$device" "$mode" 2>&1 | tee validation.log
    if grep -Ei 'validation error|VUID-|SYNC-HAZARD|error / spec|failed to load layer' validation.log; then
        exit 1
    fi
)
"${reference[@]}" verify
