#!/usr/bin/env bash
# Builds seed corpora for the fuzz targets in fuzz/corpus/<target> from real files: images made by the
# Linux tools and the dfVFS test images, signed programs and packages, units, media made by ffmpeg, and
# shell lines from the tests. Run from the repository root after `scripts/build-media.sh`.
set -euo pipefail
C=fuzz/corpus; T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p $C/fs_image $C/packages $C/media $C/aac $C/hevc $C/text $C/tpm2 $C/elf $C/shell $C/dns $C/wireguard $C/acpi $C/deskipc $C/usb $C/usbbus $C/power $C/mixer $C/net $C/print $C/wifi $C/aml $C/stack $C/updates $C/certs $C/tls $C/picture $C/paper $C/pdf $C/zip $C/models $C/spirv $C/gpu
# Shader framing corpus (synthetic, not executable SPIR-V).
python3 - "$C/spirv" <<'PYSPIRV'
import struct, sys
words = [0x07230203, 0x00010600, 0, 9, 0, (6 << 16) | 15, 0, 1, 0x6e69616d, 0, 2]
for order, name in [("<", "le"), (">", "be")]:
    with open(f"{sys.argv[1]}/{name}", "wb") as out:
        out.write(struct.pack(order + "I"*len(words), *words))
PYSPIRV
for f in gfx/shaders/*.spv; do cp "$f" "$C/spirv/$(basename "$f")"; done
for i in $(seq 0 19); do { printf "\\x$(printf %02x "$i")"; head -c 60 /dev/urandom; } > "$C/spirv/change$i"; done
# Requests to a GPU worker, and answers of one (first byte: even or odd).
for i in $(seq 0 19); do { printf "\\x$(printf %02x "$i")"; head -c 400 /dev/urandom; } > "$C/gpu/any$i"; done
sel() { { printf "\\x$(printf %02x "$1")"; cat "$2"; } > "$3"; }
# File systems (first byte: 0 scan, 1 FAT12, 2 FAT16, 3 FAT32, 4 exFAT, 5 ext, 6 NTFS, 7 ISO, 8 AuraFS, 9 APFS).
truncate -s 1M $T/f12; mkfs.fat -F 12 $T/f12 >/dev/null; MTOOLS_SKIP_CHECK=1 mmd -i $T/f12 ::/d; echo hi > $T/hi; MTOOLS_SKIP_CHECK=1 mcopy -i $T/f12 $T/hi ::/d/hi.txt
sel 1 $T/f12 $C/fs_image/fat12
truncate -s 9M $T/f16; mkfs.fat -F 16 $T/f16 >/dev/null; MTOOLS_SKIP_CHECK=1 mcopy -i $T/f16 $T/hi ::/A_LONG_NAME_file.txt; sel 2 $T/f16 $C/fs_image/fat16
truncate -s 256K $T/e2; mke2fs -q -t ext2 -b 1024 -N 32 $T/e2; sel 5 $T/e2 $C/fs_image/ext2
truncate -s 4M $T/gpt; printf 'label: gpt\nstart=2048, size=1024, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7\n' | sfdisk -q $T/gpt
mkfs.fat -F 12 --offset 2048 $T/gpt 1024 >/dev/null 2>&1; sel 0 $T/gpt $C/fs_image/gpt
truncate -s 2M $T/mbr; printf 'label: dos\nstart=2048, size=2048, type=83\n' | sfdisk -q $T/mbr; sel 0 $T/mbr $C/fs_image/mbr
# ext4 whose journal has something in it: without checksums, so that what is changed in it still counts, and with them.
for c in ^metadata_csum metadata_csum; do
  truncate -s 3M $T/j; mkfs.ext4 -q -F -b 1024 -O $c,^resize_inode -J size=1 -N 32 $T/j
  printf 'write /etc/hostname one\njo%s\njw -b 1500,1501 /etc/passwd\njw -r 1501\njw -b 1600 /etc/passwd\njc\n' "$([ $c = metadata_csum ] && echo ' -c -v 3')" | debugfs -w $T/j >/dev/null 2>&1
  sel 5 $T/j $C/fs_image/ext4-journal-$c; sel 135 $T/j $C/fs_image/ext4-journal-$c-ro
done
for x in ext4:5 ntfs:6 iso9660:7 apfs:9; do n=${x%:*}; gunzip -c vfs/testdata/$n.raw.gz > $T/$n; sel ${x#*:} $T/$n $C/fs_image/$n; sel 0 $T/$n $C/fs_image/$n-scan; done
cargo run -q --manifest-path fuzz/Cargo.toml --example aurafs_seed -- $T/aura; sel 8 $T/aura $C/fs_image/aurafs
# Packages, lists, units, drivers.
for f in userland/apps/*.manifest; do cp "$f" $C/packages/; done
for f in target/signed/*.aap; do cp "$f" $C/packages/ 2>/dev/null || true; done
cp initd/examples/units/*.toml $C/packages/
for f in target/signed/*.adp; do { basename "$f"; head -c 600 "$f"; } > $C/packages/$(basename "$f").drv; done
printf 'aurora-revocation 1\ngeneration 3\nimage 0000000000000000000000000000000000000000000000000000000000000000 test\npackage demo 1.2.3\n' > $C/packages/revocation
head -c 4096 target/signed/hello > $C/packages/hello
# What an update server sends (first byte: 0 addresses, 1 an HTTP answer, 2 a list, 3 what the kernel tells the daemon).
mkdir -p $T/www; cp target/signed/appdemo.aap target/signed/appdemo-next.aap target/signed/hello-tool.aap $T/www/
cargo run -q --release -p aurora-sign --bin aurora-index -- target/keys $T/www --deltas >/dev/null
python3 - "$T/www/list" "$C/updates" <<'PY'
import sys
signed, out = open(sys.argv[1], "rb").read(), sys.argv[2]
def seed(name, kind, body): open(f"{out}/{name}", "wb").write(bytes([kind]) + body)
seed("list-signed", 2, signed); seed("list", 2, signed[:-72])
seed("address", 0, b"https://updates.example:444/aurora/list\nhttps://cdn.example/x?y"); seed("address-beside", 0, b"http://[fe80::1]/list\nfiles/viewer-1.1.0.aap")
seed("ok", 1, b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"); seed("part", 1, b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-4/5\r\nContent-Length: 2\r\n\r\nlo")
seed("chunks", 1, b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\nX: y\r\n\r\n")
seed("moved", 1, b"HTTP/1.0 302 Found\r\nLocation: /there\r\n\r\n")
seed("facts", 3, b"server https://updates.example/list\nkey " + b"07" * 32 + b"\nseen 4\nchecked 1798000000\nrevoked 2\nhave viewer 1.0.0\nkept viewer-1.0.0-1.1.0.aad\nasked paint\n")
PY
# What servers show: the name asked for, and the certificates with their lengths.
python3 - netproto/testdata/chain "$C/certs" <<'PY'
import sys
der = lambda n: open(f"{sys.argv[1]}/{n}.der", "rb").read()
for name, pick, shown in [("rsa-p384-p256", 0, ["web-p256", "mid-p384"]), ("rsa", 1, ["web-rsa", "mid-rsa"]), ("p384", 2, ["web-p384"]), ("ed25519", 3, ["web-ed25519"]), ("address", 4, ["web-p256", "root-rsa", "mid-p384"]),
                          ("shop", 5, ["shop"]), ("inside", 6, ["web-inside", "own"]), ("itself", 7, ["own-made"]), ("forged", 0, ["forged", "shop"]), ("below", 0, ["web-below", "below", "mid-p384"]), ("outside", 0, ["web-outside", "own"])]:
    open(f"{sys.argv[2]}/{name}", "wb").write(bytes([pick]) + b"".join(len(c).to_bytes(2, "little") + c for c in map(der, shown)))
# With a list of withdrawn certificates in the trust store: of an authority that is not there, and in the name of one that is.
for name in ("root-mid", "stranger"):
    l = open(f"{sys.argv[1]}/../withdrawn/{name}.crl", "rb").read()
    open(f"{sys.argv[2]}/list-{name}", "wb").write(b"\x80" + b"".join(len(c).to_bytes(2, "little") + c for c in (der("web-p256"), der("mid-p384"), l)))
PY
# A TLS connection: every version, cipher and key exchange, with the server's certificate checked or only seen, in small and large pieces.
python3 - "$C/tls" <<'PY'
import sys
for how in range(24):
    for step in (0, 3, 255):
        for who in (0, 0x40): open(f"{sys.argv[1]}/{how}-{step}-{who}", "wb").write(bytes([how | who, step]))
for kind in range(5): open(f"{sys.argv[1]}/changed-{kind}", "wb").write(bytes([0, 9, kind, 200, 0, 3, kind, 0x20, 4, 1]))
PY
# Pictures: the part and the size first, all of it in 40x30 here.
for f in pictures/tests/data/*; do { printf '\x27\x00\x1d\x00\x00\x00\x00\x00\x00\x06'; cat "$f"; } > $C/picture/$(basename "$f"); done
# Zip archives: from Python's zipfile (stored, packed, folders, a note, 64-bit lengths), and files for our own to pack.
python3 -I - $C/zip <<'PY'
import io, os, sys, zipfile
out = sys.argv[1]
def make(name, fill):
    b = io.BytesIO()
    with zipfile.ZipFile(b, "w", zipfile.ZIP_DEFLATED) as z: fill(z)
    open(os.path.join(out, name), "wb").write(b"\0" + b.getvalue())
def mixed(z):
    z.writestr("stored", b"as it is", zipfile.ZIP_STORED); z.writestr("dir/", b""); z.writestr("dir/packed", b"again and again " * 40); z.writestr("../up", b"x"); z.writestr("\u00a0../blank", b"x"); z.comment = b"a note"
def large(z):
    with z.open(zipfile.ZipInfo("large"), "w", force_zip64=True) as f: f.write(b"x" * 5000)
make("mixed", mixed); make("zip64", large); make("none", lambda z: None)
open(os.path.join(out, "pack"), "wb").write(b"\x07" + b"\xa5".join([b"abc", b"", bytes(range(160)), b"hello hello hello"]))
PY
# Models: STL in both ways and OBJ, each with how it is read (the first byte: the name; the second: how large the pieces are).
python3 -I - $C/models <<'PY'
import os, struct, sys
out = lambda name, kind, step, body: open(os.path.join(sys.argv[1], name), "wb").write(bytes([kind, step]) + body)
sides = [((0, 0, 0), (1, 0, 0), (0, 1, 0)), ((0, 0, 0), (0, 0, 1), (1, 0, 0)), ((0, 0, 0), (0, 1, 0), (0, 0, 1)), ((1, 0, 0), (0, 0, 1), (0, 1, 0))]
raw = b"solid but in bytes".ljust(80) + struct.pack("<I", 4) + b"".join(struct.pack("<12fH", 0, 0, 0, *(v for p in s for v in p), 0) for s in sides)
out("bytes", 0, 255, raw); out("bytes-slow", 0, 3, raw)
text = "solid t\n" + "".join("facet normal 0 0 1\n outer loop\n" + "".join("  vertex %g %g %g\n" % p for p in s) + " endloop\nendfacet\n" for s in sides) + "endsolid t\n"
out("text", 0, 9, text.encode())
out("obj", 1, 40, b"# a cube's side\nv 0 0 0\nv 1 0 0 1 0 0\nv 1 1 0\nv 0 1 0\nvn 0 0 1\nvt 0 0\ng side\nusemtl a\nf 1/1/1 2/1/1 \\\n3/1/1 4/1/1\nf -4 -3 -2\nf 1//1 2//1 3//1\nl 1 2\n")
PY
# Text and pictures for paper: how the printer takes pages, what is chosen, the file.
printf '\x87sides=two-sided-short-edge\nHello\n\x0c next page\n' > $C/paper/apple
printf '\x00copies=2 pages=1-2\nHello world\n\xd7\xa9\xd7\x9c\xd7\x95\xd7\x9d\n\ttab\n\x0c next page\n' > $C/paper/text
{ printf '\x17copies=2 sides=two-sided-long-edge paper=na_letter_8.5x11in\n'; head -c 3500 README.md; } > $C/paper/long
for f in pictures/tests/data/*; do { printf '\x60copies=1 grey\n'; cat "$f"; } > $C/paper/$(basename "$f"); done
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
# PDF documents, whole; and what a page is made of: instructions, a colour profile, fonts, packed pictures.
python3 scripts/testpdf.py $T
{ printf '\x00\x02\x40\x00'; cat $T/test.pdf; } > $C/pdf/test; { printf '\x08\x00\x40\x00'; cat $T/locked.pdf; } > $C/pdf/locked; { printf '\x10\x00\x40\x00'; cat $T/torn.pdf; } > $C/pdf/torn
printf '\x01\x00\x40\x00q .5 0 0 .5 20 20 cm 1 0 0 rg 0 0 100 50 re f 0 0 1 RG 4 w [9 3] 1 d 10 10 m 90 90 l 60 10 30 80 5 5 c S Q /G1 gs /S1 sh /X1 Do /P1 scn BT /F1 20 Tf 10 100 Td (Hello) Tj /F2 9 Tf 7 Tr (abc) Tj ET' > $C/pdf/ink
printf '\x02\x00\x40\x00/Pattern cs /P1 scn 5 5 150 200 re f* q 30 0 0 40 50 60 cm /X2 Do Q BI /W 4 /H 2 /BPC 1 /CS /G ID \xa5\x5a EI 0 .2 .4 0 k 9 9 m 80 9 l 9 80 l h W n /G2 gs 0 0 200 300 re B' > $C/pdf/more
{ printf '\x03\x00\x40\x02'; cat pdf/vendor/hayro-interpret/assets/CGATS001Compat-v2-micro.icc; } > $C/pdf/profile
{ printf '\x04\x00\x40\x00'; head -c 60000 assets/fonts/Inter-Regular-sub.ttf; } > $C/pdf/truetype
{ printf '\x04\x00\x40\x01'; cat pdf/vendor/hayro-font/assets/FoxitSymbol.pfb; } > $C/pdf/type1
for f in pictures/tests/data/*.jpg; do { printf '\x05\x14\x0e\x10'; cat "$f"; } > $C/pdf/$(basename "$f"); done
printf '\x05\x05\x05\x0b\x00\x10\x01\x80\x08\x00\x20\x01' > $C/pdf/fax
# HEVC with as many of the coding tools as the encoder has, each in a few small pictures.
h() { n=$1; pix=$2; shift 2; $F -f lavfi -i "testsrc2=s=$SIZE:r=10:d=0.8,noise=alls=12:allf=t" -pix_fmt "$pix" -c:v libx265 -preset "${PRE:-medium}" -x265-params "log-level=0:pools=none:frame-threads=1:$1" -f hevc $C/hevc/$n 2>/dev/null || true; }
SIZE=64x64 h plain yuv420p crf=32
SIZE=96x64 PRE=slower h slower yuv420p crf=30:rect=1:amp=1:tu-intra-depth=4:tu-inter-depth=4:limit-tu=0:max-merge=5
SIZE=64x64 PRE=ultrafast h fast yuv420p crf=36:ctu=16:min-cu-size=8
SIZE=64x64 h ctu32 yuv420p crf=30:ctu=32:max-tu-size=16:sao=1:strong-intra-smoothing=1
SIZE=64x64 h wpp yuv420p crf=32:ctu=16:pools=2:wpp=1
SIZE=72x40 h crop yuv420p crf=32:ctu=16
SIZE=64x64 h tskip yuv420p crf=26:tskip=1:signhide=1:rdoq-level=2:cu-lossless=1:rd=6
SIZE=64x64 h lossless yuv420p lossless=1
SIZE=64x64 h lists yuv420p crf=30:scaling-list=default:cbqpoffs=4:crqpoffs=-4:aq-mode=3:qg-size=8
SIZE=64x64 PRE=slow h refs yuv420p crf=32:ref=5:bframes=4:b-pyramid=1:weightp=1:weightb=1:open-gop=1:keyint=5
SIZE=64x64 h main10 yuv420p10le crf=30:deblock=2,-2
SIZE=64x64 h intra yuv420p crf=28:keyint=1:constrained-intra=1
SIZE=64x64 h noloop yuv420p crf=34:sao=0:deblock=0:temporal-layers=2:repeat-headers=1:hrd=1:vbv-maxrate=200:vbv-bufsize=200:aud=1
# AAC packets out of ADTS streams: the header off, the length on (first byte: channels, rate, then as in the target).
python3 - "$C/aac" "$T" <<'PY'
import os, random, struct, subprocess, sys
out, tmp = sys.argv[1:]
tone = "aevalsrc=exprs='0.4*sin(2*PI*(300+900*t)*t)+0.2*(random(0)-0.5)*gt(mod(t,0.1),0.08){}':s={}:d=0.5"
n = 0
for rate in (44100, 48000):
    for ch in (1, 2):
        src = tone.format("" if ch == 1 else "|0.3*sin(2*PI*440*t)+0.1*sin(2*PI*5000*t)", rate)
        for opt in ("-b:a 24k", "-b:a 160k", "-b:a 64k -aac_coder fast", "-b:a 48k -aac_tns 1 -aac_pns 1 -aac_is 1 -aac_ms 1", "-b:a 96k -aac_tns 0 -aac_pns 0 -aac_is 0 -aac_ms 0"):
            f = os.path.join(tmp, "a.aac")
            if subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", src, "-c:a", "aac", *opt.split(), f]).returncode: continue
            b = open(f, "rb").read(); at = 0; packets = []
            while at + 7 <= len(b):
                size = (b[at + 3] & 3) << 11 | b[at + 4] << 3 | b[at + 5] >> 5
                packets.append(b[at + (7 if b[at + 1] & 1 else 9):at + size]); at += size
            how = (ch - 1) | (rate == 48000) << 1
            open(os.path.join(out, f"lc{n}"), "wb").write(bytes([how]) + b"".join(struct.pack("<H", len(p)) + p for p in packets[2:10])); n += 1
# The bandwidth extension: a header with the usual bands, then any bits; as the target wraps them.
r = random.Random(5)
for i in range(16):
    p = b""
    for k in range(6):
        body = bytes([0xD0 | 8 | r.randrange(8), 0x50 | r.randrange(16)]) + r.randbytes(r.randrange(12, 90))
        p += struct.pack("<H", len(body)) + body
    open(os.path.join(out, f"sbr{i}"), "wb").write(bytes([8 | i & 7]) + p)
PY
# Text for the screen: scripts of both directions, controls, long words, tables as the system's services give them.
python3 - "$C/text" <<'PY'
import os, sys
seeds = ["Größe 12 px, naïve façade", "שלום (abc) 12.5 עולם [x]", "السلام عليكم ورحمة الله 2026 (مرحبا)", "photo\u202egnp.exe \u2066a\u2067b\u2069 c\u2069",
    "e\u0301\u0301\u0301 क्षि 漢字 👩\u200d👩\u200d👧 \ufeff\u200b|", "\x1b[31merror\x1b[0m\ttab\x07 \x1b]0;title\x07 end", "w" * 300 + " " + "شسي" * 80,
    "netd  running (pid 12), 2 restarts\npowerd  failed, exit 1\nhealth  1 failed\n", "Café\t-48\t1\t0\t1\nOpen\t-80\t0\t1\t0\n",
    "2026-12-22 05:30 confirmed generation 7 from slot b\n2026-12-22 05:31 trial of generation 8 returned 3\n2026-12-22 05:32 generation 8 refused: hash\n",
    "Office\t192.168.1.9:631/ipp/print\nשולחן\t[fe80::1]:631/x\n"]
for i, s in enumerate(seeds):
    for how in (0, 6, 9, 0x43, 0x82):
        open(os.path.join(sys.argv[1], f"t{i}-{how}"), "wb").write(bytes([how]) + s.encode())
PY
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
# USB controllers with devices that mostly behave, powerd with busy clients, and the mixer: any bytes are a run.
python3 - "$C" <<'PY'
import os, random, sys
for i in range(12):
    r = random.Random(i)
    d = bytes([i & 1]) + bytes(r.randrange(9) if r.randrange(40) == 0 else r.randrange(9, 109) for _ in range(500))
    open(os.path.join(sys.argv[1], "usbbus", f"lives{i}"), "wb").write(d)
    open(os.path.join(sys.argv[1], "power", f"days{i}"), "wb").write(bytes([[0, 1, 2, 3][i % 4]]) + r.randbytes(800))
    open(os.path.join(sys.argv[1], "mixer", f"owners{i}"), "wb").write(bytes(b for _ in range(200) for b in (r.choice((0x11, 0x25, 0x33, 0x81, 0x82, 0xA1, 0xD0, 0xD2, r.randrange(256))), r.randrange(256))))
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
# Report descriptors, each with a report after it: a mouse with a wheel, a tablet, a mouse with numbered 12-bit reports.
buttons = "05091901 290515002501 95057501 8102 95017503 8101"
mice = {"mouse": ("05010902A1010901A100" + buttons + "0501093009310938 1581257F 75089503 8106 C0C0", "01 05 FB FF"),
        "tablet": ("05010902A1010901A100" + buttons + "050109300931 150026FF7F 75109502 8102 0938 1581257F 75089501 8106 C0C0", "02 0040 FF7F 01"),
        "fine": ("05010902A1018502 0901A100" + buttons + "050109300931 1601F826FF07 750C9502 8106 0938 1581257F 75089501 8106 050C0A3802 9501 8106 C0C0", "02 01 05F0FF FF 01")}
for name, (desc, report) in mice.items():
    desc = bytes.fromhex(desc)
    desc += b"\xC0" * (len(desc) % 2)
    open(os.path.join(d, name), "wb").write(bytes([4, len(desc) // 2]) + desc + bytes.fromhex(report))
open(os.path.join(d, "ps2"), "wb").write(b"\x05" + bytes([0x08, 5, 0xFB, 0xFF, 0x09, 0, 0, 1, 0x28, 1, 0xFF, 0, 0x08]))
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
open(os.path.join(pr, "usb"), "wb").write(b"\xffippusb://04f9-0042-1a2b/ipp/print")
open(os.path.join(pr, "reads"), "wb").write(b"\xffPJL,PCL5e,PDF,PWGRaster")
# A page of PWG raster as it is drawn here (grey, 300 dots per inch), 160 by 40: white rows, a line, dots that differ.
h = bytearray(1796); h[:9] = b"PwgRaster"
for at, v in ((272, 1), (276, 300), (280, 300), (372, 160), (376, 40), (384, 8), (388, 8), (392, 160), (396, 0), (400, 18), (420, 1), (452, 1), (456, 1), (460, 1)): h[at:at + 4] = v.to_bytes(4, "big")
h[1732:1748] = b"iso_a4_210x297mm"
open(os.path.join(pr, "raster"), "wb").write(b"\x40RaS2" + bytes(h) + b"\x13\x7f\xff\x1f\xff" + b"\x09\x7f\x00\x1f\x00" + b"\x09\x7f\x80\xe1" + bytes(range(0, 256, 8)))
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
# A peer that takes segments of 100 bytes and, as it says, of one.
for size in (100, 1):
    open(os.path.join(st, f"small-{size}"), "wb").write(bytes([2, 2, 0, 0, 0xFF, 1, 0, 2, 4]) + struct.pack(">H", size) + seg(0, 0x10) + bytes([9, 0xFF, 9, 0xFF]) + seg(0, 0x10))
open(os.path.join(st, "frames"), "wb").write(bytes([13, 200]) + raw(sa) + raw(udp) + raw(icmp) + raw(ra6) + wait * 4 + b"\x0e" + struct.pack("<H", 4) + b"abcd")
PY
ls $C/* | wc -l
