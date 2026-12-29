#!/usr/bin/env bash
# Build and sign drivers, build the kernel, and make an image without launching QEMU.
set -euo pipefail
cd "$(dirname "$0")/.."
SIGN=0
if [[ -n "${UEFI_SIGN_KEY:-}${UEFI_SIGN_CERT:-}" ]]; then
  if [[ ! -f "${UEFI_SIGN_KEY:-}" || ! -f "${UEFI_SIGN_CERT:-}" ||
        "${TEST_SERIAL:-0}" == 1 || "${NATIVE_PROBE:-0}" == 1 || "${PERFORMANCE_LIVE:-0}" == 1 ]]; then
    echo "UEFI signing requires both external key/certificate files and a normal (non-diagnostic) build" >&2
    exit 2
  fi
  SIGN=1
fi
# Reproducible media (see make-media.sh): test images always, other images with REPRODUCIBLE=1. Normal images
# still differ per build in their setup and recovery codes, which are secret by design.
if [[ -z "${SOURCE_DATE_EPOCH:-}" && ( "${TEST_SERIAL:-0}" == 1 || "${REPRODUCIBLE:-0}" == 1 ) ]]; then
  SOURCE_DATE_EPOCH=$(git log -1 --format=%ct 2>/dev/null || echo 1700000000)
  export SOURCE_DATE_EPOCH
