#!/usr/bin/env python3
"""A network printer for the `print` test suite: IPP/1.1 over HTTP (RFC 8010, 8011), written apart from the
guest's `printproto` so the two check each other.

    ippprinter.py <port> <folder> [seconds] [<certificate> <key>]

With a certificate it is an ipps:// printer: TLS 1.3 from the first byte (RFC 7472).

Printers, by path:
  /ipp/print   "Aurora Test Printer": takes text/plain, application/pdf and application/octet-stream; prints up to 99
               copies, on both sides (turned on the long edge only), in colour or not, some of the pages, on A4 and Letter.
               What else is asked of it is left out, and its answer says so (successful-ok-ignored-or-substituted-attributes).
  /ipp/busy    "Busy Printer": answers server-error-busy to its first two Print-Job requests, then prints.
  /ipp/picky   "PDF Only Printer": takes application/pdf only (client-error-document-format-not-supported).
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
}
KNOWN = ("copies", "sides", "print-color-mode", "media", "page-ranges")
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
        raw = struct.pack(">i", v) if tag in (0x21, 0x23) else bytes([v]) if tag == 0x22 else struct.pack(">ii", *v) if tag == 0x33 else v.encode()
        n = name.encode() if k == 0 else b""
        out += bytes([tag]) + struct.pack(">H", len(n)) + n + struct.pack(">H", len(raw)) + raw
    return out


def answer(status, rid, groups):
    out = b"\x01\x01" + struct.pack(">HI", status, rid) + b"\x01" + attr(0x47, "attributes-charset", "utf-8") + attr(0x48, "attributes-natural-language", "en")
    for tag, body in groups: out += bytes([tag]) + body
    return out + b"\x03"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass

    def send(self, body, code=200):
        self.send_response(code)
        self.send_header("Content-Type", "application/ipp")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(n)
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
            state["job"] += 1
            job = state["job"]
        with open(os.path.join(sys.argv[2], f"job-{job}.bin"), "wb") as f: f.write(doc)
        # What this printer cannot do it leaves out, and says so.
        left = [n for n in chosen if self.path != "/ipp/print" or (n in CAN and attrs[n][0] not in CAN[n]) or n not in KNOWN]
        words = " ".join(f"{n}={','.join(map(str, attrs[n]))}" for n in chosen)
        print(f"{head}: job {job}, {len(doc)} bytes, sha256 {hashlib.sha256(doc).hexdigest()}, chosen {words or 'nothing'}{', without ' + ','.join(left) if left else ''}", flush=True)
        g = attr(0x21, "job-id", job) + attr(0x45, "job-uri", f"{uri}/{job}") + attr(0x23, "job-state", 3)
        self.send(answer(0x0001 if left else 0x0000, rid, ([(0x05, b"".join(attr(0x44, n, str(attrs[n][0])) for n in left))] if left else []) + [(0x02, g)]))


if __name__ == "__main__":
    os.makedirs(sys.argv[2], exist_ok=True)
    srv = ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler)
    if len(sys.argv) > 5:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_3
        ctx.load_cert_chain(sys.argv[4], sys.argv[5])
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    if len(sys.argv) > 3: threading.Timer(float(sys.argv[3]), srv.shutdown).start()
    print(f"ipp: listening on 127.0.0.1:{sys.argv[1]}", flush=True)
    srv.serve_forever()
