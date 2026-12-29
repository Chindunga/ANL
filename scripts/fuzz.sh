#!/usr/bin/env bash
# A fuzz campaign: every target (or those named), one after another, each for a time.
#   scripts/fuzz.sh [seconds per target, default 600] [target ...]
# The corpora in fuzz/corpus grow with it; fuzz/seeds.sh makes the first ones. Logs go to fuzz/target/campaign.
# Each run adds a line per target to fuzz/trend.tsv: day, commit, target, result, seconds, runs, edges covered, inputs.
# Ends with 1 if any target crashed, hung or ran out of memory; the input is then in fuzz/artifacts/<target>.
set -uo pipefail
cd "$(dirname "$0")/.."
secs=${1:-600}; shift || true
all=$(sed -n 's/^path = "fuzz_targets\/\(.*\)\.rs"$/\1/p' fuzz/Cargo.toml)
logs=fuzz/target/campaign; mkdir -p "$logs"; bad=0
cargo fuzz build -O 2>"$logs/build.log" || { tail -20 "$logs/build.log"; exit 1; }
for t in ${*:-$all}; do
  max=65536; [ "$t" = fs_image ] && max=4300000
  mkdir -p "fuzz/corpus/$t" "fuzz/artifacts/$t"
  nice -n 19 "fuzz/target/x86_64-unknown-linux-gnu/release/$t" "fuzz/corpus/$t" -max_len=$max -max_total_time="$secs" \
    -timeout=20 -rss_limit_mb=3000 -print_final_stats=1 -artifact_prefix="fuzz/artifacts/$t/" >"$logs/$t.log" 2>&1
  rc=$?; [ $rc = 0 ] || bad=1
  runs=$(sed -n 's/^stat::number_of_executed_units: *//p' "$logs/$t.log" | tail -1); new=$(sed -n 's/^stat::new_units_added: *//p' "$logs/$t.log" | tail -1)
  cov=$(grep -o 'cov: [0-9]*' "$logs/$t.log" | tail -1 | cut -d' ' -f2)
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date -u +%F)" "$(git rev-parse --short HEAD 2>/dev/null)" "$t" "$([ $rc = 0 ] && echo clean || echo FAILED)" \
    "$secs" "${runs:-?}" "${cov:-?}" "$(ls "fuzz/corpus/$t" | wc -l)" >> fuzz/trend.tsv
  echo "$t: $([ $rc = 0 ] && echo clean || echo "FAILED (rc $rc, see $logs/$t.log)"), ${runs:-?} runs, ${new:-?} new inputs, cov: ${cov:-?}"
  # Why, and the input: a log of an automatic run is all there may be to look at.
  if [ $rc != 0 ]; then
    grep -aE "panicked at|SUMMARY:|ERROR:|assertion|^  (left|right):|of memory|Test unit written" -A1 "$logs/$t.log" | grep -av '^--$' | head -12 | cut -c1-400
    f=$(sed -n 's/.*Test unit written to //p' "$logs/$t.log" | tail -1)
    [ -f "$f" ] && [ "$(stat -c %s "$f")" -le 6000 ] && echo "  as base64: $(base64 -w0 "$f")"
  fi
done
exit $bad
