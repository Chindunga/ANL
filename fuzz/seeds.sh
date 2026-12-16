#!/usr/bin/env bash
# Builds seed corpora for the fuzz targets in fuzz/corpus/<target> from real files: images made by the
# Linux tools and the dfVFS test images, signed programs and packages, units, media made by ffmpeg, and
# shell lines from the tests. Run from the repository root after `scripts/build-media.sh`.
set -euo pipefail
C=fuzz/corpus; T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p $C/fs_image $C/packages $C/media $C/tpm2 $C/elf $C/shell $C/dns $C/wireguard $C/acpi $C/deskipc $C/usb
sel() { { printf "\\x$(printf %02x "$1")"; cat "$2"; } > "$3"; }
# File systems (first byte: 0 scan, 1 FAT12, 2 FAT16, 3 FAT32, 4 exFAT, 5 ext, 6 NTFS, 7 ISO, 8 AuraFS, 9 APFS).
truncate -s 1M $T/f12; mkfs.fat -F 12 $T/f12 >/dev/null; MTOOLS_SKIP_CHECK=1 mmd -i $T/f12 ::/d; echo hi > $T/hi; MTOOLS_SKIP_CHECK=1 mcopy -i $T/f12 $T/hi ::/d/hi.txt
sel 1 $T/f12 $C/fs_image/fat12
truncate -s 9M $T/f16; mkfs.fat -F 16 $T/f16 >/dev/null; MTOOLS_SKIP_CHECK=1 mcopy -i $T/f16 $T/hi ::/A_LONG_NAME_file.txt; sel 2 $T/f16 $C/fs_image/fat16
truncate -s 256K $T/e2; mke2fs -q -t ext2 -b 1024 -N 32 $T/e2; sel 5 $T/e2 $C/fs_image/ext2
truncate -s 4M $T/gpt; printf 'label: gpt\nstart=2048, size=1024, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7\n' | sfdisk -q $T/gpt
mkfs.fat -F 12 --offset 2048 $T/gpt 1024 >/dev/null 2>&1; sel 0 $T/gpt $C/fs_image/gpt
truncate -s 2M $T/mbr; printf 'label: dos\nstart=2048, size=2048, type=83\n' | sfdisk -q $T/mbr; sel 0 $T/mbr $C/fs_image/mbr
for x in ext4:5 ntfs:6 iso9660:7 apfs:9; do n=${x%:*}; gunzip -c vfs/testdata/$n.raw.gz > $T/$n; sel ${x#*:} $T/$n $C/fs_image/$n; sel 0 $T/$n $C/fs_image/$n-scan; done
cargo run -q --manifest-path fuzz/Cargo.toml --example aurafs_seed -- $T/aura; sel 8 $T/aura $C/fs_image/aurafs
# Packages, lists, units, drivers.
for f in userland/apps/*.manifest; do cp "$f" $C/packages/; done
for f in target/signed/*.aap; do cp "$f" $C/packages/ 2>/dev/null || true; done
cp initd/examples/units/*.toml $C/packages/
for f in target/signed/*.adp; do { basename "$f"; head -c 600 "$f"; } > $C/packages/$(basename "$f").drv; done
printf 'aurora-revocation 1\ngeneration 3\nimage 0000000000000000000000000000000000000000000000000000000000000000 test\npackage demo 1.2.3\n' > $C/packages/revocation
head -c 4096 target/signed/hello > $C/packages/hello
# Programs.
for p in hello aiotest sigtest memtest; do cp userland/target/x86_64-unknown-none/release/$p $C/elf/$p; done
# Media.
F="ffmpeg -loglevel error -y"
$F -f lavfi -i sine=d=0.2 $T/a.wav && cp $T/a.wav $C/media/wav
$F -f lavfi -i sine=d=0.2 $T/a.mp3 && { printf '\x04'; cat $T/a.mp3; } > $C/media/mp3
$F -f lavfi -i testsrc=s=32x24:d=0.1 -frames:v 1 $T/a.jpg && { printf '\x00'; cat $T/a.jpg; } > $C/media/jpeg
$F -f lavfi -i testsrc=s=16x8 -frames:v 1 $T/a.bmp && { printf '\x00'; cat $T/a.bmp; } > $C/media/bmp
$F -f lavfi -i testsrc=s=32x24:r=5:d=0.4 -f lavfi -i sine=d=0.4 -c:v mjpeg -c:a pcm_s16le $T/a.avi && { printf '\x00'; cat $T/a.avi; } > $C/media/avi
$F -f lavfi -i testsrc=s=32x32:r=5:d=0.6 -c:v libx264 -bsf:v h264_mp4toannexb -f h264 $T/a.h264 2>/dev/null && { printf '\x02'; cat $T/a.h264; } > $C/media/h264 || true
$F -f lavfi -i testsrc=s=32x32:r=5:d=0.6 -c:v libx264 $T/a.mp4 2>/dev/null && { printf '\x00'; cat $T/a.mp4; } > $C/media/mp4 || true
$F -f lavfi -i testsrc=s=64x64:r=5:d=0.6 -c:v libx265 -x265-params log-level=0 -f hevc $T/a.hevc 2>/dev/null && { printf '\x03'; cat $T/a.hevc; } > $C/media/hevc || true
$F -f lavfi -i sine=d=0.3 -c:a aac $T/a.m4a 2>/dev/null && { printf '\x00'; cat $T/a.m4a; } > $C/media/m4a || true
# TPM replies (length-prefixed little-endian, then the reply).
python3 - "$C/tpm2" <<'PY'
import struct, sys, os
ok = bytes.fromhex("80010000000a00000000")
def rep(r): return struct.pack("<H", len(r)) + r
open(os.path.join(sys.argv[1], "ok"), "wb").write(rep(ok) * 8)
PY
# Shell lines.
i=0
while IFS= read -r l; do i=$((i+1)); printf '\x00%s\n' "$l" > $C/shell/$i; printf '\x01%s\n' "$l" > $C/shell/a$i; done <<'LINES'
look /public
put /public/a.txt hello there
read /public/a.txt
dup /public/a.txt /public/b.txt
move /public/b.txt /public/c.txt
nest /public/d
label /public/d secret
tag /public/a.txt red
seek hello
info /public/a.txt
sum /public/a.txt
pack /public/a.txt /public/a.gz
unpack /public/a.gz /public/a2.txt
trust revocations
audit 5
attest log
backup list
volumes
apps
pkg list
calc 2+3*4
shred /public/c.txt
grant /public/a.txt bob read
users
LINES
# DNS answers: example.com with one address, and a name that does not exist.
python3 - "$C/dns" <<'PY'
import os, struct, sys
d = sys.argv[1]
name = lambda n: b"".join(bytes([len(l)]) + l.encode() for l in n.split(".")) + b"\0"
q = name("example.com") + struct.pack(">HH", 1, 1)
answer = struct.pack(">HHHHHH", 0x1234, 0x8180, 1, 1, 0, 0) + q + b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 300, 4) + bytes([93, 184, 216, 34])
open(os.path.join(d, "answer"), "wb").write(answer)
open(os.path.join(d, "nxdomain"), "wb").write(struct.pack(">HHHHHH", 0x4321, 0x8183, 1, 0, 0, 0) + q)
PY
# WireGuard: a handshake response (92 bytes), a cookie reply (64), transport data (32 + 16), and a config file.
python3 - "$C/wireguard" <<'PY'
import os, sys
d = sys.argv[1]
open(os.path.join(d, "response"), "wb").write(b"\x03" + bytes([2, 0, 0, 0]) + bytes(range(87)))
open(os.path.join(d, "cookie"), "wb").write(bytes([3, 0, 0, 0]) + bytes(60))
open(os.path.join(d, "data"), "wb").write(b"\x01" + bytes([4, 0, 0, 0]) + bytes(43))
open(os.path.join(d, "conf"), "wb").write(b"[Interface]\nPrivateKey = AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=\nAddress = 10.8.0.2/24\n[Peer]\nPublicKey = AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=\nEndpoint = 10.0.2.2:51820\nAllowedIPs = 10.8.0.0/24\n")
PY
# ACPI tables (a complete small set) and the desktop's messages.
cargo run -q --manifest-path fuzz/Cargo.toml --example acpi_seed -- $C/acpi/seed
cargo run -q --manifest-path fuzz/Cargo.toml --example deskipc_seed -- $C/deskipc
# USB descriptors: a keyboard and a mass-storage configuration (first byte picks the parser).
python3 - "$C/usb" <<'PY'
import os, sys
d = sys.argv[1]
kbd = bytes([9,2,34,0,1,1,0,0xA0,50, 9,4,0,0,1,3,1,1,0, 9,0x21,0x11,1,0,1,0x22,63,0, 7,5,0x81,3,8,0,10])
msc = bytes([9,2,32,0,1,1,0,0x80,50, 9,4,0,0,2,8,6,0x50,0, 7,5,0x81,2,0,2,0, 7,5,0x02,2,0,2,0])
open(os.path.join(d, "kbd"), "wb").write(b"\x00" + kbd)
open(os.path.join(d, "msc"), "wb").write(b"\x00" + msc)
open(os.path.join(d, "dev"), "wb").write(b"\x01" + bytes([18,1,0,2,0,0,0,64,0x34,0x12,0x78,0x56,0,1,1,2,3,1]))
open(os.path.join(d, "hub"), "wb").write(b"\x02" + bytes([9,0x29,4,0,0,50,0,0,0xFF]))
open(os.path.join(d, "str"), "wb").write(b"\x03" + bytes([10,3]) + "Aura".encode("utf-16-le"))
PY
ls $C/* | wc -l
