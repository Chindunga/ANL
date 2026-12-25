#!/usr/bin/env bash
# Builds seed corpora for the fuzz targets in fuzz/corpus/<target> from real files: images made by the
# Linux tools and the dfVFS test images, signed programs and packages, units, media made by ffmpeg, and
# shell lines from the tests. Run from the repository root after `scripts/build-media.sh`.
set -euo pipefail
C=fuzz/corpus; T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p $C/fs_image $C/packages $C/media $C/tpm2 $C/elf $C/shell $C/dns $C/wireguard $C/acpi $C/deskipc $C/usb $C/net $C/print $C/wifi $C/aml $C/stack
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
# Firmware bytecode: the test tables, and QEMU's own DSDT, read out of a machine that has just started.
aml() { python3 - "$1" "$2" <<'PY'
import struct, sys
b = open(sys.argv[1], "rb").read()[36:]
open(sys.argv[2], "wb").write(struct.pack("<H", min(len(b), 65535)) + b)
PY
}
for f in acpidev/testdata/*.aml; do aml $f $C/aml/$(basename $f .aml); done
(sleep 4; printf 'pmemsave 0 0x8000000 "%s/mem"\nquit\n' $T) | timeout 30 qemu-system-x86_64 -M q35 -m 128 -display none -monitor stdio -nodefaults >/dev/null 2>&1 || true
python3 - $T/mem $T/dsdt <<'PY' && aml $T/dsdt $C/aml/qemu
import re, struct, sys
d = open(sys.argv[1], "rb").read()
for m in re.finditer(b"DSDT", d):
    n = struct.unpack_from("<I", d, m.start() + 4)[0]; t = d[m.start():m.start() + n]
    if 36 < n < 65536 and sum(t) & 255 == 0: open(sys.argv[2], "wb").write(t); sys.exit(0)
sys.exit("no DSDT in the machine's memory")
PY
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
# Frames both ways through the packet filter, a router advertisement, a certificate, saved rules.
python3 - "$C/net" "$C/print" "$C/wifi" "$C/stack" <<'PY'
import os, struct, sys
d, pr, w, st = sys.argv[1:5]
eth4 = bytes([2,0,0,0,0,1, 2,0,0,0,0,2, 8,0])
def ip4(proto, src, dst, body): return bytes([0x45,0]) + struct.pack(">H", 20 + len(body)) + bytes([0,1,0x40,0,64,proto,0,0]) + bytes(src) + bytes(dst) + body
def tcp(sp, dp, fl): return struct.pack(">HHIIBBHHH", sp, dp, 1, 0, 0x50, fl, 1024, 0, 0)
me, you = (10,0,2,15), (10,0,2,2)
row = lambda fs: b"".join(struct.pack("<H", len(f) | (0x8000 if out else 0)) + f for out, f in fs)
syn = eth4 + ip4(6, me, you, tcp(40000, 80, 2)); sa = eth4 + ip4(6, you, me, tcp(80, 40000, 0x12)); fin = eth4 + ip4(6, me, you, tcp(40000, 80, 0x11))
open(os.path.join(d, "tcp"), "wb").write(row([(1, syn), (0, sa), (1, fin)]))
udp = eth4 + ip4(17, me, you, struct.pack(">HHHH", 5353, 53, 12, 0) + b"abcd")
icmp = eth4 + ip4(1, you, me, bytes([3,1,0,0,0,0,0,0]) + ip4(17, me, you, struct.pack(">HHHH", 5353, 53, 12, 0)))
open(os.path.join(d, "udp"), "wb").write(row([(1, udp), (0, icmp)]))
ll = bytes.fromhex("fe80000000000000000000fffe000002"); al = bytes.fromhex("ff020000000000000000000000000001")
ra = bytes([134,0,0,0,64,0,7,8]) + bytes(8) + bytes([3,4,64,0xC0]) + struct.pack(">III", 3600, 1800, 0) + bytes.fromhex("20010db8000000000000000000000000")
ra6 = bytes([0x33,0x33,0,0,0,1, 2,0,0,0,0,2, 0x86,0xDD, 0x60,0,0,0]) + struct.pack(">H", len(ra)) + bytes([58,255]) + ll + al + ra
open(os.path.join(d, "advert"), "wb").write(row([(0, ra6)]))
o6 = lambda c, b: struct.pack(">HH", c, len(b)) + b
ia6 = o6(3, bytes([0,0,0,1]) + struct.pack(">II", 100, 160) + o6(5, bytes.fromhex("20010db8000000000000000000000100") + struct.pack(">II", 200, 300)))
said = lambda kind: bytes([kind,1,2,3]) + o6(1, bytes([0,3,0,1,2,0,0,0,0,1])) + o6(2, bytes([0,3,0,1,2,0,0,0,0,2])) + ia6 + o6(7, b"\xff") + o6(23, bytes.fromhex("20010db8000000000000000000000053"))
open(os.path.join(d, "dhcp6"), "wb").write(row([(0, b"x"), (0, said(2)), (0, said(7))]) + b"".join(struct.pack("<H", 1 | 15 << 11) + b"x" for _ in range(8)) + row([(0, said(7))]))
open(os.path.join(d, "rules"), "wb").write(b"policy in deny\nallow in tcp 80\ndeny out udp 53 to 10.0.0.0/8\nallow in icmp\n")
if os.path.exists("scripts/testdata/tls/test-ca.der"): open(os.path.join(d, "cert"), "wb").write(open("scripts/testdata/tls/test-ca.der", "rb").read())
ipp = bytes([1,1,0,0,0,0,0,1, 1]) + b"\x47\x00\x12attributes-charset\x00\x05utf-8" + b"\x02\x21\x00\x06job-id\x00\x04\x00\x00\x00\x07\x23\x00\x09job-state\x00\x04\x00\x00\x00\x09\x03"
ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\n"
open(os.path.join(pr, "plain"), "wb").write(b"\x80" + ok + b"Content-Length: %d\r\n\r\n" % len(ipp) + ipp)
open(os.path.join(pr, "chunked"), "wb").write(b"\xf0" + b"HTTP/1.1 100 Continue\r\n\r\n" + ok + b"Transfer-Encoding: chunked\r\n\r\n%x\r\n" % len(ipp) + ipp + b"\r\n0\r\n\r\n")
open(os.path.join(pr, "ipp"), "wb").write(b"\xff" + ipp)
open(os.path.join(pr, "uri"), "wb").write(b"\xffipps://printer.local:631/ipp/print")
# Wi-Fi: (what, half the length, body) rows: open and WPA2 joins up to the handshake, an SAE commit.
f = lambda what, body: bytes([what, (len(body) + 1) // 2]) + body + bytes(len(body) % 2)
auth = f(2, struct.pack("<HHH", 0, 2, 0)); assoc = f(3, struct.pack("<HHH", 0x11, 0, 0xC001))
key = bytes([1,3,0,95, 2, 0,0x8a, 0,16]) + bytes(7) + b"\x01" + bytes(range(32)) + bytes(16 + 8 + 8 + 16) + bytes([0,0])
data = f(6, bytes([0xAA,0xAA,3,0,0,0,8,0]) + b"\x45" + bytes(27))
open(os.path.join(w, "open"), "wb").write(b"\x00" + auth + assoc + data)
open(os.path.join(w, "wpa2"), "wb").write(b"\x01" + auth + assoc + f(5, key) + data)
open(os.path.join(w, "sae"), "wb").write(b"\x02" + f(2, struct.pack("<HHHH", 3, 1, 0, 19) + bytes(range(96))) + f(1, b""))
open(os.path.join(w, "beacon"), "wb").write(b"\x00" + f(7, bytes(8) + bytes([100,0,0x11,0, 0,3]) + b"abc" + bytes([48,20,1,0,0,15,172,4,1,0,0,15,172,4,1,0,0,15,172,2,0,0])))
# The TCP/IP stack: steps of fuzz_targets/stack.rs. A connection in and one out, from the handshake to the end, then
# time, a datagram in fragments and raw frames.
seg = lambda k, flags, n=0, off=0: bytes([2 | (0x80 if k else 0), flags, off, 0, 0xFF, 0, n])
raw = lambda f: b"\0" + struct.pack("<H", len(f)) + f
wait = bytes([0x47, 40])
serve = seg(0, 2) + seg(0, 0x10) + seg(0, 0x18, 33) + bytes([10, 1, 9, 8]) + seg(0, 0x10) + bytes([11]) + seg(0, 0x11) + wait + seg(0, 0x10) + bytes([15])
call = seg(1, 0x12) + bytes([0x8C, 3, 0x89, 60]) + seg(1, 0x10) + seg(1, 0x18, 60, 40) + seg(1, 0x18, 60, 0x9C) + bytes([0x8A, 9]) + wait + seg(1, 0x11) + bytes([0x8B]) + wait
open(os.path.join(st, "serve"), "wb").write(serve + wait * 3 + serve)
open(os.path.join(st, "call"), "wb").write(call)
open(os.path.join(st, "frames"), "wb").write(bytes([13, 200]) + raw(sa) + raw(udp) + raw(icmp) + raw(ra6) + wait * 4 + b"\x0e" + struct.pack("<H", 4) + b"abcd")
PY
ls $C/* | wc -l
