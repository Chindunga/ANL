#!/usr/bin/env bash
# Build the Aurora kernel and boot it in QEMU (UEFI via OVMF).
#   ./scripts/run.sh            window + serial on this terminal
#   HEADLESS=1 ./scripts/run.sh no window; use MONITOR=unix:... for screendumps
set -euo pipefail
cd "$(dirname "$0")/.."
# Regression runs may reuse an explicitly prebuilt matching image.
if [[ "${RUN_BUILD:-1}" == 1 ]]; then bash ./scripts/build-media.sh; fi
SUFFIX=
[[ "${TEST_SERIAL:-0}" != 1 ]] || SUFFIX=-test-serial
if [[ "${NATIVE_PROBE:-0}" == 1 ]]; then
  BOOT=media
  BOOTIMG=${BOOTIMG:-target/aurora-native-probe${SUFFIX}.img}
fi
# Production enrollment requires packaged media. Keep the fixture ESP available for development.
DEFAULT_BOOT=media
[[ -z "$SUFFIX" ]] || DEFAULT_BOOT=esp
if [[ "${BOOT:-$DEFAULT_BOOT}" == "media" ]]; then BOOT_ARGS=(-drive if=ide,index=0,format=raw,file="${BOOTIMG:-target/aurora-install${SUFFIX}.img}")
else BOOT_ARGS=(-drive if=ide,index=0,format=raw,file="fat:rw:target/esp${SUFFIX}"); fi
# Select a display powered by a staged user-mode driver rather than linear GOP. SCREEN says what its monitor says about itself
# (properties of the device; edid_* are from scripts/qemu-patches/0007-edid-monitor.patch).
VGA_ARGS=()
case "${VGA:-std}" in
  std) [[ -z "${SCREEN:-}" ]] || VGA_ARGS=(-vga none -device "VGA,$SCREEN") ;;
  virtio) VGA_ARGS=(-vga none -device "virtio-gpu-pci,max_outputs=${VGA_OUTPUTS:-1},id=gpu0${SCREEN:+,$SCREEN}") ;;
  # virtio-gpu with 3D (virgl): the host renders with OpenGL (Mesa's software renderer where there is no GPU).
  virtio-gl) VGA_ARGS=(-vga none -device virtio-gpu-gl-pci,max_outputs=${VGA_OUTPUTS:-1},id=gpu0) ;;
  # The same with Vulkan (Venus): the host has a process for each context (virgl_render_server), and a window to its memory.
  virtio-venus) VGA_ARGS=(-vga none -device virtio-gpu-gl-pci,max_outputs=${VGA_OUTPUTS:-1},blob=on,venus=on,hostmem=${HOSTMEM:-256M},id=gpu0) ;;
  rv100) VGA_ARGS=(-vga none -device ati-vga,model=rv100,romfile=) ;;
esac
OVMF_CODE=${OVMF_CODE:-/usr/share/OVMF/OVMF_CODE_4M.fd}
cp "${OVMF_VARS:-/usr/share/OVMF/OVMF_VARS_4M.fd}" target/OVMF_VARS.fd
# Persistent AuraFS disk: created blank once; the kernel formats it on first boot.
DISK=${DISK:-target/aurora-disk.img}
[[ -f "$DISK" ]] || { truncate -s 48M "$DISK"; echo "created blank $DISK (48 MiB)"; }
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
# USBSET=ps2: omit USB devices to exercise the emulated i8042 input path.
if [[ "${USBSET:-full}" == "ps2" ]]; then
  USB_ARGS=()
elif [[ "${USBSET:-full}" == "legacy" ]]; then
  USB_ARGS=(-device piix3-usb-uhci,id=uhci -device usb-hub,bus=uhci.0,port=1 -device usb-kbd,bus=uhci.0,port=1.1
            -device usb-ehci,id=ehci -device usb-mouse,bus=ehci.0)
