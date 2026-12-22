#!/usr/bin/env python3
"""Finds stale references in the documentation (roadmap §14.3).

Checks every Markdown file in docs/ and the top-level README and CHANGELOG:

1. ABI versions: no document names an ABI 1.N newer than abi/syscall.rs's ABI_MINOR.
2. System calls: every SYS_NAME a document names exists in abi/syscall.rs.
3. Source paths: every repository path a document names in backticks (kernel/src/x.rs, scripts/y.py, ...)
   exists, unless the line says it was removed or renamed.
4. Shell calls: every command shown in backticks in docs/SECURITY-CLAIMS.md names a call in aush's table, so a
   claim cannot point at a command that no longer exists.

    python3 scripts/doc-check.py                   # report and exit 1 on findings
    python3 scripts/doc-check.py --since <commit>  # also: interface changes since <commit> came with docs
"""
import glob, os, re, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(ROOT)

abi = open("abi/syscall.rs").read()
minor = int(re.search(r"pub const ABI_MINOR: u32 = (\d+);", abi).group(1))
syscalls = set(re.findall(r"pub const (SYS_[A-Z0-9_]+): u64", abi))
calls = set(re.findall(r'CallDef \{ id: [A-Z0-9_]+,\s*name: "([^"]+)"', open("aush/src/calls.rs").read()))

PREFIXES = ("kernel/", "userland/", "aush/", "abi/", "scripts/", "tools/", "drivers/", "gfx/", "aurafs/", "docs/", ".github/")
GONE = re.compile(r"\b(removed|renamed|deleted|was |no longer|replaced|formerly|old )", re.I)

docs = sorted(glob.glob("docs/*.md") + glob.glob("docs/adr/*.md")) + ["README.md", "CHANGELOG.md", "CONTRIBUTING.md"]
findings = []
for path in docs:
    if path.endswith(("ROADMAP.md",)):
        continue  # the plan names future work
    for no, line in enumerate(open(path, encoding="utf-8"), 1):
        where = f"{path}:{no}"
        for m in re.finditer(r"\bABI 1\.(\d+)\b", line):
            if int(m.group(1)) > minor:
                findings.append(f"{where}: names ABI 1.{m.group(1)}, but the kernel is at 1.{minor}")
        for m in re.finditer(r"\b(SYS_[A-Z0-9_]+)\b", line):
            if m.group(1) not in syscalls and not m.group(1).endswith("_") and path != "CHANGELOG.md":
                findings.append(f"{where}: {m.group(1)} is not in abi/syscall.rs")
        if GONE.search(line) or path == "CHANGELOG.md":
            continue
        for m in re.finditer(r"`([A-Za-z0-9_./-]+)`", line):
            p = m.group(1).rstrip("/.")
            if not p.startswith(PREFIXES) or any(c in p for c in "*<>{}") or "..." in p:
                continue
            if not os.path.exists(p) and not os.path.exists("kernel/src/" + p):
                findings.append(f"{where}: `{p}` does not exist")

claims = open("docs/SECURITY-CLAIMS.md", encoding="utf-8").read()
for m in re.finditer(r"`([a-z][a-z0-9-]*) [^`]*`", claims):
    word = m.group(1)
    if word in ("cargo", "python3", "bash", "run", "git", "sudo", "qemu-system-x86_64", "ONLY"):
        continue
    if word not in calls:
        findings.append(f"docs/SECURITY-CLAIMS.md: `{m.group(0)[1:-1]}` names `{word}`, which is not a shell call")

# 5. Every test a security claim names is a QEMU suite (ONLY=<name>) of scripts/qemu-test.py.
qt = open("scripts/qemu-test.py").read()
suites = set(re.findall(r'ONLY"\) == "([a-z0-9-]+)"', qt))
for row in claims.splitlines():
    if row.startswith("|") and not row.startswith("|---"):
        for t in re.findall(r"`([^`]+)`", row.rstrip("|").split("|")[-1]):
            if t not in suites:
                findings.append(f"docs/SECURITY-CLAIMS.md: test `{t}` is not a QEMU suite")

# 6. With --since <commit>: a change to an interface definition (system calls, IPC messages, shell calls) comes
#    with a change under docs/ (roadmap §14.3: review docs in every interface-changing change).
if "--since" in sys.argv:
    import subprocess
    base = sys.argv[sys.argv.index("--since") + 1]
    changed = subprocess.run(["git", "diff", "--name-only", base, "HEAD"], capture_output=True, text=True).stdout.split()
    iface = [c for c in changed if c.startswith("abi/") or c == "aush/src/calls.rs"]
    if iface and not any(c.startswith("docs/") for c in changed):
        findings.append(f"interface files changed since {base[:12]} ({', '.join(iface)}) without a change under docs/")

for f in findings:
    print(f)
print(f"doc-check: {len(docs)} documents, ABI 1.{minor}, {len(syscalls)} system calls, {len(calls)} shell calls; "
      f"{len(findings)} finding(s)")
sys.exit(1 if findings else 0)