fi
# Audit builds: integer overflow panics instead of wrapping, everywhere but the crates Cargo.toml exempts.
[[ "${OVERFLOW_CHECKS:-0}" != 1 ]] || export CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true
# Test images also build the initd units that fail on purpose.
USERLAND_FEATURES=()
[[ "${TEST_SERIAL:-0}" != 1 ]] || USERLAND_FEATURES=(--features test-units)
(cd userland && cargo build --release --locked "${USERLAND_FEATURES[@]}")
# SDK apps (userland/sdk, roadmap 11.2): built against the application SDK, like a third party's app would be.
(cd userland && cargo build --release --locked -p aurora-sdk --bin sdkdemo --bin sdkpad --bin sdkstarter --bin edit --bin pictures --bin pdfview)
U=userland/target/x86_64-unknown-none/release
# The apps in apps/: a workspace of its own that uses the SDK and nothing else of this repository.
(cd apps && cargo build --release --locked --config aurora.toml -p archive -p calculator -p clocks -p fractals -p models)
A=apps/target/x86_64-unknown-none/release
# The decoders, the desktop and what works with sound again, for the SSE2 variant of the target (hardware floating point; see
# userland/.cargo/config.toml). With soft float the desktop took over 15 s to draw its wallpaper under emulation.
# The same features as above: test images check the desktop's damage and composition in desktopd itself.
(cd userland && cargo build --release --locked "${USERLAND_FEATURES[@]}" --bin mediad --bin desktopd --bin soundd --bin speechd --bin pdfd --bin gpud --bin gputest --target x86_64-aurora-user-sse.json -Zjson-target-spec)
US=userland/target/x86_64-aurora-user-sse/release
mkdir -p target/packages
PACKAGES=()
for meta in userland/drivers/*.adp.meta; do
  package=$(basename "$meta" .meta)
  stem=${package%.adp}
  # Family packages share one program: e1000-100e-1 uses e1000, virtio-net-1041-1 uses virtio-net.
  prog=${stem%-*}
  while [[ ! -f "$U/$prog" && "$prog" == *-* ]]; do prog=${prog%-*}; done
  bin="$U/$prog"
  cat "$meta" "$bin" > "target/packages/$package"
  PACKAGES+=("target/packages/$package")
done
cargo run -q --release --locked -p aurora-sign -- target/keys target/signed \
  "$U/ahci" "$U/nvme" "$U/megasas" "$U/ipmi" "$U/hda" "$U/xhci" "$U/ehci" "$U/uhci" "$U/ps2" "$U/lpt" "$U/uart" "$U/baddrv" "$U/netd" "$U/fsd" "$U/powerd" "$U/acpid" "$U/pwrtest" "$U/pwrlate" "$U/notifyd" "$U/logd" "$U/configd" "$U/devd" "$U/daemonc" "$U/aush" "$U/hello" "$U/primes" "$U/ticker" "$U/trace" "$U/spin" "$U/crash" "$U/sysprobe" "$U/msgwait" "$U/msgsend" "$U/threads" "$U/spawner" "$U/burn" "$U/memtest" "$U/shmtest" "$U/shmkid" "$U/guard" "$U/hog" "$U/filemap" "$U/stackbomb" "$U/oomtest" "$U/hugetest" "$U/swaptest" "$U/hogrand" "$U/swapdisk" "$U/spinhog" "$U/spintest" "$U/synchog" "$U/synctest" "$U/chantest" "$U/chankid" "$U/socktest" "$U/sockkid" "$U/ipctest" "$U/ipckid" "$U/svctest" "$U/agentd" "$U/agents" "$U/filtertest" "$U/filterkid" "$U/veiltest" "$U/veilkid" "$U/timetest" "$U/timekid" "$U/randtest" "$U/iotest" "$U/fsrace" "$U/aiotest" "$U/locktest" "$U/threadmem" "$U/blockhog" "$U/blocktest" "$U/readtest" "$U/initd" "$U/echod" "$U/echoc" "$U/sigtest" "$U/sigkid" "$U/stopkid" "$U/argv" "$U/pitest" "$U/uaccess" "$U/sharetest" "$U/vmpolicy" "$U/rttest" "$U/rtspin" "$U/execer" "$U/jittest" "$U/jitkid" "$U/lazymap" "$U/memlarge" "$U/sysfuzz" "$U/sysfuzzkid" "$U/hardentest" "$U/smashkid" "$U/cfikid" "$U/relrokid" "$U/aslrkid" "$U/elevtest" "$U/elevkid" "$U/elevfiltkid" "$US/mediad" "$US/desktopd" "$US/soundd" "$US/speechd" "$US/pdfd" "$US/gpud" "$US/gputest" "$U/printd" "$U/timed" "$U/updaterd" "$U/abiconf" "$U/abiold" "$U/surfdemo" "$U/sdkdemo" "$U/sdkpad" "$U/schedbench" "$U/perfbase" "$U/exitstorm" "$U/escapekid" "$U/intel-hsw-probe" "app:userland/apps/edit.manifest:$U/edit" "app:userland/apps/pictures.manifest:$U/pictures" "app:userland/apps/pdfview.manifest:$U/pdfview" "app:apps/archive/app.manifest:$A/archive" "app:apps/calculator/app.manifest:$A/calculator" "app:apps/clocks/app.manifest:$A/clocks" "app:apps/fractals/app.manifest:$A/fractals" "app:apps/models/app.manifest:$A/models" "app:userland/apps/appdemo.manifest:$U/appdemo" "app:userland/apps/appdemo-next.manifest:$U/appdemo:appdemo-next" "app:userland/apps/hello-tool.manifest:$U/hello" "app:userland/apps/sandboxapp.manifest:$U/sandboxapp" "app:userland/apps/hwcheck.manifest:$U/hwcheck" "app:userland/apps/nettest.manifest:$U/nettest" "app:userland/apps/netlimit.manifest:$U/nettest" "app:userland/apps/tlsget.manifest:$U/tlsget" "app:userland/apps/iowriter.manifest:$U/perfbase" "${PACKAGES[@]}"
K=target
FLAGS=()
OUT=target/aurora-install.img
if [[ "${NATIVE_PROBE:-0}" == 1 ]]; then
  K=target/native-probe
  FLAGS=(--features native-gpu-probe)
  OUT=target/aurora-native-probe.img
fi
if [[ "${PERFORMANCE_LIVE:-0}" == 1 ]]; then
  if [[ "${NATIVE_PROBE:-0}" == 1 || "${TEST_SERIAL:-0}" == 1 ]]; then
    echo "PERFORMANCE_LIVE must be built separately from other diagnostics" >&2
    exit 2
  fi
  K=target/performance-live
  FLAGS=(--features performance-live)
  OUT=target/aurora-performance-live.img
fi
if [[ "${TEST_SERIAL:-0}" == 1 ]]; then
  # Keep support tooling and diagnostic images separate from normal media.
  K="$K/test-serial"
  FLAGS+=(--features test-serial,test-accounts)
  OUT="${OUT%.img}-test-serial.img"
fi
# Extra kernel features for experiments, e.g. KERNEL_FEATURES=no-kaslr.
[[ -n "${KERNEL_FEATURES:-}" ]] && FLAGS+=(--features "$KERNEL_FEATURES")
# Hardening: stack cookies in every kernel function with a stack buffer, and KCFI type checks on every
# indirect call (core and alloc included; firmware calls in kernel/vendor/uefi are exempt).
RUSTFLAGS="${RUSTFLAGS:-} -Zstack-protector=strong -Zsanitizer=kcfi" \
cargo build --release --locked -p aurora-kernel --target kernel/x86_64-aurora-uefi.json --target-dir "$K" \
  -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec "${FLAGS[@]}"
EFI="$K/x86_64-aurora-uefi/release/aurora.efi"
if [[ "$SIGN" == 1 ]]; then
  signed=$(mktemp "$K/uefi-signed.XXXXXXXX.EFI")
  trap 'rm -f -- "$signed"' EXIT
  sbsign --key "$UEFI_SIGN_KEY" --cert "$UEFI_SIGN_CERT" --output "$signed" "$EFI"
  sbverify --cert "$UEFI_SIGN_CERT" "$signed"
  EFI="$signed"
  OUT=target/aurora-install-uefi-signed.img
fi
if [[ "$SIGN" == 0 && "${NATIVE_PROBE:-0}" != 1 && "${PERFORMANCE_LIVE:-0}" != 1 ]]; then
  ESP=target/esp
  [[ "${TEST_SERIAL:-0}" != 1 ]] || ESP=target/esp-test-serial
  mkdir -p "$ESP"/EFI/BOOT "$ESP"/aurora/drivers
  cp "$EFI" "$ESP"/EFI/BOOT/BOOTX64.EFI
  rm -f "$ESP"/aurora/drivers/{drivers.conf,virtio-gpu,*.adp}
  for p in "${PACKAGES[@]}"; do cp "target/signed/${p##*/}" "$ESP/aurora/drivers/"; done
fi
# The boot selector and an update take a system of at most 32 MiB (`MAX_IMAGE`, `updates::SYSTEM_MAX`), and the boot volume
# holds two of them.
SIZE=$(stat -c %s "$EFI")
if (( SIZE > 30 << 20 )); then
  echo "build-media: the system is $((SIZE >> 10)) KiB, and no computer would take more than $((30 << 10)) KiB as an update" >&2
  exit 1
fi
AURORA_EFI="$EFI" ./scripts/make-media.sh "${1:-$OUT}"
