"""The test harness's DNS server for IPv6 lookups, on 127.0.0.1:5353 (the guest asks 10.0.2.2:5353).

v6only.aurora.invalid has only an AAAA record (fec0::2), both.aurora.invalid has A 10.0.2.2 and AAAA fec0::2;
every other name is missing (NXDOMAIN).
"""
import socket, struct

RECORDS = {
    ("v6only.aurora.invalid", 28): bytes.fromhex("fec00000000000000000000000000002"),
    ("both.aurora.invalid", 28): bytes.fromhex("fec00000000000000000000000000002"),
    ("both.aurora.invalid", 1): bytes([10, 0, 2, 2]),
}
KNOWN = {name for name, _ in RECORDS}

s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", 5353))
while True:
    q, peer = s.recvfrom(512)
    try:
        at, labels = 12, []
        while q[at]:
            labels.append(q[at + 1:at + 1 + q[at]].decode().lower()); at += 1 + q[at]
        qtype, = struct.unpack(">H", q[at + 1:at + 3])
        question = q[12:at + 5]
    except Exception:
        continue
    name = ".".join(labels)
    data = RECORDS.get((name, qtype))
    rcode = 0 if name in KNOWN else 3
    head = q[:2] + struct.pack(">HHHHH", 0x8180 | rcode, 1, 1 if data else 0, 0, 0)
    answer = struct.pack(">HHHIH", 0xC00C, qtype, 1, 60, len(data)) + data if data else b""
    s.sendto(head + question + answer, peer)
