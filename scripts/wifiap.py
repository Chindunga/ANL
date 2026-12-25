#!/usr/bin/env python3
"""A Wi-Fi access point for AuroraOS tests, written apart from the guest's wifiproto crate.

It speaks to the guest's network adapter over a QEMU `dgram` netdev: each UDP datagram is one Ethernet frame. On
that wire, 802.11 frames travel in Ethernet frames of EtherType 0x88B5 after a 4-byte air header (version 1,
channel, signal in dBm, 0): see `abi/netipc.rs`.

Three networks beacon:
  * AuroraNet (WPA2-Personal, CCMP, channel 6): open-system authentication, association, the 4-way handshake as
    authenticator (PBKDF2 PMK, PRF-384 PTK, HMAC-SHA1 MIC, AES key wrap of the group key), then data protected
    with CCMP both ways: pairwise to the station, group (broadcast) with the GTK. Behind it a tiny network at
    10.42.0.1: ARP, a DHCP server (10.42.0.23/24), ICMP echo, and UDP echo on port 7.
  * AuroraNet6 (WPA3-Personal, channel 1): SAE authentication on P-256 (hunting and pecking; the curve
    arithmetic is written out here, apart from the guest's), association with management frame protection
    required, the 4-way handshake with the SHA-256 KDF, AES-CMAC MICs and the integrity group key (IGTK), then the
    same network as AuroraNet. The first ping it answers is preceded by a forged, unprotected deauthentication,
    which a WPA3 station must ignore; a protected one from the station is checked with CCMP.
  * AuroraCafe (open, channel 11, weaker): beacons and probe answers only.

Usage: wifiap.py <listen port> <guest port> <seconds> [passphrase]
Test passphrase only: never use it anywhere else. Logs to stdout, one line per event; keys are never printed.
"""
import hashlib, hmac, os, socket, struct, sys, time

from cryptography.hazmat.primitives.ciphers.aead import AESCCM
from cryptography.hazmat.primitives.keywrap import aes_key_wrap, aes_key_unwrap
from cryptography.hazmat.primitives.cmac import CMAC
from cryptography.hazmat.primitives.ciphers import algorithms

ETH_AIR = 0x88B5
BCAST = b"\xff" * 6
OUI = b"\x00\x0f\xac"
RSN = struct.pack("<H", 1) + OUI + b"\x04" + struct.pack("<H", 1) + OUI + b"\x04" + struct.pack("<H", 1) + OUI + b"\x02" + b"\x00\x00"
# WPA3-Personal: SAE, CCMP, management frame protection capable and required, BIP-CMAC-128.
RSN_SAE = struct.pack("<H", 1) + OUI + b"\x04" + struct.pack("<H", 1) + OUI + b"\x04" + struct.pack("<H", 1) + OUI + b"\x08" + struct.pack("<HH", 0x00C0, 0) + OUI + b"\x06"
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


# ---------------------------------------------------------------------- NIST P-256 and SAE (802.11-2020 12.4)
P = 0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff
A = P - 3
B = 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b
N = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551


def on_curve(pt):
    x, y = pt
    return 0 <= x < P and 0 <= y < P and (y * y - (x * x * x + A * x + B)) % P == 0


def padd(p1, p2):
    if p1 is None: return p2
    if p2 is None: return p1
    (x1, y1), (x2, y2) = p1, p2
    if x1 == x2 and (y1 + y2) % P == 0: return None
    if p1 == p2: l = (3 * x1 * x1 + A) * pow(2 * y1, -1, P) % P
    else: l = (y2 - y1) * pow(x2 - x1, -1, P) % P
    x3 = (l * l - x1 - x2) % P
    return (x3, (l * (x1 - x3) - y1) % P)


def pmul(k, pt):
    r = None
    while k:
        if k & 1: r = padd(r, pt)
        pt, k = padd(pt, pt), k >> 1
    return r


def kdf256(key, label, ctx, nbytes):
    out, i = b"", 1
    while len(out) < nbytes:
        out += hmac.new(key, struct.pack("<H", i) + label + ctx + struct.pack("<H", nbytes * 8), hashlib.sha256).digest()
        i += 1
    return out[:nbytes]


