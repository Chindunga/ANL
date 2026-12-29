#!/usr/bin/env bash
# FFmpeg generates test inputs and optional reference frames on the host only.
set -euo pipefail
out="${1:-target/native-video}"
mkdir -p "$out"
source_video='testsrc2=size=96x64:rate=20'
ff=(ffmpeg -nostdin -v error -y -threads 1 -filter_threads 1)
"${ff[@]}" -f lavfi -i "$source_video" \
    -f lavfi -i "aevalsrc='0.25*sin(2*PI*(510*t+230*t*t))*(0.5+0.5*sin(2*PI*7*t))':s=44100" \
    -map 0:v -map 1:a -t 0.9 -pix_fmt yuv420p \
    -c:v libx264 -threads:v 1 -x264-params 'keyint=9:min-keyint=9:scenecut=0:bframes=2:b-adapt=0' \
    -c:a aac -movflags +faststart "$out/avc.mp4"
"${ff[@]}" -f lavfi -i "$source_video" -frames:v 18 -pix_fmt yuv420p \
    -c:v libx265 -x265-params 'pools=none:frame-threads=1:log-level=error:keyint=9:min-keyint=9:scenecut=0:open-gop=0:bframes=2:b-adapt=0' \
    -tag:v hvc1 -movflags +negative_cts_offsets "$out/hevc.mp4"
"${ff[@]}" -i "$out/hevc.mp4" \
    -f lavfi -i "aevalsrc='0.25*sin(2*PI*(1130*t+150*t*t))|0.2*cos(2*PI*(780*t+90*t*t))':s=48000" \
    -map 0:v -map 1:a -t 0.9 -c:v copy -c:a aac -movflags +faststart+negative_cts_offsets "$out/hevc-aac.mp4"
"${ff[@]}" -i "$out/avc.mp4" -map 0:v:0 -c copy -bsf:v h264_mp4toannexb -f h264 "$out/avc.h264"
"${ff[@]}" -i "$out/hevc.mp4" -map 0:v:0 -c copy -bsf:v hevc_mp4toannexb -f hevc "$out/hevc.hevc"
"${ff[@]}" -f lavfi -i "$source_video" -frames:v 18 -pix_fmt yuv420p10le \
    -c:v libx265 -x265-params 'pools=none:frame-threads=1:log-level=error:keyint=9:min-keyint=9:scenecut=0:open-gop=0:bframes=2:b-adapt=0' \
    -tag:v hvc1 "$out/main10.mp4"
if [[ "${REFERENCES:-0}" == 1 ]]; then
    "${ff[@]}" -f lavfi -i "$source_video" -frames:v 18 -pix_fmt yuv420p \
        -c:v libx265 -x265-params 'pools=none:frame-threads=1:log-level=error:keyint=9:min-keyint=9:scenecut=0:open-gop=1:bframes=2:b-adapt=0' \
        -tag:v hvc1 "$out/open-gop.mp4"
    # A lookahead frame gives the last wanted VFR packet an explicit 50 ms
    # duration even on FFmpeg versions that mux the terminal packet with zero
    # duration. Keep precisely the first 18 samples; the last lookahead
    # timestamp is 1.15 s, not the next ordinary 1.20 s VFR timestamp.
    vfr_source=$(mktemp "$out/.vfr-source.XXXXXX.mp4")
    trap 'rm -f "$vfr_source"' EXIT
    "${ff[@]}" -f lavfi -i "$source_video" -frames:v 19 -pix_fmt yuv420p \
        -vf 'setpts=PTS+floor(N/3)-eq(N\,18)' -fps_mode vfr -c:v libx264 -threads:v 1 -bf 0 "$vfr_source"
    "${ff[@]}" -i "$vfr_source" -map 0:v:0 -frames:v 18 -c copy "$out/vfr.mp4"
    rm -f "$vfr_source"
    trap - EXIT
    for clip in avc hevc main10 open-gop vfr; do
        pix=yuv420p
        [[ "$clip" != main10 ]] || pix=yuv420p10le
        "${ff[@]}" -i "$out/$clip.mp4" -map 0:v:0 -fps_mode passthrough -pix_fmt "$pix" \
            -c:v rawvideo -threads:v 1 -f rawvideo "$out/$clip.yuv"
    done
    "${ff[@]}" -i "$out/avc.mp4" -map 0:v:0 -c copy -movflags +empty_moov+frag_keyframe "$out/fragment.mp4"
    "${ff[@]}" -i "$out/avc.mp4" -map 0 -c:v copy -c:a alac "$out/alac.mp4"
    "${ff[@]}" -i "$out/avc.mp4" -itsoffset 0.2 -i "$out/avc.mp4" -map 0:v -map 1:a -c copy "$out/delayed.mp4"
fi
