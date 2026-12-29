#!/usr/bin/env python3
"""A printer on USB for the `usb-print` test suite, behind QEMU's `aurora-usb-printer` (scripts/qemu-patches/0006), written
apart from the guest's `printproto` so the two check each other.

    usbprinter.py <socket> <folder> plain|ipp

  ipp     speaks IPP over what is a connection that is never closed: scripts/ippprinter.py's printers.
  plain   prints what it is sent. Each job is between two "universal exits" and begins with PJL, HP's words around a job.
          PCL is read as the PCL 5 Technical Reference has it, and what is on the pages is printed: the paper, the fineness,
          how many lines of ink there are, where the first is, how dark its two halves are (left and right, or top and bottom of what is taller); of other languages
          the size and SHA-256. A job that breaks off is said to have been cut.
Each job is saved as <folder>/job-<n>.bin, a page as job-<n>-<page>.pgm. One line is printed per job and per page.
"""
import hashlib, os, re, socket, sys, time

UEL = b"\x1b%-12345X"
# Eight dots, black or white.
EIGHT = [bytes(0 if b & 0x80 >> x else 255 for x in range(8)) for b in range(256)]
PAPERS = {26: ("A4", 2480, 3507), 2: ("Letter", 2550, 3300), 3: ("Legal", 2550, 4200), 25: ("A5", 1748, 2480)}


def unpacked(d):
    """Mode 2: TIFF PackBits."""
    out, i = bytearray(), 0
    while i < len(d):
        c = d[i]; i += 1
        if c < 128: out += d[i:i + c + 1]; i += c + 1
        elif c > 128: out += d[i:i + 1] * (257 - c); i += 1
    if i > len(d): raise ValueError("a row that ends early")
    return bytes(out)


def pages(d, save):
    out, i, page, on = [], 0, [], {"paper": None, "sides": 0, "dpi": 75, "mode": 0, "width": 0, "raster": False}
    if d[:2] != b"\x1bE" or d[-2:] != b"\x1bE": raise ValueError("no reset at the start and the end")
    while i < len(d):
        if d[i] == 0x0C:
            if on["raster"]: raise ValueError("a page that ends in the middle of its image")
            name, w, h = PAPERS[on["paper"]]
            if len(page) > h: raise ValueError(f"{len(page)} rows on {name}")
            edge = (w - on["width"]) // 2
            rows = [b"".join(EIGHT[b] for b in r)[:on["width"]] for r in page]
            rows = [(b"\xff" * edge + r).ljust(w, b"\xff")[:w] for r in rows] + [b"\xff" * w] * (h - len(rows))
            ink = [0 in r for r in rows]
            lines = sum(1 for y in range(h) if ink[y] and not any(ink[max(0, y - 3):y]))
            first = next((y for y in range(h) if ink[y]), -1)
            # Of the rows between the first and the last with ink, and the columns the same way.
            some = [r for r in rows if 0 in r]
            left = min((r.index(0) for r in some), default=0); right = max((r.rindex(0) for r in some), default=0) + 1
            # (A wide picture is turned to fill the paper: then it is the upper and the lower half.)
            half, down = (left + right) // 2, len(some) // 2
            parts = ((some[:down], left, right), (some[down:], left, right)) if len(some) > right - left else ((some, left, half), (some, half, right))
            dark = [round(100 * sum(r.count(0, a, b) for r in rs) / max(1, len(rs) * (b - a))) for rs, a, b in parts]
            sides = ["", ", both sides", ", both sides, short edge"][on["sides"]]
            out.append(f"{name} at {on['dpi']}{sides}, {lines} line(s), first at {first}, from {left} to {right}, dark {dark[0]} {dark[1]}")
            with open(f"{save}-{len(out)}.pgm", "wb") as f: f.write(b"P5\n%d %d\n255\n" % (w, h) + b"".join(rows))
            page, i = [], i + 1
            continue
        if d[i] != 0x1B: raise ValueError(f"{d[i]:#x} where a command should be, at {i} of {len(d)}")
        if d[i + 1:i + 2] == b"E": i += 2; continue
        m = re.compile(rb"\x1b([&*(])([a-z])(?:(-?\d*)([a-z]))*(-?\d*)([A-Z])").match(d, i)
        if not m: raise ValueError(f"a command that is wrong: {d[i:i + 12]!r}")
        group = (m[1] + m[2]).decode()
        words = re.findall(r"(-?\d*)([A-Za-z])", d[i + 3:m.end()].decode())
        i = m.end()
        for n, what in words:
            n, what = int(n or 0), group + what.upper()
            if what == "&lA": on["paper"] = n
            elif what == "&lS": on["sides"] = n
            elif what == "*tR": on["dpi"] = n
            elif what == "*rS": on["width"] = n
            elif what == "*rA": on["raster"] = True
            elif what == "*rB": on["raster"] = False
            elif what == "*bM": on["mode"] = n
            elif what == "*bY": page += [b""] * n
            elif what == "*bW":
                if not on["raster"] or on["mode"] != 2 or len(d) < i + n: raise ValueError("a row outside an image")
                row = unpacked(d[i:i + n]); i += n
                if len(row) * 8 >= on["width"] + 8: raise ValueError("a row wider than the image")
                page.append(row)
            elif what not in ("&lO", "&lE", "&lL", "*pX", "*pY", "*rF"): raise ValueError(f"a command that is not known here: {what}")
    if page: raise ValueError("rows after the last page")
    return out


def plain(s, folder):
    held, job = b"", 0
    while True:
        b = s.recv(65536)
        if not b: return
        held += b
        while True:
            start = held.find(UEL)
            if start < 0: break
            if start: print(f"usb: {start} bytes outside a job", flush=True); held = held[start:]
            end = held.find(UEL, len(UEL))
            if end < 0: break
            head, _, body = held[len(UEL):end].partition(b"@PJL ENTER LANGUAGE=")
            after = held[end + len(UEL):]
            if not head and not body: held = held[end:]; continue
            job += 1
            if after.startswith(b"@PJL"):
                print(f"usb: job {job} was cut after {end} bytes", flush=True); held = held[end:]; continue
            held = after
            language, _, body = body.partition(b"\r\n")
            said = " ".join(w.removeprefix("@PJL SET ").replace("@PJL", "").strip() for w in head.decode().split("\r\n")).split()
            with open(os.path.join(folder, f"job-{job}.bin"), "wb") as f: f.write(body)
            print(f"usb: job {job} in {language.decode()}, {len(body)} bytes, sha256 {hashlib.sha256(body).hexdigest()}, {' '.join(said) or 'nothing set'}", flush=True)
            if language != b"PCL": continue
            try:
                for k, p in enumerate(pages(body, os.path.join(folder, f"job-{job}"))): print(f"usb: job {job} page {k + 1}: {p}", flush=True)
                print(f"usb: job {job} is read", flush=True)
            except Exception as e: print(f"usb: job {job}: the pages cannot be read: {e}", flush=True)


if __name__ == "__main__":
    path, folder, kind = sys.argv[1:]
    os.makedirs(folder, exist_ok=True)
    for _ in range(600):
        s = socket.socket(socket.AF_UNIX)
        try: s.connect(path); break
        except OSError: time.sleep(0.1)
    print(f"usb: a {kind} printer at {path}", flush=True)
    if kind == "ipp":
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import ippprinter
        sys.argv = [sys.argv[0], "0", folder]
        ippprinter.Handler.STAYS = True
        ippprinter.Handler(s, ("usb", 0), None)
    else: plain(s, folder)
