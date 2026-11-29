#!/usr/bin/env bash
# Build the Aurora kernel and boot it in QEMU (UEFI via OVMF).
#   ./scripts/run.sh            window + serial on this terminal
#   HEADLESS=1 ./scripts/run.sh no window; use MONITOR=unix:... for screendumps
set -euo pipefail
cd "$(dirname "$0")/.."
# User-mode programs first: the kernel embeds them and installs them in /bin.
(cd userland && cargo build --release)
# Sign them with the Ed25519 build key; the kernel refuses unsigned programs.
U=userland/target/x86_64-unknown-none/release
cargo run -q --release -p aurora-sign -- target/keys target/signed $U/aush $U/hello $U/primes $U/ticker $U/spin $U/crash $U/virtio-gpu
# Custom target = x86_64-unknown-uefi with hardware SSE floats (UEFI enables
# SSE on x64), so core/alloc are rebuilt for it.
cargo build --release -p aurora-kernel --target kernel/x86_64-aurora-uefi.json \
  -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec
mkdir -p target/esp/EFI/BOOT target/esp/aurora/drivers
cp target/x86_64-aurora-uefi/release/aurora.efi target/esp/EFI/BOOT/BOOTX64.EFI
# User-mode drivers ship on the boot media, not inside the kernel.
cp userland/drivers/drivers.conf target/signed/virtio-gpu target/esp/aurora/drivers/
# The same kernel and drivers as an installation image (GPT + EFI System Partition).
./scripts/make-media.sh target/aurora-install.img >/dev/null
# BOOT=media boots from that image instead of the host folder target/esp.
if [[ "${BOOT:-esp}" == "media" ]]; then BOOT_ARGS=(-drive if=ide,index=0,format=raw,file="${BOOTIMG:-target/aurora-install.img}")
else BOOT_ARGS=(-drive if=ide,index=0,format=raw,file=fat:rw:target/esp); fi
# VGA=virtio: no VGA, a virtio-gpu (shown by the user-mode driver from the boot media).
VGA_ARGS=()
[[ "${VGA:-std}" == "virtio" ]] && VGA_ARGS=(-vga none -device virtio-gpu-pci)
OVMF_CODE=${OVMF_CODE:-/usr/share/OVMF/OVMF_CODE_4M.fd}
cp "${OVMF_VARS:-/usr/share/OVMF/OVMF_VARS_4M.fd}" target/OVMF_VARS.fd
# Persistent AuraFS disk: created blank once; the kernel formats it on first boot.
DISK=${DISK:-target/aurora-disk.img}
[[ -f "$DISK" ]] || { truncate -s 32M "$DISK"; echo "created blank $DISK (32 MiB)"; }
# Second drive on NVMe and a USB flash drive (FAT, made once) for the hardware tests.
# The NVMe drive is a GPT disk with one FAT32 partition ("AURORA-DATA"),
# filled by mtools, so the file system layer is tested against volumes made
# by other systems' tools. It mounts at /media/aurora-data.
NVME=${NVME:-target/nvme-fat.img}
if [[ ! -f "$NVME" ]]; then
  truncate -s 64M "$NVME"
  printf 'label: gpt\nstart=2048, size=124928, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name="Aurora Data"\n' | sfdisk -q "$NVME"
  mkfs.fat -F 32 -s 1 -n AURORA-DATA --offset 2048 "$NVME" 62464 >/dev/null 2>&1
  T=$(mktemp -d)
  printf 'Written on the host by mtools. AuroraOS reads and edits this FAT32 volume.\n' > "$T/Read me first.txt"
  printf 'Victoria Falls, Hwange, Kariba\n' > "$T/Holiday plan 2027.md"
  printf 'month,amount\nJan,120\nFeb,95\n' > "$T/budget.csv"
  export MTOOLS_SKIP_CHECK=1
  mmd -i "$NVME@@1M" ::/Photos ::/Projects
  mcopy -i "$NVME@@1M" "$T/Read me first.txt" "$T/budget.csv" ::/
  mcopy -i "$NVME@@1M" "$T/Holiday plan 2027.md" ::/Projects/
  rm -rf "$T"
  echo "created $NVME (GPT, FAT32 AURORA-DATA)"
