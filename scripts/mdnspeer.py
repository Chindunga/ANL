"""Another machine on QEMU's link that speaks multicast DNS (RFC 6762), for the `ipv6` suite: raw frames, written apart
from the guest's `netproto::mdns` so that the two check each other. It hangs on `v6link.Link` (`link.names = Peer(link)`).

It has the address 10.0.2.77 and answers for the names in `have`. `heard` holds what it was sent, each as (over, "ask" or
"say", to, name, kind, TTL or None, data), and `hostnames` the names in the guest's DHCP messages (option 12)."""
import ipaddress, socket, struct, time

MAC = bytes.fromhex("5254006666aa")
IP, GROUP, GROUP6 = "10.0.2.77", "224.0.0.251", ipaddress.IPv6Address("ff02::fb").packed
A, AAAA, NSEC, ANY = 1, 28, 47, 255
KINDS = {A: "A", AAAA: "AAAA", NSEC: "NSEC", ANY: "ANY"}


def enc(name): return b"".join(bytes([len(l)]) + l.encode() for l in name.split(".")) + b"\0"
def rr(name, kind, data, ttl=120, cls=0x8001): return enc(name) + struct.pack(">HHIH", kind, cls, ttl, len(data)) + data


def name_at(p, i):
    labels, after = [], None
    while p[i]:
        if p[i] >= 0xC0: after, i = after or i + 2, (p[i] & 0x3F) << 8 | p[i + 1]
        else: labels.append(p[i + 1:i + 1 + p[i]].decode()); i += 1 + p[i]
    return ".".join(labels), after or i + 1


def parse(p):
    """(id, is an answer, questions as (name, kind, class), records as (name, kind, class, ttl, data))."""
    qid, flags, *n = struct.unpack(">HHHHHH", p[:12])
    qs, rs, i = [], [], 12
    for _ in range(n[0]):
        name, i = name_at(p, i); qs.append((name,) + struct.unpack(">HH", p[i:i + 4])); i += 4
    for _ in range(sum(n[1:])):
        name, i = name_at(p, i)
        kind, cls, ttl, size = struct.unpack(">HHIH", p[i:i + 10]); i += 10
        rs.append((name, kind, cls, ttl, p[i:i + size])); i += size
    if i != len(p): raise ValueError("bytes left over")
    return qid, bool(flags & 0x8000), qs, rs


def csum(b):
    if len(b) % 2: b += b"\0"
    s = sum(struct.unpack(f">{len(b) // 2}H", b))
    while s >> 16: s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


class Peer:
    def __init__(self, link):
        self.link, self.have, self.heard, self.hostnames, self.bad, self.guest = link, {}, [], [], [], None

    def send(self, packet, to=GROUP, mac=bytes.fromhex("01005e0000fb"), sport=5353, dport=5353, src=IP):
        s, d = socket.inet_aton(src), socket.inet_aton(to)
        udp = struct.pack(">HHHH", sport, dport, 8 + len(packet), 0) + packet
        udp = udp[:6] + struct.pack(">H", csum(s + d + struct.pack(">HH", 17, len(udp)) + udp) or 0xFFFF) + udp[8:]
        ip = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(udp), 1, 0, 255, 17, 0) + s + d
        ip = ip[:10] + struct.pack(">H", csum(ip)) + ip[12:]
        try: self.link.s.sendto(mac + MAC + b"\x08\x00" + ip + udp, self.link.there)
        except OSError: pass

    def ask(self, name, kind=A, **kw): self.send(struct.pack(">HHHHHH", kw.pop("qid", 0), 0, 1, 0, 0, 0) + enc(name) + struct.pack(">HH", kind, 1), **kw)
    def say(self, name, ip=IP, ttl=120): self.send(struct.pack(">HHHHHH", 0, 0x8400, 0, 1, 0, 0) + rr(name, A, socket.inet_aton(ip), ttl))

    def frame(self, f):
        """An Ethernet frame from the guest that is no business of the router's."""
        ip = f[14:]
        if f[12:14] == b"\x08\x00" and ip[9] == 17:
            if csum(ip[:20]): self.bad.append("IPv4 header checksum")
            src, dst, u = ip[12:16], ip[16:20], ip[20:struct.unpack(">H", ip[2:4])[0]]
            pseudo, hop, over = src + dst + struct.pack(">HH", 17, len(u)), ip[8], "4"
            to = socket.inet_ntoa(dst)
        elif f[12:14] == b"\x86\xdd" and ip[6] == 17 and ip[24:40] == GROUP6:
            u = ip[40:40 + struct.unpack(">H", ip[4:6])[0]]
            pseudo, hop, over, to = ip[8:40] + struct.pack(">II", len(u), 17), ip[7], "6", GROUP
        else: return
        sport, dport, size, _ = struct.unpack(">HHHH", u[:8])
        if (sport, dport) == (68, 67):
            o, i = u[8 + 240:], 0
            while i < len(o) and o[i] != 255:
                if o[i] == 0: i += 1; continue
                if o[i] == 12: self.hostnames.append(o[i + 2:i + 2 + o[i + 1]].decode())
                i += 2 + o[i + 1]
            return
        if f[6:12] == MAC or to not in (GROUP, IP) or 5353 not in (sport, dport): return
        if size != len(u) or csum(pseudo + u) or hop != 255: self.bad.append(f"IPv{over} to {to}: length {size} of {len(u)}, hop limit {hop}")
        try: qid, answer, qs, rs = parse(u[8:])
        except Exception as e: self.bad.append(f"a packet that does not read: {e}"); return
        if over == "4": self.guest = (f[6:12], socket.inet_ntoa(src))
        for n, k, _ in [] if answer else qs: self.heard.append((over, "ask", to, n, KINDS.get(k, k), None, None))
        for n, k, _, ttl, d in rs if answer else []: self.heard.append((over, "say", to, n, KINDS.get(k, k), ttl, str(ipaddress.ip_address(d)) if k in (A, AAAA) else ""))
        if to == IP: self.heard[-1] += (qid, dport)
        if answer or over == "6": return
        for n, k, _ in qs:
            if n.lower() in self.have and k in (A, ANY):
                # Who asks from an ordinary port gets the answer there, with its id.
                a = struct.pack(">HHHHHH", 0 if sport == 5353 else qid, 0x8400, 0, 1, 0, 0) + rr(n, A, socket.inet_aton(self.have[n.lower()]))
                if sport == 5353: self.send(a)
                else: self.send(a, to=socket.inet_ntoa(src), mac=f[6:12], dport=sport)

    def wait(self, what, t=10):
        """The first packet heard that `what` is true of, or None after `t` seconds."""
        end = time.time() + t
        while time.time() < end:
            for h in list(self.heard):
                if what(h): return h
            time.sleep(0.1)
        return None
