#!/usr/bin/env python3
"""A Wi-Fi access point for AuroraOS tests, written apart from the guest's wifiproto crate.

It speaks to the guest's network adapter over a QEMU `dgram` netdev: each UDP datagram is one Ethernet frame. On
that wire, 802.11 frames travel in Ethernet frames of EtherType 0x88B5 after a 4-byte air header (version 1,
channel, signal in dBm, 0): see `abi/netipc.rs`.

Two networks beacon:
  * AuroraNet (WPA2-Personal, CCMP, channel 6): open-system authentication, association, the 4-way handshake as
    authenticator (PBKDF2 PMK, PRF-384 PTK, HMAC-SHA1 MIC, AES key wrap of the group key), then data protected
    with CCMP both ways: pairwise to the station, group (broadcast) with the GTK. Behind it a tiny network at
    10.42.0.1: ARP, a DHCP server (10.42.0.23/24), ICMP echo, and UDP echo on port 7.
  * AuroraCafe (open, channel 11, weaker): beacons and probe answers only.

Usage: wifiap.py <listen port> <guest port> <seconds> [passphrase]
Test passphrase only: never use it anywhere else. Logs to stdout, one line per event; keys are never printed.
"""
import hashlib, hmac, os, socket, struct, sys, time

from cryptography.hazmat.primitives.ciphers.aead import AESCCM
from cryptography.hazmat.primitives.keywrap import aes_key_wrap, aes_key_unwrap

ETH_AIR = 0x88B5
BCAST = b"\xff" * 6
OUI = b"\x00\x0f\xac"
RSN = struct.pack("<H", 1) + OUI + b"\x04" + struct.pack("<H", 1) + OUI + b"\x04" + struct.pack("<H", 1) + OUI + b"\x02" + b"\x00\x00"
NET = bytes([10, 42, 0, 1])
LEASE = bytes([10, 42, 0, 23])


def say(*a):
    print(time.strftime("%H:%M:%S"), "wifiap:", *a, flush=True)


def mac(b):
    return ":".join(f"{x:02x}" for x in b)


def prf(key, label, data, n):
    out, i = b"", 0
    while len(out) < n:
        out += hmac.new(key, label + b"\x00" + data + bytes([i]), hashlib.sha1).digest()
        i += 1
    return out[:n]


def ccmp_nonce(a2, pn):
    return b"\x00" + a2 + pn.to_bytes(6, "big")


def ccmp_aad(h):
    fc0 = h[0] & 0x8F
    fc1 = (h[1] & ~0x38 & 0xFF) | 0x40
    return bytes([fc0, fc1]) + h[4:22] + bytes([h[22] & 0x0F, 0])


def ccmp_seal(tk, keyid, pn, mpdu):
    h = bytearray(mpdu[:24]); h[1] |= 0x40
    p = pn.to_bytes(6, "little")
    hdr = bytes([p[0], p[1], 0, 0x20 | (keyid << 6), p[2], p[3], p[4], p[5]])
    ct = AESCCM(tk, tag_length=8).encrypt(ccmp_nonce(bytes(h[10:16]), pn), mpdu[24:], ccmp_aad(bytes(h)))
    return bytes(h) + hdr + ct


def ccmp_open(tk, mpdu):
    hdr = mpdu[24:32]
    if not hdr[3] & 0x20:
        return None, 0
    pn = int.from_bytes(bytes([hdr[0], hdr[1], hdr[4], hdr[5], hdr[6], hdr[7]]), "little")
    try:
        pt = AESCCM(tk, tag_length=8).decrypt(ccmp_nonce(mpdu[10:16], pn), mpdu[32:], ccmp_aad(mpdu[:24]))
    except Exception:
        return None, pn
    return pt, pn


def csum(b):
    if len(b) % 2: b += b"\x00"
    s = sum(struct.unpack(f"!{len(b)//2}H", b))
    while s >> 16: s = (s & 0xFFFF) + (s >> 16)
    return (~s) & 0xFFFF


def ipv4(src, dst, proto, payload):
    h = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + len(payload), 0, 0x4000, 64, proto, 0, src, dst)
    return h[:10] + struct.pack("!H", csum(h)) + h[12:] + payload


