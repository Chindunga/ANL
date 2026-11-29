#!/usr/bin/env bash
# Run on the host, not inside AuroraOS. Requires FFmpeg.
set -euo pipefail
if [[ $# != 3 || ! -f "${2:-}" ]]; then
  printf 'Usage: bash %s video|audio|image local-input output.avi|.wav|.jpg\n' "$0" >&2
  exit 2
fi
in=$2 out=$3
[[ $in = /* ]] || in="$PWD/$in"
[[ $out = /* ]] || out="$PWD/$out"
case "$1:${out##*.}" in
  video:avi)
    options=(-map 0:V:0 -map '0:a:0?' -vf "scale='min(iw,640)':-2,fps=25"
      -c:v mjpeg -q:v 5 -pix_fmt yuvj420p -threads:v 1 -c:a pcm_s16le -ar 48000 -ac 2)
    ;;
  audio:wav)
    options=(-map 0:a:0 -c:a pcm_s16le -ar 48000 -ac 2)
    ;;
  image:jpg|image:jpeg)
    options=(-map 0:v:0 -vf "scale='min(iw,2048)':'min(ih,2048)':force_original_aspect_ratio=decrease"
      -frames:v 1 -c:v mjpeg -q:v 3 -threads:v 1 -update 1 -f image2)
    ;;
  *) printf 'Choose video with .avi, audio with .wav, or image with .jpg/.jpeg.\n' >&2; exit 2 ;;
esac
ffmpeg -hide_banner -loglevel error -nostdin -n -protocol_whitelist file -i "$in" \
  -map_metadata -1 -map_chapters -1 "${options[@]}" "$out"