fi
USBIMG=${USBIMG:-target/usb-stick.img}
if [[ ! -f "$USBIMG" ]]; then
  truncate -s 16M "$USBIMG"
  command -v mkfs.fat >/dev/null && mkfs.fat -n AURORA-USB "$USBIMG" >/dev/null || true
fi
# Extra USB flash drives: one behind a hub on xHCI, one on EHCI, one behind a hub on UHCI.
for n in hub ehci uhci; do
  f=target/usb-$n.img
  if [[ ! -f "$f" ]]; then truncate -s 8M "$f"; command -v mkfs.fat >/dev/null && mkfs.fat -n "USB-${n^^}" "$f" >/dev/null || true; fi
done
# USBSET=full (default): xHCI with keyboard, mouse, stick and a hub; EHCI and UHCI with storage.
# USBSET=legacy: no xHCI; the keyboard sits behind a hub on UHCI and the mouse on EHCI.
if [[ "${USBSET:-full}" == "legacy" ]]; then
  USB_ARGS=(-device piix3-usb-uhci,id=uhci -device usb-hub,bus=uhci.0,port=1 -device usb-kbd,bus=uhci.0,port=1.1
            -device usb-ehci,id=ehci -device usb-mouse,bus=ehci.0)
else
  USB_ARGS=(-device qemu-xhci,id=xhci,p2=8,p3=8 -device usb-kbd,bus=xhci.0 -device usb-mouse,bus=xhci.0
            -drive file="$USBIMG",if=none,id=us0,format=raw -device usb-storage,bus=xhci.0,drive=us0
            -device usb-hub,bus=xhci.0,port=4 -drive file=target/usb-hub.img,if=none,id=us1,format=raw -device usb-storage,bus=xhci.0,port=4.2,drive=us1
            -device usb-ehci,id=ehci -drive file=target/usb-ehci.img,if=none,id=us2,format=raw -device usb-storage,bus=ehci.0,drive=us2
            -device piix3-usb-uhci,id=uhci -device usb-hub,bus=uhci.0,port=1 -drive file=target/usb-uhci.img,if=none,id=us3,format=raw -device usb-storage,bus=uhci.0,port=1.3,drive=us3)
fi
DISPLAY_ARGS=()
[[ "${HEADLESS:-0}" == "1" ]] && DISPLAY_ARGS=(-display none)
# q35: ICH9 AHCI (SATA) for the ESP and root disk, NVMe, xHCI USB 3 with a
# keyboard, mouse and flash drive, Intel e1000 on QEMU user networking (DHCP),
# and Intel HD Audio (detected only).
exec qemu-system-x86_64 -machine q35 -cpu ${CPU:-max} -m 1G -smp 2 \
  -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
  -drive if=pflash,format=raw,file=target/OVMF_VARS.fd \
  "${BOOT_ARGS[@]}" "${VGA_ARGS[@]}" \
  -drive if=ide,index=2,format=raw,file="$DISK" \
  -drive file="$NVME",if=none,id=nv0,format=raw -device nvme,drive=nv0,serial=AURORA01 \
  "${USB_ARGS[@]}" \
  -netdev user,id=n0,hostfwd=tcp::8081-:80 -device e1000,netdev=n0 ${NETDUMP:+-object filter-dump,id=fd0,netdev=n0,file=$NETDUMP} \
  -audiodev "${AUDIODEV:-none,id=snd0}" -device intel-hda -device hda-duplex,audiodev=snd0${HDA_OPTS:-} \
  -serial "${SERIAL:-stdio}" -monitor "${MONITOR:-none}" \
  "${DISPLAY_ARGS[@]}" "$@"
