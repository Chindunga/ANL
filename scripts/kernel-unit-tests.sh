#!/usr/bin/env bash
# Runs, on the host, the unit tests in the kernel's sources. The kernel is built for bare metal, so `cargo test`
# leaves them out. Every file under kernel/src and abi with a #[test] is found here and built on its own, so a new
# one is run without being listed. A file that needs more than itself is tested through another crate: see ELSEWHERE.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
# Included by tools/abidoc and vfs (fsipc needs aurafs), whose tests are part of the workspace.
ELSEWHERE="abi/syscall.rs abi/fsipc.rs"
files=0; bad=0
while read -r f; do
  if [[ " $ELSEWHERE " == *" $f "* ]]; then echo "$f: tested through another crate"; continue; fi
  files=$((files + 1))
  if rustc --edition=2024 -A dead_code -A unused --test "$f" -o "$work/t" && "$work/t" --quiet; then echo "$f: passed"
  else echo "$f: FAILED"; bad=$((bad + 1)); fi
done < <(grep -rl --include='*.rs' '^ *#\[test\]' kernel/src abi | sort)
echo "kernel unit tests: $files file(s), $bad failed"
[[ $files -gt 0 && $bad -eq 0 ]]
