#!/usr/bin/env python3
"""Adds function names (and source lines, where the build kept them) to an AuroraOS crash report.

A crash report (/var/log/crash/NNNN-<program>-<pid>.txt) gives every address in the program's code as a
"program offset": the address in the ELF file, before the load bias. This tool finds the program's build
output and asks addr2line for each offset.

    python3 scripts/symbolize.py <crash-report.txt> [<binary or folder> ...]

Without a binary it looks for the program by name in the userland build folders.
"""
import os, re, shutil, subprocess, sys

FOLDERS = [
    "userland/target/x86_64-unknown-none/release",
    "userland/target/x86_64-aurora-user-sse/release",
    "drivers/target/x86_64-unknown-none/release",
]


def find_binary(program, given):
    for g in given:
        if os.path.isfile(g):
            return g
        p = os.path.join(g, program)
        if os.path.isfile(p):
            return p
    for d in FOLDERS:
        p = os.path.join(d, program)
        if os.path.isfile(p):
            return p
    return None


def resolve(binary, offsets):
    tool = shutil.which("llvm-addr2line") or shutil.which("addr2line")
    if not tool or not offsets:
        return {}
    out = subprocess.run([tool, "-f", "-C", "-e", binary] + [hex(o) for o in offsets],
                         capture_output=True, text=True).stdout.splitlines()
    names = {}
    for i, o in enumerate(offsets):
        fn = out[2 * i] if 2 * i < len(out) else "??"
        line = out[2 * i + 1] if 2 * i + 1 < len(out) else "??:0"
        text = fn if fn != "??" else "(no symbol)"
        if not line.startswith("??") and not line.endswith(":0"):
            text += f"  {line}"
        names[o] = text
    return names


def symbolize(report, given=()):
    m = re.search(r"^program\s+(\S+)", report, re.M)
    if not m:
        raise SystemExit("not an AuroraOS crash report (no 'program' line)")
    program = m.group(1)
    binary = find_binary(program, given)
    if not binary:
        raise SystemExit(f"no build of {program} found; pass the binary or its folder")
    offsets = sorted({int(x, 16) for x in re.findall(r"program offset (0x[0-9a-f]+)", report)})
    names = resolve(binary, offsets)
    lines = [f"symbols from {binary}"]
    for l in report.splitlines():
        m = re.search(r"program offset (0x[0-9a-f]+)", l)
        lines.append(f"{l}  [{names[int(m.group(1), 16)]}]" if m and int(m.group(1), 16) in names else l)
    return "\n".join(lines), names


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    text, _ = symbolize(open(sys.argv[1], encoding="utf-8", errors="replace").read(), sys.argv[2:])
    print(text)
