"""A web server for the `updates` suite. It serves a folder as it is, or is wrong in the way `mode` says, and keeps what it
was asked."""
import http.server, os, re, ssl, threading, time

class Server:
    """`asked` has (path, headers) of every request. Modes: "good"; "cut" (the first answer for each package, delta or system
    ends in the middle); "front" (cut like that, and it cannot go on in the middle: it starts again); "bent" (one byte of every
    package and delta is another); "gone" (404 for all but the list); "busy" (503); "silent" (takes the question and says nothing);
    "moved" (sends the asker on to /moved/...); "loop" (sends it on for ever)."""

    def __init__(self, folder, cert=None):
        self.folder, self.mode, self.asked, self.cut = folder, "good", [], set()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            def log_message(self, *a): pass
            def do_GET(self):
                try: outer.answer(self)
                except (BrokenPipeError, ConnectionResetError): pass
                self.close_connection = True

        self.http = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.http.daemon_threads = True
        self.port = self.http.server_address[1]
        if cert:
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.minimum_version = ssl.TLSVersion.TLSv1_3
            ctx.load_cert_chain(cert + ".pem", cert + ".key")
            # The handshake is each connection's own business: one that breaks it off must not stop the rest.
            self.http.socket = ctx.wrap_socket(self.http.socket, server_side=True, do_handshake_on_connect=False)
        threading.Thread(target=self.http.serve_forever, daemon=True).start()

    def answer(self, r):
        self.asked.append((r.path, dict(r.headers.items())))
        mode, path = self.mode, r.path
        def head(code, length, *more):
            r.send_response(code)
            for k, v in [("Content-Length", str(length)), ("Connection", "close"), *more]: r.send_header(k, v)
            r.end_headers()
        if mode == "silent": time.sleep(120); return
        if mode == "busy": return head(503, 0)
        if mode == "loop": return head(302, 0, ("Location", path + "x"))
        if mode == "moved" and not path.startswith("/moved/"): return head(302, 0, ("Location", "/moved" + path))
        file = os.path.join(self.folder, path.removeprefix("/moved").lstrip("/"))
        program = file.endswith((".aap", ".aad", ".efi"))
        if not re.fullmatch(r"[\w./-]+", path) or ".." in path or not os.path.isfile(file) or (mode == "gone" and program): return head(404, 0)
        data = open(file, "rb").read()
        if mode == "bent" and program: data = data[:-30] + bytes([data[-30] ^ 1]) + data[-29:]
        start = 0
        m = re.fullmatch(r"bytes=(\d+)-", r.headers.get("Range", ""))
        if m and mode != "front": start = int(m.group(1))
        if start: head(206, len(data) - start, ("Content-Range", f"bytes {start}-{len(data) - 1}/{len(data)}"))
        else: head(200, len(data))
        body = data[start:]
        if mode in ("cut", "front") and program and path not in self.cut: self.cut.add(path); body = body[:len(body) // 2]
        r.wfile.write(body)

    def close(self): self.http.shutdown(); self.http.server_close()
