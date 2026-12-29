#!/usr/bin/env bash
# Builds the QEMU version the test suites use, x86_64 system emulation only, into /opt/qemu-<version>.
# Ubuntu 24.04 ships QEMU 8.2, whose firmware path never reaches the OS's S3 waking vector (see
# scripts/qemu-test.py, S3_KNOWN_BROKEN); the suites are run on this build locally and in CI.
#
#   bash scripts/build-qemu.sh            # builds QEMU_VERSION below
#   QEMU_VERSION=11.2.0 PREFIX=/opt/q bash scripts/build-qemu.sh
#
# Needs: git, ninja-build, libglib2.0-dev, libpixman-1-dev, libslirp-dev, libfdt-dev, zlib1g-dev, flex, bison,
# python3-venv, pkg-config; for virtio-gpu with 3D (virgl, the GPU composition test): libvirglrenderer-dev,
# libepoxy-dev, libgbm-dev, libegl-dev, libdrm-dev and Mesa (libgl1-mesa-dri, libegl-mesa0). The source comes
# from QEMU's GitLab; meson fetches its subprojects from there too.
#
# scripts/qemu-patches/ is applied first: headless GL without a GPU (Mesa's surfaceless platform, for containers
# and CI runners), screendumps of a GL scanout (the picture egl-headless reads back), an embedded controller
# like a laptop's (`-device aurora-ec`, the `ec` suite), USB sticks that fail as real ones do
# (`-device usb-storage,aurora-fault-every=3`, the `usb` suite), a receiver with a keyboard and a mouse
# (`-device aurora-usb-receiver`, the same suite), and a printer (`-device aurora-usb-printer`, the `usb-print` suite).
set -euo pipefail
QEMU_VERSION="${QEMU_VERSION:-11.2.0}"
PREFIX="${PREFIX:-/opt/qemu-$QEMU_VERSION}"
patches="$(cd "$(dirname "$0")/qemu-patches" && pwd)"
if [ -x "$PREFIX/bin/qemu-system-x86_64" ] && "$PREFIX/bin/qemu-system-x86_64" --version | grep -q "version $QEMU_VERSION" \
   && "$PREFIX/bin/qemu-system-x86_64" -device help | grep -q virtio-gpu-gl-pci \
   && "$PREFIX/bin/qemu-system-x86_64" -device help | grep -q aurora-ec \
   && "$PREFIX/bin/qemu-system-x86_64" -device help | grep -q "aurora-usb-receiver.*volume" \
   && "$PREFIX/bin/qemu-system-x86_64" -device usb-storage,help | grep -q aurora-fault-every; then
  echo "QEMU $QEMU_VERSION (with virgl, aurora-ec, the failing USB stick and the receiver) already in $PREFIX"; exit 0
fi
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git clone -q --depth 1 --branch "v$QEMU_VERSION" https://gitlab.com/qemu-project/qemu.git "$work/qemu"
for p in "$patches"/*.patch; do patch -d "$work/qemu" -p1 < "$p"; done
mkdir "$work/qemu/build"
cd "$work/qemu/build"
../configure --prefix="$PREFIX" --target-list=x86_64-softmmu --enable-slirp --enable-fdt=system \
  --disable-docs --disable-rust --disable-werror --enable-virglrenderer --enable-opengl
ninja -j"$(nproc)"
ninja install
"$PREFIX/bin/qemu-system-x86_64" --version | head -1
