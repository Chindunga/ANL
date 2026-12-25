#!/usr/bin/env python3
"""Compares acpid's AML interpreter with ACPICA's, the reference (Ubuntu package acpica-tools).

Compiles acpidev/testdata/ops.asl, evaluates its methods \\T001, \\T002 ... in `acpiexec`, and writes the table (ops.aml)
and the answers (ops.txt) that the host test `operators_answer_as_acpica_does` checks this interpreter against, so the
test itself needs no ACPICA. Prints where the two differ.

  python3 scripts/aml-compare.py
"""
import os, re, subprocess, sys, tempfile

D = "acpidev/testdata"

def split(t):
    out, depth, cur, quoted = [], 0, "", False
    for ch in t:
        if ch == '"': quoted = not quoted
        if not quoted:
            depth += (ch in "({[") - (ch in ")}]")
            if ch == "," and depth == 0: out.append(cur.strip()); cur = ""; continue
        cur += ch
    return out + ([cur.strip()] if cur.strip() else [])

def expand(l):
    """`Return (Package () { expressions })`: ASL packages take constants only, so each is stored on its own."""
    m = re.search(r"Return \(Package \((\d*)\) ?\{(.*)\}\)( \})", l)
    if not m: return l
    items = split(m[2])
    if all(re.fullmatch(r"\d+", x) for x in items): return l
    return l[:m.start()] + f"Local7 = Package ({len(items)}) {{}} " + " ".join(f"Local7 [{i}] = {x}" for i, x in enumerate(items)) + " Return (Local7)" + l[m.start(3):]

def value(lines):
    """One value from acpiexec's lines; takes the lines it used."""
    l = lines.pop(0).strip()
    if m := re.match(r"\[Integer\] = ([0-9A-F]+)", l): return m[1].lstrip("0") or "0"
    if m := re.match(r'\[String\] Length \w+ = (".*")', l): return m[1]
    if m := re.match(r"\[Buffer\] Length (\w+) =(.*)", l):
        n, rest, b = int(m[1], 16), [m[2]], []
        while lines and re.match(r"\s+[0-9A-F]{4}: ", lines[0]): rest.append(lines.pop(0))
        for r in rest:
            r = re.sub(r"^\s*[0-9A-F]+: ", "", r).split("//")[0]
            b += re.findall(r"\b[0-9A-F]{2}\b", r)
        return "<" + " ".join(b[:n]) + ">"
    if m := re.match(r"\[Package\] Contains (\d+) Elements", l): return "(" + ", ".join(value(lines) for _ in range(int(m[1]))) + ")"
    if "Null Object" in l: return "none"
    return "? " + l

def main():
    src = "".join(expand(l) for l in open(f"{D}/ops.asl"))
    names = [f"\\T{n}" for n in re.findall(r"Method \(T(\d+)", src)]
    with tempfile.TemporaryDirectory() as t:
        open(f"{t}/ops.asl", "w").write(src)
        r = subprocess.run(["iasl", "-oa", "-ve", "-p", f"{t}/ops", f"{t}/ops.asl"], capture_output=True, text=True)
        if r.returncode: sys.exit(r.stdout + r.stderr)
        aml = open(f"{t}/ops.aml", "rb").read()
        r = subprocess.run(["acpiexec", "-di", "ops.aml"], cwd=t, input="".join(f"evaluate {n}\n" for n in names) + "quit\n", capture_output=True, text=True)
    ref = {}
    for part in re.split(r"^- evaluate ", r.stdout, flags=re.M)[1:]:
        lines = [l for l in part.splitlines() if l.strip()]
        name = lines[0].strip()
        at = next((i for i, l in enumerate(lines) if "returned object" in l), None)
        ref[name] = value(lines[at + 1:]) if at is not None else "0" if "No object was returned" in part else "error"
    open(f"{D}/ops.aml", "wb").write(aml)
    open(f"{D}/ops.txt", "w").write("".join(f"{n} {ref.get(n, 'missing')}\n" for n in names))
    out = subprocess.run(["cargo", "run", "-q", "-p", "acpidev", "--example", "amlrun", "--", f"{D}/ops.aml", *names], capture_output=True, text=True)
    bad = 0
    for l in out.stdout.splitlines():
        n, v = l.split(" ", 1)
        v = "error" if v.startswith("error") else v
        if v != ref.get(n): bad += 1; print(f"{n}\n  acpica {ref.get(n)}\n  here   {l.split(' ', 1)[1]}")
    print(f"{len(names)} methods, {bad} different")
    return bad != 0

if __name__ == "__main__": sys.exit(main())