def udp(src, dst, sport, dport, data):
    u = struct.pack("!HHHH", sport, dport, 8 + len(data), 0) + data
    c = csum(src + dst + struct.pack("!BBH", 0, 17, len(u)) + u) or 0xFFFF
    return u[:6] + struct.pack("!H", c) + u[8:]


class Bss:
    def __init__(self, ssid, bssid, channel, signal, psk):
        self.ssid, self.bssid, self.channel, self.signal = ssid, bssid, channel, signal
        self.pmk = hashlib.pbkdf2_hmac("sha1", psk, ssid, 4096, 32) if psk else None
        self.seq = 0

    def hdr(self, subtype, da, flags=0, ty=0, a3=None):
        self.seq = (self.seq + 1) & 0xFFF
        return bytes([ty << 2 | subtype << 4, flags]) + b"\x00\x00" + da + self.bssid + (a3 or self.bssid) + struct.pack("<H", self.seq << 4)

    def beacon_body(self):
        cap = 0x0001 | (0x0010 if self.pmk else 0)
        b = struct.pack("<QHH", int(time.monotonic() * 1e6), 100, cap)
        b += bytes([0, len(self.ssid)]) + self.ssid + bytes([1, 4, 0x82, 0x84, 0x8B, 0x96, 3, 1, self.channel])
        if self.pmk: b += bytes([48, len(RSN)]) + RSN
        return b


