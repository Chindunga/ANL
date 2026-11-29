#!/usr/bin/env bash
# Build and sign drivers, build the kernel, and make an image without launching QEMU.
set -euo pipefail
cd "$(dirname "$0")/.."
(cd userland && cargo build --release)
U=userland/target/x86_64-unknown-none/release
mkdir -p target/packages
PACKAGES=()
for meta in userland/drivers/*.adp.meta; do
  package=$(basename "$meta" .meta)
  stem=${package%.adp}
  cat "$meta" "$U/${stem%-*}" > "target/packages/$package"
  PACKAGES+=("target/packages/$package")
done
cargo run -q --release -p aurora-sign -- target/keys target/signed \
  "$U/aush" "$U/hello" "$U/primes" "$U/ticker" "$U/spin" "$U/crash" "$U/intel-hsw-probe" "${PACKAGES[@]}"
K=target
FLAGS=()
OUT=target/aurora-install.img
if [[ "${NATIVE_PROBE:-0}" == 1 ]]; then
  K=target/native-probe
  FLAGS=(--features native-gpu-probe)
  OUT=target/aurora-native-probe.img
fi
cargo build --release -p aurora-kernel --target kernel/x86_64-aurora-uefi.json --target-dir "$K" \
  -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec "${FLAGS[@]}"
EFI="$K/x86_64-aurora-uefi/release/aurora.efi"
if [[ "${NATIVE_PROBE:-0}" != 1 ]]; then
  mkdir -p target/esp/EFI/BOOT target/esp/aurora/drivers
  cp "$EFI" target/esp/EFI/BOOT/BOOTX64.EFI
  rm -f target/esp/aurora/drivers/{drivers.conf,virtio-gpu,*.adp}
  for p in "${PACKAGES[@]}"; do cp "target/signed/${p##*/}" target/esp/aurora/drivers/; done
fi
AURORA_EFI="$EFI" ./scripts/make-media.sh "${1:-$OUT}"
