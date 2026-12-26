"""The test harness's web server: serve.py <port> <certificate> <key> <folder> [old]. It speaks TLS 1.3 only; an "old" one 1.2 only."""
import functools, http.server, ssl, sys

port, cert, key, folder = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
if sys.argv[5:] == ["old"]:
    ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_2
    # Without the extended master secret (RFC 7627), as they were made then: SSL_OP_NO_EXTENDED_MASTER_SECRET.
    ctx.options |= 1
else: ctx.minimum_version = ssl.TLSVersion.TLSv1_3
ctx.load_cert_chain(cert, key)
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=folder)
srv = http.server.ThreadingHTTPServer(("0.0.0.0", port), handler)
srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