class Ap:
    def __init__(self, port, guest, psk):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", port))
        self.sock.settimeout(0.02)
        self.guest = ("127.0.0.1", guest)
        self.net = Bss(b"AuroraNet", bytes.fromhex("02a0ce000001"), 6, -42, psk)
        self.cafe = Bss(b"AuroraCafe", bytes.fromhex("02a0ce000002"), 11, -67, None)
        self.gtk = os.urandom(16)
        self.reset()
        self.stats = {"data_in": 0, "data_out": 0, "bad_mic": 0, "replays": 0, "plain_refused": 0}

    def reset(self):
        self.sta, self.ptk, self.anonce, self.replay, self.installed = None, None, None, 0, False
        self.pn, self.gpn, self.rx_pn = 0, 0, -1

    # ------------------------------------------------------------------ the medium
    def air(self, bss, mpdu):
        f = BCAST + bss.bssid + struct.pack("!H", ETH_AIR) + bytes([1, bss.channel, bss.signal & 0xFF, 0]) + mpdu
        self.sock.sendto(f, self.guest)

    def beacons(self):
        for b in (self.net, self.cafe):
            self.air(b, b.hdr(8, BCAST) + b.beacon_body())

    # ------------------------------------------------------------------ data to the station
    def to_sta(self, da, sa, ethertype, payload):
        mpdu = self.net.hdr(0, da, flags=0x02, ty=2, a3=sa) + b"\xaa\xaa\x03\x00\x00\x00" + struct.pack("!H", ethertype) + payload
        if self.installed:
            if da[0] & 1:
                self.gpn += 1; mpdu = ccmp_seal(self.gtk, 1, self.gpn, mpdu)
            else:
                self.pn += 1; mpdu = ccmp_seal(self.ptk[32:48], 0, self.pn, mpdu)
            self.stats["data_out"] += 1
        self.air(self.net, mpdu)

    def eapol(self, info, replay, nonce, data=b"", mic=True):
        body = struct.pack("!BHHQ", 2, info, 16, replay) + nonce + b"\x00" * 16 + b"\x00" * 8 + b"\x00" * 8 + b"\x00" * 16 + struct.pack("!H", len(data)) + data
        frame = bytearray(struct.pack("!BBH", 2, 3, len(body)) + body)
        if mic:
            frame[81:97] = hmac.new(self.ptk[:16], bytes(frame), hashlib.sha1).digest()[:16]
        self.to_sta(self.sta, self.net.bssid, 0x888E, bytes(frame))

    # ------------------------------------------------------------------ frames from the station
    def heard(self, f):
        if len(f) < 18 + 24 or f[12:14] != struct.pack("!H", ETH_AIR) or f[14] != 1:
            return
        m = f[18:]
        ty, sub, flags = (m[0] >> 2) & 3, m[0] >> 4, m[1]
        a1, a2, a3 = m[4:10], m[10:16], m[16:22]
        body = m[24:]
        if ty == 0 and sub == 4:  # probe request
            ssid = b""
            if len(body) >= 2 and body[0] == 0: ssid = body[2:2 + body[1]]
            for b in (self.net, self.cafe):
                if ssid in (b"", b.ssid):
                    self.air(b, b.hdr(5, a2) + b.beacon_body())
            say(f"probe request from {mac(a2)}" + (f" for '{ssid.decode(errors='replace')}'" if ssid else " (any network)"))
            return
        if a1 != self.net.bssid:
            return
        if ty == 0 and sub == 11:  # authentication
            alg, n, st = struct.unpack("<HHH", body[:6])
            if alg == 0 and n == 1:
                self.reset(); self.sta = a2
                self.air(self.net, self.net.hdr(11, a2) + struct.pack("<HHH", 0, 2, 0))
                say(f"authenticated {mac(a2)} (open system)")
        elif ty == 0 and sub == 0 and a2 == self.sta:  # association request
            ies, rsn, i = body[4:], None, 0
            while i + 2 <= len(ies):
                if ies[i] == 48: rsn = ies[i + 2:i + 2 + ies[i + 1]]
                i += 2 + ies[i + 1]
            if rsn != RSN:
                self.air(self.net, self.net.hdr(1, a2) + struct.pack("<HHH", 0x11, 43, 0))
                say(f"association from {mac(a2)} refused: RSN element does not ask for WPA2-PSK with CCMP")
                return
            self.air(self.net, self.net.hdr(1, a2) + struct.pack("<HHH", 0x11, 0, 0xC001))
            say(f"associated {mac(a2)}, association id 1")
            self.anonce, self.replay = os.urandom(32), 1
            self.eapol(0x008A, self.replay, self.anonce, mic=False)
            say("handshake: message 1 sent")
        elif ty == 0 and sub in (10, 12) and a2 == self.sta:
            say(f"{'deauthentication' if sub == 12 else 'disassociation'} from {mac(a2)}, reason {struct.unpack('<H', body[:2])[0]}; "
                f"{self.stats['data_in']} data frame(s) in, {self.stats['data_out']} out")
            self.reset()
        elif ty == 2 and flags & 0x01 and a2 == self.sta:
            if flags & 0x40:
                if not self.installed: return
                pt, pn = ccmp_open(self.ptk[32:48], m)
                if pt is None: self.stats["bad_mic"] += 1; say("data frame failed its CCMP check"); return
                if pn <= self.rx_pn: self.stats["replays"] += 1; say("replayed data frame dropped"); return
                self.rx_pn = pn
                body = pt
            if body[:6] != b"\xaa\xaa\x03\x00\x00\x00": return
            et, payload = struct.unpack("!H", body[6:8])[0], body[8:]
            if et == 0x888E:
                self.handshake(payload)
            elif not flags & 0x40:
                self.stats["plain_refused"] += 1
                say("unprotected data frame refused")
            else:
                self.stats["data_in"] += 1
                self.network(a3, et, payload)

    def handshake(self, k):
        info, replay = struct.unpack("!H", k[5:7])[0], struct.unpack("!Q", k[9:17])[0]
        mic, dlen = k[81:97], struct.unpack("!H", k[97:99])[0]
        zeroed = k[:81] + b"\x00" * 16 + k[97:]
        if replay != self.replay: say("handshake: stale replay counter"); return
        if dlen:  # message 2
            snonce = k[17:49]
            a, b = sorted([self.net.bssid, self.sta]); n1, n2 = sorted([self.anonce, snonce])
            ptk = prf(self.net.pmk, b"Pairwise key expansion", a + b + n1 + n2, 48)
            if not hmac.compare_digest(hmac.new(ptk[:16], zeroed, hashlib.sha1).digest()[:16], mic):
                say("handshake: message 2 failed its MIC check (wrong passphrase); no message 3")
                return
            self.ptk = ptk
            kd = bytes([48, len(RSN)]) + RSN + bytes([0xDD, 22]) + OUI + bytes([1, 1, 0]) + self.gtk
            kd += b"\xdd" + b"\x00" * ((8 - (len(kd) + 1) % 8) % 8)
            self.replay += 1
            self.eapol(0x13CA, self.replay, self.anonce, aes_key_wrap(ptk[16:32], kd))
            say("handshake: message 2 checked; message 3 sent with the group key")
        else:  # message 4
            if not hmac.compare_digest(hmac.new(self.ptk[:16], zeroed, hashlib.sha1).digest()[:16], mic):
                say("handshake: message 4 failed its MIC check"); return
            self.installed = True
            say(f"handshake complete with {mac(self.sta)}: pairwise and group keys installed (CCMP)")

    # ------------------------------------------------------------------ the network behind the access point
    def network(self, da, et, p):
        sta = self.sta
        if et == 0x0806 and len(p) >= 28 and p[6:8] == b"\x00\x01" and p[24:28] == NET:
            reply = p[:6] + b"\x00\x02" + self.net.bssid + NET + p[8:14] + p[14:18]
            self.to_sta(sta, self.net.bssid, 0x0806, reply)
            say(f"arp: told {mac(sta)} that 10.42.0.1 is here")
        elif et == 0x0800 and len(p) >= 20:
            ihl, proto, src, dst = (p[0] & 15) * 4, p[9], p[12:16], p[16:20]
            t = p[ihl:]
            if proto == 17 and len(t) >= 8:
                sport, dport = struct.unpack("!HH", t[:4])
                data = t[8:]
                if dport == 67: self.dhcp(data)
                elif dport == 7 and dst == NET:
                    self.to_sta(sta, self.net.bssid, 0x0800, ipv4(NET, src, 17, udp(NET, src, 7, sport, data)))
                    say(f"udp echo: {len(data)} byte(s) from {'.'.join(map(str, src))} sent back")
            elif proto == 1 and dst == NET and len(t) >= 8 and t[0] == 8:
                r = b"\x00\x00\x00\x00" + t[4:]
                r = r[:2] + struct.pack("!H", csum(r)) + r[4:]
                self.to_sta(sta, self.net.bssid, 0x0800, ipv4(NET, src, 1, r))
                say(f"icmp: echo request from {'.'.join(map(str, src))} answered")

    def dhcp(self, d):
        if len(d) < 240 or d[236:240] != b"\x63\x82\x53\x63": return
        xid, chaddr = d[4:8], d[28:34]
        opts, i, kind = d[240:], 0, None
        while i < len(opts) and opts[i] != 255:
            if opts[i] == 0: i += 1; continue
            if opts[i] == 53: kind = opts[i + 2]
            i += 2 + opts[i + 1]
        if kind not in (1, 3): return
        answer = 2 if kind == 1 else 5
        r = struct.pack("!BBBB", 2, 1, 6, 0) + xid + b"\x00\x00\x80\x00" + b"\x00" * 4 + LEASE + NET + b"\x00" * 4 + chaddr + b"\x00" * 10 + b"\x00" * 192
        r += b"\x63\x82\x53\x63" + bytes([53, 1, answer, 54, 4]) + NET + bytes([51, 4]) + struct.pack("!I", 3600)
        r += bytes([1, 4, 255, 255, 255, 0, 3, 4]) + NET + bytes([6, 4]) + NET + b"\xff"
        # Broadcast: the station has no address yet, and this exercises the group key.
        self.to_sta(BCAST, self.net.bssid, 0x0800, ipv4(NET, b"\xff" * 4, 17, udp(NET, b"\xff" * 4, 67, 68, r)))
        say(f"dhcp: {'offer' if answer == 2 else 'ack'} of 10.42.0.23 to {mac(chaddr)} (broadcast, group key)")

    def run(self, seconds):
        end, next_beacon = time.monotonic() + seconds, 0
        say(f"up: AuroraNet (WPA2-Personal, channel 6) and AuroraCafe (open, channel 11), guest at udp {self.guest[1]}")
        while time.monotonic() < end:
            now = time.monotonic()
            if now >= next_beacon:
                self.beacons(); next_beacon = now + 0.1
            try:
                f, _ = self.sock.recvfrom(4096)
            except socket.timeout:
                continue
            try:
                self.heard(f)
            except Exception as e:  # a bad frame is logged, not fatal
                say(f"frame not understood: {type(e).__name__}")
        say(f"down: {self.stats}")


if __name__ == "__main__":
    port, guest, secs = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3])
    psk = (sys.argv[4] if len(sys.argv) > 4 else "correct horse battery").encode()
    Ap(port, guest, psk).run(secs)
