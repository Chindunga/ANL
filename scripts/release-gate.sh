#!/usr/bin/env bash
# Narrow preview regression gate. Run in a disposable checkout, with cached
# dependencies and QEMU isolated from the host network. Not a stable tag gate.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${AURORA_GATE_DISPOSABLE:-0}" != 1 ]]; then
  echo "Use a disposable checkout and set AURORA_GATE_DISPOSABLE=1. This writes test media under target/." >&2
  exit 2
fi
# Tie the result to a revision that another checkout can reproduce.
revision=$(git rev-parse --verify HEAD)
checkout_status=$(git status --porcelain=v1 --untracked-files=all --ignore-submodules=none)
if [[ -n "$checkout_status" ]]; then
  echo "The release gate requires a clean Git checkout (including untracked files)." >&2
  exit 2
fi
printf 'AuroraOS preview regression gate: Git revision %s\n' "$revision"

unset UEFI_SIGN_KEY UEFI_SIGN_CERT TEST_SERIAL NATIVE_PROBE PERFORMANCE_LIVE BOOTIMG OVMF_CODE OVMF_VARS OVMF_SECURE_CODE OVMF_SECURE_VARS
unset CPU DISK NVME USBIMG USBSET VGA QEMU_MACHINE NETDUMP AUDIODEV HDA_OPTS LOCAL_DNS
export CARGO_NET_OFFLINE=true
umask 077
mkdir -p target
work=$(mktemp -d target/release-gate.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT

cargo test --locked --offline
# The desktop's damage, presented as the kernel presents it, must reproduce its picture exactly.
cargo run --quiet --release --locked --offline -p aurora-preview -- damage
# An extended display: the pointer and a window cross onto it, the sign-in screen leaves it dark.
cargo run --quiet --release --locked --offline -p aurora-preview -- extend
cargo run --quiet --release --locked --offline -p aurora-preview -- scroll
# Fuzz-crate regression tests: the kernel's ACPI table parser on a seed image and on corrupt tables.
cargo test --quiet --locked --offline --manifest-path fuzz/Cargo.toml --lib
bash scripts/kernel-unit-tests.sh
printf 'extern crate alloc;\n#[path = "%s/userland/src/uvc.rs"]\nmod uvc;\nfn main() {}\n' "$PWD" > "$work/uvc-host.rs"
rustc --edition=2024 --test "$work/uvc-host.rs" -o "$work/uvc-tests"
"$work/uvc-tests"

tool() { cargo run --quiet --locked --offline -p aurafs-tool --bin aurafs -- "$@"; }
tool mkfs "$work/original.img" 8
sha256sum "$work/original.img" > "$work/sha256"
tool check "$work/original.img"
tool recover "$work/original.img" "$work/recovered.img"
tool check "$work/recovered.img"
if tool recover "$work/original.img" "$work/original.img"; then
  echo "Recovery unexpectedly accepted an existing path" >&2
  exit 1
fi
sha256sum -c "$work/sha256"

bash scripts/build-media.sh
python3 scripts/qemu-aurafs-v4.py target/aurora-install.img

# Dedicated public test seed, never a production update signing key.
update() { cargo run --quiet --locked --offline -p aurora-sign --bin aurora-update -- "$@"; }
head -c 32 /dev/zero > "$work/update.seed"
efi=target/x86_64-aurora-uefi/release/aurora.efi
update pub "$work/update.seed" "$work/update.pub"
update sign "$work/update.seed" 1 "$efi" "$work/update.manifest"
update verify "$work/update.pub" "$efi" "$work/update.manifest"
cp "$efi" "$work/modified.efi"
truncate -s +1 "$work/modified.efi"
if update verify "$work/update.pub" "$work/modified.efi" "$work/update.manifest"; then
  echo "The update verifier unexpectedly accepted a modified payload" >&2
  exit 1
fi

ONLY=security-smoke RUN_BUILD=0 bash scripts/qemu-test.sh
ONLY=accounts RUN_BUILD=0 bash scripts/qemu-test.sh
TEST_SERIAL=1 bash scripts/build-media.sh
ONLY=accessibility RUN_BUILD=0 bash scripts/qemu-test.sh
ONLY=app-permissions RUN_BUILD=0 bash scripts/qemu-test.sh

# This public OVMF fixture and its public passphrase are for local VMs only.
# Never use them for a real install or enroll the certificate in firmware.
openssl pkey -in /usr/share/ovmf/PkKek-1-snakeoil.key -passin pass:snakeoil -out "$work/ovmf-test.key"
UEFI_SIGN_CERT=/usr/share/ovmf/PkKek-1-snakeoil.pem \
UEFI_SIGN_KEY="$work/ovmf-test.key" bash scripts/build-media.sh
ONLY=secure-boot RUN_BUILD=0 bash scripts/qemu-test.sh

printf 'AuroraOS preview regression gate passed for %s (host tests and QEMU only).\n' "$revision"
