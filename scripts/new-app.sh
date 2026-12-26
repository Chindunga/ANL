#!/usr/bin/env bash
# What docs/DEVELOPERS.md says, from an empty folder to a signed package: `aurora-dev new` outside this repository, the build,
# a developer key with its certificate, and the check AuroraOS makes when it installs one. Leaves target/new-app.aap.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo build -q --locked -p aurora-sign --bins
dev="${CARGO_TARGET_DIR:-$root/target}/debug/aurora-dev"
"$dev" new "$work/hello" zed-hello Hello there
(cd "$work/hello" && CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}/new-app" cargo build -q --release)
"$dev" keygen "$work/key"
# A build key for this only, unless there is one.
keys="$root/target/keys"
if [[ ! -f "$keys/signing.key" ]]; then
  keys="$work/build"; mkdir -m 700 "$keys"
  "$dev" keygen "$keys" >/dev/null
  mv "$keys/developer.key" "$keys/signing.key"; mv "$keys/developer.pub" "$keys/signing.pub"
fi
"$dev" certify "$keys" zed "$work/key/developer.pub" none "$work/zed.cert" --expires 2027-12-31 Zed Labs
mkdir -p target
"$dev" sign "$work/key" "$work/zed.cert" "$work/hello/app.manifest" "${CARGO_TARGET_DIR:-$root/target}/new-app/x86_64-unknown-none/release/zed-hello" target/new-app.aap --root "$keys/signing.pub"
"$dev" inspect target/new-app.aap --root "$keys/signing.pub" --on 2027-06-01
