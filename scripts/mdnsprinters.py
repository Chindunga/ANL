#!/usr/bin/env python3
"""Printers that announce themselves, for the `print` test suite: a multicast DNS responder (RFC 6762, 6763) on the
host, written apart from the guest's `printproto::mdns` so the two check each other. QEMU's user networking passes the
guest's question to the host's own multicast; the answer goes straight back to the port it came from.

    mdnsprinters.py <ipp port> <ipps port> [seconds]

  "Aurora Test Printer"  aurora-printer.local  /ipp/print   one answer holds everything, names compressed
  "Attic (2. floor)"     attic.local           /ipp/busy    says only its name; the rest must be asked for
  "Strongroom"           strongroom.local      /ipp/print   announced as _ipps, on the ipps port
  late.local                                                answers from the second question on
With each answer to a search go a forged one (another id) and one whose name points at itself; neither may show.
One line is printed per question.
"""
import socket, struct, sys, threading

GROUP, PORT = "224.0.0.251", 5353
A, PTR, TXT, SRV = 1, 12, 16, 33
SERVICE = ("_ipp", "_tcp", "local")
TLS = ("_ipps", "_tcp", "local")
STRONG = ("Strongroom",) + TLS
HOST = socket.inet_aton("10.0.2.2")
ipp, ipps = int(sys.argv[1]), int(sys.argv[2])
MAIN, ATTIC = ("Aurora Test Printer",) + SERVICE, ("Attic (2. floor)",) + SERVICE
late = 0


def enc(labels): return b"".join(bytes([len(l.encode())]) + l.encode() for l in labels) + b"\0"
def rr(name, kind, data, ttl=120, flush=True): return name + struct.pack(">HHIH", kind, 0x8001 if flush else 1, ttl, len(data)) + data
def txt(*kv): return b"".join(bytes([len(k)]) + k.encode() for k in kv)
def packet(qid, *records): return struct.pack(">HHHHHH", qid, 0x8400, 0, len(records), 0, 0) + b"".join(records)
def srv(host, port=ipp): return struct.pack(">HHH", 0, 0, port) + enc(host)


def questions(p):
    qid, flags, n = struct.unpack(">HHH", p[:6])
    if flags & 0x8000: return qid, []
    out, i = [], 12
    for _ in range(n):
        labels = []
        while p[i]:
            if p[i] >= 0xC0: raise ValueError("compressed question")
            labels.append(p[i + 1:i + 1 + p[i]].decode()); i += 1 + p[i]
        kind, cls = struct.unpack(">HH", p[i + 1:i + 5]); i += 5
        out.append((tuple(labels), kind, cls))
    return qid, out


def answers(qid, qs):
    global late
    out = []
    for name, kind, _ in qs:
        low = tuple(l.lower() for l in name)
        if (low, kind) == (SERVICE, PTR):
            inst = bytes([len(MAIN[0])]) + MAIN[0].encode() + b"\xc0\x0c"
            first = rr(enc(SERVICE), PTR, inst, 4500, False)
            at = struct.pack(">H", 0xC000 | 12 + len(first) - len(inst))
            out.append(packet(qid, first, rr(at, SRV, srv(("Aurora-Printer", "local"))),
                              rr(at, TXT, txt("txtvers=1", "rp=ipp/print", "ty=AuroraOS test printer", "pdl=text/plain,application/pdf")),
                              rr(enc(("aurora-printer", "local")), A, HOST)))
            out.append(packet(qid, rr(enc(SERVICE), PTR, enc(ATTIC), 4500, False)))
            forged = ("Forged Printer",) + SERVICE
            out.append(packet(qid ^ 1, rr(enc(SERVICE), PTR, enc(forged)), rr(enc(forged), SRV, srv(("forged", "local"))), rr(enc(forged), TXT, txt("rp=x"))))
            out.append(packet(qid, rr(b"\xc0\x0c", PTR, b"\xc0\x0c")))
        elif (low, kind) == (TLS, PTR):
            out.append(packet(qid, rr(enc(TLS), PTR, enc(STRONG), 4500, False), rr(enc(STRONG), SRV, srv(("strongroom", "local"), ipps)),
                              rr(enc(STRONG), TXT, txt("rp=ipp/print", "ty=AuroraOS test printer", "TLS=1.3")), rr(enc(("strongroom", "local")), A, HOST)))
        elif (name, kind) == (ATTIC, SRV): out.append(packet(qid, rr(enc(ATTIC), SRV, srv(("attic", "local")))))
        elif (name, kind) == (ATTIC, TXT): out.append(packet(qid, rr(enc(ATTIC), TXT, txt("rp=ipp/busy"))))
        elif kind == A and low in (("attic", "local"), ("aurora-printer", "local"), ("strongroom", "local")): out.append(packet(qid, rr(enc(name), A, HOST)))
        elif kind == A and low == ("late", "local"):
            late += 1
            if late > 1: out.append(packet(qid, rr(enc(name), A, HOST)))
    return out


s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
# Bound to the group's address: the harness's DNS server has the same port on 127.0.0.1.
s.bind((GROUP, PORT))
s.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, struct.pack("4s4s", socket.inet_aton(GROUP), b"\0" * 4))
back = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
back.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
name = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); name.connect((GROUP, PORT)); own = name.getsockname()[0]; name.close()
back.bind((own, PORT))
if len(sys.argv) > 3:
    end = threading.Timer(float(sys.argv[3]), lambda: __import__("os")._exit(0)); end.daemon = True; end.start()
print("mdns: answering", flush=True)
while True:
    p, who = s.recvfrom(9000)
    if who[1] == PORT: continue
    try: qid, qs = questions(p)
    except Exception as e: print(f"mdns: a question that does not read: {e}", flush=True); continue
    if not qs: continue
    print("mdns: asked " + ", ".join(f"{'.'.join(n)} {({A: 'A', PTR: 'PTR', TXT: 'TXT', SRV: 'SRV'}).get(k, k)}" for n, k, _ in qs), flush=True)
    for a in answers(qid, qs): back.sendto(a, who)
