#!/usr/bin/env bash
# Builds the AuroraOS installation media: a GPT disk image with one EFI System
# Partition ("AURORA-BOOT", FAT32) holding
#   EFI/BOOT/BOOTX64.EFI      the kernel
#   aurora/drivers/           signed user-mode driver packages
#   aurora/MANIFEST.txt       SHA-256 of every file above
# Write it to a USB stick (dd if=target/aurora-install.img of=/dev/sdX bs=4M)
# or attach it to a VM as a disk. Use scripts/build-media.sh to build and sign.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=${1:-target/aurora-install.img}
EFI=${AURORA_EFI:-target/x86_64-aurora-uefi/release/aurora.efi}
DRV=
if [[ "${NATIVE_PROBE:-0}" == 1 ]]; then
  [[ -n "${AURORA_EFI:-}" ]] || { echo "use NATIVE_PROBE=1 bash scripts/build-media.sh" >&2; exit 1; }
  DRV=userland/drivers/native-probe.conf
  NAMES=(intel-hsw-probe)
elif [[ "${PERFORMANCE_LIVE:-0}" == 1 ]]; then
  [[ -n "${AURORA_EFI:-}" ]] || { echo "use PERFORMANCE_LIVE=1 bash scripts/build-media.sh" >&2; exit 1; }
  NAMES=()
else
  NAMES=()
  for meta in userland/drivers/*.adp.meta; do NAMES+=("$(basename "$meta" .meta)"); done
fi
[[ -f "$EFI" ]] || { echo "make-media: $EFI missing (build first)"; exit 1; }
rm -f "$OUT"; truncate -s 64M "$OUT"
# Reproducible images: with SOURCE_DATE_EPOCH set, the disk and partition GUIDs, the FAT volume ID and every
# timestamp come from it instead of the clock and the random generator, so the same inputs give the same bytes.
GPT_IDS=
MKFS_FLAGS=()
if [[ -n "${SOURCE_DATE_EPOCH:-}" ]]; then
  e=$(printf '%08X' "$SOURCE_DATE_EPOCH")
  GPT_IDS="label-id: $e-A0A0-4000-8000-000000000001\n"
  PART_ID=", uuid=$e-A0A0-4000-8000-000000000002"
  MKFS_FLAGS=(--invariant)
  export SOURCE_DATE_EPOCH
fi
# 62 MiB partition from 1 MiB; the backup GPT sits in the last 33 sectors.
printf "label: gpt\n${GPT_IDS}start=2048, size=126976, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B${PART_ID:-}, name=\"AuroraOS\"\n" | sfdisk -q "$OUT"
mkfs.fat "${MKFS_FLAGS[@]}" -F 32 -s 1 -n AURORA-BOOT --offset 2048 "$OUT" 63488 >/dev/null 2>&1
export MTOOLS_SKIP_CHECK=1
I="$OUT@@1M"
mmd -i "$I" ::/EFI ::/EFI/BOOT ::/aurora ::/aurora/drivers
mcopy -i "$I" "$EFI" ::/EFI/BOOT/BOOTX64.EFI
T=$(mktemp)
V=
CODE=
RECOVERY=
KEEP_CODE=0
trap 'rm -f "$T"; if [[ -n "$V" ]]; then rm -f "$V"; fi; if [[ "$KEEP_CODE" == 0 ]]; then
  if [[ -n "$CODE" ]]; then rm -f "$CODE"; fi
  if [[ -n "$RECOVERY" ]]; then rm -f "$RECOVERY"; fi
fi' EXIT
{ echo "AuroraOS installation media"; echo; sha256sum "$EFI" | awk '{print $1"  EFI/BOOT/BOOTX64.EFI"}'; } > "$T"
if [[ "${TEST_SERIAL:-0}" != 1 && "${NATIVE_PROBE:-0}" != 1 && "${PERFORMANCE_LIVE:-0}" != 1 ]]; then
  CODE=$(mktemp "${OUT}.setup-code.XXXXXXXX")
  RECOVERY=$(mktemp "${OUT}.recovery-code.XXXXXXXX")
  V=$(mktemp)
  python3 - "$CODE" "$RECOVERY" "$V" <<'PY'
import hashlib
import pathlib
import secrets
import sys

code = secrets.token_hex(16).encode("ascii")
recovery = secrets.token_hex(16).encode("ascii")
while recovery == code:
    recovery = secrets.token_hex(16).encode("ascii")
pathlib.Path(sys.argv[1]).write_bytes(code + b"\n")
pathlib.Path(sys.argv[2]).write_bytes(recovery + b"\n")
pathlib.Path(sys.argv[3]).write_bytes(hashlib.sha256(code).digest() + hashlib.sha256(recovery).digest())
PY
  mcopy -i "$I" "$V" ::/aurora/enrollment.sha256
  sha256sum "$V" | awk '{print $1"  aurora/enrollment.sha256"}' >> "$T"
fi
if [[ -n "$DRV" ]]; then
  mcopy -i "$I" "$DRV" ::/aurora/drivers/drivers.conf
  sha256sum "$DRV" | awk '{print $1"  aurora/drivers/drivers.conf"}' >> "$T"
fi
for n in "${NAMES[@]}"; do
  f=target/signed/$n
  [[ -f "$f" ]] || { echo "make-media: $f missing (driver not built or signed)"; exit 1; }
  mcopy -i "$I" "$f" "::/aurora/drivers/$n"
  sha256sum "$f" | awk -v n="$n" '{print $1"  aurora/drivers/"n}' >> "$T"
done
mcopy -i "$I" "$T" ::/aurora/MANIFEST.txt
KEEP_CODE=1
echo "make-media: $OUT (kernel + ${#NAMES[@]} driver(s): ${NAMES[*]})"
if [[ -n "$CODE" ]]; then
  echo "Private one-time setup code file (keep off the boot media): $CODE"
  echo "Private setup recovery code file (store separately): $RECOVERY"
fi
