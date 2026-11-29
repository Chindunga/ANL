#!/usr/bin/env bash
# Builds the AuroraOS installation media: a GPT disk image with one EFI System
# Partition ("AURORA-BOOT", FAT32) holding
#   EFI/BOOT/BOOTX64.EFI      the kernel
#   aurora/drivers/           the signed user-mode drivers and drivers.conf
#   aurora/MANIFEST.txt       SHA-256 of every file above
# Write it to a USB stick (dd if=target/aurora-install.img of=/dev/sdX bs=4M)
# or attach it to a VM as a disk. Run scripts/run.sh first (it builds and signs).
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=${1:-target/aurora-install.img}
EFI=target/x86_64-aurora-uefi/release/aurora.efi
DRV=userland/drivers/drivers.conf
for f in "$EFI" "$DRV"; do [[ -f "$f" ]] || { echo "make-media: $f missing (build first)"; exit 1; }; done
mapfile -t NAMES < <(grep -v '^\s*#' "$DRV" | awk 'NF {print $1}')
rm -f "$OUT"; truncate -s 64M "$OUT"
# 62 MiB partition from 1 MiB; the backup GPT sits in the last 33 sectors.
printf 'label: gpt\nstart=2048, size=126976, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name="AuroraOS"\n' | sfdisk -q "$OUT"
mkfs.fat -F 32 -s 1 -n AURORA-BOOT --offset 2048 "$OUT" 63488 >/dev/null 2>&1
export MTOOLS_SKIP_CHECK=1
I="$OUT@@1M"
mmd -i "$I" ::/EFI ::/EFI/BOOT ::/aurora ::/aurora/drivers
mcopy -i "$I" "$EFI" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$I" "$DRV" ::/aurora/drivers/drivers.conf
T=$(mktemp)
{ echo "AuroraOS installation media"; echo; sha256sum "$EFI" | awk '{print $1"  EFI/BOOT/BOOTX64.EFI"}'
  sha256sum "$DRV" | awk '{print $1"  aurora/drivers/drivers.conf"}'; } > "$T"
for n in "${NAMES[@]}"; do
  f=target/signed/$n
  [[ -f "$f" ]] || { echo "make-media: $f missing (driver not built or signed)"; exit 1; }
  mcopy -i "$I" "$f" "::/aurora/drivers/$n"
  sha256sum "$f" | awk -v n="$n" '{print $1"  aurora/drivers/"n}' >> "$T"
done
mcopy -i "$I" "$T" ::/aurora/MANIFEST.txt
rm -f "$T"
echo "make-media: $OUT (kernel + ${#NAMES[@]} driver(s): ${NAMES[*]})"
