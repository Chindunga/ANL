#!/usr/bin/env python3
"""A network printer for the `print` test suite: IPP/1.1 over HTTP (RFC 8010, 8011), written apart from the
guest's `printproto` so the two check each other.

    ippprinter.py <port> <folder> [seconds] [<certificate> <key> [old]]

With a certificate it is an ipps:// printer: TLS from the first byte (RFC 7472), 1.3 only, or 1.2 only if it is "old".

Printers, by path:
  /ipp/print   "Aurora Test Printer": takes text/plain, application/pdf and application/octet-stream; prints up to 99
               copies, on both sides (turned on the long edge only), in colour or not, some of the pages, on A4 and Letter.
               What else is asked of it is left out, and its answer says so (successful-ok-ignored-or-substituted-attributes).
  /ipp/busy    "Busy Printer": answers server-error-busy to its first two Print-Job requests, then prints.
  /ipp/picky   "PDF Only Printer": takes application/pdf only (client-error-document-format-not-supported).
  /ipp/pages   "Driverless Printer": takes application/pdf, image/jpeg and image/pwg-raster, one copy of whole documents, on
               both sides, with 600 or 300 dots per inch; its backs have to be turned round. The pages are read as PWG 5102.4
               says, and what is on them is printed: the size, how the page is turned, how many lines of ink it has, and of a
               coloured one what is in the middle a quarter and three quarters down.
  /ipp/plain   "Pages Only Printer": the same, but takes nothing except image/pwg-raster.
  /ipp/air     "AirPrint Printer": the same with image/urf, Apple's raster, whose abilities are told in `urf-supported`.
Each document printed is saved as <folder>/job-<n>.bin. One line is printed per request: the operation, the
path, the attributes that matter, and for a print the size and SHA-256 of the document (never its text), then what was
chosen for the job.
"""
import hashlib, os, ssl, struct, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PRINTERS = {
    "/ipp/print": ("Aurora Test Printer", ["text/plain", "application/pdf", "application/octet-stream"]),
    "/ipp/busy": ("Busy Printer", ["text/plain", "application/octet-stream"]),
    "/ipp/picky": ("PDF Only Printer", ["application/pdf"]),
    "/ipp/pages": ("Driverless Printer", ["application/pdf", "image/jpeg", "image/pwg-raster"]),
    "/ipp/plain": ("Pages Only Printer", ["image/pwg-raster"]),
    "/ipp/air": ("AirPrint Printer", ["image/urf"]),
}
KNOWN = {"/ipp/print": ("copies", "sides", "print-color-mode", "media", "page-ranges"), "/ipp/pages": ("sides", "print-color-mode", "media")}
SIDES = {"/ipp/pages": ["one-sided", "two-sided-long-edge", "two-sided-short-edge"]}
for d in (KNOWN, SIDES): d["/ipp/plain"] = d["/ipp/air"] = d["/ipp/pages"]
CAN = {"sides": ["one-sided", "two-sided-long-edge"], "print-color-mode": ["auto", "color", "monochrome"], "media": ["iso_a4_210x297mm", "na_letter_8.5x11in"]}
lock = threading.Lock()
state = {"job": 100, "busy": 0}


def parse(b):
    """(version, op, request id, {name: [values]}, the names in the job's group, document)."""
    if len(b) < 9: raise ValueError("short")
    ver, op, rid = (b[0], b[1]), struct.unpack(">H", b[2:4])[0], struct.unpack(">I", b[4:8])[0]
    i, attrs, last, group, chosen = 8, {}, None, None, []
    while True:
        tag = b[i]; i += 1
        if tag == 0x03: break
        if tag < 0x10: group = tag; continue
        nl = struct.unpack(">H", b[i:i + 2])[0]; name = b[i + 2:i + 2 + nl].decode(); i += 2 + nl
        vl = struct.unpack(">H", b[i:i + 2])[0]; raw = b[i + 2:i + 2 + vl]; i += 2 + vl
        if len(raw) != vl: raise ValueError("cut")
        v = struct.unpack(">i", raw)[0] if tag in (0x21, 0x23) else "%d-%d" % struct.unpack(">ii", raw) if tag == 0x33 else raw.decode("utf-8", "replace")
        if nl:
            attrs[name] = [v]; last = name
            if group == 0x02: chosen.append(name)
        elif last: attrs[last].append(v)
        else: raise ValueError("value before any attribute")
    return ver, op, rid, attrs, chosen, b[i:]


