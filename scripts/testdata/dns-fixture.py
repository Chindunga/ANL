"""The test harness's DNS server, on 127.0.0.1:5353 over UDP and TCP (the guest asks 10.0.2.2:5353).

- v6only.aurora.invalid has only an AAAA record (fec0::2); both.aurora.invalid has A 10.0.2.2 and AAAA fec0::2.
- big.aurora.invalid has 40 A records: over UDP the answer is cut (TC set, no records), over TCP it is whole
  (RFC 7766).
- peer.aurora.invalid is 10.0.2.2, the WireGuard peer of the `vpn` suite.
- aurora-test.invalid and bank.invalid are 10.0.2.2, the names in the test certificates (`updates` suite).
- flaky.aurora.invalid has A 10.0.2.2 with a TTL of 2 s, answered once; later questions for it get no answer,
  so the resolver must use its expired answer (RFC 8767).
Every other name is missing (NXDOMAIN).
"""
import socket, struct, threading

RECORDS = {
    ("v6only.aurora.invalid", 28): [bytes.fromhex("fec00000000000000000000000000002")],
    ("both.aurora.invalid", 28): [bytes.fromhex("fec00000000000000000000000000002")],
    ("both.aurora.invalid", 1): [bytes([10, 0, 2, 2])],
    ("big.aurora.invalid", 1): [bytes([10, 0, 2, 2])] + [bytes([10, 0, 3, i]) for i in range(1, 40)],
    ("flaky.aurora.invalid", 1): [bytes([10, 0, 2, 2])],
    ("peer.aurora.invalid", 1): [bytes([10, 0, 2, 2])],
    ("aurora-test.invalid", 1): [bytes([10, 0, 2, 2])],
    ("bank.invalid", 1): [bytes([10, 0, 2, 2])],
}
TTL = {"flaky.aurora.invalid": 2}
KNOWN = {name for name, _ in RECORDS}
answered_flaky = set()


def answer(q, tcp):
    """The response to query `q`, or None to stay silent."""
    try:
        at, labels = 12, []
        while q[at]:
            labels.append(q[at + 1:at + 1 + q[at]].decode().lower()); at += 1 + q[at]
        qtype, = struct.unpack(">H", q[at + 1:at + 3])
        question = q[12:at + 5]
    except Exception:
        return None
    name = ".".join(labels)
    if name == "flaky.aurora.invalid":
        if qtype in answered_flaky: return None
        answered_flaky.add(qtype)
    data = RECORDS.get((name, qtype), [])
    rcode = 0 if name in KNOWN else 3
    flags = 0x8180 | rcode
    if name == "big.aurora.invalid" and not tcp:
        flags |= 0x0200
        data = []
    head = q[:2] + struct.pack(">HHHHH", flags, 1, len(data), 0, 0)
    return head + question + b"".join(struct.pack(">HHHIH", 0xC00C, qtype, 1, TTL.get(name, 60), len(d)) + d for d in data)


def tcp_server():
    t = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    t.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    t.bind(("127.0.0.1", 5353)); t.listen(8)
    while True:
        c, _ = t.accept()
        try:
            c.settimeout(5)
            buf = b""
            while len(buf) < 2 or len(buf) < 2 + struct.unpack(">H", buf[:2])[0]:
                part = c.recv(4096)
                if not part: break
                buf += part
            if len(buf) >= 2:
                r = answer(buf[2:2 + struct.unpack(">H", buf[:2])[0]], True)
                if r: c.sendall(struct.pack(">H", len(r)) + r)
        except Exception:
            pass
        finally:
            c.close()


threading.Thread(target=tcp_server, daemon=True).start()
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", 5353))
while True:
    q, peer = s.recvfrom(512)
    r = answer(q, False)
    if r: s.sendto(r, peer)
