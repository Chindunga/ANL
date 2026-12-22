#!/usr/bin/env bash
# Reproducible Secure Boot A/B smoke with public OVMF fixtures.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "${AURORA_GATE_DISPOSABLE:-0}" == 1 ]] || { echo "Use a disposable checkout with AURORA_GATE_DISPOSABLE=1." >&2; exit 2; }
export CARGO_NET_OFFLINE=true
unset TEST_SERIAL NATIVE_PROBE PERFORMANCE_LIVE
umask 077
mkdir -p target
w=$(mktemp -d target/ab-test.XXXXXXXX)
trap 'rm -rf -- "$w"' EXIT
cert=/usr/share/ovmf/PkKek-1-snakeoil.pem
openssl pkey -in /usr/share/ovmf/PkKek-1-snakeoil.key -passin pass:snakeoil -out "$w/uefi.key"
UEFI_SIGN_KEY="$w/uefi.key" UEFI_SIGN_CERT="$cert" bash scripts/build-media.sh
sbsign --key "$w/uefi.key" --cert "$cert" --output "$w/kernel.efi" target/x86_64-aurora-uefi/release/aurora.efi
update() { cargo run -q --locked --offline -p aurora-sign --bin aurora-update -- "$@"; }
head -c 32 /dev/zero > "$w/update.seed"
update pub "$w/update.seed" "$w/update.pub"
update sign "$w/update.seed" 1 "$w/kernel.efi" "$w/a.man"
update sign "$w/update.seed" 2 "$w/kernel.efi" "$w/b.man"
pub_hex=$(od -An -v -tx1 "$w/update.pub" | tr -d ' \n')
[[ ${#pub_hex} == 64 ]] || { echo "update key: expected 32 bytes in $w/update.pub" >&2; exit 1; }
AURORA_UPDATE_PUB_HEX=$pub_hex AURORA_AB_QEMU_LOG=1 \
  cargo build --offline --locked -p aurora-boot-selector --release --target kernel/x86_64-aurora-uefi.json \
  -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec
sbsign --key "$w/uefi.key" --cert "$cert" --output "$w/selector.efi" \
  target/x86_64-aurora-uefi/release/aurora-boot-selector.efi
bash scripts/make-ab-media.sh target/aurora-install-uefi-signed.img "$w/ab.img" "$w/selector.efi" \
  "$w/update.pub" "$w/kernel.efi" "$w/a.man" "$w/kernel.efi" "$w/b.man"
python3 scripts/qemu-ab.py "$w/ab.img" --secure
