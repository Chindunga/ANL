"""A time server for the tests, written from RFC 5905 apart from the system's own code (`netproto::ntp`): it says what
time it is on this computer, or is wrong in the way `mode` says."""
import calendar, socket, struct, threading, time

TO_1970 = 2208988800

class Server(threading.Thread):
    """`asked` has every packet that came, with when it came. Modes: "good"; "silent"; "forged" (does not repeat the
    question's bits); "busy" (asks to be asked less often); "unset" (does not know the time); "old" (says it is 1999);
    "torn" (the two answers of a round are an hour apart)."""

    def __init__(self, port=0):
        super().__init__(daemon=True)
        self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.s.bind(("127.0.0.1", port))
        self.port = self.s.getsockname()[1]
        self.mode, self.asked = "good", []
        self.start()

    def stamp(self, t):
        t += TO_1970
        return struct.pack(">II", int(t) & 0xFFFFFFFF, int((t % 1) * 2 ** 32))

    def run(self):
        while True:
            try: p, who = self.s.recvfrom(1024)
            except OSError: return
            now = time.time()
            self.asked.append((now, p))
            mode = self.mode
            if len(p) < 48 or mode == "silent": continue
            leap, stratum, name, mine = 0, 2, b"\x7f\x00\x00\x01", p[40:48]
            if mode == "forged": mine = bytes(b ^ 0xFF for b in mine)
            if mode == "busy": leap, stratum, name = 3, 0, b"RATE"
            if mode == "unset": leap = 3
            # Always report a moving clock in 1999, independent of the host year.
            if mode == "old": now = calendar.timegm((1999, 6, 15, 0, 0, 0)) + now % 86400
            if mode == "torn": now += 3600 * len(self.asked)
            # Version and "from a server"; how far it is from a clock that knows: 1/64 s there and back, 1/64 s in doubt.
            head = struct.pack(">BBbbII4s", leap << 6 | 4 << 3 | 4, stratum, 6, -20, 1024, 1024, name)
            self.s.sendto(head + self.stamp(now - 60) + mine + self.stamp(now) + self.stamp(now + 0.0001), who)

    def close(self): self.s.close()
