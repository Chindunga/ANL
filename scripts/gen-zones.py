#!/usr/bin/env python3
"""Writes intl/src/zones/table.rs and intl/src/zones/tests.txt from the system's copy of the IANA time zone database
(public domain): every zone of zone.tab with the rule that holds from now on (the POSIX rule at the end of its file).

    python3 scripts/gen-zones.py            writes both
    python3 scripts/gen-zones.py --check    fails if they differ from what it would write
"""
import datetime, pathlib, re, sys, zoneinfo

SRC = pathlib.Path("/usr/share/zoneinfo")
OUT = pathlib.Path(__file__).resolve().parent.parent / "intl/src/zones"
# Morocco moves its clocks around Ramadan, by dates no rule gives: the table has the time that holds for most of the year.
BY_DECREE = {"Africa/Casablanca", "Africa/El_Aaiun"}


def minutes(s, default=0):
    """`[+-]h[:mm]` as minutes."""
    if not s: return default
    m = re.fullmatch(r"([+-]?)(\d+)(?::(\d\d))?", s)
    return (-1 if m[1] == "-" else 1) * (int(m[2]) * 60 + int(m[3] or 0))


def rule(posix):
    """(standard, None) or (standard, (summer, start, end)); a change is (month, week, weekday from Sunday, minute)."""
    name = r"(?:<[^>]+>|[A-Za-z]+)"
    m = re.fullmatch(rf"{name}([+-]?[\d:]+)(?:{name}([+-]?[\d:]+)?,([^,]+),([^,]+))?", posix)
    if not m: raise SystemExit(f"cannot read the rule {posix}")
    std = -minutes(m[1])
    if not m[3]: return std, None
    def change(c):
        d, _, t = c.partition("/")
        mo, w, wd = map(int, re.fullmatch(r"M(\d+)\.(\d)\.(\d)", d).groups())
        return mo, w, wd, minutes(t, 120)
    return std, (-minutes(m[2]) if m[2] else std + 60, change(m[3]), change(m[4]))


def main():
    version = (SRC / "tzdata.zi").read_text().split("\n", 1)[0].removeprefix("# version ").strip()
    names = sorted(l.split("\t")[2].strip() for l in (SRC / "zone.tab").read_text().splitlines() if not l.startswith("#"))
    rules = {}
    for n in names: rules[n] = rule((SRC / n).read_bytes().rstrip(b"\n").rsplit(b"\n", 1)[1].decode())
    order = sorted(set(rules.values()), key=lambda r: (r[0], r[1] or ()))
    out = [f"// Written by scripts/gen-zones.py from the IANA time zone database {version} (public domain). Do not edit.",
           "use super::{Change, Summer, Zone};", "",
           f'/// The release of the database.', f'pub const VERSION: &str = "{version}";', "",
           f"pub(super) const RULES: [Zone; {len(order)}] = ["]
    change = lambda c: f"Change {{ month: {c[0]}, week: {c[1]}, weekday: {c[2]}, minute: {c[3]} }}"
    for std, s in order:
        out.append(f"    Zone {{ standard: {std}, summer: " + ("None" if s is None else f"Some(Summer {{ offset: {s[0]}, start: {change(s[1])}, end: {change(s[2])} }})") + " },")
    out += ["];", "", "/// The zones by name, and which of [`RULES`] each has.", f"pub(super) const NAMES: [(&str, u8); {len(names)}] = ["]
    out += [f'    ("{n}", {order.index(rules[n])}),' for n in names]
    out += ["];", ""]
    # What another implementation (Python's) says about each rule: the changes of some years, and moments between.
    tests = ["# Written by scripts/gen-zones.py: zone, seconds since 1970, minutes ahead of UTC (by Python's zoneinfo)."]
    seen = set()
    for n in names:
        if rules[n] in seen or n in BY_DECREE: continue
        seen.add(rules[n])
        z = zoneinfo.ZoneInfo(n)
        off = lambda t: int(datetime.datetime.fromtimestamp(t, z).utcoffset().total_seconds()) // 60
        a, b = (int(datetime.datetime(y, 1, 1, tzinfo=datetime.timezone.utc).timestamp()) for y in (2027, 2032))
        tests.append(f"{n} {a} {off(a)}")
        for t in range(a, b, 86400):
            lo, hi = t, t + 86400
            if off(lo) == off(hi): continue
            while hi - lo > 1:
                mid = (lo + hi) // 2
                if off(mid) == off(lo): lo = mid
                else: hi = mid
            tests += [f"{n} {lo} {off(lo)}", f"{n} {hi} {off(hi)}"]
    files = {OUT / "table.rs": "\n".join(out), OUT / "tests.txt": "\n".join(tests) + "\n"}
    if "--check" in sys.argv:
        bad = [p.name for p, t in files.items() if not p.exists() or p.read_text() != t]
        print(f"gen-zones: {', '.join(bad)} differ(s) from tzdata {version}" if bad else f"gen-zones: up to date with tzdata {version}")
        return bool(bad)
    OUT.mkdir(parents=True, exist_ok=True)
    for p, t in files.items(): p.write_text(t)
    print(f"gen-zones: {len(names)} zones, {len(order)} rules, tzdata {version}")
    return 0


sys.exit(main())
