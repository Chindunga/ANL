#!/usr/bin/env bash
# AGX's own Vulkan device (agx::venus) against virglrenderer and this machine's Vulkan driver (lavapipe will do), the way
# a virtual machine's host has them. Needs libvirglrenderer.so.1 with Venus and virgl_render_server.
# `--keep`: the messages of two jobs, one that computes and one that draws, are what the host tests hear from now on (gfx/tests/venus/talk.bin).
set -euo pipefail
cd "$(dirname "$0")/.."
keep=
for a in "$@"; do case "$a" in --keep) keep=1;; *) echo "usage: $0 [--keep]" >&2; exit 2;; esac; done
out="$PWD/target/agx-vulkan/venus"
mkdir -p "$out"
venus=(timeout 120 cargo run --locked --release -q -p aurora-gfx --example agx_venus --)
if [ -n "$keep" ]; then "${venus[@]}" --record gfx/tests/venus/talk.bin; fi
VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation VK_LAYER_ENABLES=VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT \
    "${venus[@]}" 2>&1 | tee "$out/venus.txt"
# The renderer closes what the job left when it ends; everything before that must be right.
if grep -Ei 'validation error|VUID-|SYNC-HAZARD|failed to load layer' "$out/venus.txt"; then exit 1; fi
