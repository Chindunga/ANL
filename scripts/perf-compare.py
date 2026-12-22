#!/usr/bin/env python3
"""Compares a performance run with the recorded baseline (roadmap §13).

    python3 scripts/perf-compare.py [run.txt] [baseline.txt] [--record]

Both files hold `key value unit` lines, as the QEMU process suite writes them to target/perf-latest.txt.
Times (ns, ms) are worse when higher; rates (MB/s) are worse when lower. A change of more than the tolerance
in the worse direction is a regression, and the script exits 1. `--record` makes the run the new baseline,
which is how an intended change is accepted.

QEMU numbers move with the host (the same build varies by up to 1.6x between runs), so the tolerance is
wide: twice the baseline. It still catches the regressions that matter here, a request that waits a whole
10 ms timer tick. The baseline says which host it came from.
"""
import os
import sys

TOLERANCE = 1.00
# Not compared: the TSC rate describes the host, not AuroraOS.
SKIP = {"tsc"}


def load(path):
    out = {}
    with open(path) as fh:
        for line in fh:
            f = line.split()
            if len(f) >= 3 and not line.startswith("#"):
                try:
                    out[f[0]] = (float(f[1]), f[2])
                except ValueError:
                    pass
    return out


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    run = args[0] if args else "target/perf-latest.txt"
    base = args[1] if len(args) > 1 else "docs/evidence/perf-baseline.txt"
    if "--record" in sys.argv:
        with open(run) as fh:
            body = fh.read()
        with open(base, "w") as fh:
            fh.write("# AuroraOS performance baseline: QEMU, 2 CPUs, 1 GiB, written by scripts/perf-compare.py --record\n")
            fh.write(f"# host: {os.uname().sysname} {os.uname().machine}, {os.cpu_count()} CPUs\n")
            fh.write(body)
        print(f"perf-compare: {run} recorded as the baseline in {base}")
        return 0
    r, b = load(run), load(base)
    bad = 0
    for k in sorted(set(r) | set(b)):
        if k in SKIP:
            continue
        if k not in b:
            print(f"  new        {k:12} {r[k][0]:>10.0f} {r[k][1]}")
            continue
        if k not in r:
            print(f"  missing    {k:12} (baseline {b[k][0]:.0f} {b[k][1]})")
            bad += 1
            continue
        (v, unit), (old, _) = r[k], b[k]
        higher_is_better = unit.endswith("/s")
        change = (v - old) / old if old else 0.0
        worse = -change if higher_is_better else change
        tag = "REGRESSED" if worse > TOLERANCE else ("better" if worse < -0.10 else "same")
        if tag == "REGRESSED":
            bad += 1
        print(f"  {tag:10} {k:12} {v:>10.0f} {unit:5} baseline {old:>10.0f}  ({change:+.0%})")
    print(f"perf-compare: {bad} regression(s) beyond {TOLERANCE:.0%}" if bad else "perf-compare: no regressions")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
