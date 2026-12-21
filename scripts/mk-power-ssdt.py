#!/usr/bin/env python3
"""Writes a small ACPI SSDT that declares laptop power devices, for QEMU tests of acpid.

QEMU's q35 machine declares no battery, AC adapter, lid, fan or thermal zone. The test images pass this
table to QEMU with `-acpitable file=...`, and the firmware installs it next to the DSDT. acpid then finds
and evaluates these devices as it would on a laptop. The values are fixed (a battery at 75 % that is
discharging, a lid that is open, a thermal zone at 40.0 C), so the test can check the readings exactly.

iasl is not needed: the AML is assembled here from the opcodes in the ACPI specification (chapter 20).

Usage: mk-power-ssdt.py OUT.aml
       mk-power-ssdt.py --hot OUT.aml        (adds a thermal zone above its passive point)
       mk-power-ssdt.py --ec|--ec-poll OUT.aml   (host-test tables only)
"""
import struct
import sys


def pkg_length(body_len):
    """PkgLength for a body of `body_len` bytes (the encoding counts its own bytes)."""
    for n in (1, 2, 3, 4):
        total = body_len + n
        if n == 1 and total < 0x40:
            return bytes([total])
        if n > 1 and total < (1 << (4 + 8 * (n - 1))):
            first = ((n - 1) << 6) | (total & 0x0F)
            rest = [(total >> (4 + 8 * i)) & 0xFF for i in range(n - 1)]
            return bytes([first] + rest)
    raise ValueError("too long")


def name_seg(s):
    s = s.ljust(4, "_")
    assert len(s) == 4
    return s.encode()


def name_string(path):
    """A root path like \\_SB_ or a single NameSeg like BAT0."""
    if path.startswith("\\"):
        segs = [p for p in path[1:].split(".") if p]
        if not segs:
            return b"\\\x00"
        if len(segs) == 1:
            return b"\\" + name_seg(segs[0])
        if len(segs) == 2:
            return b"\\\x2E" + b"".join(name_seg(s) for s in segs)
        return b"\\\x2F" + bytes([len(segs)]) + b"".join(name_seg(s) for s in segs)
    return name_seg(path)


def integer(v):
    if v == 0:
        return b"\x00"
    if v == 1:
        return b"\x01"
    if v < 0x100:
        return b"\x0A" + bytes([v])
    if v < 0x10000:
        return b"\x0B" + struct.pack("<H", v)
    if v < 0x100000000:
        return b"\x0C" + struct.pack("<I", v)
    return b"\x0E" + struct.pack("<Q", v)


def string(s):
    return b"\x0D" + s.encode() + b"\x00"


def eisa_id(s):
    """EisaId("PNP0C0A") as the compressed 32-bit integer."""
    c = [ord(x) - 0x40 for x in s[:3]]
    v = (c[0] << 26) | (c[1] << 21) | (c[2] << 16) | int(s[3:], 16)
    return integer(struct.unpack("<I", struct.pack(">I", v))[0])


def package(*elems):
    body = bytes([len(elems)]) + b"".join(elems)
    return b"\x12" + pkg_length(len(body)) + body


def name(n, value):
    return b"\x08" + name_string(n) + value


def method(n, *terms, args=0):
    body = name_string(n) + bytes([args & 7]) + b"".join(terms)
    return b"\x14" + pkg_length(len(body)) + body


def ret(value):
    return b"\xA4" + value


def scope(path, *terms):
    body = name_string(path) + b"".join(terms)
    return b"\x10" + pkg_length(len(body)) + body


def device(n, *terms):
    body = name_string(n) + b"".join(terms)
    return b"\x5B\x82" + pkg_length(len(body)) + body


def thermal_zone(n, *terms):
    body = name_string(n) + b"".join(terms)
    return b"\x5B\x85" + pkg_length(len(body)) + body


def op_region(n, space, offset, length):
    return b"\x5B\x80" + name_string(n) + bytes([space]) + integer(offset) + integer(length)


def field(region, *fields, flags=0x01):
    """Field(region, ByteAcc) with named fields of (name, bits)."""
    body = name_string(region) + bytes([flags]) + b"".join(name_seg(n) + bytes([bits]) for n, bits in fields)  # bit widths under 64 fit one byte
    return b"\x5B\x81" + pkg_length(len(body)) + body


def while_(predicate, *terms):
    body = predicate + b"".join(terms)
    return b"\xA2" + pkg_length(len(body)) + body


