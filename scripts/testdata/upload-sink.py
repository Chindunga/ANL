"""TCP sink for `nettest upload` (QEMU tests): the guest sends `UPLOAD <n>\\n` and n bytes of a fixed pattern;
the sink answers `got <k> whole` when every byte matched, or `got <k> bad at <i>`, then closes.
After `UPLOAD end\\n` the bytes go on until the guest finishes sending (a half-close)."""
import socket, sys, threading, time

def pattern(i): return ((i * 7) ^ (i >> 8)) & 0xFF
# It repeats every 64 KiB: whole pieces are compared, so that the sink does not hold up the sender.
WANT = bytes(pattern(i) for i in range(65536)) * 2

def serve(c):
    with c:
        c.settimeout(90)
        buf = b""
        while b"\n" not in buf:
            d = c.recv(4096)
            if not d: return
            buf += d
        head, rest = buf.split(b"\n", 1)
        try: n = None if head.split()[1] == b"end" else int(head.split()[1])
        except Exception: return c.sendall(b"bad header\n")
        got, bad, t0 = 0, None, time.time()
        data = rest
        while True:
            want = WANT[got % 65536:][:len(data)]
            if bad is None and data != want: bad = got + next(j for j, (b, w) in enumerate(zip(data, want)) if b != w)
            got += len(data)
            if n is not None and got >= n: break
            data = c.recv(65536)
            if not data: break
        ms = int((time.time() - t0) * 1000)
        c.sendall((f"got {got} in {ms} ms whole" if bad is None and n in (None, got) else f"got {got} bad at {bad}").encode() + b"\n")

s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("0.0.0.0", int(sys.argv[1]) if len(sys.argv) > 1 else 7778)); s.listen(4)
while True:
    c, _ = s.accept()
    threading.Thread(target=serve, args=(c,), daemon=True).start()