def sae_pwe(pw, a, b):
    hi, lo = (a, b) if a > b else (b, a)
    found = None
    for counter in range(1, 41):  # all 40 rounds, whatever is found
        seed = hmac.new(hi + lo, pw + bytes([counter]), hashlib.sha256).digest()
        x = int.from_bytes(kdf256(seed, b"SAE Hunting and Pecking", P.to_bytes(32, "big"), 32), "big")
        if x >= P: continue
        rhs = (x * x * x + A * x + B) % P
        y = pow(rhs, (P + 1) // 4, P)
        if y * y % P != rhs: continue
        if (y & 1) != (seed[-1] & 1): y = P - y
        if found is None: found = (x, y)
    return found


class Sae:
    """The access point's side of one SAE exchange."""
    def __init__(self, pw, own, peer):
        self.pwe = sae_pwe(pw, own, peer)
        while True:
            self.rand, mask = 2 + int.from_bytes(os.urandom(40), "big") % (N - 2), 2 + int.from_bytes(os.urandom(40), "big") % (N - 2)
            self.scalar = (self.rand + mask) % N
            if self.scalar > 1: break
        mx, my = pmul(mask, self.pwe)
        self.element = (mx, (P - my) % P)
        self.kck = self.pmk = self.peer = None

    def enc(self, scalar, el):
        return scalar.to_bytes(32, "big") + el[0].to_bytes(32, "big") + el[1].to_bytes(32, "big")

    def commit(self):
        return struct.pack("<H", 19) + self.enc(self.scalar, self.element)

    def on_commit(self, f):
        if len(f) < 98 or struct.unpack("<H", f[:2])[0] != 19: return "another group"
        s = int.from_bytes(f[2:34], "big")
        el = (int.from_bytes(f[34:66], "big"), int.from_bytes(f[66:98], "big"))
        if not 1 < s < N: return "scalar out of range"
        if not on_curve(el): return "element not on the curve"
        if s == self.scalar or el == self.element: return "reflected commit"
        k = pmul(self.rand, padd(pmul(s, self.pwe), el))
        if k is None: return "no shared secret"
        keyseed = hmac.new(b"\x00" * 32, k[0].to_bytes(32, "big"), hashlib.sha256).digest()
        kp = kdf256(keyseed, b"SAE KCK and PMK", ((self.scalar + s) % N).to_bytes(32, "big"), 64)
        self.kck, self.pmk, self.peer = kp[:32], kp[32:], (s, el)
        return None

    def confirm_ok(self, f):
        sc = f[:2]
        want = hmac.new(self.kck, sc + self.enc(*self.peer) + self.enc(self.scalar, self.element), hashlib.sha256).digest()
        return len(f) >= 34 and hmac.compare_digest(want, f[2:34])

    def confirm(self):
        sc = struct.pack("<H", 1)
        return sc + hmac.new(self.kck, sc + self.enc(self.scalar, self.element) + self.enc(*self.peer), hashlib.sha256).digest()


def cmac(key, data):
    c = CMAC(algorithms.AES(key)); c.update(data); return c.finalize()


def ccmp_nonce(a2, pn, mgmt=False):
    return (b"\x10" if mgmt else b"\x00") + a2 + pn.to_bytes(6, "big")


def ccmp_aad(h):
    # A data frame's subtype is masked; a management frame keeps it.
    fc0 = h[0] & 0x8F if (h[0] >> 2) & 3 == 2 else h[0]
    fc1 = (h[1] & ~0x38 & 0xFF) | 0x40
    return bytes([fc0, fc1]) + h[4:22] + bytes([h[22] & 0x0F, 0])


def ccmp_seal(tk, keyid, pn, mpdu):
    h = bytearray(mpdu[:24]); h[1] |= 0x40
    p = pn.to_bytes(6, "little")
    hdr = bytes([p[0], p[1], 0, 0x20 | (keyid << 6), p[2], p[3], p[4], p[5]])
    ct = AESCCM(tk, tag_length=8).encrypt(ccmp_nonce(bytes(h[10:16]), pn, (h[0] >> 2) & 3 == 0), mpdu[24:], ccmp_aad(bytes(h)))
    return bytes(h) + hdr + ct


def ccmp_open(tk, mpdu):
    hdr = mpdu[24:32]
    if not hdr[3] & 0x20:
        return None, 0
    pn = int.from_bytes(bytes([hdr[0], hdr[1], hdr[4], hdr[5], hdr[6], hdr[7]]), "little")
    try:
        pt = AESCCM(tk, tag_length=8).decrypt(ccmp_nonce(mpdu[10:16], pn, (mpdu[0] >> 2) & 3 == 0), mpdu[32:], ccmp_aad(mpdu[:24]))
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


def fragments(src, dst, proto, payload, most=1400):
    """The payload as one packet, or as several of at most `most` bytes each: the radio's frames are shorter than a wire's."""
    if 20 + len(payload) <= most: return [ipv4(src, dst, proto, payload)]
    step, out = (most - 20) // 8 * 8, []
    for at in range(0, len(payload), step):
        part = payload[at:at + step]
        h = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + len(part), 7, (0x2000 if at + step < len(payload) else 0) | at // 8, 64, proto, 0, src, dst)
        out.append(h[:10] + struct.pack("!H", csum(h)) + h[12:] + part)
    return out


def udp(src, dst, sport, dport, data):
    u = struct.pack("!HHHH", sport, dport, 8 + len(data), 0) + data
    c = csum(src + dst + struct.pack("!BBH", 0, 17, len(u)) + u) or 0xFFFF
    return u[:6] + struct.pack("!H", c) + u[8:]


class Bss:
    def __init__(self, ssid, bssid, channel, signal, psk, sae=None):
        self.ssid, self.bssid, self.channel, self.signal = ssid, bssid, channel, signal
        self.pmk = hashlib.pbkdf2_hmac("sha1", psk, ssid, 4096, 32) if psk else None
        self.sae_pw = sae
        self.rsn = RSN_SAE if sae else RSN if psk else None
        self.seq = 0

    def hdr(self, subtype, da, flags=0, ty=0, a3=None):
        self.seq = (self.seq + 1) & 0xFFF
        return bytes([ty << 2 | subtype << 4, flags]) + b"\x00\x00" + da + self.bssid + (a3 or self.bssid) + struct.pack("<H", self.seq << 4)

    def beacon_body(self):
        cap = 0x0001 | (0x0010 if self.rsn else 0)
        b = struct.pack("<QHH", int(time.monotonic() * 1e6), 100, cap)
        b += bytes([0, len(self.ssid)]) + self.ssid + bytes([1, 4, 0x82, 0x84, 0x8B, 0x96, 3, 1, self.channel])
        if self.rsn: b += bytes([48, len(self.rsn)]) + self.rsn
        return b


class Ap:
    def __init__(self, port, guest, psk):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", port))
        self.sock.settimeout(0.02)
        self.guest = ("127.0.0.1", guest)
        self.net = Bss(b"AuroraNet", bytes.fromhex("02a0ce000001"), 6, -42, psk)
        self.wpa3 = Bss(b"AuroraNet6", bytes.fromhex("02a0ce000003"), 1, -48, None, sae=psk)
        self.cafe = Bss(b"AuroraCafe", bytes.fromhex("02a0ce000002"), 11, -67, None)
        self.cur = self.net
        self.parts = {}
        self.gtk = os.urandom(16)
        self.igtk, self.ipn = os.urandom(16), 5
        self.reset()
        self.stats = {"data_in": 0, "data_out": 0, "bad_mic": 0, "replays": 0, "plain_refused": 0}

    def reset(self):
        self.sta, self.ptk, self.anonce, self.replay, self.installed = None, None, None, 0, False
        self.pn, self.gpn, self.rx_pn, self.rx_mgmt_pn = 0, 0, -1, -1
        self.sae, self.sae_pmk, self.forged = None, None, False

    # ------------------------------------------------------------------ the medium
    def air(self, bss, mpdu):
        f = BCAST + bss.bssid + struct.pack("!H", ETH_AIR) + bytes([1, bss.channel, bss.signal & 0xFF, 0]) + mpdu
        self.sock.sendto(f, self.guest)

    def beacons(self):
        for b in (self.net, self.wpa3, self.cafe):
            self.air(b, b.hdr(8, BCAST) + b.beacon_body())

    # ------------------------------------------------------------------ data to the station
    def to_sta(self, da, sa, ethertype, payload):
        mpdu = self.cur.hdr(0, da, flags=0x02, ty=2, a3=sa) + b"\xaa\xaa\x03\x00\x00\x00" + struct.pack("!H", ethertype) + payload
        if self.installed:
            if da[0] & 1:
                self.gpn += 1; mpdu = ccmp_seal(self.gtk, 1, self.gpn, mpdu)
            else:
                self.pn += 1; mpdu = ccmp_seal(self.ptk[32:48], 0, self.pn, mpdu)
            self.stats["data_out"] += 1
        self.air(self.cur, mpdu)

    def eapol(self, info, replay, nonce, data=b"", mic=True):
        body = struct.pack("!BHHQ", 2, info, 16, replay) + nonce + b"\x00" * 16 + b"\x00" * 8 + b"\x00" * 8 + b"\x00" * 16 + struct.pack("!H", len(data)) + data
        frame = bytearray(struct.pack("!BBH", 2, 3, len(body)) + body)
        if mic:
            frame[81:97] = self.mic(self.ptk[:16], bytes(frame))
        self.to_sta(self.sta, self.cur.bssid, 0x888E, bytes(frame))

    def mic(self, kck, frame):
        # WPA3 (AKM 8): AES-128-CMAC; WPA2: HMAC-SHA1-128.
        return cmac(kck, frame) if self.cur.sae_pw else hmac.new(kck, frame, hashlib.sha1).digest()[:16]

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
            for b in (self.net, self.wpa3, self.cafe):
                if ssid in (b"", b.ssid):
                    self.air(b, b.hdr(5, a2) + b.beacon_body())
            say(f"probe request from {mac(a2)}" + (f" for '{ssid.decode(errors='replace')}'" if ssid else " (any network)"))
            return
        bss = next((b for b in (self.net, self.wpa3) if b.bssid == a1), None)
        if bss is None:
            return
        if ty == 0 and sub == 11:  # authentication
            alg, n, st = struct.unpack("<HHH", body[:6])
            if bss is self.net and alg == 0 and n == 1:
                self.reset(); self.cur = bss; self.sta = a2
                self.air(bss, bss.hdr(11, a2) + struct.pack("<HHH", 0, 2, 0))
                say(f"authenticated {mac(a2)} (open system)")
            elif bss is self.wpa3 and alg == 3:
                self.sae_frame(bss, a2, n, st, body[6:])
            elif bss is self.wpa3:
                self.air(bss, bss.hdr(11, a2) + struct.pack("<HHH", alg, 2, 13))
                say(f"authentication from {mac(a2)} refused: AuroraNet6 takes SAE only")
            return
        if bss is not self.cur:
            return
        if ty == 0 and sub == 0 and a2 == self.sta:  # association request
            ies, rsn, i = body[4:], None, 0
            while i + 2 <= len(ies):
                if ies[i] == 48: rsn = ies[i + 2:i + 2 + ies[i + 1]]
                i += 2 + ies[i + 1]
            if bss is self.wpa3 and self.sae_pmk is None:
                self.air(bss, bss.hdr(1, a2) + struct.pack("<HHH", 0x11, 1, 0))
                say(f"association from {mac(a2)} refused: not authenticated with SAE")
                return
            if rsn != bss.rsn:
                self.air(bss, bss.hdr(1, a2) + struct.pack("<HHH", 0x11, 43, 0))
                say(f"association from {mac(a2)} refused: RSN element does not ask for {'SAE with CCMP and protected management frames' if bss.sae_pw else 'WPA2-PSK with CCMP'}")
                return
            self.air(bss, bss.hdr(1, a2) + struct.pack("<HHH", 0x11, 0, 0xC001))
            say(f"associated {mac(a2)}, association id 1")
            self.anonce, self.replay = os.urandom(32), 1
            self.eapol(0x0088 if bss.sae_pw else 0x008A, self.replay, self.anonce, mic=False)
            say("handshake: message 1 sent")
        elif ty == 0 and sub in (10, 12) and a2 == self.sta:
            prot = ""
            if self.installed and bss.sae_pw:
                # Management frame protection: the station's must be protected with the pairwise key.
                if not flags & 0x40:
                    say(f"unprotected {'deauthentication' if sub == 12 else 'disassociation'} claiming to be from {mac(a2)} ignored"); return
                pt, pn = ccmp_open(self.ptk[32:48], m)
                if pt is None or pn <= self.rx_mgmt_pn:
                    say("protected management frame failed its CCMP check or was replayed; ignored"); return
                self.rx_mgmt_pn, body, prot = pn, pt, " (protected)"
            say(f"{'deauthentication' if sub == 12 else 'disassociation'}{prot} from {mac(a2)}, reason {struct.unpack('<H', body[:2])[0]}; "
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

    def sae_frame(self, bss, sta, n, status, f):
        if n == 1 and self.sae and sta == self.sta and self.sae_pmk is None and f == self.sae.peer_commit:
            # The station sent its commit again (ours was slow to come): send ours again, unchanged (12.4.8.6.4).
            self.air(bss, bss.hdr(11, sta) + struct.pack("<HHH", 3, 1, 0) + self.sae.commit())
            say(f"sae: the same commit again from {mac(sta)}; ours sent again")
        elif n == 1:
            self.reset(); self.cur = bss; self.sta = sta
            self.sae = Sae(bss.sae_pw, bss.bssid, sta)
            self.sae.peer_commit = f
            why = self.sae.on_commit(f)
            if why:
                self.air(bss, bss.hdr(11, sta) + struct.pack("<HHH", 3, 1, 1))
                say(f"sae: commit from {mac(sta)} refused: {why}"); self.sae = None; return
            self.air(bss, bss.hdr(11, sta) + struct.pack("<HHH", 3, 1, 0) + self.sae.commit())
            say(f"sae: commit from {mac(sta)} checked; ours sent")
        elif n == 2 and self.sae and sta == self.sta:
            if not self.sae.confirm_ok(f):
                say(f"sae: confirm from {mac(sta)} did not check (wrong password); no answer"); self.sae = None; return
            self.air(bss, bss.hdr(11, sta) + struct.pack("<HHH", 3, 2, 0) + self.sae.confirm())
            self.sae_pmk = self.sae.pmk
            say(f"sae: authenticated {mac(sta)} (WPA3-Personal; fresh PMK)")

    def handshake(self, k):
        info, replay = struct.unpack("!H", k[5:7])[0], struct.unpack("!Q", k[9:17])[0]
        mic, dlen = k[81:97], struct.unpack("!H", k[97:99])[0]
        zeroed = k[:81] + b"\x00" * 16 + k[97:]
        if replay != self.replay: say("handshake: stale replay counter"); return
        if dlen:  # message 2
            snonce = k[17:49]
            bss = self.cur
            a, b = sorted([bss.bssid, self.sta]); n1, n2 = sorted([self.anonce, snonce])
            if bss.sae_pw: ptk = kdf256(self.sae_pmk, b"Pairwise key expansion", a + b + n1 + n2, 48)
            else: ptk = prf(bss.pmk, b"Pairwise key expansion", a + b + n1 + n2, 48)
            if not hmac.compare_digest(self.mic(ptk[:16], zeroed), mic):
                say("handshake: message 2 failed its MIC check (wrong passphrase); no message 3")
                return
            self.ptk = ptk
            kd = bytes([48, len(bss.rsn)]) + bss.rsn + bytes([0xDD, 22]) + OUI + bytes([1, 1, 0]) + self.gtk
            if bss.sae_pw:  # the integrity group key for protected management frames: key id 4, the last IPN used
                kd += bytes([0xDD, 28]) + OUI + bytes([9]) + struct.pack("<H", 4) + self.ipn.to_bytes(6, "little") + self.igtk
            kd += b"\xdd" + b"\x00" * ((8 - (len(kd) + 1) % 8) % 8)
            self.replay += 1
            self.eapol(0x13C8 if bss.sae_pw else 0x13CA, self.replay, self.anonce, aes_key_wrap(ptk[16:32], kd))
            say("handshake: message 2 checked; message 3 sent with the group key" + (" and the integrity group key" if bss.sae_pw else ""))
        else:  # message 4
            if not hmac.compare_digest(self.mic(self.ptk[:16], zeroed), mic):
                say("handshake: message 4 failed its MIC check"); return
            self.installed = True
            say(f"handshake complete with {mac(self.sta)} on {self.cur.ssid.decode()}: pairwise and group keys installed (CCMP"
                + (", protected management frames)" if self.cur.sae_pw else ")"))

    # ------------------------------------------------------------------ the network behind the access point
    def network(self, da, et, p):
        sta = self.sta
        if et == 0x0806 and len(p) >= 28 and p[6:8] == b"\x00\x01" and p[24:28] == NET:
            reply = p[:6] + b"\x00\x02" + self.cur.bssid + NET + p[8:14] + p[14:18]
            self.to_sta(sta, self.cur.bssid, 0x0806, reply)
            say(f"arp: told {mac(sta)} that 10.42.0.1 is here")
        elif et == 0x86DD and len(p) >= 48 and p[6] == 58 and p[40] == 133: self.advertise()
        elif et == 0x0800 and len(p) >= 20:
            ihl, proto, src, dst = (p[0] & 15) * 4, p[9], p[12:16], p[16:20]
            t = p[ihl:struct.unpack("!H", p[2:4])[0]]
            frag = struct.unpack("!H", p[6:8])[0]
            if frag & 0x3FFF:
                # Fragments, in the order the station sends them: together again before anything reads them.
                key, at = (p[4:6], src, dst, proto), (frag & 0x1FFF) * 8
                have = self.parts.get(key, b"") if at else b""
                if len(have) != at: return
                self.parts = {key: have + t}
                if frag & 0x2000: return
                t = self.parts.pop(key)
            if proto == 17 and len(t) >= 8:
                sport, dport = struct.unpack("!HH", t[:4])
                data = t[8:]
                if dport == 67: self.dhcp(data)
                elif dport == 7 and dst == NET:
                    for f in fragments(NET, src, 17, udp(NET, src, 7, sport, data)): self.to_sta(sta, self.cur.bssid, 0x0800, f)
                    say(f"udp echo: {len(data)} byte(s) from {'.'.join(map(str, src))} sent back")
            elif proto == 1 and dst == NET and len(t) >= 8 and t[0] == 8:
                if self.cur.sae_pw and not self.forged:
                    # An attacker's deauthentication: unprotected, with the access point's address. A WPA3 station
                    # must ignore it; the ping answered next shows it did.
                    self.forged = True
                    self.air(self.cur, self.cur.hdr(12, sta) + struct.pack("<H", 7))
                    say(f"sent a forged (unprotected) deauthentication to {mac(sta)}")
                r = b"\x00\x00\x00\x00" + t[4:]
                r = r[:2] + struct.pack("!H", csum(r)) + r[4:]
                self.to_sta(sta, self.cur.bssid, 0x0800, ipv4(NET, src, 1, r))
                say(f"icmp: echo request from {'.'.join(map(str, src))} answered")

    def advertise(self):
        """An IPv6 router advertisement (prefix 2001:db8:42::/64) to everyone, under the group key."""
        src, dst = b"\xfe\x80" + bytes(13) + b"\x42", b"\xff\x02" + bytes(13) + b"\x01"
        b = struct.pack(">BBHBBHII", 134, 0, 0, 64, 0, 1800, 0, 0) + struct.pack(">BBBBIII", 3, 4, 64, 0xC0, 3600, 1800, 0) + bytes.fromhex("20010db80042") + bytes(10)
        data = src + dst + struct.pack(">II", len(b), 58) + b
        s = sum(struct.unpack(f">{len(data) // 2}H", data))
        while s >> 16: s = (s & 0xFFFF) + (s >> 16)
        b = b[:2] + struct.pack(">H", ~s & 0xFFFF) + b[4:]
        self.to_sta(bytes.fromhex("333300000001"), self.cur.bssid, 0x86DD, struct.pack(">IHBB", 6 << 28, len(b), 58, 255) + src + dst + b)
        say("ipv6: router solicitation answered (group key)")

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
        self.to_sta(BCAST, self.cur.bssid, 0x0800, ipv4(NET, b"\xff" * 4, 17, udp(NET, b"\xff" * 4, 67, 68, r)))
        say(f"dhcp: {'offer' if answer == 2 else 'ack'} of 10.42.0.23 to {mac(chaddr)} (broadcast, group key)")

    def run(self, seconds):
        end, next_beacon = time.monotonic() + seconds, 0
        say(f"up: AuroraNet (WPA2-Personal, channel 6), AuroraNet6 (WPA3-Personal, channel 1) and AuroraCafe (open, channel 11), guest at udp {self.guest[1]}")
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
