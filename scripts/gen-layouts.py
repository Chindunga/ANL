#!/usr/bin/env python3
"""Makes the keyboard layouts (intl/src/keytables.rs) from the X11 keyboard data (package xkb-data), and what dead keys give.

    python3 scripts/gen-layouts.py [--include <xkb folder>] [--tool <xkbcli-compile-keymap>] [--lib <libxkbcommon.so.0>] [--check]

The tool is in the package libxkbcommon-tools. Characters that our fonts do not have are left out.
"""
import argparse, ctypes, re, subprocess, sys, unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "intl/src/keytables.rs"
# id, its name in Rust, what X11 calls it, its name in its own language, in English
LAYOUTS = [
    ("us", "Us", "us", "English (US)", "English (US)"),
    ("gb", "Gb", "gb", "English (UK)", "English (UK)"),
    ("de", "De", "de", "Deutsch", "German"),
    ("fr", "Fr", "fr(azerty)", "Français", "French"),
    ("dvorak", "Dvorak", "us(dvorak)", "English (Dvorak)", "English (Dvorak)"),
    ("intl", "Intl", "us(intl)", "English (International)", "English (US, dead keys)"),
    ("es", "Es", "es", "Español", "Spanish"),
    ("latam", "Latam", "latam", "Español (Latinoamérica)", "Spanish (Latin America)"),
    ("it", "It", "it", "Italiano", "Italian"),
    ("pt", "Pt", "pt", "Português (Portugal)", "Portuguese (Portugal)"),
    ("br", "Br", "br", "Português (Brasil)", "Portuguese (Brazil)"),
    ("ch", "Ch", "ch", "Deutsch (Schweiz)", "German (Switzerland)"),
    ("ch-fr", "ChFr", "ch(fr)", "Français (Suisse)", "French (Switzerland)"),
    ("be", "Be", "be", "Belgique / België", "Belgian"),
    ("ca", "Ca", "ca", "Français (Canada)", "French (Canada)"),
    ("se", "Se", "se", "Svenska / Suomi", "Swedish, Finnish"),
    ("no", "No", "no", "Norsk", "Norwegian"),
    ("dk", "Dk", "dk", "Dansk", "Danish"),
    ("pl", "Pl", "pl", "Polski", "Polish"),
    ("cz", "Cz", "cz", "Čeština", "Czech"),
    ("hu", "Hu", "hu", "Magyar", "Hungarian"),
    ("tr", "Tr", "tr", "Türkçe", "Turkish"),
    ("gr", "Gr", "gr", "Ελληνικά", "Greek"),
    ("ru", "Ru", "ru", "Русский", "Russian"),
    ("ua", "Ua", "ua", "Українська", "Ukrainian"),
    ("ar", "Ar", "ara", "العربية", "Arabic"),
    ("he", "He", "il", "עברית", "Hebrew"),
]
# The keys in the order of the tables: the row of digits, the three rows of letters, and the key more that some keyboards have.
KEYS = (["TLDE"] + [f"AE{i:02}" for i in range(1, 13)] + [f"AD{i:02}" for i in range(1, 13)] + [f"AC{i:02}" for i in range(1, 12)]
        + ["BKSL", "LSGT"] + [f"AB{i:02}" for i in range(1, 12)])
DEAD = {"grave": 0x300, "acute": 0x301, "circumflex": 0x302, "tilde": 0x303, "macron": 0x304, "breve": 0x306, "abovedot": 0x307, "diaeresis": 0x308,
        "abovering": 0x30A, "doubleacute": 0x30B, "caron": 0x30C, "cedilla": 0x327, "ogonek": 0x328}
# What stands on the bar where the id is too long.
SIGNS = {"dvorak": "DV", "intl": "INT", "latam": "LAT", "ch-fr": "CHF"}
# Our own choice where X11's is another: the French key ` of the row of digits is ² on the keyboards themselves.
OWN = {("fr", "TLDE"): "²  "}


