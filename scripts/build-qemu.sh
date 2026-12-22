#!/usr/bin/env bash
# Builds the QEMU version the test suites use, x86_64 system emulation only, into /opt/qemu-<version>.
# Ubuntu 24.04 ships QEMU 8.2, whose firmware path never reaches the OS's S3 waking vector (see
# scripts/qemu-test.py, S3_KNOWN_BROKEN); the suites are run on this build locally and in CI.
#
#   bash scripts/build-qemu.sh            # builds QEMU_VERSION below
#   QEMU_VERSION=11.2.0 PREFIX=/opt/q bash scripts/build-qemu.sh
#
# Needs: git, ninja-build, libglib2.0-dev, libpixman-1-dev, libslirp-dev, libfdt-dev, zlib1g-dev, flex, bison,
# python3-venv, pkg-config. The source comes from QEMU's GitLab; meson fetches its subprojects from there too.
set -euo pipefail
QEMU_VERSION="${QEMU_VERSION:-11.2.0}"
PREFIX="${PREFIX:-/opt/qemu-$QEMU_VERSION}"
if [ -x "$PREFIX/bin/qemu-system-x86_64" ] && "$PREFIX/bin/qemu-system-x86_64" --version | grep -q "version $QEMU_VERSION"; then
  echo "QEMU $QEMU_VERSION already in $PREFIX"; exit 0
fi
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git clone -q --depth 1 --branch "v$QEMU_VERSION" https://gitlab.com/qemu-project/qemu.git "$work/qemu"
mkdir "$work/qemu/build"
cd "$work/qemu/build"
../configure --prefix="$PREFIX" --target-list=x86_64-softmmu --enable-slirp --enable-fdt=system \
  --disable-docs --disable-rust --disable-werror
ninja -j"$(nproc)"
ninja install
"$PREFIX/bin/qemu-system-x86_64" --version | head -1
