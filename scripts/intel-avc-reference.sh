#!/usr/bin/env bash
# Linux reference only. Never reports native Aurora decode or accepts CPU fallback.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $# != 1 ]]; then
    echo "usage: bash scripts/intel-avc-reference.sh --prepare|/dev/dri/renderD128" >&2
    exit 2
fi
mode=$1
mkdir -p target
out=$(mktemp -d "$PWD/target/intel-avc.XXXXXX")
echo "Evidence directory: $out"
ff=(ffmpeg -hide_banner -nostdin -v error -xerror -y)
ffmpeg -version >"$out/ffmpeg-version.txt"
# Two GOPs, P/B references, and an 8-line bottom crop (128x80 coded, 128x72 output).
"${ff[@]}" -f lavfi -i 'testsrc2=size=128x72:rate=20' -frames:v 16 -an \
    -c:v libx264 -threads:v 1 -pix_fmt yuv420p \
    -x264-params 'keyint=8:min-keyint=8:scenecut=0:bframes=2:b-adapt=0:open-gop=0' \
    -movflags +faststart "$out/input.mp4"
cargo run -q -p aurora-media --example avc-feed -- "$out/input.mp4" \
    >"$out/aurora.h264" 2>"$out/aurora-feed.log"
awk '/^AVC_FEED 128 72 16$/ { ok=1 } END { exit !ok }' "$out/aurora-feed.log"
sw=(-hwaccel none -c:v h264 -threads 1)
nv12=(-map 0:v:0 -fps_mode passthrough -c:v rawvideo -threads:v 1 -f rawvideo)
"${ff[@]}" "${sw[@]}" -i "$out/input.mp4" -vf format=nv12 "${nv12[@]}" "$out/cpu.mp4.nv12"
"${ff[@]}" "${sw[@]}" -f h264 -i "$out/aurora.h264" -vf format=nv12 "${nv12[@]}" "$out/cpu.feed.nv12"
test "$(stat -c %s "$out/cpu.mp4.nv12")" = "$((128 * 72 * 3 / 2 * 16))"
cmp "$out/cpu.mp4.nv12" "$out/cpu.feed.nv12"
# Negative control: the exact filter used below must reject CPU frames.
if "${ff[@]}" -noauto_conversion_filters "${sw[@]}" -f h264 -i "$out/aurora.h264" \
    -vf 'hwdownload,format=nv12' "${nv12[@]}" "$out/cpu-should-fail.nv12" \
    >"$out/cpu-should-fail.log" 2>&1; then
    echo "FAIL: the hardware filter accepted a CPU decode" >&2
    exit 1
fi
echo "AVC feed matched the 16-frame CPU reference; CPU-only input rejected by the hardware filter"
if [[ $mode == --prepare ]]; then
    echo "PREPARED ONLY: no hardware test was requested"
    exit 0
fi

dev=$(realpath -e -- "$mode" 2>/dev/null || :)
if [[ ! $dev =~ ^/dev/dri/renderD[0-9]+$ || ! -c $dev ]]; then
    echo "UNAVAILABLE: no DRM render node at $mode; hardware decode was not tested" >&2
    exit 77
fi
read -r major minor < <(stat -Lc '%t %T' -- "$dev")
pci=$(realpath -e "/sys/dev/char/$((16#$major)):$((16#$minor))/device" 2>/dev/null || :)
if [[ -z $pci || ! -r $pci/vendor || ! -r $pci/device || ! -r $pci/class ]] ||
    [[ $(<"$pci/vendor") != 0x8086 || $(<"$pci/class") != 0x03* ]]; then
    echo "UNAVAILABLE: render node is not an Intel PCI graphics device" >&2
    exit 77
fi
kmd=$(basename "$(readlink "$pci/driver" || :)")
case $kmd in i915|xe) ;; *) echo "UNAVAILABLE: expected i915 or xe, got '$kmd'" >&2; exit 77 ;; esac
device=$(<"$pci/device")
driver=iHD
[[ $device != 0x0412 ]] || driver=i965
printf 'node=%s pci=%s vendor=0x8086 device=%s kernel=%s va=%s\n' \
    "$dev" "${pci##*/}" "$device" "$kmd" "$driver" | tee "$out/device.txt"
if ! LIBVA_DRIVER_NAME="$driver" LIBVA_TRACE="$out/va" \
    timeout 60 "${ff[@]}" -noauto_conversion_filters \
      -init_hw_device "vaapi=aurora:$dev,connection_type=drm" \
      -hwaccel vaapi -hwaccel_device aurora -hwaccel_output_format vaapi -c:v h264 -threads 1 \
      -f h264 -i "$out/aurora.h264" -vf 'hwdownload,format=nv12' "${nv12[@]}" "$out/gpu.nv12" \
      >"$out/ffmpeg.log" 2>&1; then
    echo "FAIL: Intel VA-API hardware path failed; see $out/ffmpeg.log" >&2
    exit 1
fi
shopt -s nullglob
traces=("$out"/va.*.thd-*)
if (( ${#traces[@]} == 0 )); then
    echo "FAIL: libva submission trace missing" >&2
    exit 1
fi
for api in BeginPicture RenderPicture EndPicture SyncSurface; do
    fn="==========va_Trace${api}"
    [[ $api != SyncSurface ]] || fn+='2?'
    count=$(awk -v re="${fn}$" '$0 ~ re {n++} END {print n+0}' "${traces[@]}")
    printf '%s=%s\n' "$api" "$count" | tee -a "$out/submission.txt"
    if (( count < 16 )); then
        echo "FAIL: only $count $api calls; expected at least one per picture" >&2
        exit 1
    fi
done
if ! cmp "$out/cpu.mp4.nv12" "$out/gpu.nv12"; then
    echo "FAIL: hardware frame bytes, count, or order do not match the CPU reference" >&2
    exit 1
fi
sha256sum "$out/cpu.mp4.nv12" "$out/gpu.nv12" | tee "$out/frames.sha256"
echo "PASS: Intel Linux VA-API decoded 16 bit-exact AVC frames; native Aurora decode is not tested"
