#!/usr/bin/env bash
# Offline packaging only. Stage images on a disposable media copy.
set -euo pipefail
if [[ $# != 6 && $# != 8 ]]; then
  echo "usage: $0 <base.img> <new.img> <selector.efi> <trusted.pub> <a.efi> <a.man> [<b.efi> <b.man>]" >&2
  exit 2
fi
base=$1 out=$2 selector=$3 pub=$4
[[ -f "$base" && -f "$selector" && ! -e "$out" && ! -L "$out" ]]
tool() { cargo run -q --locked --offline -p aurora-sign --bin aurora-update -- "$@"; }
tool verify "$pub" "$5" "$6"
if [[ $# == 8 ]]; then tool verify "$pub" "$7" "$8"; fi
tmp=$(mktemp -- "${out}.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
cp --reflink=auto -- "$base" "$tmp"
export MTOOLS_SKIP_CHECK=1
i="$tmp@@1M"
mmd -i "$i" ::/aurora/slots
mcopy -o -i "$i" "$selector" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$i" "$5" ::/aurora/slots/a.efi
mcopy -i "$i" "$6" ::/aurora/slots/a.man
if [[ $# == 8 ]]; then
  mcopy -i "$i" "$7" ::/aurora/slots/b.efi
  mcopy -i "$i" "$8" ::/aurora/slots/b.man
fi
# The installer's inventory describes its original boot file, not this ESP.
# Delete it rather than publish a stale checksum list.
mdel -i "$i" ::/aurora/MANIFEST.txt
ln -- "$tmp" "$out"
echo "A/B boot media: $out"