def main() -> int:
    a = argparse.ArgumentParser()
    a.add_argument("--include", default="/usr/share/X11/xkb")
    a.add_argument("--tool", default="/usr/libexec/xkbcommon/xkbcli-compile-keymap")
    a.add_argument("--lib", default="libxkbcommon.so.0")
    a.add_argument("--check", action="store_true")
    a = a.parse_args()
    lib = ctypes.CDLL(a.lib)
    lib.xkb_keysym_from_name.restype = lib.xkb_keysym_to_utf32.restype = ctypes.c_uint32
    from fontTools.ttLib import TTFont
    have = set()
    for f in ("Inter-Regular-sub", "Inter-Regular-more", "NotoSansArabic-sub", "NotoSansHebrew-sub"):
        have |= set(TTFont(ROOT / f"assets/fonts/{f}.ttf").getBestCmap())

    def char(name: str) -> str:
        """A key's sign, a dead key's mark, or a space for nothing."""
        if name.startswith("dead_"):
            return chr(DEAD[name[5:]]) if name[5:] in DEAD else " "
        c = lib.xkb_keysym_to_utf32(lib.xkb_keysym_from_name(name.encode(), 0))
        return chr(c) if c > 0x20 and c in have and unicodedata.category(chr(c))[0] not in "CZ" else " "

    out = ["//! Made by scripts/gen-layouts.py from the X11 keyboard data; not edited by hand.", "",
           "#[derive(Clone, Copy, Debug, PartialEq, Eq)]", f"pub enum Layout {{ {', '.join(l[1] for l in LAYOUTS)} }}", "",
           "/// A layout's id, what stands for it on the bar, its name in its own language and in English, and what each key (`layout::KEYS`) types: alone, with Shift, with AltGr.",
           "/// A space: nothing. A combining mark: a dead key.",
           "pub(crate) struct Table { pub id: &'static str, pub sign: &'static str, pub label: &'static str, pub english: &'static str, pub keys: [&'static str; 3] }", "",
           f"pub(crate) const TABLES: [Table; {len(LAYOUTS)}] = ["]
    for id_, _, x11, name, english in LAYOUTS:
        lay, _, var = x11.partition("(")
        t = subprocess.run([a.tool, "--include", a.include, "--layout", lay, "--variant", var.rstrip(")")], capture_output=True, text=True, check=True).stdout
        rows = ["", "", ""]
        for k in KEYS:
            m = re.search(rf"key <{k}>\s*\{{([^;]*)\}};", t)
            syms = re.search(r"(?:symbols\[(?:Group)?1\]=|^)\s*\[([^\]]*)\]", m[1].strip()) if m else None
            syms = [s.strip() for s in syms[1].split(",")] if syms else []
            got = "".join(char(s) for s in (syms + ["NoSymbol"] * 3)[:3])
            for i, c in enumerate(OWN.get((id_, k), got)):
                rows[i] += c
        text = [r.rstrip().replace("\\", "\\\\").replace('"', '\\"') for r in rows]
        text = ["".join(f"\\u{{{ord(c):X}}}" if unicodedata.combining(c) or 0x590 <= ord(c) < 0x700 or ord(c) >= 0xFB00 else c for c in r) for r in text]
        sign = SIGNS.get(id_, id_.upper())
        out += [f'    Table {{ id: "{id_}", sign: "{sign}", label: "{name}", english: "{english}", keys: [', *(f'        "{r}",' for r in text), "    ] },"]
    out += ["];", "", "/// What a dead key makes of a letter: the mark, the letters, and what they become.", "pub(crate) const COMPOSE: &[(char, &str, &str)] = &["]
    letters = [chr(c) for c in [*range(0x41, 0x5B), *range(0x61, 0x7B), *range(0x391, 0x3CA)] if chr(c).isalpha()]
    for mark in sorted(DEAD.values()):
        pairs = [(b, unicodedata.normalize("NFC", b + chr(mark))) for b in letters]
        pairs = [(b, n) for b, n in pairs if len(n) == 1 and ord(n) in have]
        out.append(f"    ('\\u{{{mark:X}}}', \"{''.join(b for b, _ in pairs)}\", \"{''.join(n for _, n in pairs)}\"),")
    out += ["];", ""]
    text = "\n".join(out)
    if a.check:
        same = OUT.read_text() == text
        print("gen-layouts: up to date" if same else "gen-layouts: intl/src/keytables.rs is not what this script makes")
        return 0 if same else 1
    OUT.write_text(text)
    return 0


sys.exit(main())