else
  USB_ARGS=(-device qemu-xhci,id=xhci,p2=8,p3=8 -device usb-kbd,bus=xhci.0 -device usb-mouse,bus=xhci.0
            -drive file="$USBIMG",if=none,id=us0,format=raw -device usb-storage,bus=xhci.0,drive=us0
            -device usb-hub,bus=xhci.0,port=4 -drive file=target/usb-hub.img,if=none,id=us1,format=raw -device usb-storage,bus=xhci.0,port=4.2,drive=us1
            -device usb-ehci,id=ehci -drive file=target/usb-ehci.img,if=none,id=us2,format=raw -device usb-storage,bus=ehci.0,drive=us2
            -device piix3-usb-uhci,id=uhci -device usb-hub,bus=uhci.0,port=1 -drive file=target/usb-uhci.img,if=none,id=us3,format=raw -device usb-storage,bus=uhci.0,port=1.3,drive=us3)
fi
# NETDEV replaces the adapter's back end (id n0); default: QEMU user networking with the test port forwards. The wifi
# suite uses a dgram back end to scripts/wifiap.py.
# Optional extra disk (tests: a GPT disk with a swap partition).
EXTRA_DISK_ARGS=()
[[ -n "${SWAPDISK:-}" ]] && EXTRA_DISK_ARGS=(-drive if=ide,index=3,format=raw,file="$SWAPDISK")
DISPLAY_ARGS=()
[[ "${HEADLESS:-0}" == "1" ]] && DISPLAY_ARGS=(-display none)
# A GL device needs a GL display; egl-headless renders off screen (screendump still works).
[[ "${VGA:-std}" == virtio-gl || "${VGA:-std}" == virtio-venus ]] && DISPLAY_ARGS=(-display egl-headless)
# Test runs (TEST_SERIAL=1): an extra SSDT declares a battery, AC adapter, lid, fan, power button and thermal
# zone with fixed readings, so acpid's AML path is checked (q35 declares none). POWER_SSDT=0 leaves it out;
# POWER_SSDT_HOT=1 adds a second zone above its passive point (the acpi suite's thermal policy check).
ACPI_ARGS=()
if [[ "${TEST_SERIAL:-0}" == "1" && "${POWER_SSDT:-1}" == "1" ]]; then
  python3 scripts/mk-power-ssdt.py ${POWER_SSDT_HOT:+--hot} target/power-ssdt.aml && ACPI_ARGS=(-acpitable file=target/power-ssdt.aml)
fi
# Test runs: QEMU says when the USB keyboard's own queue (16 events) was full and a key was dropped before the
# guest could read it (the test runner counts these lines in target/qemu-<tag>.out).
[[ "${TEST_SERIAL:-0}" == "1" ]] && ACPI_ARGS+=(-trace hid_kbd_queue_full)
# q35: ICH9 AHCI (SATA) for the ESP and root disk, NVMe, xHCI USB 3 with a
# keyboard, mouse and flash drive, Intel e1000 (or NIC=rtl8139) on QEMU user networking (DHCP),
# and Intel HD Audio (detected only).
exec "${QEMU:-qemu-system-x86_64}" -machine "${QEMU_MACHINE:-q35}" -cpu ${CPU:-max} -m "${MEM:-1G}" -smp "${SMP:-2}" \
  -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
  -drive if=pflash,format=raw,file=target/OVMF_VARS.fd \
  "${BOOT_ARGS[@]}" "${VGA_ARGS[@]}" \
  -drive if=ide,index=2,format=raw,file="$DISK"${DISK_OPTS:-} \
  "${EXTRA_DISK_ARGS[@]}" \
  -drive file="$NVME",if=none,id=nv0,format=raw -device nvme,drive=nv0,serial=AURORA01 \
  "${USB_ARGS[@]}" \
  -netdev "${NETDEV:-user,id=n0,hostfwd=tcp:127.0.0.1:8081-:80,hostfwd=tcp:127.0.0.1:8082-:8090,hostfwd=udp:127.0.0.1:8083-:8091}" -device ${NIC:-e1000},netdev=n0 ${NETDUMP:+-object filter-dump,id=fd0,netdev=n0,file=$NETDUMP} \
  -audiodev "${AUDIODEV:-none,id=snd0}" -device intel-hda -device hda-duplex,audiodev=snd0${HDA_OPTS:-} \
  -serial "${SERIAL:-stdio}" -monitor "${MONITOR:-none}" \
  ${RTC:+-rtc base="$RTC"} "${ACPI_ARGS[@]}" "${DISPLAY_ARGS[@]}" "$@"
