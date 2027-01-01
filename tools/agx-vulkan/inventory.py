#!/usr/bin/env python3
"""Read-only Linux reference evidence; never open resourceN, ROM, or device nodes."""
import argparse
import json
import re
from pathlib import Path

VENDORS = {0x1002: "amd", 0x8086: "intel", 0x10DE: "nvidia", 0x1ED5: "mtt"}
BDF = re.compile(r"[0-9a-f]{4}:[0-9a-f]{2}:[01][0-9a-f]\.[0-7]")

def number(device, field, bits):
    try:
        n = int((device / field).read_text().strip(), 16)
        return n if 0 <= n < (1 << bits) else None
    except (OSError, UnicodeError, ValueError):
        return None

def link_name(device, field):
    try:
        return (device / field).readlink().name
    except OSError:
        return None

def resources(device):
    try:
        with (device / "resource").open() as stream:
            rows = [stream.readline(256) for _ in range(6)]
    except (OSError, UnicodeError):
        return None
    result = []
    for i, row in enumerate(rows):
        try:
            start, end, flags = (int(x, 16) for x in row.split())
            if not (0 <= start <= end < (1 << 64) and 0 <= flags < (1 << 64)):
                raise ValueError("invalid bounds")
        except ValueError:
            return None
        if flags:
            result.append(dict(bar=i, start=start, end=end, flags=flags,
                               bytes=end - start + 1 if start else None))
    return result

def inventory(root):
    found = []
    for device in sorted(root.iterdir()):
        if not BDF.fullmatch(device.name):
            continue
        cls = number(device, "class", 24)
        vendor = number(device, "vendor", 16)
        if cls is None or cls >> 16 != 3 or vendor not in VENDORS:
            continue
        did = number(device, "device", 16)
        rev = number(device, "revision", 8)
        sv = number(device, "subsystem_vendor", 16)
        sd = number(device, "subsystem_device", 16)
        bars = resources(device)
        driver = link_name(device, "driver")
        group = link_name(device, "iommu_group")
        # An unplugged/replaced function is not a stable snapshot.
        if did is None or did == 0xffff or any(number(device, field, bits) != value
            for field, bits, value in [("vendor", 16, vendor), ("device", 16, did), ("class", 24, cls)]):
            continue
        found.append(dict(bdf=device.name, vendor=VENDORS[vendor], vendor_id=vendor,
                          device_id=did, class_code=cls, revision=rev,
                          subsystem_vendor=sv, subsystem_device=sd, driver=driver,
                          iommu_group=group, bars=bars))
    return found

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--root", type=Path, default=Path("/sys/bus/pci/devices"))
    p.add_argument("--vendor", choices=["all", *VENDORS.values()], default="all")
    args = p.parse_args()
    try:
        devices = inventory(args.root)
    except OSError as e:
        p.exit(1, f"PCI inventory unavailable: {e}\n")
    devices = [d for d in devices if args.vendor == "all" or d["vendor"] == args.vendor]
    print(json.dumps({"schema": 1, "source": "linux-sysfs-read-only", "devices": devices},
                     indent=2, sort_keys=True))
    if not devices:
        p.exit(2, "No matching display GPU; no hardware evidence collected.\n")

if __name__ == "__main__":
    main()
