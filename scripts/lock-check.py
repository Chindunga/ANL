#!/usr/bin/env python3
"""Lock order, checked in the source: no leaf lock held across a call that takes the scheduler lock.

docs/KERNEL-INVARIANTS.md §1: locks made with `klock::outer` come before SCHED, every other lock is a leaf. Test
images check that as they run (kernel/src/klock.rs), but only on the paths a suite reaches. This looks at every
`NAME.lock()` in the kernel, finds how far its guard lives, and reports calls made there to a function that takes
SCHED, directly or through others.

It reads text, not types: method calls (`x.f()`) and function pointers are not followed, and a guard returned from
a function is not tracked. No finding is not a proof; the run-time check covers the rest.

  python3 scripts/lock-check.py [kernel/src]    exit status 1 with findings
"""
import collections, glob, os, re, sys

def blank(m): return re.sub(r"[^\n]", " ", m.group(0))

def clean(s):
    """Comments and literals blanked, positions kept."""
    return re.sub(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\\n])\'', blank, s, flags=re.S)

def closing(s, i):
    """Index of the bracket that closes the one at or after `i`."""
    d = 0
    while i < len(s):
        if s[i] == "{": d += 1
        elif s[i] == "}":
            d -= 1
            if d == 0: return i
        i += 1
    return i

def module(path): return "proc" if path.startswith("proc/") else path.split("/")[-1]

def guard_end(s, start, at):
    """Where the guard taken by the `lock()` ending at `at`, in the statement starting at `start`, is dropped."""
    st = s[start:at]
    named = re.match(r"\s*let\s+(?:mut\s+)?(\w+)\s*(?::[^=]*)?=\s*[\w:]+\.(?:try_)?lock\(\)$", st)
    condition = re.match(r"\s*(?:\}?\s*else\s+)?(?:if|while)\s+(?!let\b)", st)
    d, j = 0, at
    if named and s[at:].lstrip().startswith(";"):
        while j < len(s):
            if s[j] == "{": d += 1
            elif s[j] == "}":
                d -= 1
                if d < 0: break
            elif d == 0 and s.startswith(f"drop({named.group(1)})", j): break
            j += 1
        return j
    while j < len(s):
        c = s[j]
        if condition and d == 0 and c == "{": break
        if c in "([{": d += 1
        elif c in ")]}":
            d -= 1
            if d < 0: break
        elif c == ";" and d == 0: break
        j += 1
    return j

def check(src):
    files = {os.path.relpath(p, src)[:-3]: clean(open(p, encoding="utf-8").read())
             for p in sorted(glob.glob(os.path.join(src, "**/*.rs"), recursive=True))}
    files.pop("klock", None)
    fns, first = [], set()
    for f, s in files.items():
        for m in re.finditer(r"\bstatic\s+(\w+)\s*:[^;=]*=\s*(?:crate::)?klock::(?:outer|sched)\(", s): first.add((module(f), m.group(1)))
        for m in re.finditer(r"\bfn\s+(\w+)", s):
            body = re.compile(r"[{;]").search(s, m.end())
            while body and body.group() == ";" and s.count("[", m.end(), body.start()) > s.count("]", m.end(), body.start()):
                body = re.compile(r"[{;]").search(s, body.end())
            if body and body.group() == "{": fns.append((module(f), m.group(1), body.start(), closing(s, body.start()), f))
    known = {(f[0], f[1]) for f in fns}

    def calls(f, a, b):
        for m in re.finditer(r"(\.|\b(\w+)::)?\b([a-z_]\w*)\s*\(", files[f][a:b]):
            if m.group(1) == ".": continue
            key = (module(f) if m.group(2) in (None, "self", "super", "Self") else m.group(2), m.group(3))
            if key in known: yield a + m.start(), key

    takes = {(m, n) for m, n, a, b, f in fns if m == "proc" and re.search(r"\bSCHED\.lock\(", files[f][a:b])}
    graph = collections.defaultdict(set)
    for m, n, a, b, f in fns: graph[(m, n)].update(c for _, c in calls(f, a, b))
    grew = True
    while grew:
        more = {k for k, v in graph.items() if k not in takes and v & takes}
        takes |= more
        grew = bool(more)
    line = lambda f, i: files[f].count("\n", 0, i) + 1
    locks, found = 0, set()
    for f, s in files.items():
        for m in re.finditer(r"\b([A-Z][A-Z_0-9]+)\.(?:try_)?lock\(\)", s):
            if (module(f), m.group(1)) in first: continue
            locks += 1
            start = max(s.rfind(c, 0, m.start()) for c in ";{}") + 1
            for at, c in calls(f, m.end(), guard_end(s, start, m.end())):
                if c in takes: found.add(f"{src}/{f}.rs:{line(f, at)}: {c[0]}::{c[1]} takes SCHED; {m.group(1)} is held since line {line(f, m.start())}")
    return locks, len(takes), sorted(found)

if __name__ == "__main__":
    os.chdir(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    locks, takes, found = check(sys.argv[1] if len(sys.argv) > 1 else "kernel/src")
    for l in found: print(l)
    print(f"lock-check: {locks} uses of leaf locks, {takes} functions that take SCHED; {len(found)} finding(s)")
    sys.exit(bool(found) or not locks or not takes)
