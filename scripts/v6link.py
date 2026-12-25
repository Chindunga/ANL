"""An IPv6 router and DNS server on QEMU's link, for the `ipv6` suite: raw frames over a dgram netdev.

It answers router solicitations with an advertisement (prefix 2001:db8:1::/64, a DNS server in it), neighbour
solicitations for its addresses, pings, the first question about a temporary address ("taken"), and DNS questions on ports 53 and 5300. `queries` and `pings` hold where they
came from. With `flags` in its advertisements it is a DHCPv6 server too (RFC 8415): `leases` are the addresses it gives
out in turn, `dhcp` what it was asked, and the first address it gives is another machine's as well."""
import ipaddress, socket, struct, threading

MAC = bytes.fromhex("5254006666aa")
LINK = ipaddress.IPv6Address("fe80::66").packed
DNS = ipaddress.IPv6Address("2001:db8:1::53").packed
PREFIX = ipaddress.IPv6Address("2001:db8:1::").packed
# A second router, with a network of its own (`advertise(second=True)`), and a machine in it.
LINK2 = ipaddress.IPv6Address("fe80::67").packed
PREFIX2 = ipaddress.IPv6Address("2001:db8:5::").packed
HOST2 = ipaddress.IPv6Address("2001:db8:5::9").packed
# The DHCPv6 server: its name, the DNS server it gives out, and the network its addresses are in (behind the router).
SERVER = bytes.fromhex("000300015254006666aa")
DNS_DHCP = ipaddress.IPv6Address("2001:db8:9::53").packed
POOL = [ipaddress.IPv6Address(f"2001:db8:9::{i}").packed for i in ("100", "101", "102")]
NAMES = {(b"\x04host\x02v6\x04test\x00", 1): bytes([192, 0, 2, 7]), (b"\x04host\x02v6\x04test\x00", 28): ipaddress.IPv6Address("2001:db8:7::7").packed}


def checksum(src, dst, proto, body):
    data = src + dst + struct.pack(">II", len(body), proto) + body
    if len(data) % 2: data += b"\0"
    s = sum(struct.unpack(f">{len(data) // 2}H", data))
    while s >> 16: s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