def attr(tag, name, *values):
    out = b""
    for k, v in enumerate(values):
        raw = struct.pack(">i", v) if tag in (0x21, 0x23) else bytes([v]) if tag == 0x22 else struct.pack(">ii", *v) if tag == 0x33 \
            else struct.pack(">iib", *v, 3) if tag == 0x32 else v.encode()
        n = name.encode() if k == 0 else b""
        out += bytes([tag]) + struct.pack(">H", len(n)) + n + struct.pack(">H", len(raw)) + raw
    return out


def answer(status, rid, groups):
    out = b"\x01\x01" + struct.pack(">HI", status, rid) + b"\x01" + attr(0x47, "attributes-charset", "utf-8") + attr(0x48, "attributes-natural-language", "en")
    for tag, body in groups: out += bytes([tag]) + body
    return out + b"\x03"


def pages(doc, save):
    """What is on each page of a PWG or Apple raster file, in words. Each page is saved as <save>-<n>.pgm."""
    apple = doc[:8] == b"UNIRAST\0"
    if not apple and doc[:4] != b"RaS2": raise ValueError("no raster")
    i, out = 12 if apple else 4, []
    while i < len(doc):
        size = 32 if apple else 1796
        h = doc[i:i + size]; i += size
        if len(h) != size: raise ValueError("a header that ends early")
        u = lambda at: struct.unpack(">I", h[at:at + 4])[0]
        if apple:
            # (Nothing says how a page is turned, nor its paper: that is in the job's attributes, and in its size.)
            w, height, bits, per_line, dpi, total = u(12), u(16), h[0], u(12) * h[0] // 8, u(20), struct.unpack(">I", doc[8:12])[0]
            if (h[0], h[1]) not in ((8, 0), (24, 1)) or h[2] not in (1, 2, 3) or any(h[5:12]) or any(h[24:]): raise ValueError("a header that is wrong")
            on, both, short, turned = "Apple raster", h[2] > 1, h[2] == 2, (False, False)
        else:
            w, height, bits, per_line, space, dpi, total = u(372), u(376), u(388), u(392), u(400), u(276), u(452)
            if h[:10] != b"PwgRaster\0" or (bits, space) not in ((8, 18), (24, 19)) or per_line != w * bits // 8 or u(384) != 8: raise ValueError("a header that is wrong")
            on, both, short, turned = h[1732:1796].split(bytes(1))[0].decode(), u(272), u(368), (u(456) == 0xFFFFFFFF, u(460) == 0xFFFFFFFF)
        px, rows, marks = bits // 8, [], []
        while len(rows) < height:
            again = doc[i] + 1; i += 1
            row = bytearray()
            while len(row) < per_line:
                c = doc[i]; i += 1
                if c == 128: raise ValueError("a count of 128")
                if c < 128: row += doc[i:i + px] * (c + 1); i += px
                else: k = (257 - c) * px; row += doc[i:i + k]; i += k
            if len(row) != per_line: raise ValueError("a row that is too long")
            rows += [bytes(row[px // 2::px])] * again
            if px == 3 and len(rows) > height // 4 and len(marks) == 0 or px == 3 and len(rows) > height * 3 // 4 and len(marks) == 1: marks.append(bytes(row[w // 2 * 3:w // 2 * 3 + 3]).hex())
        if len(rows) != height: raise ValueError("rows past the end of the page")
        across, along = turned
        # The way it is seen on paper.
        if along: rows.reverse()
        if across: rows = [r[::-1] for r in rows]
        ink = [min(r) < 128 for r in rows]
        lines = sum(1 for y in range(height) if ink[y] and not any(ink[max(0, y - 3):y]))
        out.append(f"{w}x{height} at {dpi} on {on}{', both sides' if both else ''}{', short edge' if short else ''}"
            f"{', turned' if across or along else ''}, {lines} line(s), first at {next((y for y in range(height) if ink[y]), -1)}{', colours ' + ' '.join(marks) if marks else ''}")
        with open(f"{save}-{len(out)}.pgm", "wb") as f: f.write(b"P5\n%d %d\n255\n" % (w, height) + b"".join(rows))
        if total == 0: raise ValueError("no number of pages")
    if len(out) != total: raise ValueError(f"{len(out)} pages, and {total} were said")
    return out


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    # Over USB (scripts/usbprinter.py) there is one connection, which stays.
    STAYS = False
    def log_message(self, *a): pass

    def send(self, body, code=200):
        self.send_response(code)
        self.send_header("Content-Type", "application/ipp")
        self.send_header("Content-Length", str(len(body)))
        if not self.STAYS: self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.headers.get("Transfer-Encoding") == "chunked":
            body = bytearray()
            while True:
                size = int(self.rfile.readline().strip(), 16)
                body += self.rfile.read(size)
                if self.rfile.readline() != b"\r\n": print("ipp: a chunk that ends wrong", flush=True); return self.send(b"", 400)
                if size == 0: break
            body = bytes(body)
        else: body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.STAYS and (self.headers.get("Host") != "localhost" or self.headers.get("Connection")): print(f"ipp: a head that is wrong over USB: {dict(self.headers)}", flush=True)
        printer = PRINTERS.get(self.path)
        if self.headers.get("Content-Type") != "application/ipp" or printer is None:
            print(f"ipp: refused {self.path}: content type {self.headers.get('Content-Type')!r}", flush=True)
            return self.send(b"", 404)
        try: ver, op, rid, attrs, chosen, doc = parse(body)
        except Exception as e:
            print(f"ipp: bad request on {self.path}: {e}", flush=True)
            return self.send(answer(0x0400, 0, []))
        uri = (attrs.get("printer-uri") or [""])[0]
        name, formats = printer
        if op == 0x000B:
            print(f"ipp: Get-Printer-Attributes {self.path} uri={uri} asked={','.join(attrs.get('requested-attributes', []))}", flush=True)
            g = attr(0x42, "printer-name", name) + attr(0x23, "printer-state", 3) + attr(0x44, "printer-state-reasons", "none") \
                + attr(0x22, "printer-is-accepting-jobs", 1) + attr(0x49, "document-format-supported", *formats) + attr(0x41, "printer-make-and-model", "AuroraOS test printer")
            if self.path == "/ipp/print":
                g += attr(0x33, "copies-supported", (1, 99)) + attr(0x44, "sides-supported", *CAN["sides"]) + attr(0x44, "sides-default", "one-sided") \
                    + attr(0x44, "print-color-mode-supported", *CAN["print-color-mode"]) + attr(0x22, "page-ranges-supported", 1) \
                    + attr(0x44, "media-supported", "custom_max_216x356mm", *CAN["media"]) + attr(0x44, "media-default", "iso_a4_210x297mm") + attr(0x44, "media-ready", "iso_a4_210x297mm")
            if self.path in ("/ipp/pages", "/ipp/plain", "/ipp/air"):
                g += attr(0x33, "copies-supported", (1, 1)) + attr(0x44, "sides-supported", *SIDES[self.path]) + attr(0x44, "sides-default", "one-sided") \
                    + attr(0x22, "page-ranges-supported", 0) + attr(0x44, "media-supported", *CAN["media"]) + attr(0x44, "media-default", "iso_a4_210x297mm") \
                    + (attr(0x44, "urf-supported", "V1.4", "CP1", "W8", "SRGB24", "RS300-600", "DM1", "PQ4") if self.path == "/ipp/air" else b"")
                if self.path != "/ipp/air": g += attr(0x32, "pwg-raster-document-resolution-supported", (600, 600), (300, 300)) + attr(0x44, "pwg-raster-document-type-supported", "srgb_8", "sgray_8") \
                    + attr(0x44, "pwg-raster-document-sheet-back", "rotated")
            return self.send(answer(0x0000, rid, [(0x04, g)]))
        if op != 0x0002:
            print(f"ipp: operation {op:#06x} not supported on {self.path}", flush=True)
            return self.send(answer(0x0501, rid, []))
        fmt = (attrs.get("document-format") or ["application/octet-stream"])[0]
        job_name = (attrs.get("job-name") or [""])[0]
        user = (attrs.get("requesting-user-name") or [""])[0]
        head = f"ipp: Print-Job {self.path} uri={uri} user={user} job-name={job_name} format={fmt} version={ver[0]}.{ver[1]}"
        with lock:
            if self.path == "/ipp/busy" and state["busy"] < 2:
                state["busy"] += 1
                print(f"{head}: answered busy ({state['busy']} of 2)", flush=True)
                return self.send(answer(0x0507, rid, [(0x01, attr(0x41, "status-message", "busy"))]))
            if fmt not in formats:
                print(f"{head}: format not supported", flush=True)
                return self.send(answer(0x040A, rid, [(0x01, attr(0x41, "status-message", "document format not supported"))]))
            if self.path == "/ipp/busy": state["busy"] = 0
            state["job"] += 1
            job = state["job"]
        with open(os.path.join(sys.argv[2], f"job-{job}.bin"), "wb") as f: f.write(doc)
        # What this printer cannot do it leaves out, and says so.
        can = {**CAN, "sides": SIDES.get(self.path, CAN["sides"])}
        left = [n for n in chosen if (n in can and attrs[n][0] not in can[n]) or n not in KNOWN.get(self.path, ())]
        words = " ".join(f"{n}={','.join(map(str, attrs[n]))}" for n in chosen)
        print(f"{head}: job {job}, {len(doc)} bytes, sha256 {hashlib.sha256(doc).hexdigest()}, chosen {words or 'nothing'}{', without ' + ','.join(left) if left else ''}", flush=True)
        if fmt in ("image/pwg-raster", "image/urf"):
            try:
                for k, p in enumerate(pages(doc, os.path.join(sys.argv[2], f"job-{job}"))): print(f"ipp: job {job} page {k + 1}: {p}", flush=True)
            except Exception as e:
                print(f"ipp: job {job}: the pages cannot be read: {e}", flush=True)
                return self.send(answer(0x0411, rid, []))
        g = attr(0x21, "job-id", job) + attr(0x45, "job-uri", f"{uri}/{job}") + attr(0x23, "job-state", 3)
        self.send(answer(0x0001 if left else 0x0000, rid, ([(0x05, b"".join(attr(0x44, n, str(attrs[n][0])) for n in left))] if left else []) + [(0x02, g)]))


if __name__ == "__main__":
    os.makedirs(sys.argv[2], exist_ok=True)
    srv = ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler)
    if len(sys.argv) > 5:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        if sys.argv[6:] == ["old"]:
            ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_2
            # Without the extended master secret (RFC 7627), as they were made then: SSL_OP_NO_EXTENDED_MASTER_SECRET.
            ctx.options |= 1
        else: ctx.minimum_version = ssl.TLSVersion.TLSv1_3
        ctx.load_cert_chain(sys.argv[4], sys.argv[5])
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    if len(sys.argv) > 3: threading.Timer(float(sys.argv[3]), srv.shutdown).start()
    print(f"ipp: listening on 127.0.0.1:{sys.argv[1]}", flush=True)
    srv.serve_forever()
