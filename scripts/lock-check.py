#!/usr/bin/env python3
"""Lock order, checked in the source: nothing is taken under a leaf lock but what `UNDER` lists, never the scheduler lock.

docs/KERNEL-INVARIANTS.md §1: locks made with `klock::outer` come before SCHED, every other lock is a leaf. Test
images check that as they run (kernel/src/klock.rs), but only on the paths a suite reaches. This looks at every
`NAME.lock()` in the kernel, finds how far its guard lives, and reports calls made there to a function that takes
SCHED, directly or through others. It also reports every other lock waited for there, in the same way, unless the pair is in
`UNDER`, and any circle: two processors that take two locks in opposite orders stop for good.

It reads text, not types: method calls (`x.f()`) and function pointers are not followed, and a guard returned from
a function is not tracked. No finding is not a proof; the run-time check covers the rest.

  python3 scripts/lock-check.py [kernel/src]    exit status 1 with findings
"""
import collections, glob, os, re, sys

# A leaf lock, and the locks that may be waited for while it is held: each for a reason, and none leads back.
UNDER = {
    "acpisvc::SVC": ["acpi_events::SEEN"],        # an event is noted while what acpid said is taken over
    "keyboard::HELD": ["keyboard::CHOSEN", "keyboard::COMPOSER", "keyboard::PENDING"],  # a report's keys are composed one by one
    "log::LOG": ["log::LOG_AT"],                  # the lines and their times, line for line
    "proc::AIO_INFLIGHT": ["proc::AIO"],          # a request moves back, and `call_cancel` must find it in one of them
    "runtime_pm::STATE": ["devlife::TABLE", "pci::CFG"],
    "shm::OBJECTS": ["shm::PENDING"],             # a file's pages move between the two lists
    "udrv::GRANTS": ["pci::CFG"],                 # a driver writes a register only while it has its grant
}

def blank(m): return re.sub(r"[^\n]", " ", m.group(0))

def clean(s):
    """Comments and literals blanked, positions kept."""
    s = re.sub(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\\n])\'', blank, s, flags=re.S)
    # (`#[cfg(..)]` calls nothing.)
    return re.sub(r"#!?\[(?:[^\[\]]|\[[^\]]*\])*\]", blank, s)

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

def enclosing(s, i):
    """Index of the bracket that opens the block `i` is in."""
    d = 0
    while i > 0:
        i -= 1
        if s[i] == "}": d += 1
        elif s[i] == "{":
            if d == 0: return i
            d -= 1
    return 0

def module(path): return "proc" if path.startswith("proc/") else path.split("/")[-1]

def held(s, start, at):
    """Where the guard taken by the `lock()` ending at `at`, in the statement starting at `start`, is held: pairs of from, to."""
    st = s[start:at]
    named = re.match(r"\s*let\s+(?:mut\s+)?(\w+)\s*(?::[^=]*)?=\s*[\w:]+\.(?:try_)?lock\(\)$", st)
    condition = re.match(r"\s*(?:\}?\s*else\s+)?(?:if|while)\s+(?!let\b)", st)
    # `for x in L.lock().iter() { … }`, `if let … = L.lock().get() { … }`, `match L.lock().x { … }`: to the end of the block.
    block = re.match(r"\s*(?:\}?\s*else\s+)?(?:for|match|(?:if|while)\s+let)\b", st)
    d, j = 0, at
    if named and s[at:].lstrip().startswith(";"):
        spans, since = [], at
        while j < len(s):
            if s[j] == "{": d += 1
            elif s[j] == "}":
                d -= 1
                if d < 0: break
            elif s.startswith(f"drop({named.group(1)})", j):
                if d == 0: break
                # Dropped in an inner block: the rest of that is without it.
                spans.append((since, j))
                j = since = closing(s, enclosing(s, j))
                continue
            j += 1
        return spans + [(since, j)]
    while j < len(s):
        c = s[j]
        if condition and d == 0 and c == "{": break
        if block and d == 0 and c == "{":
            j = closing(s, j) + 1
            if s[j:].lstrip().startswith("else"): continue
            break
        if c in "([{": d += 1
        elif c in ")]}":
            d -= 1
            if d < 0: break
        elif c == ";" and d == 0: break
        j += 1
    return [(at, j)]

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
    # Every lock a function takes, itself or in what it calls (`try_lock` does not wait).
    def waits(f, a, b):
        for m in re.finditer(r"\b(?:(\w+)::)?([A-Z][A-Z_0-9]+)\.lock\(\)", files[f][a:b]): yield a + m.start(), (m.group(1) or module(f), m.group(2))
    under = collections.defaultdict(set)
    for m, n, a, b, f in fns: under[(m, n)].update(k for _, k in waits(f, a, b))
    grew = True
    while grew:
        grew = False
        for k, v in graph.items():
            new = set().union(*(under[c] for c in v)) - under[k]
            if new: under[k] |= new; grew = True
    line = lambda f, i: files[f].count("\n", 0, i) + 1
    locks, found, pairs = 0, set(), {}
    for f, s in files.items():
        for m in re.finditer(r"\b([A-Z][A-Z_0-9]+)\.(?:try_)?lock\(\)", s):
            if (module(f), m.group(1)) in first: continue
            locks += 1
            start = max(s.rfind(c, 0, m.start()) for c in ";{}") + 1
            spans, name = held(s, start, m.end()), f"{module(f)}::{m.group(1)}"
            called = [c for a, b in spans for c in calls(f, a, b)]
            inner = [(at, k, "") for a, b in spans for at, k in waits(f, a, b)]
            # (`drop(x)` is the language's, whatever has a `fn drop` in that file.)
            inner += [(at, k, f" in {c[0]}::{c[1]}") for at, c in called if c[1] != "drop" for k in under[c]]
            for at, k, how in inner:
                k = "::".join(k)
                if k != "proc::SCHED": pairs.setdefault((name, k), f"{src}/{f}.rs:{line(f, at)}: {k} is waited for{how}; {name} is held since line {line(f, m.start())}")
            for at, c in called:
                if c in takes: found.add(f"{src}/{f}.rs:{line(f, at)}: {c[0]}::{c[1]} takes SCHED; {m.group(1)} is held since line {line(f, m.start())}")
    for (a, b), where in pairs.items():
        if b not in UNDER.get(a, []): found.add(where)
    # What `UNDER` allows, and what it does not, must not lead back to where it began.
    then = collections.defaultdict(set)
    for a, b in list(pairs) + [(a, b) for a, v in UNDER.items() for b in v]: then[a].add(b)
    for a in sorted(then):
        seen, todo = set(), [a]
        while todo:
            for b in then[todo.pop()] - seen: seen.add(b); todo.append(b)
        if a in seen: found.add(f"{src}: {a} is waited for while locks are held that are taken under it: a circle")
    for a, v in UNDER.items():
        for b in v:
            if (a, b) not in pairs: found.add(f"scripts/lock-check.py: {b} is never taken under {a} any more: take it off the list")
    return locks, len(takes), sorted(found)

if __name__ == "__main__":
    os.chdir(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    locks, takes, found = check(sys.argv[1] if len(sys.argv) > 1 else "kernel/src")
    for l in found: print(l)
    print(f"lock-check: {locks} uses of leaf locks, {takes} functions that take SCHED; {len(found)} finding(s)")
    sys.exit(bool(found) or not locks or not takes)