class Link:
    def __init__(self, here, there):
        self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.s.bind(("127.0.0.1", here)); self.s.settimeout(0.5)
        self.there = ("127.0.0.1", there)
        self.dns_life, self.queries, self.pings, self.stop = 600, [], [], False
        # Addresses the machine asked about before using them; the first that is not made from its MAC is "taken".
        self.asked, self.taken = [], None
        # M (0x80) and O (0x40) in the advertisements; the address given now; (T1, T2, preferred, valid) seconds.
        self.flags, self.lease, self.times, self.dhcp = 0, 0, (10, 16, 60, 90), []
        # Another machine on the link (scripts/mdnspeer.py), which sees every frame.
        self.names = None
        self.t = threading.Thread(target=self.loop, daemon=True); self.t.start()

    def close(self):
        self.stop = True; self.t.join(); self.s.close()

    def send(self, mac, src, dst, proto, body, at, hop=255):
        """`body` with its checksum put at offset `at`."""
        body = bytearray(body); body[at:at + 2] = struct.pack(">H", checksum(src, dst, proto, bytes(body)) or 0xFFFF)
        f = mac + MAC + b"\x86\xdd" + struct.pack(">IHBB", 6 << 28, len(body), proto, hop) + src + dst + bytes(body)
        try: self.s.sendto(f, self.there)
        except OSError: pass

    def advertise(self, second=False, life=1800):
        b = struct.pack(">BBHBBHII", 134, 0, 0, 64, 0 if second else self.flags, life, 0, 0) + b"\x01\x01" + MAC
        b += struct.pack(">BBBBIII", 3, 4, 64, 0xC0, 86400, 14400, 0) + (PREFIX2 if second else PREFIX)
        if not second: b += struct.pack(">BBHI", 25, 3, 0, self.dns_life) + DNS
        self.send(bytes.fromhex("333300000001"), LINK2 if second else LINK, ipaddress.IPv6Address("ff02::1").packed, 58, b, 2)

    def loop(self):
        while not self.stop:
            try: f = self.s.recv(65535)
            except (socket.timeout, OSError): continue
            if self.names and len(f) > 42: self.names.frame(f)
            if len(f) < 62 or f[12:14] != b"\x86\xdd": continue
            mac, ip = f[6:12], f[14:]
            proto, src, dst, b = ip[6], ip[8:24], ip[24:40], ip[40:40 + struct.unpack(">H", ip[4:6])[0]]
            if proto == 58 and b[0] == 133: self.advertise()
            elif proto == 58 and b[0] == 135 and src == bytes(16):
                if b[8] == 0xFE: continue  # the firmware, before the system
                self.asked.append(str(ipaddress.IPv6Address(b[8:24])))
                if b[8:24] == POOL[0]:
                    self.send(bytes.fromhex("333300000001"), b[8:24], ipaddress.IPv6Address("ff02::1").packed, 58, struct.pack(">BBHI", 136, 0, 0, 0x20000000) + b[8:24], 2)
                if self.taken is None and b[19:21] != b"\xff\xfe":
                    self.taken = self.asked[-1]
                    self.send(bytes.fromhex("333300000001"), b[8:24], ipaddress.IPv6Address("ff02::1").packed, 58, struct.pack(">BBHI", 136, 0, 0, 0x20000000) + b[8:24], 2)
            elif proto == 58 and b[0] == 135 and b[8:24] in (LINK, DNS, LINK2, HOST2):
                self.send(mac, b[8:24], src, 58, struct.pack(">BBHI", 136, 0, 0, 0xE0000000) + b[8:24] + b"\x02\x01" + MAC, 2)
            elif proto == 58 and b[0] == 128 and dst in (LINK, DNS, HOST2):
                self.pings.append(str(ipaddress.IPv6Address(src)))
                self.send(mac, dst, src, 58, b"\x81\0\0\0" + b[4:], 2)
            elif proto == 17 and dst == DNS and len(b) > 24: self.dns(mac, src, b)
            elif proto == 17 and dst == ipaddress.IPv6Address("ff02::1:2").packed and b[:4] == struct.pack(">HH", 546, 547) and self.flags: self.dhcp6(mac, src, b[8:])

    def dhcp6(self, mac, src, m):
        opts, at = {}, 4
        while at < len(m):
            code, n = struct.unpack(">HH", m[at:at + 4]); opts[code] = m[at + 4:at + 4 + n]; at += 4 + n
        # 1 solicit, 3 request, 5 renew, 6 rebind, 9 decline, 11 information; and the address in it.
        ia = opts.get(3, b"")
        had = ia[16:32] if len(ia) >= 40 else b""
        self.dhcp.append((m[0], str(ipaddress.IPv6Address(had)) if had else "", str(ipaddress.IPv6Address(src))))
        if opts.get(2, SERVER) != SERVER: return
        opt = lambda c, d: struct.pack(">HH", c, len(d)) + d
        a = bytes([2 if m[0] == 1 else 7]) + m[1:4] + opt(1, opts[1]) + opt(2, SERVER)
        if m[0] == 9: self.lease += 1
        elif m[0] == 11: a += opt(23, DNS_DHCP)
        else:
            t1, t2, pref, valid = self.times
            a += opt(3, ia[:4] + struct.pack(">II", t1, t2) + opt(5, POOL[self.lease] + struct.pack(">II", pref, valid))) + opt(23, DNS_DHCP) + opt(7, b"\xff")
        self.send(mac, LINK, src, 17, struct.pack(">HHHH", 547, 546, 8 + len(a), 0) + a, 6)

    def dns(self, mac, src, b):
        sport, dport = struct.unpack(">HH", b[:4])
        q = b[8:]
        end = q.index(b"\0", 12) + 1
        kind = struct.unpack(">H", q[end:end + 2])[0]
        if dport not in (53, 5300): return
        self.queries.append((str(ipaddress.IPv6Address(src)), dport))
        data = NAMES.get((q[12:end].lower(), kind))
        a = q[:2] + struct.pack(">HHHHH", 0x8180 if data else 0x8183, 1, 1 if data else 0, 0, 0) + q[12:end + 4]
        if data: a += struct.pack(">HHHIH", 0xC00C, kind, 1, 60, len(data)) + data
        self.send(mac, DNS, src, 17, struct.pack(">HHHH", dport, sport, 8 + len(a), 0) + a, 6)
