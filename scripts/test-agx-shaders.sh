#!/usr/bin/env bash
# Shaders on the AGX interpreter and on this machine's Vulkan 1.3 device (lavapipe will do), and what they made compared.
# `--keep`: what the device made is what the host tests compare with from now on (gfx/shaders/expected).
# `--compile`: first makes the SPIR-V again from the GLSL and the Slang, as the repository has it.
set -euo pipefail
cd "$(dirname "$0")/.."
keep=; compile=
for a in "$@"; do case "$a" in --keep) keep=1;; --compile) compile=1;; *) echo "usage: $0 [--compile] [--keep]" >&2; exit 2;; esac; done
out="$PWD/target/agx-vulkan/shade"
mkdir -p "$out"
if [ -n "$compile" ]; then
    for f in gfx/shaders/*.comp gfx/shaders/*.vert gfx/shaders/*.frag; do
        glslangValidator -V --target-env vulkan1.1 -g0 -o "$f.spv" "$f" >/dev/null
        spirv-opt -O --strip-debug "$f.spv" -o "$f.o.spv"
    done
    python3 -B scripts/slang.py | while read -r f _; do spirv-opt -O --strip-debug "$f" -o "${f%.spv}.o.spv"; done
fi
for f in gfx/shaders/*.spv; do spirv-val --target-env vulkan1.1 "$f"; done
"${CXX:-c++}" -std=c++17 -Wall -Wextra -Werror -Wno-missing-field-initializers tools/agx-vulkan/shade.cpp -l:libvulkan.so.1 -o "$out/shade"
jobs=(cargo run --locked --release -q -p aurora-gfx --example agx_vk_shaders --)
"${jobs[@]}" write "$out" > "$out/jobs.txt"
: > "$out/validation.log"
# (lavapipe takes shortcuts when it chooses a texture's size, unless told not to; others do not know these words.)
export GALLIVM_PERF=no_rho_approx,no_brilinear,no_quad_lod
while read -r job; do
    VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation VK_LAYER_ENABLES=VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT \
        timeout 60 "$out/shade" "$out" "$job" 2>&1 | tee -a "$out/validation.log"
done < "$out/jobs.txt"
if grep -Ei 'validation error|VUID-|SYNC-HAZARD|failed to load layer' "$out/validation.log"; then exit 1; fi
"${jobs[@]}" compare "$out"
if [ -n "$keep" ]; then
    mkdir -p gfx/shaders/expected
    for f in "$out"/*.out "$out"/*.half "$out"/*.half[0-9] "$out"/*.color "$out"/*.color[0-9] "$out"/*.depth "$out"/*.stencil; do cp "$f" gfx/shaders/expected/; done
fi
