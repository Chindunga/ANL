#!/usr/bin/env python3
"""Adds function names (and source lines, where the build kept them) to an AuroraOS crash report.

A crash report (/var/log/crash/NNNN-<program>-<pid>.txt) gives every address in the program's code as a
"program offset": the address in the ELF file, before the load bias. This tool finds the program's build
output and asks addr2line for each offset.

    python3 scripts/symbolize.py <crash-report.txt> [<binary or folder> ...]

Without a binary it looks for the program by name in the userland build folders.

A report of the kernel (/var/log/crash/NNNN-kernel.txt) gives offsets into the kernel's image. They are looked up in
aurora.efi with aurora.pdb beside it, from the same build; llvm-symbolizer reads them. Of several builds the newest is
taken: pass the right one if that is not it.
"""
import os, re, shutil, subprocess, sys

FOLDERS = [
    "userland/target/x86_64-unknown-none/release",
    "userland/target/x86_64-aurora-user-sse/release",
    "drivers/target/x86_64-unknown-none/release",
    "apps/target/x86_64-unknown-none/release",
]


KERNELS = ["target/x86_64-aurora-uefi/release/aurora.efi", "target/test-serial/x86_64-aurora-uefi/release/aurora.efi"]


def kernel(report, given=()):
    """The kernel's report with the functions of its stack, and of the address a fault names."""
    efi = next((g for g in given if os.path.isfile(g)), None) or max(filter(os.path.isfile, KERNELS), key=os.path.getmtime, default=None)
    tool = shutil.which("llvm-symbolizer")
    if not efi or not tool: raise SystemExit("needs llvm-symbolizer and the kernel's build (aurora.efi with aurora.pdb)")
    base = int(m.group(1), 16) if (m := re.search(r"kernel image at (0x[0-9a-f]+)", report)) else 0
    m = re.search(r"^stack .*", report, re.M)
    # What stands on the stack is where a call returns to: the call is the byte before.
    stack = [int(x, 16) for x in re.findall(r"\+(0x[0-9a-f]+)", m.group(0))] if m else []
    head = report[:m.start()] if m else report
    faults = [int(x, 16) - base for x in re.findall(r" at (0x[0-9a-f]+)", head.split("\ncpu ")[0]) if base <= int(x, 16) < base + os.path.getsize(efi)]
    ask = faults + [o - 1 for o in stack]
    out = subprocess.run([tool, f"--obj={efi}", "--relative-address", "-C", "--output-style=GNU", "--no-inlines", "-f"] + [hex(o) for o in ask],
                         capture_output=True, text=True).stdout.splitlines()[::2]
    names = dict(zip(ask, out))
    lines = [f"symbols from {efi}"] + [f"  fault at  +{o:#x}  {names.get(o, '??')}" for o in faults]
    lines += [f"  called by +{o:#x}  {names.get(o - 1, '??')}" for o in stack]
    return "\n".join(lines) + "\n\n" + report, names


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
    if report.startswith("AuroraOS kernel report"): return kernel(report, given)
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