def add(a, b, target=b"\x00"):
    """Add(a, b, target); arithmetic reads a field (Store and Return of a field name do not)."""
    return b"\x72" + a + b + target


LOCAL0 = b"\x60"
ONE = b"\x01"


def table(sig, oem_table, body, revision=2):
    length = 36 + len(body)
    hdr = bytearray(sig.encode() + struct.pack("<IBB", length, revision, 0) + b"AURORA" + oem_table.encode().ljust(8)[:8]
                    + struct.pack("<I", 1) + b"AURA" + struct.pack("<I", 1))
    data = hdr + body
    data[9] = (-sum(data)) & 0xFF
    return bytes(data)


def power_ssdt(hot=False):
    bat = device("BAT0",
                 name("_HID", eisa_id("PNP0C0A")),
                 name("_UID", integer(1)),
                 method("_STA", ret(integer(0x1F))),
                 # _BIF: unit mWh, design 48000, last full 45000, rechargeable, 11100 mV, warn 2400, low 1200,
                 # granularity 100/100, then model, serial, type and OEM strings (acpid prints none of them).
                 method("_BIF", ret(package(integer(0), integer(48000), integer(45000), integer(1), integer(11100),
                                            integer(2400), integer(1200), integer(100), integer(100),
                                            string("AURA-BAT"), string("0001"), string("LION"), string("Aurora")))),
                 # _BST: discharging (bit 0) in the acpi suite's image (`hot`), else charging (bit 1); 9000 mW,
                 # 33750 mWh left (75 % of last full), 11400 mV.
                 method("_BST", ret(package(integer(1 if hot else 2), integer(9000), integer(33750), integer(11400)))))
    # On battery only in the acpi suite's image: powerd's battery mode caps applications, which would skew the
    # scheduler and CPU checks of the other suites.
    ac = device("ADP0",
                name("_HID", string("ACPI0003")),
                method("_PSR", ret(integer(0 if hot else 1))))
    lid = device("LID0",
                 name("_HID", eisa_id("PNP0C0D")),
                 method("_LID", ret(integer(1))))
    fan = device("FAN0",
                 name("_HID", eisa_id("PNP0C0B")),
                 method("_STA", ret(integer(0x0F))))
    pwr = device("PWRB",
                 name("_HID", eisa_id("PNP0C0C")))
    tz = thermal_zone("TZ00",
                      method("_TMP", ret(integer(3132))),   # 40.0 C in tenths of a kelvin
                      method("_CRT", ret(integer(3732))),   # 100.0 C
                      method("_PSV", ret(integer(3582))))   # 85.0 C
    zones = tz
    if hot:
        # A second zone above its passive point (acpi suite only): acpid's thermal policy throttles applications.
        zones += thermal_zone("TZ01",
                              method("_TMP", ret(integer(3657))),   # 92.5 C
                              method("_CRT", ret(integer(3732))),   # 100.0 C
                              method("_PSV", ret(integer(3582))))   # 85.0 C
    body = scope("\\_SB_", bat, ac, lid, fan, pwr) + scope("\\_TZ_", zones)
    return table("SSDT", "POWERDEV", body)


def ec_ssdt(poll=False):
    """A battery whose _BST reads embedded-controller ports, as on most laptops (`poll`: in a loop that never
    ends). For host tests of the no-hardware rule; QEMU never gets this table."""
    bst = method("_BST", while_(ONE, add(b"ECV0", ONE, LOCAL0))) if poll else method("_BST", ret(add(b"ECV0", integer(0))))
    bat = device("BAT1",
                 name("_HID", eisa_id("PNP0C0A")),
                 op_region("ECOR", 1, 0x62, 2),
                 field("ECOR", ("ECV0", 8), ("ECV1", 8)),
                 method("_BIF", ret(package(integer(0), integer(48000), integer(45000), integer(1), integer(11100),
                                            integer(2400), integer(1200), integer(100), integer(100),
                                            string(""), string(""), string(""), string("")))),
                 bst)
    return table("SSDT", "ECBATT", scope("\\_SB_", bat))


if __name__ == "__main__":
    if len(sys.argv) != 2 and not (len(sys.argv) == 3 and sys.argv[1] in ("--ec", "--ec-poll", "--hot")):
        sys.exit(__doc__)
    if len(sys.argv) == 2 or sys.argv[1] == "--hot": data = power_ssdt(hot=len(sys.argv) == 3)
    else: data = ec_ssdt(poll=sys.argv[1] == "--ec-poll")
    with open(sys.argv[-1], "wb") as f:
        f.write(data)
