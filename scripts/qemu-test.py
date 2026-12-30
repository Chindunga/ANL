#!/usr/bin/env python3
"""Headless AuroraOS test: ten boots against a fresh AuraFS disk image on a
q35 machine (SATA root disk, NVMe, xHCI USB keyboard/mouse/flash drive, e1000).
Drives input through the QEMU monitor (QEMU routes it to the USB HID devices),
waits on the kernel's serial trace, and captures screendumps into target/shots/."""
import hashlib, os, atexit, signal, tempfile, re, shutil, socket, subprocess, sys, time, functools
print = functools.partial(print, flush=True)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(ROOT)
os.makedirs("target/shots", exist_ok=True)
SER, SOCK, DISK, NVME, USB = "target/serial.log", "target/mon.sock", "target/aurora-disk.img", "target/nvme-fat.img", "target/usb-stick.img"
KEYS = {' ': 'spc', '/': 'slash', '-': 'minus', '.': 'dot', '~': 'shift-grave_accent', '_': 'shift-minus',
        '"': 'shift-apostrophe', '>': 'shift-dot', ':': 'shift-semicolon', ',': 'comma', '=': 'equal',
        '[': 'bracket_left', ']': 'bracket_right', "'": 'apostrophe', '+': 'shift-equal', '*': 'shift-8'}
failures = []

# Boot 8/9 construct and check host fixtures before QEMU sees them. Check tools
# up front; otherwise a failed image creation looks like a guest mount timeout.
FILESYSTEM_HOST_TOOLS = {
    "e2fsprogs": ("mkfs.ext4", "e2fsck", "debugfs", "dumpe2fs"),
    "ntfs-3g": ("mkntfs", "ntfscp"),
    "exfatprogs": ("mkfs.exfat", "fsck.exfat", "dump.exfat"),
    "xorriso": ("xorriso",),
}
MEDIA_HOST_TOOLS = {
    "ffmpeg": ("ffmpeg",),
    "dosfstools": ("mkfs.fat", "fsck.fat"),
    "mtools": ("mcopy", "mdir", "mtype"),
}

def require_fixture_tools(packages):
    missing = [(package, tool) for package, tools in packages.items()
               for tool in tools if not shutil.which(tool)]
    if missing:
        raise SystemExit("Missing host fixture tools: " +
                         ", ".join(f"{tool} ({package})" for package, tool in missing))

if sys.argv[1:] == ["--check-host-tools"]:
    require_fixture_tools({**FILESYSTEM_HOST_TOOLS, **MEDIA_HOST_TOOLS})
    print("QEMU host fixture tools available")
    sys.exit(0)
if not os.environ.get("ONLY"):
    require_fixture_tools({**FILESYSTEM_HOST_TOOLS, **MEDIA_HOST_TOOLS})
# The display suite writes this file and takes it away again; one that was cut off left its screen size to every later suite.
if os.path.exists("target/esp-test-serial/aurora/display.conf"): os.remove("target/esp-test-serial/aurora/display.conf")

LOCAL_DNS = os.environ.get("LOCAL_DNS") == "1"
LOCAL_DNS_NAME = "qemu-test.aurora.invalid"

def log():
    try: return open(SER, errors="replace").read().replace("\r", "")
    except FileNotFoundError: return ""

missed = []   # where the log stood when each step began that was not reached
def tail_on_crash(kind, value, trace, ordinary=sys.excepthook):
    """A suite that stops shows the guest's last lines, so a log without the serial file still tells what hung."""
    ordinary(kind, value, trace)
    try:
        lines = log().splitlines(); since = lines[log().count("\n", 0, missed[-1]):] if missed else []
        # What it did first after the step that was not reached: a service that runs every few seconds fills the last lines.
        if len(since) > 60: print("--- the guest's lines after that step began ---\n" + "\n".join(l[:300] for l in since[:-60][:60]), flush=True)
        print("--- the guest's last lines ---\n" + "\n".join(l[:300] for l in lines[-60:]), flush=True)
    except Exception: pass
sys.excepthook = tail_on_crash

class Started(subprocess.Popen):
    """QEMU and the helpers do not outlive the script, also when it is stopped (`timeout` in CI): one left behind holds
    the disk and the ports, and every suite after it would fail as well."""
    all = []
    def __init__(self, *a, **k):
        super().__init__(*a, **k); Started.all.append(self)
    @staticmethod
    def stop_all():
        left = [p for p in Started.all if p.poll() is None]
        for p in left: p.terminate()
        for p in left:
            try: p.wait(10)
            except subprocess.TimeoutExpired: p.kill()
subprocess.Popen = Started
atexit.register(Started.stop_all)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(124))

def wait_for(pat, after=0, timeout=240):
    t = time.time(); stopped = None
    while time.time() - t < timeout:
        m = re.search(pat, log()[after:])
        if m: return m
        # A kernel that panicked says nothing more: no use waiting for the rest of the suite's lines one by one. (A test
        # that makes it panic waits for the panic's own words.)
        if stopped is None and "KERNEL PANIC" in log()[after:]: stopped = time.time()
        if stopped is not None and time.time() - stopped > 3 and not re.search("(?i)panic|violation|smashing", pat):
            why = re.search(r"KERNEL PANIC[\s\S]{0,900}", log()[after:]).group(0)
            raise RuntimeError("the kernel stopped while waiting for " + pat + "\n" + why)
        time.sleep(0.3)
    failures.append("timeout: " + pat); missed.append(after); print("TIMEOUT waiting for", pat); return None

def qemu_major():
    try: return int(re.search(r"version (\d+)", subprocess.run(["qemu-system-x86_64", "--version"], capture_output=True, text=True).stdout).group(1))
    except Exception: return 0
# Older QEMU/OVMF pairs (seen with QEMU 8.2 + OVMF 2024.02) never reach the OS
# waking vector: the firmware hangs in its own resume path or cold-boots. Report
# that as an environment limit there; S3_STRICT=1 makes it a failure anyway.
S3_KNOWN_BROKEN = qemu_major() < 10 and os.environ.get("S3_STRICT") != "1"
limits = []
def print_limits():
    for l in limits: print("[limit]", l)

def s3_resumed(q, after, timeout=40, wake_after=None):
    """Waits for the resume line. False if the firmware rebooted or hung instead."""
    t = time.time(); woke = False
    while time.time() - t < timeout:
        L = log()[after:]
        if re.search(r"power: resumed from S3", L): return True
        if re.search(r"Exited boot services", L): break
        if wake_after is not None and not woke and time.time() - t > wake_after: q.mon("system_wakeup", 1.0); woke = True
        time.sleep(0.3)
    what = "cold-booted" if re.search(r"Exited boot services", log()[after:]) else "did not reach the waking vector"
    if S3_KNOWN_BROKEN:
        msg = f"S3 resume ({q.tag}): firmware {what} on QEMU {qemu_major()}; resume checks skipped (S3_STRICT=1 to fail)"
        limits.append(msg); print("[limit]", msg)
    else:
        failures.append(f"S3 resume ({q.tag}): firmware {what}")
    return False

def hda_untimed():
    """`use-timer=off` for the HDA codec where QEMU still has it (8.x): audio is moved as the backend asks, not
    on a timer, so a WAV capture keeps pace with the guest. Newer QEMU (11.2 here) dropped the timer mode and the
    property with it, and refuse to start if it is given."""
    out = subprocess.run(["qemu-system-x86_64", "-device", "hda-duplex,help"], capture_output=True, text=True).stdout
    return ",use-timer=off" if "use-timer" in out else ""

class Qemu:
    key_delay = 0.04

    def __init__(self, tag, args=(), **extra):
        self.tag = tag
        for f in (SER, SOCK):
            if os.path.exists(f): os.remove(f)
        env = dict(os.environ, HEADLESS="1", TEST_SERIAL="1", SERIAL="file:" + SER, MONITOR=f"unix:{SOCK},server,nowait")
        env.update(extra)
        self.p = subprocess.Popen(["timeout", "1500", "./scripts/run.sh", *args], env=env,
                                  stdout=open(f"target/qemu-{tag}.out", "w"), stderr=subprocess.STDOUT)
        deadline = time.monotonic() + 240
        while not os.path.exists(SOCK):
            if self.p.poll() is not None or time.monotonic() >= deadline:
                self.p.terminate()
                raise RuntimeError(f"QEMU monitor did not start; check target/qemu-{tag}.out")
            time.sleep(0.2)
        time.sleep(0.5)
        self.s = socket.socket(socket.AF_UNIX); self.s.connect(SOCK); self.s.settimeout(0.2)
        self.pos = None
    def mon(self, cmd, pause=0.05):
        self.s.send((cmd + "\n").encode()); time.sleep(pause)
        try: return self.s.recv(65536).decode(errors="replace")
        except socket.timeout: return ""
    def shot(self, name):
        if self.pos and self.pos[0] < 700: self.move(1000, 700); time.sleep(0.6)
        n = len(log()); self.mon(f"screendump target/shots/{name}.ppm", 1.0); print("shot", name)
    def mark(self): return len(log())
    def home(self):
        """Pin the pointer in the top-left corner so script and kernel agree
        on its position (the first PS/2 packet after boot can be dropped)."""
        for _ in range(3):
            for _ in range(15): self.mon("mouse_move -100 -100", 0.02)
            time.sleep(0.5)
        self.pos = (0, 0)
    def move(self, x, y):
        dx, dy = x - self.pos[0], y - self.pos[1]
        while dx or dy:
            sx, sy = max(-100, min(100, dx)), max(-100, min(100, dy))
            self.mon(f"mouse_move {sx} {sy}", 0.03); dx -= sx; dy -= sy
        self.pos = (x, y)
    def click(self, x, y):
        self.move(x, y); time.sleep(0.4); self.mon("mouse_button 1", 0.2); self.mon("mouse_button 0", 0.2)
    def right(self, x, y):
        self.move(x, y); time.sleep(0.4); self.mon("mouse_button 2", 0.2); self.mon("mouse_button 0", 0.2)
    def wheel(self, n):
        """The wheel, `n` steps towards the user (down), or away for less than 0. QEMU's own sign is the other way."""
        for _ in range(abs(n)): self.mon(f"mouse_move 0 0 {-1 if n > 0 else 1}", 0.03)
        time.sleep(0.4)
    def region(self, name, x, y, w, h):
        """The pixels of a part of the screen, as bytes."""
        self.shot(name)
        with open(f"target/shots/{name}.ppm", "rb") as f: data = f.read()
        head = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", data)
        width, start = int(head.group(1)), head.end()
        return b"".join(data[start + 3 * (width * r + x):start + 3 * (width * r + x + w)] for r in range(y, y + h))
    def drag(self, x0, y0, x1, y1, steps=8):
        self.move(x0, y0); time.sleep(0.4); self.mon("mouse_button 1", 0.4)
        for i in range(1, steps + 1):
            self.move(x0 + (x1 - x0) * i // steps, y0 + (y1 - y0) * i // steps); time.sleep(0.15)
        time.sleep(0.4); self.mon("mouse_button 0", 0.2)
    def type(self, text, enter=True):
        for c in text:
            k = KEYS.get(c) or (f"shift-{c.lower()}" if c.isupper() else c)
            self.mon("sendkey " + k, self.key_delay)
        if enter: self.mon("sendkey ret", 0.04)
    def run(self, line, expect=None, timeout=5):
        n = self.mark(); self.type(line)
        # Commands with a PIN or passphrase are traced as the first word and "[arguments hidden]".
        first = line.split()[0] if line.split() else line
        try: wait_for(r"cmd: [^\n]*(?:" + re.escape(line) + "|" + re.escape(first) + r" \[arguments hidden\])", n)
        except RuntimeError as e:
            raise RuntimeError(f"{e} ({self.keys_dropped()} keyboard event(s) dropped by QEMU so far)") from None
        wait_for(r"frame: ", n)
        if expect:
            t = time.time()
            while not re.search(expect, log()[n:]) and time.time() - t < timeout: time.sleep(0.3)
            if not re.search(expect, log()[n:]):
                failures.append(f"{line!r}: expected {expect!r}"); print("  MISSING", expect)
    def keys_dropped(self):
        """Keyboard events QEMU dropped because the USB keyboard's 16-event queue was full (run.sh traces them)."""
        try: return open(f"target/qemu-{self.tag}.out", errors="replace").read().count("hid_kbd_queue_full")
        except OSError: return 0
    def quit(self):
        # A guest that turned itself off has ended QEMU already; one that crashed QEMU is a failure.
        try: self.mon("quit", 0.5)
        except OSError: pass
        self.p.wait(30)
        if self.p.returncode: failures.append(f"{self.tag}: QEMU ended with {self.p.returncode}")
        if (k := self.keys_dropped()): print(f"  QEMU dropped {k} keyboard event(s) in {self.tag}: its USB keyboard queue was full")
        import shutil; shutil.copy(SER, f"target/serial-{self.tag}.log")
        # Test images log every break of the kernel's lock order (KERNEL-INVARIANTS.md §1) once per place.
        for l in sorted(set(re.findall(r"lockcheck: [^\n]*", log()))): failures.append(f"{self.tag}: {l}")
        # Whatever the firmware left with access to memory is stopped before the kernel lays out its own, and stays so.
        if (m := re.search(r"Paging: own PML4", log())) and not re.search(r"\[ ok \] DMA: \d+ device\(s\) the firmware left with access to memory stopped", log()[:m.start()]):
            failures.append(f"{self.tag}: the devices were not stopped before the kernel's page tables")
        for l in sorted(set(re.findall(r"\[warn\] DMA: [^\n]*", log()))): failures.append(f"{self.tag}: {l}")
        # What a daemon with a kernel port writes is the port's: here it went where any program's lines go.
        for d in sorted(set(re.findall(r"^proc: (powerd|netd|acpid|soundd|speechd|printd|timed|updaterd): ", log(), re.M))): failures.append(f"{self.tag}: a line of {d}'s missed its port")
        # They also compare every frame with the last one, and samples of them with a full composition: a pixel that
        # changed and was not reported stays wrong on the display until something else draws over it.
        wrong = re.findall(r"damage: \d+ pixels changed outside[^\n]*|compose: \d+ pixels differ from a full composition[^\n]*", log())
        for l in wrong[:5]: failures.append(f"{self.tag}: {l}")
        if len(wrong) > 5: failures.append(f"{self.tag}: {len(wrong) - 5} more frames like these")

ALICE_PIN = "1111"
# Settings opens at (380, 84), moved left as far as a small screen needs. On its left is the list of pages; a page counts its places from
# `settings_at(0, 0)` (gfx/src/sysui.rs: settings_tab, settings_page).
def settings_tab(name, left=380):
    groups = [["About", "Status"], ["Appearance", "Accessibility", "Region"], ["Wi-Fi", "Printers"], ["Permissions", "Backups"]]
    g = next(i for i, names in enumerate(groups) if name in names)
    return left + 100, 84 + 46 + 8 + 34 * (sum(map(len, groups[:g])) + groups[g].index(name)) + 10 * g + 15
def settings_at(x, y, left=380): return left + 196 + x, 84 - 32 + y


def signin(q, pin=None, who="alice"):
    """Type a PIN at the sign-in screen and wait until the desktop is back."""
    n = q.mark(); q.type(pin or ALICE_PIN)
    wait_for(r"lock: signed in as " + who, n, 90); wait_for(r"frame: [^\n]*locked=false", n, 30)


def dhcp_macs(path):
    import struct
    addresses = []
    with open(path, "rb") as capture:
        h = capture.read(24)
        order = {b"\xd4\xc3\xb2\xa1": "<", b"\xa1\xb2\xc3\xd4": ">"}.get(h[:4])
        if len(h) != 24 or order is None or struct.unpack(order + "I", h[20:24])[0] != 1:
            raise ValueError("expected a classic Ethernet pcap")
        while record := capture.read(16):
            if len(record) != 16:
                raise ValueError("truncated pcap record")
            length = struct.unpack(order + "IIII", record)[2]
            if length > 65536:
                raise ValueError("oversized pcap record")
            pkt = capture.read(length)
            if len(pkt) != length:
                raise ValueError("truncated pcap frame")
            # Untagged IPv4, UDP, DHCP client -> server.
            off = 14 + 4 * (pkt[14] & 15) if len(pkt) >= 34 else 0
            if off >= 34 and pkt[12:14] == b"\x08\x00" and pkt[23] == 17 \
                    and pkt[off:off+4] == b"\x00D\x00C":
                addresses.append(pkt[6:12])
    return addresses


def security_smoke():
    """Boot normal media with and without a trusted CPU entropy source."""
    import hashlib
    root = "target/security-smoke-root.img"
    with open(root, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    def digest():
        with open(root, "rb") as image:
            return hashlib.file_digest(image, "sha256").digest()
    before = digest()
    q = Qemu("no-nx", TEST_SERIAL="0", CPU="max,-nx", BOOT="media", DISK=root)
    try:
        wait_for(r"AuroraOS requires CPU NX support", timeout=60)
    finally:
        q.quit()
    if digest() != before:
        failures.append("CPU without NX altered the root disk")

    # Without a CPU generator the kernel seeds from its entropy pool (interrupt timing and CPU jitter) and says
    # so; it must have gathered a real amount of jitter before going on (since the entropy-pool change).
    q = Qemu("no-entropy", TEST_SERIAL="0", CPU="max,-rdrand,-rdseed", BOOT="media", DISK=root)
    try:
        wait_for(r"\[warn\] random: no CPU generator; ChaCha20 DRBG seeded from the entropy pool alone", timeout=60)
        m = re.search(r"entropy pool alone \((\d+) events, (\d+) jitter samples\)", log())
        if not m or int(m.group(2)) < 4096:
            failures.append(f"pool-only seeding used too few jitter samples: {m.group(0) if m else 'no count'}")
    finally:
        q.quit()

    addresses = []
    for i in range(2):
        capture = f"target/security-boot{i}.pcap"
        q = Qemu(f"private-media-{i}", TEST_SERIAL="0", BOOT="media", DISK=root, NETDUMP=capture)
        try:
            wait_for(r"NX: EFER\.NXE on; kernel image W\^X, supervisor write protection", timeout=60)
            wait_for(r"User paging policy: W\^X and complete syscall buffer validation", timeout=60)
            wait_for(r"smp: cpu1 \(APIC 1\) online", timeout=60)
            wait_for(r"random: ChaCha20 DRBG seeded from the CPU generator mixed with the entropy pool", timeout=90)
            wait_for(r"dhcp: lease 10\.0\.2\.15", timeout=90)
            wait_for(r"First frame presented", timeout=90)
            # Firmware may print device identification before AuroraOS starts.
            _, banner, os_trace = log().partition("\nAuroraOS ")
            leak = re.search(r"test serial tracing enabled|^(cmd|out|frame|lock):|AURORA01", os_trace, re.M)
            if not banner or leak:
                failures.append(f"normal AuroraOS trace check failed: {leak.group(0) if leak else 'boot banner missing'}")
        finally:
            q.quit()
        macs = set(dhcp_macs(capture))
        if len(macs) != 1 or next(iter(macs))[0] & 3 != 2:
            failures.append("DHCP did not use one locally administered unicast MAC")
        addresses.append(macs)
    if addresses[0] & addresses[1]:
        failures.append("DHCP MAC did not rotate across boots")


def secure_boot_smoke():
    """Firmware must reject the unsigned build and start the signed one."""
    root = "target/secure-boot-root.img"
    with open(root, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    for signed in (False, True):
        media = "target/aurora-install" + ("-uefi-signed" if signed else "") + ".img"
        q = Qemu(f"secure-boot-{signed}", args=("-global", "driver=cfi.pflash01,property=secure,value=on"),
                 RUN_BUILD="0", TEST_SERIAL="0", BOOT="media", BOOTIMG=media, DISK=root,
                 QEMU_MACHINE="q35,smm=on",
                 OVMF_CODE=os.environ.get("OVMF_SECURE_CODE", "/usr/share/OVMF/OVMF_CODE_4M.snakeoil.fd"),
                 OVMF_VARS=os.environ.get("OVMF_SECURE_VARS", "/usr/share/OVMF/OVMF_VARS_4M.snakeoil.fd"))
        try:
            if signed:
                wait_for(r"UEFI Secure Boot reported enabled \(user mode\)", timeout=60)
                wait_for("First frame presented", timeout=90)
            else:
                wait_for(r'failed to load Boot[0-9A-F]+ "UEFI QEMU HARDDISK .*: '
                         r'(?:Security Violation|Access Denied -- rejected probably by Secure Boot)', timeout=60)
                if re.search(r"UEFI Secure Boot reported|First frame presented", log()):
                    failures.append("AuroraOS executed from unsigned media under Secure Boot")
        finally:
            q.quit()


def misread_code(readings, digest):
    """The code of 32 hex digits with this digest that is at most two characters away from one of `readings`, or None.
    One code in eight has a digit that tesseract reads wrongly, twice or not at all."""
    import hashlib
    def near(t):
        for i in range(len(t) + 1):
            if i < len(t): yield t[:i] + t[i + 1:]
            for c in "0123456789abcdef":
                yield t[:i] + c + t[i:]
                if i < len(t): yield t[:i] + c + t[i + 1:]
    tried = set()
    for edits in (1, 2):
        for r in sorted(readings):
            if abs(len(r) - 32) > edits: continue
            for once in near(r):
                for t in (once,) if edits == 1 else near(once):
                    if len(t) != 32 or (edits == 1 and t in tried): continue
                    if edits == 1: tried.add(t)
                    if hashlib.sha256(t.encode()).hexdigest() == digest: return t
    return None


def account_smoke():
    import glob, hashlib, pathlib, stat, tempfile
    if os.environ.get("RUN_BUILD", "1") == "1":
        subprocess.run(["bash", "./scripts/build-media.sh"], check=True, env=dict(os.environ, TEST_SERIAL="0"))
    media = os.environ.get("BOOTIMG", "target/aurora-install.img")
    verifiers = subprocess.check_output(["mtype", "-i", media + "@@1M", "::/aurora/enrollment.sha256"],
                                        env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    assert len(verifiers) == 64
    verifier, recovery_verifier = verifiers[:32], verifiers[32:]

    def matching_code(kind, expected):
        candidates = []
        for name in glob.glob(media + f".{kind}-code.*"):
            c = pathlib.Path(name).read_bytes().strip()
            if hashlib.sha256(c).digest() == expected:
                candidates.append((name, c))
        if len(candidates) != 1:
            raise RuntimeError(f"expected exactly one matching private {kind} code file")
        name, c = candidates[0]
        assert stat.S_IMODE(os.stat(name).st_mode) == 0o600
        assert c not in pathlib.Path(media).read_bytes()
        return c.decode("ascii")

    code = matching_code("setup", verifier)
    recovery = matching_code("recovery", recovery_verifier)
    password = "dummy aurora admin 67"
    root = "target/enrollment-root.img"
    with open(root, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    tool = ["cargo", "run", "-q", "-p", "aurafs-tool", "--"]
    shell = r"proc: spawned aush pid \d+ uid 0"

    def no_shell():
        time.sleep(2.0)
        if re.search(shell, log()):
            failures.append("administrator shell started before sign-in")

    def setup(q, c, p, repeated):
        for field in (c, p, repeated):
            q.type(field)
            time.sleep(0.5)

    def boot(tag):
        return Qemu(tag, TEST_SERIAL="0", RUN_BUILD="0", BOOT="media", BOOTIMG=media, DISK=root)

    def read_db():
        return subprocess.check_output(tool + ["cat", root, "/etc/aura/users"], text=True)

    def pending_db(v):
        return f"aurora-enrollment-v2 {v.hex()} {recovery_verifier.hex()}\n"

    q = boot("enrollment-rejected")
    try:
        wait_for(r"First frame presented", timeout=90)
        q.shot("enrollment-first-boot")
        q.mon("sendkey tab")
        q.type(code)  # setup code is not a recovery credential
        time.sleep(1)
        q.mon("sendkey esc")
        setup(q, ("1" if code[0] == "0" else "0") + code[1:], password, password)
        setup(q, code, password, "different dummy password")
        no_shell()
    finally:
        q.quit()
    assert read_db() == pending_db(verifier), "rejected input modified the pending record"

    # Read the replacement only from the genuine framebuffer, never serial,
    # an injected entropy source, or a kernel debug endpoint.
    with tempfile.TemporaryDirectory(prefix="aurora-recovery-") as temp:
        shot = os.path.join(temp, "private.ppm")
        q = boot("enrollment-reset")
        try:
            wait_for(r"First frame presented", timeout=90)
            q.mon("sendkey tab")
            q.type(recovery)
            no_shell()
            # The code comes after the recovery code was checked, which takes a while on a busy computer.
            for i in range(4): time.sleep(2 * i); q.mon(f"screendump {shot}{i}", 1.0)
            q.mon("sendkey ret")
        finally:
            q.quit()
        record = read_db().split()
        assert len(record) == 3 and record[0] == "aurora-enrollment-v2"
        assert record[1] != verifier.hex() and record[2] == recovery_verifier.hex()
        width, height = map(int, subprocess.check_output(["identify", "-format", "%w %h", shot + "0"]).split())
        replacement, readings = None, set()
        for i, threshold in [(i, t) for i in range(4) for t in ("38%", "53%", "65%")]:
            crop = subprocess.check_output(["convert", f"{shot}{i}", "-crop", f"510x36+{width // 2 - 255}+{height // 2 + 116}",
                                            "+repage", "-colorspace", "gray", "-negate", "-resize", "300%",
                                            "-threshold", threshold, "png:-"])
            for psm in ("7", "8", "13"):
                guess = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", psm,
                                                 "-c", "tessedit_char_whitelist=0123456789abcdef"],
                                                input=crop, stderr=subprocess.DEVNULL).strip()
                readings.add(guess.decode("ascii"))
                if len(guess) == 32 and hashlib.sha256(guess).hexdigest() == record[1]:
                    replacement = guess.decode("ascii")
                    break
            if replacement is not None:
                break
        replacement = replacement or misread_code(readings, record[1])
        assert replacement is not None, "the replacement could not be verified from the framebuffer"
    print("Setup reset persisted a replacement verified from the QEMU display")

    q = boot("enrollment-old-code")
    try:
        wait_for(r"First frame presented", timeout=90)
        setup(q, code, password, password)
        no_shell()
    finally:
        q.quit()
    assert read_db().split() == record, "retired setup code unexpectedly changed the record"

    q = boot("enrollment-created")
    try:
        wait_for(r"First frame presented", timeout=90)
        setup(q, replacement, password, password)
        no_shell()
        q.type("admin")
        no_shell()
    finally:
        q.quit()
    data = read_db()
    homes = subprocess.check_output(tool + ["ls", root, "/home"], text=True)
    assert len(data.splitlines()) == 1 and data.startswith("0:admin:admin:argon2id$") and not homes.strip()
    assert all(secret not in data for secret in (code, recovery, replacement, password))
    q = boot("enrollment-persisted")
    try:
        wait_for(r"First frame presented", timeout=90)
        q.mon("sendkey tab")  # reset is not available once enrolled: Tab goes to the power buttons, typing back to the field
        q.type(recovery)
        no_shell()
        q.type(password)
        wait_for(shell, timeout=60)
    finally:
        q.quit()
    for tag in ("rejected", "reset", "old-code", "created", "persisted"):
        trace = pathlib.Path(f"target/serial-enrollment-{tag}.log").read_text(errors="replace")
        assert all(secret not in trace for secret in (code, recovery, replacement, password)), "interactive credential leaked to serial"

def dns_check(q):
    if LOCAL_DNS:
        q.run("net dns " + LOCAL_DNS_NAME, r"out: [^\n]*address  192\.0\.2\.123")
    elif host_dns():
        q.run("net dns example.com", r"out: [^\n]*address  \d+\.\d+\.\d+\.\d+")
    else:
        # QEMU's user network forwards guest DNS to the host's resolver; with none, only the call is checked.
        q.run("net dns example.com", r"out: ")
        msg = f"DNS ({q.tag}): this host cannot resolve example.com, so the guest's answer is not checked (LOCAL_DNS=1 tests DNS offline)"
        if msg not in limits: limits.append(msg); print("[limit]", msg)

@functools.lru_cache(None)
def host_dns():
    try: socket.getaddrinfo("example.com", 80); return True
    except OSError: return False


# Host-side peers for the network test (the guest reaches the host as 10.0.2.2).
os.makedirs("target/www", exist_ok=True)
open("target/www/hello.txt", "w").write("Hello from the host web server\n")
open("target/www/big.bin", "wb").write(os.urandom(32 * 1024))   # for the download under packet loss
open("target/www/perf.bin", "wb").write(os.urandom(1 << 20))     # for `nettest perf`'s download rate
www = subprocess.Popen([sys.executable, "-m", "http.server", "8080", "-d", "target/www"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
echo = subprocess.Popen([sys.executable, "-c", "import socket\ns=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)\ns.bind(('0.0.0.0',7777))\nwhile True:\n d,a=s.recvfrom(65535); s.sendto(b'echo: '+d,a)"])
TLS = "scripts/testdata/tls/"
tls = [subprocess.Popen([sys.executable, TLS + "serve.py", str(port), TLS + c + ".pem", TLS + c + ".key", "target/www"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) for port, c in [(8443, "server"), (8444, "untrusted"), (8445, "forged"), (8446, "web"), (8447, "web-rsa"), (8449, "web-gone")]]
# One that is some years old: no TLS 1.3.
tls.append(subprocess.Popen([sys.executable, TLS + "serve.py", "8448", TLS + "web-rsa.pem", TLS + "web-rsa.key", "target/www", "old"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
dns6 = subprocess.Popen([sys.executable, "scripts/testdata/dns-fixture.py"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
sink = subprocess.Popen([sys.executable, "scripts/testdata/upload-sink.py", "7778"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
import atexit; atexit.register(lambda: [p.kill() for p in [www, echo, dns6, sink] + tls])

if LOCAL_DNS:
    # Opt-in for an isolated network namespace whose resolv.conf lists
    # 127.0.0.1. QEMU forwards the guest's 10.0.2.3 DNS requests to it.
    import threading
    dns_fixture = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    dns_fixture.bind(("127.0.0.1", 53))

    def answer_fixture_queries():
        question = b"\x09qemu-test\x06aurora\x07invalid\x00\x00\x01\x00\x01"
        header = b"\x81\x80\x00\x01\x00\x01\x00\x00\x00\x00"
        answer = b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x3c\x00\x04\xc0\x00\x02\x7b"
        while True:
            data, sender = dns_fixture.recvfrom(512)
            if data[4:6] == b"\x00\x01" and data[12:12+len(question)] == question:
                dns_fixture.sendto(data[:2] + header + question + answer, sender)

    threading.Thread(target=answer_fixture_queries, daemon=True).start()


# ---------------- boot 3: legacy USB only (keyboard behind a hub on UHCI, mouse on EHCI)
def boot3():
    q = Qemu("boot3", USBSET="legacy")
    wait_for("First frame presented")
    wait_for(r"usb: uhci port 1 addr \d+: [^\n]*Hub")
    wait_for(r"usb: uhci port 1\.1 addr \d+: [^\n]*HID boot keyboard")
    wait_for(r"usb: ehci port 1 addr \d+: [^\n]*HID boot mouse")
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("usb", r"out: [^\n]*UHCI")
    wait_for(r"usb: first keyboard report received through uhci")   # may come from the PIN typed at sign-in
    wait_for(r"usb: first mouse report received through ehci")
    time.sleep(0.5); q.shot("15-legacy-usb")
    # The legacy controllers' interrupts (INTx lines on the PIC) wake their ring-3 drivers.
    n = q.mark(); q.run("drivers", r"uhci\s+\S+\s+\d+\s+running")
    time.sleep(1)
    out = log()[n:]
    for name in ("ehci", "uhci"):
        # The driver's indented lines (description, history, interrupt) follow its row in any number.
        m = re.search(name + r"\s+\S+\s+\d+\s+running[^\n]*(?:\n(?:(?!out: )|out: {6,})[^\n]*)*?\nout: {6,}interrupt: INTx IRQ \d+, (\d+) delivered", out)
        if not m: failures.append(f"drivers shows no interrupt for {name}")
        elif int(m.group(1)) == 0: failures.append(f"no interrupt reached the {name} driver")
        else: print(f"  {name}: {m.group(1)} interrupts delivered")
    # Shut Down from the sign-in screen (no admin needed there): QEMU must exit.
    n = q.mark(); q.run("away"); wait_for(r"lock: screen locked \(away\)", n)
    n = q.mark()
    try: q.click(750, 708)
    except (BrokenPipeError, ConnectionResetError): pass   # QEMU may already be gone
    # The desktop's own trace line is not flushed before S5, so check the kernel's.
    wait_for(r"power off requested", n)
    try:
        q.p.wait(60); print("qemu exited after Shut Down on the sign-in screen")
    except subprocess.TimeoutExpired:
        failures.append("lock screen Shut Down: QEMU did not exit"); q.mon("quit", 0.5); q.p.wait(30)
    import shutil; shutil.copy(SER, f"target/serial-{q.tag}.log")

# ---------------- boot 4: ACPI S3 sleep with an RTC alarm wake, then a schedule
def boot4():
    q = Qemu("boot4")
    wait_for("First frame presented")
    wait_for(r"power: ACPI S3 sleep available")
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("unlock 1111", r"out: [^\n]*unlocked")
    q.run("power status", r"out: [^\n]*ACPI S3 suspend to RAM")
    # powerd owns the sleep policy: a client holds and releases an assertion, then registers for sleep
    # notices and acknowledges them; a second client never does, and the sleep goes ahead at the deadline.
    wait_for(r"power: sleep and wake policy in powerd \(pid \d+, uid 905")
    q.run("pmset", r"out: [^\n]*state      awake")
    q.run("pmset hookdeadline 3", r"out: [^\n]*only the admin")
    n = q.mark(); q.run("run pwrtest", r"started pwrtest as pid")
    for l in ["status from powerd ok", r"assertion id \d+ held", "assertion listed ok", "settings and sleep need the admin ok",
              "unknown ticket refused ok", "assertion released ok", "registered for sleep notices"]:
        wait_for(r"pwrtest: " + l, n, 30)
    q.run("become admin 0000", r"admin")
    q.run("pmset hookdeadline 3", r"out: [^\n]*hookdeadline = 3")
    n = q.mark(); q.run("run pwrlate", r"started pwrlate as pid")
    wait_for(r"pwrlate: registered for sleep notices", n, 30)
    q.run("pmset", r"out: [^\n]*hooks      2 client")
    q.run("power status", r"out: [^\n]*policy   powerd \(pid \d+")
    n = q.mark(); q.type("power sleep 8")
    wait_for(r"powerd: sleep notice \(requested\), telling 2 client", n, 30)
    wait_for(r"pwrtest: sleep notice seq \d+, acknowledged", n, 30)
    wait_for(r"powerd: pid \d+ did not acknowledge the sleep notice in time", n, 30)
    m = wait_for(r"power: powerd allowed the sleep after (\d+) ms", n, 30)
    if m and not 2500 <= int(m.group(1)) <= 8000: failures.append(f"powerd: sleep allowed after {m.group(1)} ms, expected the 3 s hook deadline")
    wait_for(r"power: going to sleep \(ACPI S3\) for 8 s", n, 30)
    # Roadmap 10.4: services, then devices. The contract drivers answered the suspend before S3.
    for pat in [r"power: state running -> preparing", r"power: state preparing -> quiescing",
                r"\[ ok \] power: drivers suspend: (\d+) of \1 answered in time \(slowest \d+ ms\), 0 failed, 0 late", r"power: state quiescing -> suspended"]:
        wait_for(pat, n, 5)
    time.sleep(3)
    q.s.send(b"info status\n"); time.sleep(0.5)
    try: st = q.s.recv(65536).decode(errors="replace")
    except socket.timeout: st = ""
    print("monitor during sleep:", " ".join(l for l in st.splitlines() if "VM status" in l))
    if "suspended" not in st: failures.append("S3: VM was not suspended")
    if not s3_resumed(q, n, 60, wake_after=40):
        q.quit(); return
    wait_for(r"resume: root disk restarted", n, 30)
    wait_for(r"resume: xHCI back, \d+ device", n, 30)
    wait_for(r"resume: e1000(?:-[0-9a-f]+)? back, DHCP lease", n, 30)
    wait_for(r"smp: cpu1 \(APIC 1\) online", n, 30)
    wait_for(r"\npower: awake after about \d+ s asleep", n, 30)
    # The timer stood still while the machine slept; the clock is right again at once.
    m = wait_for(r"clock: set (\d+) s forward by the machine's clock", n, 5)
    if m and not 5 <= int(m.group(1)) <= 60: failures.append("the clock was set wrongly after a sleep: " + m.group(0))
    wait_for(r"lock: screen locked \(wake\)", n, 30)
    # The session was elevated to admin before sleep (`become admin`), so the lock screen names the admin.
    signin(q, pin="0000", who="admin")
    time.sleep(1)
    # After wake: keyboard, disk, user-mode shell on cpu1 and the network all still work.
    q.run("put ~/after-sleep.txt still here after S3")
    q.run("read ~/after-sleep.txt", r"out: still here after S3")
    q.run("tasks", r"out: [^\n]*cpu1")
    if not re.search(r"lifecycle: [^\n]*: active -> suspended", log()[n:]) or not re.search(r"lifecycle: [^\n]*: suspended -> active", log()[n:]):
        failures.append("lifecycle: devices were not suspended and made active again around S3")
    dns_check(q)
    q.run("power status", r"out: [^\n]*slept    1 time")
    time.sleep(0.5); q.shot("16-after-sleep")
    time.sleep(0.5)
    px = open("target/shots/16-after-sleep.ppm", "rb").read()[-1280 * 800 * 3:]
    if len(set(px[i:i + 3] for i in range(0, len(px), 3 * 997))) < 50: failures.append("S3: display is blank after wake")
    # Already the admin after the wake sign-in, so the schedule is accepted at once.
    q.run("power schedule sleep 23:00 wake 07:00", r"out: [^\n]*wake   07:00")
    # The schedule itself: sleep in the current minute (guest clock is UTC, shown as UTC+2), wake at the next.
    # That minute's clock event has already gone to powerd, so this checks that a schedule arriving during its
    # own sleep minute still fires (the kernel passes a new schedule on within ten seconds). Set it early in a
    # minute so the minute does not end first.
    while not 5 <= time.gmtime().tm_sec <= 40: time.sleep(1)
    t = time.gmtime(time.time() + 2 * 3600)
    sl = f"{t.tm_hour:02}:{t.tm_min:02}"; t2 = time.gmtime(time.time() + 2 * 3600 + 60); wk = f"{t2.tm_hour:02}:{t2.tm_min:02}"
    n = q.mark(); q.run(f"power schedule sleep {sl} wake {wk}", r"out: [^\n]*wake   " + wk)
    wait_for(r"power: going to sleep \(ACPI S3\) for \d+ s, reason: schedule \(wake " + wk + r"\)", n, 90)
    wait_for(r"power: resumed from S3 after about \d+ s \(woken by RTC alarm\)", n, 150)
    wait_for(r"\npower: awake after about", n, 30)
    wait_for(r"lock: screen locked \(wake\)", n, 30)
    signin(q, "0000", "admin")
    q.run("power status", r"out: [^\n]*slept    2 time")
    q.run("power schedule off", r"out: [^\n]*removed")
    # Sleep from the sign-in screen, woken by the (virtual) power button.
    n = q.mark(); q.run("away"); wait_for(r"lock: screen locked \(away\)", n)
    n = q.mark(); q.click(530, 708); wait_for(r"lock: power Sleep", n)
    wait_for(r"power: going to sleep \(ACPI S3\) for 3600 s", n, 30)
    time.sleep(4); q.mon("system_wakeup", 1.0)
    wait_for(r"power: resumed from S3 after about \d+ s", n, 60)
    wait_for(r"lock: screen locked \(wake\)", n, 60)
    signin(q, "0000", "admin")
    q.run("power status", r"out: [^\n]*slept    3 time")
    # initd supervises powerd, the sole power authority: started by its unit, refused to anyone else; when it
    # ends, initd starts it again by the unit's policy and the kernel hands the new one the power port.
    m = re.search(r"power: powerd \(pid (\d+), uid 905, console/memory/messages only\) started by initd", log())
    if not m: failures.append("powerd: not started by initd")
    else:
        q.run("services", r"powerd\s+running\s+pid " + m.group(1) + r", started by initd \(port daemon, uid 905\)")
        q.run("run powerd", r"powerd is the sole authority for its domain: only initd starts it")
        n = q.mark(); q.run("end " + m.group(1), r"out: [^\n]*ended pid " + m.group(1))
        wait_for(r"initd: \[\d+ ms\] powerd: running \(pid " + m.group(1) + r"\) -> ", n, 10)
        m2 = wait_for(r"power: powerd \(pid (\d+), uid 905, console/memory/messages only\) started by initd", n, 30)
        if m2: q.run("power status", r"out: [^\n]*policy   powerd \(pid " + m2.group(1))
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot4 serial log")
    q.quit()

# ---------------- boot 5: open-source components (smoltcp HTTP server, RustCrypto PINs, miniz_oxide gzip)
NOTES = "# Notes\n\n- Ship AuraFS persistence test\n- Window manager: drag, focus, close\n- Shell: numbered call list\n\nRemember: Public files are readable by everyone; your home is yours alone.\n"
def boot5():
    import hashlib, urllib.request, urllib.error, threading
    q = Qemu("boot5")
    wait_for("First frame presented")
    wait_for(r"random: [^\n]*ChaCha20 DRBG")
    wait_for(r"net: smoltcp 0\.12")
    wait_for(r"dhcp: lease 10\.0\.2\.15")
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("unlock 1111", r"out: [^\n]*unlocked")
    q.run("wipe")
    q.run("pack ~/notes.md", r"out: [^\n]*miniz_oxide in ring 3")
    q.run("unpack ~/notes.md.gz ~/notes2.md", r"out: [^\n]*CRC-32 ok[^\n]*inflated in ring 3")
    q.run("unpack ~/notes.md", r"out: [^\n]*unpack: not a gzip file")
    want = hashlib.sha256(NOTES.encode()).hexdigest()
    q.run("sum ~/notes2.md", r"out: [^\n]*" + want)
    # Private files are ciphertext on disk; sharing the archive to Public stores it as plain bytes.
    q.run("move ~/notes.md.gz /public/notes.md.gz")
    q.run("net serve 80", r"only the admin")
    q.run("become admin 0000", r"admin")
    q.run("people", r"out: [^\n]*Argon2id")
    q.run("net serve 80", r"out: [^\n]*http server listening on 10\.0\.2\.15:80")
    def get(path):
        try:
            with urllib.request.urlopen("http://127.0.0.1:8081" + path, timeout=15) as r: return r.status, r.read().decode(errors="replace")
        except urllib.error.HTTPError as e: return e.code, ""
        except Exception as e: return 0, str(e)
    st, body = get("/welcome.txt"); print("http /welcome.txt", st, body[:60].replace("\n", " "))
    if st != 200 or "Welcome to the Public folder" not in body: failures.append(f"http welcome.txt: {st}")
    st, body = get("/Reports/"); print("http /Reports/", st)
    if st != 200 or "Annual report 2026.md" not in body: failures.append(f"http listing: {st}")
    st, body = get("/Reports/Annual%20report%202026.md"); print("http report", st)
    if st != 200: failures.append(f"http percent-decoded file: {st}")
    for bad in ("/../home/alice/notes.md", "/%2e%2e/home/alice/notes.md", "/nothing-here.txt"):
        st, body = get(bad); print("http", bad, st)
        if st not in (403, 404): failures.append(f"http {bad} returned {st}")
    res = []
    th = [threading.Thread(target=lambda: res.append(get("/welcome.txt")[0])) for _ in range(4)]
    for t in th: t.start()
    for t in th: t.join()
    print("http parallel:", res)
    if res.count(200) != 4: failures.append(f"http parallel: {res}")
    time.sleep(0.5); q.shot("18-http-server")
    q.run("wipe")
    q.run("net", r"out: [^\n]*http")
    q.run("repin 1234 5678", r"wrong PIN")
    q.run("become alice 1111", r"alice")
    q.run("repin 1111 4242", r"out: [^\n]*PIN changed")
    q.run("become alice 1111", r"wrong|denied|incorrect")
    q.run("become alice 4242", r"alice")
    q.run("sum ~/notes.md", r"out: [^\n]*" + want)
    global ALICE_PIN; ALICE_PIN = "4242"
    time.sleep(0.5); q.shot("17-open-source")
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot5 serial log")
    q.quit()
    subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "get", DISK, "/public/notes.md.gz", "target/notes.md.gz"])
    import gzip
    try:
        d = gzip.decompress(open("target/notes.md.gz", "rb").read()).decode()
        print("host gzip.decompress:", "match" if d == NOTES else "MISMATCH")
        if d != NOTES: failures.append("host gzip content mismatch")
    except Exception as e: failures.append(f"host gzip: {e}")

# ---------------- boot 6: security (encryption at rest, Argon2id, signed programs, NX/SMEP/SMAP)
def boot6():
    q = Qemu("boot6")
    wait_for("First frame presented")
    wait_for(r"\[ ok \] NX: EFER\.NXE on")
    wait_for(r"\[ ok \] SMEP on, SMAP on")
    wait_for(r"\[ ok \] smp: cpu1 SMEP on, SMAP on, [^\n]*same as cpu0")   # every CPU, not only the first
    wait_for(r"crypto: Argon2id PINs, XChaCha20-Poly1305 files, X25519 escrow, Ed25519 programs")
    wait_for(r"Aura Shell ready in user mode")  # /bin/aush itself passed the signature check
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("wipe")
    q.run("read ~/notes.md", r"out: # Notes")   # signing in unlocked them
    q.run("lock", r"out: [^\n]*locked")
    q.run("read ~/notes.md", r"out: [^\n]*encrypted and locked")
    q.run("unlock 9999", r"out: [^\n]*wrong PIN")
    t0 = time.time(); q.run("unlock " + ALICE_PIN, r"out: [^\n]*unlocked"); print(f"unlock (Argon2id under TCG) took about {time.time() - t0:.1f} s")
    q.run("read ~/notes.md", r"out: # Notes")
    q.run("vault", r"out: [^\n]*XChaCha20-Poly1305")
    q.run("random 32", r"out: [0-9a-f]{64}")
    q.run("trust", r"out: [^\n]*hello\s+valid")
    time.sleep(0.5); q.shot("19-security")
    q.run("wipe")
    # Signed programs: a faithful copy runs, an altered or renamed one is refused before loading.
    q.run("dup /bin/hello ~/hello")
    n = q.mark(); q.run("run ~/hello", r"proc: hello from user mode")
    q.run("add ~/hello tampered")
    q.run("run ~/hello", r"out: [^\n]*not signed by the AuroraOS build key; refused")
    q.run("dup /bin/hello ~/evil")
    q.run("run ~/evil", r"out: [^\n]*signature invalid")
    wait_for(r"\[deny\] exec evil: signature invalid", n)
    wait_for(r"toast: Untrusted program blocked", n)
    q.shot("25-toast")
    q.run("lock", r"out: [^\n]*locked")
    q.run("read ~/notes.md", r"out: [^\n]*encrypted and locked")
    q.run("read /public/welcome.txt", r"out: Welcome")
    time.sleep(0.5); q.shot("20-locked")
    q.run("wipe")
    q.run("become admin 0000", r"out: [^\n]*admin escrow: unlocked")
    q.run("read /home/bob/diary.txt", r"out: Dear diary")
    q.run("become alice", r"out: [^\n]*signed in as alice \(files unlocked\)")
    for _ in range(4): q.run("unlock 0001", r"out: [^\n]*wrong PIN")
    q.run("unlock 0001", r"out: [^\n]*paused for 30 s")
    q.run("unlock " + ALICE_PIN, r"out: [^\n]*try again in")
    time.sleep(0.5); q.shot("21-escrow-lockout")
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot6 serial log")
    q.quit()
    raw = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "raw", DISK, "/home/alice/notes.md"], capture_output=True, text=True).stdout
    print("host aurafs raw:", raw.strip().replace("\n", " | ")[:200])
    if "encrypted yes" not in raw or "23204e6f746573" in raw: failures.append("notes.md is not ciphertext on disk")
    cat = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "cat", DISK, "/home/alice/notes.md"], capture_output=True, text=True)
    print("host aurafs cat (no key):", (cat.stdout + cat.stderr).strip()[:120])
    if "Notes" in cat.stdout: failures.append("host tool read plaintext without a key")

# ---------------- boot 7: the 1.0 file system layer on a FAT32 disk made by mtools
def fat_host(*args):
    return subprocess.run(list(args), capture_output=True, text=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))

def fsck_nvme(when):
    subprocess.run(["dd", "if=" + NVME, "of=target/nvme-part.img", "bs=1M", "skip=1", "count=61", "status=none"])
    r = fat_host("fsck.fat", "-n", "target/nvme-part.img")
    print(f"host fsck.fat -n ({when}):", r.stdout.strip().splitlines()[-1] if r.stdout.strip() else r.stderr.strip())
    if r.returncode != 0: failures.append(f"fsck.fat ({when}): {r.stdout}{r.stderr}")

def boot7():
    if os.path.exists(NVME): fsck_nvme("after six boots")
    q = Qemu("boot7")
    wait_for("First frame presented")
    wait_for(r'vfs: mounted FAT32 "AURORA-DATA" nvme0n1p1 at /media/aurora-data \(admin\)')
    wait_for(r"vfs: mounted FAT16 [^\n]*read-only boot partition")
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("wipe")
    # New disks belong to the admin: alice cannot see or change them.
    q.run('read "/media/aurora-data/Read me first.txt"', r"out: [^\n]*no such file")
    q.run("volumes", r"out: [^\n]*no other disks")
    n = q.mark(); q.run("seek budget"); time.sleep(1.0)
    if "/media/" in log()[n:]: failures.append("seek showed an admin-only disk to alice")
    q.run("grant aurora-data everyone", r"out: [^\n]*only the admin")
    q.run("become admin 0000", r"admin")
    q.run("volumes", r"out: [^\n]*/media/aurora-data[^\n]*FAT32[^\n]*admin only")
    q.run("grant aurora-data everyone", r"out: [^\n]*now open to everyone")
    q.run("become alice " + ALICE_PIN, r"alice")
    q.run("wipe")
    # Read what mtools wrote, then write, append, copy, move, make and remove.
    q.run('read "/media/aurora-data/Read me first.txt"', r"out: Written on the host by mtools")
    q.run('put "/media/aurora-data/Projects/Notes from Aurora.md" First line from AuroraOS')
    q.run('add "/media/aurora-data/Projects/Notes from Aurora.md" Second line')
    q.run('read "/media/aurora-data/Projects/Notes from Aurora.md"', r"out: Second line")
    q.run('dup ~/notes.md "/media/aurora-data/notes copy.md"')
    q.run('read "/media/aurora-data/notes copy.md"', r"out: # Notes")
    q.run('move /media/aurora-data/budget.csv "/media/aurora-data/Projects/Budget 2027.csv"')
    q.run('nest "/media/aurora-data/Trip photos"')
    q.run("drop /media/aurora-data/Photos")
    q.run("look /media/aurora-data", r"out: [^\n]*Trip photos")
    q.run("seek holiday", r"out: [^\n]*Holiday plan 2027")
    q.run("seek budget", r"out: [^\n]*Budget 2027")
    q.run('put /media/qemu-vvfat/x.txt hi', r"out: [^\n]*no such file")   # the boot partition stays admin-only
    q.run("check", r"out: [^\n]*FAT32 check")
    q.run("disk", r"out: [^\n]*AURORA-DATA")
    time.sleep(0.5); q.shot("29-volumes")
    n = q.mark(); q.run("open /media/aurora-data/Projects"); wait_for(r"files: /media/aurora-data/Projects", n)
    time.sleep(1.0); q.shot("30-files-disks")
    # What others put there shows by itself. (Files is in front now.)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    n = q.mark(); q.run('put "/media/aurora-data/Projects/From elsewhere.txt" one'); wait_for(r"files: read again \(\d+ items\)", n, 20)
    time.sleep(0.5); q.shot("30-files-changed")
    n = q.mark(); q.mon("sendkey meta_l-spc"); wait_for(r"find: open", n)
    q.type("holiday", enter=False); wait_for(r'frame: find=true query="holiday"', n)
    time.sleep(1.0); q.shot("31-find-disk")
    q.mon("sendkey esc"); time.sleep(0.5)
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot7 serial log")
    q.quit()
    # Independent checks with dosfstools and mtools on the host.
    fsck_nvme("after AuroraOS edits")
    t = fat_host("mtype", "-i", NVME + "@@1M", "::/Projects/Notes from Aurora.md").stdout
    print("host mtype:", t.strip().replace("\n", " | "))
    if "First line from AuroraOS" not in t or "Second line" not in t: failures.append("host mtype: edited file content")
    d = fat_host("mdir", "-i", NVME + "@@1M", "-b", "-/", "::/").stdout
    print("host mdir:", ", ".join(l.rstrip("/").split("/")[-1] for l in d.splitlines()) if d else "(empty)")
    for want in ("Budget 2027.csv", "Trip photos", "notes copy.md", "Holiday plan 2027.md"):
        if want not in d: failures.append(f"host mdir: {want} missing")
    if "::/budget.csv" in d or "::/Photos" in d: failures.append("host mdir: moved or removed entries still present")


# ---------------- boot 8: ext4, NTFS, exFAT over USB, ISO 9660 hot plug
EXT4, NTFS, EXFAT, ISO = "target/linux-ext4.img", "target/windows-ntfs.img", "target/usb-exfat.img", "target/hotplug.iso"
def sh(cmd): return subprocess.run(cmd, shell=True, capture_output=True, text=True)

def fixture_sh(cmd):
    """A host setup failure must stop before the guest tests use an invalid image."""
    result = sh(cmd)
    if result.returncode:
        raise RuntimeError(f"host fixture command failed ({result.returncode}): {cmd}\n"
                           + (result.stdout + result.stderr)[-4000:])
    return result

def make_boot8_disks():
    require_fixture_tools(FILESYSTEM_HOST_TOOLS)
    for f in (EXT4, NTFS, EXFAT, ISO):
        if os.path.exists(f): os.remove(f)
    t = "target/b8src"; subprocess.run(["rm", "-rf", t]); os.makedirs(t + "/Documents/Recipes")
    now = "Made on Linux by mkfs.ext4. AuroraOS reads and writes this ext4 volume.\n"
    with open(t + "/Read me.txt", "w") as f: f.write("x" * len(now))
    with open(t + "/Documents/Recipes/sadza.md", "w") as f: f.write("# Sadza\nWhite maize meal, water, patience.\n")
    for i in range(300):  # indexed (htree) folder
        with open(f"{t}/Documents/note {i:03}.txt", "w") as f: f.write(f"note {i}\n")
    fixture_sh(f"truncate -s 64M {EXT4} && mkfs.ext4 -q -F -L 'Linux Home' -d {t} {EXT4}")
    # As if Linux had been cut off: what the file says is only in the journal yet.
    with open("target/b8-block", "w") as f: f.write(now.ljust(4096, "\0"))
    block = fixture_sh(f"debugfs -R 'blocks \"/Read me.txt\"' {EXT4}").stdout.strip()
    # debugfs can return success for a failed interactive command. This short
    # file must occupy exactly one positive block, not an empty/error response.
    if not re.fullmatch(r"[1-9][0-9]*", block):
        raise RuntimeError(f"boot8 host fixture: unexpected ext4 block list {block!r}")
    fixture_sh(f"printf 'jo -c -v 3\\njw -b {block} target/b8-block\\njc\\n' | debugfs -w {EXT4}")
    if "needs_recovery" not in fixture_sh(f"dumpe2fs -h {EXT4}").stdout: raise RuntimeError("boot8 host fixture: the ext4 volume's journal is empty")
    fixture_sh(f"truncate -s 16M {NTFS} && mkntfs -q -F -Q -L 'Windows Data' {NTFS}")
    with open("target/b8-win.txt", "w") as f: f.write("Written on the host by ntfs-3g. AuroraOS reads NTFS.\n")
    fixture_sh(f"ntfscp -q {NTFS} target/b8-win.txt 'From Windows.txt'")
    fixture_sh(f"truncate -s 32M {EXFAT} && mkfs.exfat -L Camera {EXFAT}")
    i = "target/b8iso"; subprocess.run(["rm", "-rf", i]); os.makedirs(i + "/Music")
    with open(i + "/Music/Track list.txt", "w") as f: f.write("1. Chimurenga\n2. Mbira dreams\n")
    fixture_sh(f"xorriso -as mkisofs -J -R -V AURORA_DISC -o {ISO} {i}")

def exfat_names(img):
    """Every name in an exFAT volume, read straight from the on-disk structures (independent of AuroraOS)."""
    import struct
    b = open(img, "rb").read()
    if b[3:11] != b"EXFAT   ": return []
    fat_off, heap_off, root = struct.unpack_from("<I", b, 80)[0], struct.unpack_from("<I", b, 88)[0], struct.unpack_from("<I", b, 96)[0]
    sec, clu = 1 << b[108], 1 << (b[108] + b[109])
    def chain(c, length=None, contiguous=False):
        out = []
        while 2 <= c < 0xFFFFFFF7 and len(out) < 1 << 16:
            out.append(c)
            if contiguous:
                if length is not None and len(out) * clu >= length: break
                c += 1
            else: c = struct.unpack_from("<I", b, fat_off * sec + 4 * c)[0]
        return b"".join(b[heap_off * sec + (x - 2) * clu: heap_off * sec + (x - 1) * clu] for x in out)
    names, seen = [], set()
    def walk(data):
        i = 0
        while i + 32 <= len(data):
            t = data[i]
            if t == 0: break
            if t == 0x85:
                n = data[i + 1]; attr = struct.unpack_from("<H", data, i + 4)[0]
                st = data[i + 32: i + 64]; nl = st[3]; first = struct.unpack_from("<I", st, 20)[0]; size = struct.unpack_from("<Q", st, 24)[0]
                name = b"".join(data[i + 64 + 32 * k + 2: i + 64 + 32 * k + 32] for k in range(n - 1)).decode("utf-16-le", "replace")[:nl]
                names.append(name)
                if attr & 0x10 and first not in seen:
                    seen.add(first); walk(chain(first, size, bool(st[1] & 2)))
                i += 32 * (n + 1); continue
            i += 32
    walk(chain(root))
    return names

def exfat_listing(img):
    help_result = sh("dump.exfat --help")
    # Match the short option itself, not a different option or prose with
    # "-s" inside it. Older exfatprogs has no directory listing.
    if re.search(r"(?<![\w-])-s(?![\w-])", help_result.stdout + help_result.stderr):
        return fixture_sh(f"dump.exfat -r -s / {img}").stdout
    return "\n".join(exfat_names(img))


def boot8():
    make_boot8_disks()
    q = Qemu("boot8", args=["-drive", f"if=ide,index=3,format=raw,file={EXT4}", "-drive", f"if=ide,index=4,format=raw,file={NTFS}"],
             USBIMG=EXFAT)
    wait_for("First frame presented")
    wait_for(r'vfs: mounted ext4 "Linux Home" sata3 at /media/linux-home \(admin\)')
    wait_for(r'vfs: mounted NTFS "Windows Data" sata4 at /media/windows-data \(admin, read-only\)')
    wait_for(r'vfs: mounted exFAT "Camera" usb\d+ at /media/camera \(admin\)')
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("wipe")
    q.run("become admin 0000", r"admin")
    q.run("volumes", r"out: [^\n]*/media/linux-home[^\n]*ext4")
    q.run('read "/media/linux-home/Read me.txt"', r"out: Made on Linux by mkfs.ext4")
    q.run('read "/media/windows-data/From Windows.txt"', r"out: Written on the host by ntfs-3g")
    q.run('put "/media/windows-data/x.txt" no', r"out: [^\n]*read-only")
    # ext4 writes, including a name in the indexed folder.
    q.run('put "/media/linux-home/Documents/From Aurora.txt" Written by AuroraOS on ext4')
    q.run('put "/media/linux-home/Documents/note 999.txt" added to an indexed folder')
    q.run('move "/media/linux-home/Documents/note 000.txt" "/media/linux-home/first note.txt"')
    # exFAT on the USB stick: write, then move a whole folder from ext4 to the stick.
    q.run('put "/media/camera/Hello from Aurora.txt" Written over USB to exFAT')
    q.run('move /media/linux-home/Documents/Recipes /media/camera/Recipes')
    q.run('read /media/camera/Recipes/sadza.md', r"out: [^\n]*White maize meal")
    q.run("look /media/linux-home/Documents", r"out: [^\n]*From Aurora")
    q.run("check", r"out: [^\n]*")
    # Hot plug: a USB stick holding an ISO 9660 image arrives, is read, then leaves.
    n = q.mark()
    q.mon(f"drive_add 0 if=none,id=hp0,file={ISO},format=raw,readonly=on", 0.5)
    q.mon("device_add usb-storage,bus=xhci.0,port=6,drive=hp0,id=hpstick", 1.0)
    wait_for(r"usb: usb\d+ plugged in", n, 60)
    wait_for(r'vfs: mounted ISO 9660 "AURORA_DISC" usb\d+ at /media/aurora-disc \(admin, read-only\)', n, 60)
    # devd (under initd) chose its driver; the kernel checked the name against the class.
    wait_for(r"devd: USB [0-9a-f:]+ at usb-\S+-6 is a storage device \(SCSI, bulk-only\); binding usb-storage", n, 10)
    wait_for(r"usb: usb-\S+-6 \([0-9a-f:]+, class 080650\) gets usb-storage \(chosen by devd\)", n, 10)
    # A keyboard and a mouse plugged in now are bound by devd as well, then leave.
    n = q.mark()
    q.mon("device_add usb-kbd,bus=xhci.0,port=5,id=hpkbd", 1.0)
    # (QEMU's xHCI numbers USB2 ports from 9: port 5 is xHCI port 13; port 4 would be the boot hub's port 12.)
    q.mon("device_add usb-mouse,bus=xhci.0,port=7,id=hpmouse", 1.0)
    wait_for(r"usb: usb-\S+-\d+ \([0-9a-f:]+, class 030101\) gets hid-keyboard \(chosen by devd\)", n, 30)
    wait_for(r"usb: usb-\S+-\d+ \([0-9a-f:]+, class 0301\w\w\) gets hid-mouse \(chosen by devd\)", n, 30)
    n = q.mark(); q.mon("device_del hpkbd", 1.0); q.mon("device_del hpmouse", 1.0)
    wait_for(r"usb: hot plug: device removed from port 13", n, 30)
    wait_for(r"usb: hot plug: device removed from port 15", n, 30)
    print("  usb: devd chose usb-storage, hid-keyboard and hid-mouse for devices plugged in after boot")
    q.run('read "/media/aurora-disc/Music/Track list.txt"', r"out: 1. Chimurenga")
    q.run("disk", r"out: [^\n]*")
    time.sleep(0.5); q.shot("32-disks-terminal")
    n = q.mark(); q.run("open /media"); wait_for(r"files: /media", n)
    time.sleep(1.0); q.shot("33-files-media")
    n = q.mark(); q.click(200, 300); wait_for(r"wm: focus Terminal", n)
    n = q.mark(); q.mon("device_del hpstick", 1.0)
    wait_for(r"vfs: usb\d+ unplugged, /media/aurora-disc removed", n, 60)
    wait_for(r"files: read again \(\d+ items\)", n, 20)
    q.run('read "/media/aurora-disc/Music/Track list.txt"', r"out: [^\n]*no such file")
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot8 serial log")
    q.quit()
    check_boot8_disks()


def check_boot8_disks():
    # Independent checks on the host.
    # Aurora was cut off as well: what it changed last is in the journal, for whoever comes next.
    if "needs_recovery" not in sh(f"dumpe2fs -h {EXT4}").stdout: failures.append("boot8: AuroraOS did not write ext4 through the journal")
    r = sh(f"e2fsck -E journal_only -fy {EXT4}")
    # e2fsck returns a bitmask: 1/2 mean corrected errors, 4 and above
    # mean uncorrected errors or an operational failure.
    if r.returncode & ~3: failures.append(f"boot8: journal replay failed ({r.returncode}): " + r.stdout + r.stderr)
    if "recovering journal" not in r.stdout + r.stderr: failures.append("boot8: e2fsck found no journal to recover: " + r.stdout + r.stderr)
    r = sh(f"e2fsck -fn {EXT4}"); print("host e2fsck -fn:", r.stdout.strip().splitlines()[-1] if r.stdout.strip() else r.stderr.strip())
    if r.returncode != 0: failures.append("e2fsck after AuroraOS edits: " + r.stdout + r.stderr)
    c = sh(f"debugfs -R 'cat \"/Documents/From Aurora.txt\"' {EXT4}").stdout; print("host debugfs cat:", c.strip())
    if "Written by AuroraOS on ext4" not in c: failures.append("debugfs: From Aurora.txt")
    if "Recipes" in sh(f"debugfs -R 'ls /Documents' {EXT4}").stdout: failures.append("debugfs: Recipes still on ext4 after the move")
    if "first note.txt" not in sh(f"debugfs -R 'ls /' {EXT4}").stdout: failures.append("debugfs: renamed note missing")
    r = sh(f"fsck.exfat -n {EXFAT}"); lines = (r.stdout + r.stderr).strip().splitlines()
    print("host fsck.exfat -n:", lines[-1] if lines else f"(exit {r.returncode}, no output)")
    if r.returncode != 0: failures.append(f"fsck.exfat after AuroraOS edits ({r.returncode}): " + r.stdout + r.stderr)
    d = exfat_listing(EXFAT)
    for want in ("Hello from Aurora.txt", "Recipes", "sadza.md"):
        if want not in d: failures.append(f"dump.exfat: {want} missing")

MEDIA, WAVOUT = "target/media-fat.img", "target/hda-out.wav"
SPOKEN = SPOKEN_OVER = None  # what the reader said in full in boot 9, and what while the Player played (for the voice check)

# Files that do not fit into the decoder at once: a song of four and a half minutes, a recording of 40 MiB, a film of 40 s.
# Every ten seconds of the first two sound at a pitch of their own, so the recording of the card tells where they were played.
LONG_MP3 = lambda s: 2000 + 50 * (s // 10)
LONG_WAV = lambda s: 500 + 50 * (s // 10)
def make_long_media(t):
    fixture_sh(f"ffmpeg -v error -y -f lavfi -i \"aevalsrc='0.3*sin(2*PI*(2000+50*floor(t/10))*t)':s=44100:d=270\" -ac 2 -c:a libmp3lame -b:a 128k {t}/long.mp3")
    fixture_sh(f"ffmpeg -v error -y -f lavfi -i \"aevalsrc='0.3*sin(2*PI*(500+50*floor(t/10))*t)':s=48000:d=220\" -ac 2 -c:a pcm_s16le {t}/long.wav")
    fixture_sh(f"ffmpeg -v error -y -f lavfi -i testsrc=size=160x120:rate=25:duration=40 -f lavfi -i sine=frequency=200:sample_rate=48000:duration=40 "
       f"-c:v libx264 -preset fast -pix_fmt yuv420p -g 25 -bf 2 -c:a aac -b:a 64k {t}/long.mp4")

# Pitches that must be in the recording for at least half a second, and ones that must not be.
LONG_HEARD, LONG_NEVER = [], []
def long_media(q):
    """The Player with those files: they start at once, and it goes where the person takes it."""
    bar = lambda part: (300 + 24 + int(part * 632), 70 + 540 - 86)
    def opened(name, what):
        n = q.mark(); q.type(f"open /media/media/{name}")
        m = wait_for(rf"player: open /media/media/{re.escape(name)} \(\d+ KiB\): [^\n]*{what}[^\n]* , (\d+) ms\n", n, 60)
        if m: print(f"player: {name} plays {m.group(1)} ms")
        return n
    def came(n, lo, hi, what):
        m = wait_for(r"player: at (\d+) ms of \d+", n, 20)
        if m and not lo <= int(m.group(1)) <= hi: failures.append(f"player: {what} went to {m.group(1)} ms, not {lo}-{hi}")
        return m
    opened("long.mp3", "MP3 44.1 kHz stereo")
    time.sleep(1.0)
    n = q.mark()
    for _ in range(3): q.mon("sendkey right", 0.1)
    # They add up, whether or not the decoder was as fast as the keys.
    t0 = time.time()
    while time.time() - t0 < 20 and not any(30000 <= int(x) < 40000 for x in re.findall(r"player: at (\d+) ms", log()[n:])): time.sleep(0.2)
    seen = re.findall(r"player: at (\d+) ms", log()[n:])
    if not seen or not 30000 <= int(seen[-1]) < 40000: failures.append(f"player: three steps of ten seconds came to {seen}")
    time.sleep(1.5); LONG_HEARD.append(LONG_MP3(30))
    n = q.mark(); q.click(*bar(0.8)); came(n, 214000, 218000, "a click at four fifths of long.mp3")
    time.sleep(1.5); q.shot("36-player-long"); LONG_HEARD.append(LONG_MP3(215)); LONG_NEVER.append(LONG_MP3(120))
    n = q.mark(); q.click(*bar(0.995)); came(n, 267000, 270000, "a click near the end of long.mp3")
    wait_for(r"player: finished /media/media/long.mp3", n, 30)
    n = q.mark(); q.mon("sendkey home", 0.3); came(n, 0, 0, "Home")
    n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
    opened("long.wav", "PCM 16-bit 48 kHz stereo")
    n = q.mark(); q.click(*bar(0.75)); came(n, 163000, 167000, "a click at three quarters of long.wav")
    time.sleep(1.5); LONG_HEARD.append(LONG_WAV(165))
    # Held and moved: it goes there once the button is up, and nowhere before.
    n = q.mark(); q.drag(*bar(0.75), *bar(0.25)); came(n, 53000, 57000, "the handle dragged to a quarter of long.wav")
    time.sleep(1.5); LONG_HEARD.append(LONG_WAV(55)); LONG_NEVER.append(LONG_WAV(110))
    if len(re.findall(r"player: go to", log()[n:])) != 1: failures.append("player: dragging went to more than the last place")
    # The daemon that mixes ends in the middle of it: the next one goes on where the song was.
    n = q.mark(); q.click(*bar(0.85)); came(n, 185000, 189000, "a click at 85 percent of long.wav")
    pid = re.findall(r"sound: soundd \(pid (\d+),", log())[-1]
    k = q.mark(); q.click(100, 300); wait_for(r"wm: focus Terminal", k)
    k = q.mark(); q.run(f"end {pid}", r"sound: soundd \(pid \d+\) ended", 10)
    wait_for(r"sound: soundd \(pid \d+, [^\n]*started by initd", k, 20); wait_for(r"sound: start\n", k, 10)
    time.sleep(7); LONG_HEARD.append(LONG_WAV(195))
    q.click(640, 90); time.sleep(0.5)
    n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
    opened("long.mp4", r"H\.264 / AVC 160x120")
    n = q.mark(); q.click(*bar(0.5)); came(n, 19000, 21000, "a click in the middle of long.mp4")
    time.sleep(1.0); q.shot("37-player-film")
    n = q.mark(); q.click(*bar(0.9)); came(n, 35000, 37000, "a click near the end of long.mp4")
    m = wait_for(r"player: finished /media/media/long.mp4: (\d+) frames presented, (\d+) dropped[^\n]*?(\d+) underruns", n, 30)
    if m: print(f"player: long.mp4 with two jumps: {m.group(1)} pictures, {m.group(2)} dropped, {m.group(3)} underruns")
    n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
    if re.search(r"cannot be read any further|the decoder \(pid \d+\) ended", log()[n:]): failures.append("player: a long file stopped")

def pitch_heard(pcm, hz):
    """The longest time (s) that a pure tone of this pitch goes on in the recording."""
    import math
    step, win = 4, 600    # 12 kHz, parts of 50 ms
    x = pcm[0::2 * step]
    k = 2 * math.cos(2 * math.pi * hz * step / 48000)
    run = best = 0
    for at in range(0, len(x) - win, win):
        a = b = 0.0; e = 0
        for v in x[at:at + win]: a, b = v + k * a - b, a; e += v * v
        tone = (a * a + b * b - k * a * b) * 2 / win
        run = run + 1 if e > 1e6 * win and tone > 0.8 * e else 0
        best = max(best, run)
    return best * 0.05

# Left a tone that goes up all the time, so that every place of it is like no other; right nothing. What else is mixed with it
# can be told from it: on the right there is only that.
SIDE_S = 16
def side_tone():
    import math
    return [round(8000 * math.sin(2 * math.pi * (300 + 40 * t) * t)) for t in (i / 48000 for i in range(48000 * SIDE_S))]
def make_side(path):
    import array, wave
    both = array.array("h", [x for v in side_tone() for x in (v, 0)])
    with wave.open(path, "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000); w.writeframes(both.tobytes())

def speech_done(q, n, secs=30):
    """The reader has said everything: what that was, frames of it so far."""
    m = wait_for(r"speech: done, \d+ announcement\(s\) and ([1-9]\d*) frames of sound", n, secs)
    if not m: failures.append("speech: the reader's announcement was not played"); return None, 0
    said = re.findall(r"speech: say ([^\n]*)", log()[n:].split("speech: done")[0])
    return (said[-1] if said else None), int(m.group(1))

def make_boot9_disk():
    require_fixture_tools(MEDIA_HOST_TOOLS)
    t = "target/b9src"; subprocess.run(["rm", "-rf", t]); os.makedirs(t)
    # Video: test pattern with a frame counter, a white flash and a 1 kHz beep
    # at the start of every second, so picture and sound can be lined up.
    fixture_sh(f"ffmpeg -v error -y -f lavfi -i testsrc=size=320x240:rate=25:duration=4 "
       f"-f lavfi -i \"aevalsrc='if(lt(mod(t,1),0.1),0.6*sin(2*PI*1000*t),0)':s=44100:d=4\" "
       f"-vf \"drawbox=w=iw:h=ih:color=white:t=fill:enable='lt(mod(t,1),0.1)'\" "
       f"-c:v mjpeg -q:v 4 -c:a pcm_s16le -ac 2 {t}/clip.avi")
    # Song: two voices with a decaying beat every half second (so the level meter moves).
    fixture_sh(f"ffmpeg -v error -y -f lavfi -i \"aevalsrc='0.7*exp(-5*mod(t,0.5))*sin(2*PI*220*t)+0.2*sin(2*PI*330*t)|"
       f"0.7*exp(-5*mod(t+0.25,0.5))*sin(2*PI*277*t)+0.2*sin(2*PI*440*t)':s=44100:d=5\" "
       f"-c:a libmp3lame -b:a 160k {t}/song.mp3")
    for ext in ("jpg", "bmp"):
        fixture_sh(f"ffmpeg -v error -y -f lavfi -i color=blue:size=160x120 -frames:v 1 -threads 1 {t}/still.{ext}")
    subprocess.run(["bash", "scripts/native-video-fixtures.sh", t], check=True)
    make_long_media(t)
    make_side(f"{t}/side.wav")
    if os.path.exists(MEDIA): os.remove(MEDIA)
    fixture_sh(f"truncate -s 128M {MEDIA} && mkfs.fat -F 32 -n MEDIA {MEDIA} && MTOOLS_SKIP_CHECK=1 mcopy -i {MEDIA} {t}/* ::/")

def wav_samples(path, channels, allow_open_size=False):
    """Read the host's PCM16 WAV oracle, rejecting invalid or truncated captures."""
    import struct
    with open(path, "rb") as f: b = f.read()
    def invalid(why): raise RuntimeError(f"host WAV {path}: {why}")
    if len(b) < 12 or b[:4] != b"RIFF" or b[8:12] != b"WAVE":
        invalid("not a RIFF/WAVE file")
    i = 12; fmt = None
    while i + 8 <= len(b):
        cid, n = b[i:i+4], struct.unpack_from("<I", b, i+4)[0]
        start = i + 8
        # QEMU 11.2's wav backend can leave sizes at 0 when QEMU quits.
        # Only the QEMU capture may use that convention, not the host oracle.
        if cid == b"data" and allow_open_size and n in (0, 0xFFFFFFFF):
            n = len(b) - start
        if n > len(b) - start: invalid(f"truncated {cid!r} chunk")
        if cid == b"fmt ":
            if n < 16: invalid("short format chunk")
            fmt = struct.unpack_from("<HHIIHH", b, start)
            if fmt != (1, channels, 48000, 48000 * channels * 2, channels * 2, 16):
                invalid(f"expected 48 kHz PCM16 with {channels} channel(s), got {fmt}")
        if cid == b"data":
            if fmt is None: invalid("data before format")
            if n == 0 or n % (channels * 2): invalid("empty or incomplete PCM frame")
            return fmt[:4], struct.unpack_from(f"<{n//2}h", b, start)
        i = start + n + (n & 1)
    invalid("no data chunk")


def decoded_audio_reference(path):
    """The reference decoder must finish successfully and provide stereo PCM."""
    r = subprocess.run(["cargo", "run", "-q", "-p", "aurora-media", "--example", "decode", "--", path], capture_output=True)
    if r.returncode:
        raise RuntimeError(f"host reference decode failed ({r.returncode}): {path}\n" +
                           r.stderr.decode(errors="replace")[-4000:])
    if not r.stdout or len(r.stdout) % 4:
        raise RuntimeError(f"host reference decode: empty or incomplete stereo PCM for {path}")
    return r.stdout

def sound_errors(want, pcm, off, lo, hi, step=1):
    """How far the recording is from what it should hold: the sum of squares of want[i] - pcm[i + off] for i in lo..hi, and the
    same with one gap of the emulator allowed for. QEMU's codec throws its whole 8192-byte buffer away when the host takes
    the sound too late ("drop buffer" in hw/audio/hda-codec.c): those 4096 samples are missing, and every other one is
    right."""
    lost, far = 4096, 1 << 32
    def err(o): return [(want[i] - pcm[i + o]) ** 2 if 0 <= i + o < len(pcm) else far for i in range(lo, hi, step)]
    before, after = err(off), err(off - lost)
    # The gap comes before the sample that the loop is at: that one and those thrown away with it are not in the
    # recording, and what follows them is found earlier.
    plain = cost = sum(before)
    skip = -(-lost // step); done, late = 0, sum(after[skip:])
    for x, y in zip(before, after[skip:]):
        cost = min(cost, done + late)
        done += x; late -= y
    return plain * step, cost * step

def boot9():
    make_boot9_disk()
    if os.path.exists(WAVOUT): os.remove(WAVOUT)
    q = Qemu("boot9", args=["-drive", f"if=ide,index=3,format=raw,file={MEDIA}"],
             AUDIODEV=f"wav,id=snd0,path={WAVOUT},out.frequency=48000,out.channels=2,out.format=s16", HDA_OPTS=hda_untimed())
    wait_for("First frame presented")
    wait_for(r"audio: codec [^\n]*DAC")
    wait_for(r"audio: 48 kHz 16-bit stereo output stream ready")
    wait_for(r'vfs: mounted FAT32 "MEDIA" sata3 at /media/media')
    q.home()
    signin(q)
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("wipe")
    q.run("become admin 0000", r"admin")
    time.sleep(1.5)  # keys typed while the session changes can be lost (as in the app-permissions test)
    n = q.mark(); q.type("open /media/media/clip.avi")
    wait_for(r"player: open /media/media/clip.avi [^\n]*Motion JPEG 320x240, 25 fps[^\n]*HD Audio", n, 60)
    time.sleep(1.6); q.shot("34-player-video")
    m = wait_for(r"player: finished /media/media/clip.avi: (\d+) frames presented, (\d+) dropped, max A/V skew (\d+) ms, clock (\d+) ms \(HD Audio stream position, (\d+) underruns", n, 60)
    if m:
        pres, drop, skew, under = int(m.group(1)), int(m.group(2)), int(m.group(3)), int(m.group(5))
        print(f"host: video {pres} presented, {drop} dropped, max skew {skew} ms, {under} audio underruns")
        if under: failures.append(f"player: {under} audio underruns")
        if pres < 50: failures.append(f"player: only {pres} of 100 frames presented")
        if pres + drop != 100: failures.append(f"player: {pres}+{drop} frames, expected 100")
        if skew > 40: failures.append(f"player: A/V skew {skew} ms is more than one frame")
    # A frame the decoder refused is still counted as presented (the Player shows the last good one), so the
    # count alone does not tell: every frame of this clip must decode.
    bad = re.findall(r"player: frame \d+: ([^\n]*)", log()[n:])
    if bad: failures.append(f"player: {len(bad)} frame(s) of clip.avi did not decode, first: {bad[0]}")
    n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
    n = q.mark(); q.type("open /media/media/song.mp3")
    wait_for(r"player: open /media/media/song.mp3 [^\n]*MP3 44.1 kHz stereo", n, 60)
    time.sleep(2.0); q.shot("35-player-audio")
    wait_for(r"player: finished /media/media/song.mp3", n, 60)
    # The decoder runs as its own process: ending it mid-file stops the Player with an error, not the kernel.
    n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
    n = q.mark(); q.type("open /media/media/clip.avi")
    m = wait_for(r"player: decoding in mediad \(pid (\d+), uid 902, console/memory/messages only\)", n, 60)
    if m:
        dpid = m.group(1)
        # It has the file and plays it: a decoder ended before that never began ("cannot open").
        wait_for(r"player: open /media/media/clip.avi \(\d+ ms\)", n, 30)
        # One Alt-Tab at a time: wait for the focus it gives before deciding on another (a second one sent before
        # the first is seen moves the focus past the Terminal).
        for _ in range(4):
            k = q.mark(); q.mon("sendkey alt-tab", 0.3)
            t0 = time.time()
            while time.time() - t0 < 5 and not re.search(r"wm: focus \S+", log()[k:]): time.sleep(0.2)
            seen = re.findall(r"wm: focus (\S+)", log()[k:])
            if seen and seen[-1] == "Terminal": break
        q.type(f"kill {dpid}")
        wait_for(rf"player: the decoder \(pid {dpid}\) ended; playback of /media/media/clip.avi stopped", n, 30)
        if re.search(r"player: finished /media/media/clip.avi", log()[n:]):
            failures.append("player: the clip finished although its decoder was ended")
        for _ in range(4):
            k = q.mark(); q.mon("sendkey alt-tab", 0.6)
            if re.search(r"wm: focus Player", log()[k:]): break
        k = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", k, 30)
        for _ in range(4):
            k = q.mark(); q.mon("sendkey alt-tab", 0.6)
            if re.search(r"wm: focus Terminal", log()[k:]): break
        # Something open again for the next step to close.
        k = q.mark(); q.type("open /media/media/song.mp3")
        wait_for(r"player: open /media/media/song.mp3", k, 60)
    # Pictures open in the app for them.
    n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
    q.run("permit pictures files.read", r"out: [^\n]*pictures may now use: files\.read")
    for ext, label in (("jpg", "JPEG"), ("bmp", "BMP")):
        n = q.mark(); q.run(f"open /media/media/still.{ext}")
        wait_for(r"proc: pictures: " + label + r" 160x120", n, 30); wait_for(r"proc: pictures: read 160x120 in \d+ ms(?=\s)", n, 30)
        n = q.mark(); q.mon("sendkey ctrl-w", 0.5); wait_for(r'wm: app window "still\.' + ext + r'" gone', n, 30)
    for name, codec, depth in (("avc.mp4", "H.264 / AVC", 8), ("hevc.mp4", "H.265 / HEVC", 8),
                               ("hevc-aac.mp4", "H.265 / HEVC", 8),
                               ("avc.h264", "H.264 / AVC", 8), ("hevc.hevc", "H.265 / HEVC", 8),
                               ("main10.mp4", "H.265 / HEVC", 10)):
        if name != "avc.mp4": n = q.mark(); q.mon("sendkey esc", 0.5); wait_for(r"player: closed", n, 30)
        n = q.mark()
        path = f"/media/media/{name}"
        q.type(f"open {path}")
        aac = name in ("avc.mp4", "hevc-aac.mp4")
        label = ("AAC-LC 44.1 kHz mono" if name == "avc.mp4" else "AAC-LC 48 kHz stereo") if aac else "No sound track"
        clock = "HD Audio clock" if aac else "timer clock"
        wait_for(r"player: open " + re.escape(path) + r" [^\n]*" + re.escape(codec) +
                 rf" 96x64, {depth}-bit[^\n]*{re.escape(label)}[^\n]*Native software video, {clock} , 900 ms", n, 30)
        master = r"HD Audio stream position, (\d+) underruns" if aac else "system timer"
        done = (r"player: finished " + re.escape(path) +
                rf": (\d+) frames presented, (\d+) dropped, max presentation delay (\d+) ms, clock \d+ ms \({master}\)")
        m = wait_for(done, n, 30)
        if m:
            presented, dropped, skew = map(int, m.groups()[:3])
            if presented < 12 or presented + dropped != 18:
                # mediad's own notes (slow steps, a stalled sound position) say why pictures were late.
                notes = re.findall(r"mediad: [^\n]*", log()[n:])[:6]
                failures.append(f"player: {name} presented {presented}, dropped {dropped}, expected 18 pictures" + (f" ({'; '.join(notes)})" if notes else " (no mediad notes)"))
            if aac and (int(m.group(4)) or skew > 50):
                failures.append(f"player: {name} had {m.group(4)} underruns or excessive skew ({skew} ms)")
        if name in ("main10.mp4", "hevc-aac.mp4") and m:
            n = q.mark()
            q.mon("sendkey spc", 0.15 if aac else 0.5)
            if aac and wait_for(r"av: frame \d+ at clock \d+ ms", n, 5):
                pn = q.mark()
                q.mon("sendkey spc", 0.15)
                if wait_for(r"player: pause", pn, 5):
                    # A paused clip must not finish while its clock is stopped.
                    q.mon("info status", 1.0)
                    if re.search(done, log()[n:]):
                        failures.append(f"player: {name} finished while paused")
                    q.mon("sendkey spc", 0.15)
                    wait_for(r"player: play", pn, 5)
            replay = wait_for(done, n, 30)
            if replay and (sum(map(int, replay.groups()[:2])) != 18 or (aac and int(replay.group(4)))):
                failures.append(f"player: {name} replay did not process all pictures or had an underrun")
    # Presentation: pictures went from the decoder straight to desktopd (one copy), and frames copied less
    # than the whole screen each time.
    n = q.mark()
    q.mon("sendkey esc", 0.5)
    wait_for(r"player: closed", n, 30)
    q.run("display", r"out: [^\n]*pictures: \d+ KiB copied once")
    tail = log()[n:]
    mp = re.search(r"pictures: (\d+) KiB copied once", tail)
    if mp and int(mp.group(1)) == 0: failures.append("presentation: no picture was copied from the decoder to desktopd")
    mc = re.search(r"copied: (\d+) KiB from desktopd, (\d+) KiB to the screen, (\d+) KiB to the device \(the whole screen every frame: (\d+) KiB\)", tail)
    if not mc: failures.append("presentation: display did not report what was copied")
    else:
        pulled, shown, _, whole = map(int, mc.groups())
        print(f"presentation: {pulled} KiB pulled, {shown} KiB presented, whole screen each frame would be {whole} KiB")
        if pulled >= whole: failures.append(f"presentation: {pulled} KiB copied from desktopd, no less than the whole screen every frame ({whole} KiB)")
    long_media(q)
    # The screen reader's voice: speechd (started by initd) says the announcement on the card; the host finds the
    # same sound, made by the same synthesizer, in the recording below.
    for d, uid in (("sound: soundd", 912), ("speech: speechd", 908)):
        if not re.search(rf"\[ ok \] {d} \(pid \d+, uid {uid}, console/memory/messages only\) started by initd", log()): failures.append(f"{d} was not started by initd")
    wait_for(r"sound: stop after \d+ frames\n", log().rfind("sound: start"), 10)
    global SPOKEN, SPOKEN_OVER
    n = q.mark()
    q.run("a11y reader on", r"reader: Screen reader on")
    SPOKEN, words = speech_done(q, n)
    # The card stops soon after the last word.
    end = wait_for(r"speech: done[^\n]*\n(?:[^\n]*\n)*?[^\n]*sound: stop after (\d+) frames", n, 10)
    extra = (int(end.group(1)) - words) / 48000 if end else None
    print(f"speech: the card ran {extra:.2f} s past the last word" if end else "speech: no stop line")
    if extra is None or not 0.5 < extra < 2: failures.append(f"speech: the card ran on after the last word ({extra} s)")
    if not SPOKEN or "Screen reader on" not in log()[n:].split("speech: done")[0]: failures.append(f"speech: speechd was not given the announcement ({SPOKEN})")
    k = q.mark(); q.run("a11y reader off", r"a11y: screen reader off")
    # It says that as well. Others stay quiet for half a second after its last word, and a song that begins then would too.
    wait_for(r"speech: say Screen reader off(?:.|\n)*?speech: done", k, 20); time.sleep(1.0)
    # It speaks while the Player plays, which goes on, quieter meanwhile.
    n = q.mark(); q.type("open /media/media/side.wav")
    wait_for(r"player: open /media/media/side.wav [^\n]*48 kHz stereo", n, 60)
    q.click(100, 300); wait_for(r"wm: focus Terminal", n)
    time.sleep(1.5)
    k = q.mark(); q.run("a11y reader on", r"reader: Screen reader on")
    SPOKEN_OVER, _ = speech_done(q, k)
    q.run("a11y reader off", r"a11y: screen reader off")
    m = wait_for(r"player: finished /media/media/side.wav: clock (\d+) ms \(HD Audio stream position, (\d+) underruns", n, 30)
    if m and (int(m.group(2)) or not SIDE_S * 1000 <= int(m.group(1)) <= SIDE_S * 1000 + 200): failures.append(f"sound: side.wav under the reader's voice ended at {m.group(1)} ms with {m.group(2)} underruns")
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot9 serial log")
    q.quit()
    # Host check: what the emulated sound card played, against the decoder's own output.
    fmt, pcm = wav_samples(WAVOUT, 2, allow_open_size=True)
    print("host: wav", fmt, len(pcm) // 2, "frames")
    for hz, want in [(h, True) for h in LONG_HEARD] + [(h, False) for h in LONG_NEVER]:
        s = pitch_heard(pcm, hz)
        if (s >= 0.5) != want: failures.append(f"audio: {hz} Hz was {'not ' if want else ''}heard ({s:.2f} s): the Player was not where it was taken")
    exp = decoded_audio_reference("target/b9src/clip.avi")
    import struct
    e = struct.unpack(f"<{len(exp)//2}h", exp)
    # The first beep marks where the clip started on the card.
    def first_loud(x):
        for i in range(0, len(x), 2):
            if abs(x[i]) > 4000: return i
        return -1
    a, b = first_loud(pcm), first_loud(e)
    if a < 0 or b < 0 or len(e) < 48000 * 2 * 3: failures.append("audio: no beep found in the card's output"); return
    # The clip beeps once a second, so a beep alone does not say where the clip started: try each beep onset in the
    # recording (a loud sample after a quiet half second) and keep the best match of the clip's first 3 s. Once,
    # the first loud sample was not the clip's first beep and the check compared the wrong seconds (-0.0 dB,
    # 2026-12-23; docs/FLAKY-TESTS.md).
    onsets, quiet = [], 0
    for i in range(0, len(pcm), 2):
        if abs(pcm[i]) > 4000:
            if quiet >= 24000: onsets.append(i)
            quiet = 0
            if len(onsets) >= 12: break
        else: quiet += 1
    if a not in onsets: onsets.insert(0, a)
    # A beep right after other sound has no quiet before it: the seconds before each onset are candidates too.
    onsets = sorted({o - k * 48000 * 2 for o in onsets for k in range(4) if o - k * 48000 * 2 >= 0})
    seg = slice(b, b + 48000 * 2 * 3)
    num = sum(v * v for v in e[seg])
    import math
    best = (-1e9, a)
    for at in onsets:
        off = at - b
        if off + seg.stop > len(pcm): continue
        den = sum((e[i] - pcm[i + off]) ** 2 for i in range(seg.start, seg.stop, 7)) * 7 or 1
        best = max(best, (10 * math.log10(num / den), at))
    off = best[1] - b
    den, cost = sound_errors(e, pcm, off, seg.start, seg.stop)
    snr = 10 * math.log10(num / (den or 1))
    print(f"host: audio out matches decoded track, SNR {snr:.1f} dB over 3 s (clip found at {best[1] / 2 / 48000:.2f} s in the recording, {len(onsets)} beep onset(s) tried)")
    if snr < 40:
        gap = 10 * math.log10(num / (cost or 1))
        print(f"host: with one lost codec buffer of the emulator (2048 frames) allowed for, SNR {gap:.1f} dB")
        if gap < 40: failures.append(f"audio: card output SNR {snr:.1f} dB")
    for name, mono in (("avc.mp4", True), ("hevc-aac.mp4", False)):
        cmd = ["ffmpeg", "-nostdin", "-v", "error", "-i", f"target/b9src/{name}", "-map", "0:a:0"]
        if mono: cmd += ["-af", "pan=stereo|c0=c0|c1=c0"]
        ref = subprocess.check_output(cmd + ["-ar", "48000", "-c:a", "pcm_s16le", "-f", "s16le", "-"])
        expected = struct.unpack(f"<{len(ref)//2}h", ref)
        # Match a sparse fingerprint from the chirp against the recording, then
        # refine to a sample-aligned offset and score half a second in stereo. Each half of it is looked for by itself:
        # a lost codec buffer between them moves the second one.
        from heapq import nlargest
        start, end = 4800, 28800
        def places(lo, hi):
            taps = [(i * 2, expected[i * 2] // 256) for i in range(lo, hi, 313)]
            # Every second place: a chirp that is four samples off matches nothing, and in steps of eight the right place
            # fell between two tries in some recordings.
            return nlargest(48, range(max(0, a // 2 + 48000 * 3), len(pcm) // 2 - end, 2), key=lambda i: sum(pcm[i * 2 + j] * x for j, x in taps))
        second = places((start + end) // 2, end)
        coarse = set(places(start, (start + end) // 2) + second + [i + 2048 for i in second])
        if not coarse:
            failures.append(f"audio: no recorded span for {name}")
            continue
        # A sparse dot product can favor a louder one-sample shift. Refine
        # with a stereo error metric before judging waveform fidelity.
        near = {k: sound_errors(expected, pcm, k * 2, start * 2, end * 2, 37)
                for k in {i + d for i in coarse for d in range(-2, 3)} if 0 <= k < len(pcm) // 2 - end}
        pwr = sum(x*x for x in expected[start * 2:end * 2])
        # The place that fits as it is, if there is one. A lost buffer is allowed for only after that: a place 2048 frames
        # late, with the gap right at its start, fits just as well and was taken for the right one once (2026-12-25).
        lag = min(near, key=lambda k: near[k][0])
        if near[lag][0] * 37 * 1000 > pwr: lag = min(near, key=lambda k: min(near[k]))
        err, cost = sound_errors(expected, pcm, lag * 2, start * 2, end * 2)
        snr, gap = (10 * math.log10(pwr / max(x, 1)) for x in (err, cost))
        print(f"host: HDA {name} waveform {snr:.1f} dB against FFmpeg")
        if snr < 30:
            print(f"host: with one lost codec buffer of the emulator (2048 frames) allowed for, {gap:.1f} dB")
            if gap < 30: failures.append(f"audio: HDA {name} waveform SNR {snr:.1f} dB")
    # What the reader said ("Screen reader on" and the focus after it): the synthesizer is deterministic, so the card must have
    # played exactly what the host's copy of it makes (both channels carry the same voice).
    from array import array
    left, right = array("h", pcm[0::2]), array("h", pcm[1::2])
    def voice_at(text, channel, what, last=False):
        """Where the voice is in one channel (the first or the last time it says this), and how long."""
        subprocess.run(["cargo", "run", "-q", "--release", "-p", "aurora-speech", "--example", "say", "--", "target/b9-speech.wav", text or "Screen reader on"], check=True, capture_output=True)
        voice = list(wav_samples("target/b9-speech.wav", 1)[1])
        while voice and voice[-1] == 0: voice.pop()
        if len(voice) < 24000: failures.append("speech: the host synthesizer made no sound"); return None
        # Bit for bit: find 64 samples of its loudest part.
        top = max(range(64, len(voice) - 64), key=lambda i: abs(voice[i]))
        raw, part = channel.tobytes(), array("h", voice[top - 32:top + 32]).tobytes()
        at = raw.rfind(part) if last else raw.find(part)
        lag = at // 2 - (top - 32) if at >= 0 and at % 2 == 0 else -1
        if lag < 0 or lag + len(voice) > len(channel): failures.append(f"speech: the reader's voice {what} is not in the recording"); return None
        err = sum((x - y) ** 2 for x, y in zip(voice, channel[lag:]))
        snr = 10 * math.log10(sum(x * x for x in voice) / max(err, 1))
        print(f"host: screen reader voice {what} found at {lag / 48000:.2f} s, {len(voice) / 48:.0f} ms, SNR {snr:.1f} dB against the synthesizer")
        if snr < 30: failures.append(f"speech: the card played the reader's voice {what} at SNR {snr:.1f} dB")
        return lag, len(voice)
    voice_at(SPOKEN, left, "alone, left,")
    voice_at(SPOKEN, right, "alone, right,")
    under = voice_at(SPOKEN_OVER, right, "over the Player", last=True)
    # The tone under it: as it is in the file before and after, a quarter as loud meanwhile, and nothing of it left out.
    tone = side_tone()
    at = left.tobytes().find(array("h", tone[24000:24064]).tobytes())
    if at < 0 or at % 2: failures.append("sound: side.wav is not in the recording")
    elif under:
        lag, lost = at // 2 - 24000, 0
        def fits(k, n, quarter):
            """Whether the tone is there from its frame k on. (A codec buffer the emulator lost moves everything after it.)"""
            nonlocal lost
            want = [v >> 2 if quarter else v for v in tone[k:k + n]]
            for more in range(3 - lost):
                o = lag + k - 2048 * (lost + more)
                if all(a - b == w for a, b, w in zip(left[o:o + n], right[o:o + n], want)): lost += more; return True
            return False
        begin, end = under[0] - lag, under[0] - lag + under[1]
        spots = [("before the voice", k, False) for k in (4800, 24000)] + [("under the voice", int(begin + (end - begin) * p), True) for p in (0.2, 0.5, 0.8)] + [("after the voice", k, False) for k in (48000 * SIDE_S - 48000, 48000 * SIDE_S - 9600)]
        wrong = [f"{what} at {k / 48000:.2f} s" for what, k, q4 in spots if not fits(k, 4800, q4)]
        print(f"host: side.wav is in the recording from {lag / 48000:.2f} s on, the voice over it from {begin / 48000:.2f} to {end / 48000:.2f} s of it; {len(spots) - len(wrong)} of {len(spots)} places bit for bit, {lost} codec buffer(s) lost by the emulator")
        if wrong or lost > 1: failures.append(f"sound: side.wav was not played as it should be {', '.join(wrong)} ({lost} buffers lost)")
    if not re.search(r"sound: start\n", log()): failures.append("audio: no start of the sound card was logged")
    if "sound: the card did not start" in log(): failures.append("audio: the sound card did not start when it was asked to")

# ---------------- boot 10: install media + virtio-gpu shown by the user-mode driver
INSTALL, ROOT10 = "target/aurora-install-test-serial.img", "target/b10-root.img"

def lit(path):
    """Share of pixels in a screendump that are not near-black."""
    from PIL import Image
    im = Image.open(path).convert("L").resize((160, 100))
    px = im.get_flattened_data() if hasattr(im, "get_flattened_data") else im.getdata()
    return sum(1 for v in px if v > 24) / (160 * 100)

def check_lit(name, least=0.2):
    f = f"target/shots/{name}.ppm"
    for _ in range(20):
        if os.path.exists(f) and os.path.getsize(f) > 1000: break
        time.sleep(0.3)
    try: v = lit(f)
    except Exception as e: failures.append(f"{name}: unreadable screendump ({e})"); return
    print(f"host: {name}: {v:.0%} of the screen lit")
    if v < least: failures.append(f"{name}: screen is dark ({v:.0%} lit); the display driver showed nothing")

def boot10():
    if os.path.exists(ROOT10): os.remove(ROOT10)
    # Two outputs: the driver mirrors the desktop on the second one.
    q = Qemu("boot10", BOOT="media", VGA="virtio", VGA_OUTPUTS="2", DISK=ROOT10)
    wait_for(r"UEFI GOP 1280x800 Blt only \(no framebuffer\)")
    wait_for(r"drivers: staged radeon-rv100-1\.adp from /media/aurora-boot/aurora/drivers")
    wait_for(r"drivers: staged virtio-gpu-1\.adp from /media/aurora-boot/aurora/drivers")
    wait_for(r"drivers: selected virtio-gpu-1\.adp \(exact PCI ID, version 1\)")
    m = wait_for(r"drivers: started virtio-gpu for (\S+) Virtio GPU[^\n]* as pid (\d+) \(ring 3")
    wait_for(r"virtio-gpu: scanout 0 shows resource 1 \(1280x800 B8G8R8X8\) backed by the kernel screen buffer")
    wait_for(r"\[ ok \] virtio-gpu: 2 scanouts; the desktop is mirrored on scanout 1 \(\d+x\d+")
    wait_for("First frame presented")
    pid = m.group(2) if m else "0"
    q.home(); time.sleep(1.0); q.shot("36-virtio-signin"); check_lit("36-virtio-signin")
    signin(q, "1111")   # fresh root disk: default PIN, whatever boot 6 changed
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("wipe")
    q.run("become admin 0000", r"admin")
    q.run("drivers", r"virtio-gpu\s+\S+\s+" + pid + r"\s+running")
    wait_for(r"out: \s*staged: virtio-gpu-1\.adp", timeout=20)
    # The driver is told to send only what changed: less than the whole screen every frame.
    n = q.mark(); q.run("display", r"out: [^\n]*KiB to the device")
    md = re.search(r"copied: \d+ KiB from desktopd, \d+ KiB to the screen, (\d+) KiB to the device \(the whole screen every frame: (\d+) KiB\)", log()[n:])
    if not md or int(md.group(1)) == 0 or int(md.group(1)) >= int(md.group(2)):
        failures.append(f"presentation: virtio-gpu was sent {md.groups() if md else 'nothing reported'} (KiB sent, whole screen every frame)")
    q.run("tasks", r"driver\s+\S+[^\n]*virtio-gpu")
    # Capability inspection (roadmap 7.2): the driver's row shows the device it was granted and its DMA confinement.
    q.run("tasks", r"out: [^\n]*virtio-gpu\s+[^\n]*?\s-\s+[0-9a-f]{2}:[0-9a-f]{2}\.\d 1af4:[0-9a-f]{4} \[mem [^\n]*\] DMA (?:not )?confined")
    time.sleep(1.0); q.shot("37-virtio-drivers"); check_lit("37-virtio-drivers")
    # A driver that ends is started again; the screen comes back.
    n = q.mark(); q.run(f"end {pid}", r"ended pid " + pid)
    m2 = wait_for(r"drivers: virtio-gpu \(pid " + pid + r"\) ended; restarted as pid (\d+) \(restart 1 of 3\)", n, 30)
    wait_for(r"virtio-gpu: scanout 0 shows resource 1", n, 30)
    if m2: q.run("drivers", r"virtio-gpu\s+\S+\s+" + m2.group(1) + r"\s+running\s+1")
    # Lifecycle: the crash takes the device back to assigned; the new driver makes it active again.
    if not re.search(r"lifecycle: \S+ virtio-gpu: active -> assigned[\s\S]*lifecycle: \S+ virtio-gpu: assigned -> active", log()):
        failures.append("lifecycle: virtio-gpu did not go active -> assigned -> active over its restart")
    time.sleep(1.0); q.shot("38-virtio-restarted"); check_lit("38-virtio-restarted")
    # Sleep and wake: the driver sets the device up again.
    n = q.mark(); q.type("power sleep 6")
    if s3_resumed(q, n, 90):
        wait_for(r"resume: screen buffer kept; display driver asked to set its device up again", n, 30)
        wait_for(r"virtio-gpu: set up again after wake: scanout 0 shows resource 1", n, 30)
        time.sleep(2.0); q.shot("39-virtio-after-sleep"); check_lit("39-virtio-after-sleep")
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in boot10 serial log")
    q.quit()
    # Second boot from the same media: the installed drivers are current.
    q = Qemu("boot10b", BOOT="media", VGA="virtio", DISK=ROOT10)
    wait_for(r"drivers: virtio-gpu-1\.adp already staged")
    wait_for(r"virtio-gpu: scanout 0 shows resource 1")
    q.quit()
    # Altered hardware ID in the package: refuse before staging and preserve
    # the previously installed copy. A clean disk must not start the driver.
    bad = "target/b10-bad.img"
    import shutil; shutil.copy(INSTALL, bad)
    package = "virtio-gpu-1.adp"
    with open("target/signed/" + package, "rb") as f: body = bytearray(f.read())
    body[len(b"AURDRV1\n")] ^= 0x01
    with open("target/b10-" + package, "wb") as f: f.write(body)
    subprocess.run(["mcopy", "-o", "-i", bad + "@@1M", "target/b10-" + package, "::/aurora/drivers/" + package], env=dict(os.environ, MTOOLS_SKIP_CHECK="1"), check=True)
    q = Qemu("boot10c", BOOT="media", BOOTIMG=bad, VGA="virtio", DISK=ROOT10)
    wait_for(r"\[deny\] exec virtio-gpu-1\.adp: signature invalid")
    wait_for(r"\[deny\] drivers: rejected virtio-gpu-1\.adp before staging")
    wait_for(r"virtio-gpu: scanout 0 shows resource 1")
    q.quit()
    clean = "target/b10-bad-root.img"
    if os.path.exists(clean): os.remove(clean)
    q = Qemu("boot10d", BOOT="media", BOOTIMG=bad, VGA="virtio", DISK=clean)
    wait_for(r"\[deny\] drivers: rejected virtio-gpu-1\.adp before staging")
    wait_for(r"drivers: no usable staged display package")
    wait_for("First frame presented")
    time.sleep(1)
    if re.search(r"virtio-gpu: scanout 0", log()): failures.append("altered driver ran")
    q.quit()
    os.remove(bad)

def boot_radeon():
    """Boot with only QEMU's RV100, no GOP, and both display packages present."""
    root = "target/radeon-test-root.img"
    if os.path.exists(root): os.remove(root)
    q = Qemu("radeon", BOOT="media", VGA="rv100", DISK=root)
    try:
        wait_for(r"no UEFI GOP; using 1280x800 RAM screen buffer", timeout=90)
        for p in ("radeon-rv100", "virtio-gpu"):
            wait_for(rf"drivers: staged {p}-1\.adp from /media/aurora-boot/aurora/drivers", timeout=20)
        wait_for(r"drivers: selected radeon-rv100-1\.adp \(exact PCI and subsystem ID, version 1\)", timeout=20)
        wait_for(r"drivers: started radeon-rv100 [^\n]* as pid (\d+) \(ring 3", timeout=20)
        wait_for(r"radeon-rv100: 1280x800 BGRX scanout on QEMU RV100", timeout=20)
        wait_for("First frame presented", timeout=20)
        q.home()
        q.shot("40-radeon-signin"); check_lit("40-radeon-signin")
        signin(q, "1111")
        n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n, 20)
        q.run("drivers", r"radeon-rv100\s+\S+\s+\d+\s+running")
        q.shot("41-radeon-desktop"); check_lit("41-radeon-desktop")
        from PIL import Image, ImageChops
        with Image.open("target/shots/40-radeon-signin.ppm") as before, Image.open("target/shots/41-radeon-desktop.ppm") as after:
            if before.size != (1280, 800) or after.size != (1280, 800):
                failures.append("Radeon scanout is not 1280x800")
            elif not ImageChops.difference(before, after).getbbox():
                failures.append("Radeon scanout did not change after sign-in")
        if "drivers: started virtio-gpu" in log():
            failures.append("virtio-gpu bound on the Radeon-only VM")
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()):
            failures.append("[fail] in Radeon serial log")
    finally:
        q.quit()

def boot_pcie_links():
    """Read a real emulated PCIe root port through the user-mode shell."""
    root = "target/pcie-test-root.img"
    if os.path.exists(root): os.remove(root)
    q = Qemu("pcie-links", args=["-device", "pcie-root-port,id=rp1,bus=pcie.0,addr=0x1c,chassis=1,slot=1",
                            "-device", "virtio-balloon-pci,bus=rp1"], DISK=root)
    try:
        wait_for("First frame presented", timeout=90)
        q.home()
        signin(q, "1111")
        n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n, 20)
        q.run("devices links", r"00:1c\.0 root port\s+x\d+ at (2\.5|5|8|16|32|64|128) GT/s  slot 1, hot-plug[^\n]*, card present")
        wait_for(r"out: [^\n]*OCuLink", timeout=10) or failures.append("devices links: no note on cabled PCIe")
        q.run("devices what", r"usage: devices \[links\]")
        q.run("usb4 status", r"OS-created PCIe tunnels: blocked")
        authorize = "usb4 authorize 00:1c.0 11223344-5566-7788-99aa-bbccddeeff00"
        q.run(authorize, r"only the admin can authorize")
        q.run("become admin 0000", r"signed in as admin")
        q.run("usb4 authorize 00:1c.0 invalid", r"expected a nonzero router UUID")
        q.run(authorize, r"USB4 authorization denied: USB4 host not detected")
    finally:
        q.quit()

def native_probe_smoke():
    """Verify the live image and the unsupported-GPU path, not Intel MMIO."""
    import hashlib
    disk = "target/native-probe-sentinel.img"
    with open(disk, "wb") as f:
        f.truncate(48 * 1024 * 1024)  # Looks blank; normal boot would format it.
    def digest():
        with open(disk, "rb") as f:
            return hashlib.file_digest(f, "sha256").digest()
    before = digest()
    cases = [
        ("native-probe", (), "no DMAR table"),
        ("native-probe-dmar", ("-device", "intel-iommu"), "DMAR route candidate only; no isolated domain installed"),
    ]
    for tag, args, topology in cases:
        q = Qemu(tag, args, NATIVE_PROBE="1", VGA="std", DISK=disk)
        try:
            wait_for(r"native GPU live probe: RAM root, storage controllers disabled", timeout=45)
            wait_for(r"native GPU live probe: signed Intel Haswell driver verified", timeout=10)
            wait_for(r"native GPU live probe: no supported GPU \(8086:0412\); retaining GOP", timeout=10)
            wait_for(r"Intel VCS: " + re.escape(topology) + r"; DMA submission disabled", timeout=10)
            wait_for(r"First frame presented", timeout=15)
            if re.search(r"aurafs: formatted blank|drivers: staged|\[ ok \] (AHCI|NVMe|EHCI|UHCI)|intel-hsw-probe: VCS completion observed", log()):
                failures.append(tag + ": live probe unexpectedly initialized storage or completed VCS")
        finally:
            q.quit()
        if before != digest():
            failures.append(tag + ": live GPU probe changed attached disk")

def task_manager_smoke():
    """Exercise resource graphs, live previews, and process ownership."""
    def require(pat, after=0):
        m = wait_for(pat, after, 45)
        if not m:
            raise RuntimeError("Task Manager smoke did not reach the expected state")
        return m

    def screen_pixels(name):
        with open(f"target/shots/{name}.ppm", "rb") as f:
            assert f.readline().strip() == b"P6"
            w, h = map(int, f.readline().split())
            assert (w, h) == (1280, 800) and f.readline().strip() == b"255"
            return w, f.read()

    def terminal_thumbnail(name):
        # Inside the default Terminal card, away from surrounding chrome.
        w, pixels = screen_pixels(name)
        return b"".join(pixels[(y*w+554)*3:(y*w+721)*3] for y in range(289, 393))

    def resource_lines(name):
        # Inspect plot interiors, not labels or legend. Saturating one of the
        # guest's two vCPUs makes a mid-height CPU plateau, then End drops it.
        w, pixels = screen_pixels(name)
        def contains(color, x0, x1, y0, y1):
            ink = bytes.fromhex(color)
            return any(pixels[(y*w+x)*3:(y*w+x+1)*3] == ink
                       for y in range(y0, y1) for x in range(x0, x1))
        return (contains("117c80", 420, 487, 327, 374)
                and contains("117c80", 420, 487, 382, 412)
                and contains("7754bd", 680, 757, 370, 412)
                and contains("a85b14", 950, 1025, 380, 412)
                and contains("1e63c4", 420, 487, 493, 574)
                and contains("ab3466", 420, 487, 493, 574))

    disk = "target/task-manager-smoke-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("task-manager", DISK=disk)
    q.key_delay = 0.17  # Allow key release and redraw on slow TCG hosts.
    try:
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 230); require(r"wm: focus Terminal", n)
        q.run("open Task Manager")
        require(r"wm: open Task Manager", n)
        q.shot("task-manager-before")
        n = q.mark(); q.click(628, 335); require(r"tasks: switch Terminal", n)
        q.run("say Live preview updated", r"out: Live preview updated")
        n = q.mark(); q.click(560, 87); require(r"wm: minimise Terminal", n)
        n = q.mark(); q.mon("sendkey ctrl-shift-esc"); require(r"wm: focus Task Manager", n)
        require(r"frame: [^\n]*focus=Task Manager", n)
        q.shot("task-manager-windows")
        before = terminal_thumbnail("task-manager-before")
        after = terminal_thumbnail("task-manager-windows")
        if sum(a != b for a, b in zip(before, after)) < 60:
            raise RuntimeError("minimized Terminal thumbnail did not show new window pixels")
        n = q.mark(); q.click(628, 335); require(r"tasks: restore Terminal", n)
        require(r"frame: [^\n]*focus=Terminal", n)
        n = q.mark(); q.run("run spin", r"started spin as pid")
        spin = require(r"proc: spawned spin pid (\d+) uid \d+", n).group(1)
        n = q.mark(); q.mon("sendkey meta_l-spc"); require(r"find: open", n)
        q.type("task manager")
        require(r"event: open /System/Applications/Task Manager\.app", n)
        # The kernel, the shell, the person's own service manager (agentd) and spin, in pid order.
        n = q.mark(); q.click(406, 250); require(r"tasks: processes \(4 visible\)", n)
        # Kernel and shell must not offer End, even when activated by keyboard.
        for key in ["down", "ret", "down", "ret"]:
            q.mon("sendkey " + key, 0.25)
        if re.search(r"tasks: confirm pid", log()[n:]):
            raise RuntimeError("a protected process offered confirmation")
        n = q.mark(); q.mon("sendkey meta_l-l")
        require(r"wm: close Task Manager", n)
        require(r"frame: [^\n]*locked=true", n)
        n = q.mark(); q.mon("sendkey ctrl-shift-esc")
        q.mon("sendkey right"); require(r"lock: user bob", n)
        signin(q, "2222", "bob")
        if re.search(r"wm: open Task Manager", log()[n:]):
            raise RuntimeError("Task Manager opened while locked")
        require(r"proc: spawned agentd pid \d+ uid 1001", n)
        n = q.mark(); q.mon("sendkey ctrl-shift-esc"); require(r"wm: open Task Manager", n)
        n = q.mark(); q.mon("sendkey ctrl-tab"); require(r"tasks: processes \(3 visible\)", n)  # kernel, bob's shell and agentd
        n = q.mark(); q.mon("sendkey meta_l-l"); require(r"frame: [^\n]*locked=true", n)
        n = q.mark(); q.mon("sendkey left"); require(r"lock: user alice", n)
        signin(q)
        q.click(1190, 80)  # Dismiss the welcome toast before capturing the UI.
        n = q.mark(); q.mon("sendkey ctrl-shift-esc"); require(r"wm: open Task Manager", n)
        n = q.mark(); q.mon("sendkey ctrl-tab"); require(r"tasks: processes \(4 visible\)", n)
        require(r"resources: cpu=Some\((?:[4-9]\d|100)\.\d+\)", n)
        n = q.mark(); q.click(480, 405); q.click(970, 610)  # spin: the fourth row
        require(rf"tasks: confirm pid {spin}\b", n)
        require(r"frame: [^\n]*focus=Task Manager", n)
        q.move(1000, 700)
        q.shot("task-manager-processes")
        if re.search(rf"spin \(pid {spin}\) ended", log()[n:]):
            raise RuntimeError("process ended on the first activation")
        n = q.mark(); q.click(970, 610)
        require(rf"tasks: ended pid {spin}\b", n)
        require(rf"proc: spin \(pid {spin}\) ended by request", n)
        n = q.mark(); q.mon("sendkey ctrl-tab"); require(r"tasks: performance", n)
        require(r"frame: [^\n]*focus=Task Manager", n)
        require(r"resources: cpu=Some\((?:\d|[1-3]\d)\.\d+\) ram=[1-9]\d*/[1-9]\d* disk=Some\([^\n]+\) gpu=None", n)
        n = q.mark(); q.click(135, 240); require(r"wm: focus Terminal", n)
        n = q.mark()
        q.run("put ~/perf.txt disk telemetry", r"out: wrote")
        positive = r"(?:[1-9]\d*(?:\.\d+)?|0\.\d*[1-9]\d*)(?:e[+-]?\d+)?"
        require(rf"resources: [^\n]+ disk=Some\({positive}\) gpu=None rates=Some\(\(\d+, [1-9]\d*\)\) writes=[1-9]\d*", n)
        n = q.mark()
        q.run("read ~/perf.txt", r"out: disk telemetry")
        # The block cache is sized from free kernel heap; with the desktop out of the kernel it holds the file just
        # written, so this read may not reach the disk. The read rate is checked on any disk read seen in the run.
        require(r"resources: [^\n]+ rates=Some\(\([1-9]\d*, \d+\)\)", 0)
        n = q.mark(); q.mon("sendkey ctrl-shift-esc"); require(r"wm: focus Task Manager", n)
        q.move(1000, 700)
        # The graphs scroll once a second: the CPU trace's drop after End reaches the sampled columns only after a
        # few samples, so shots back to back could all come too early. Up to 20 shots, 0.75 s apart.
        for _ in range(20):
            q.shot("task-manager-performance")
            if resource_lines("task-manager-performance"):
                break
            time.sleep(0.75)
        else:
            raise RuntimeError("Performance did not render CPU, RAM, disk activity, and both rate traces")
        n = q.mark(); q.click(290, 250); require(r"tasks: windows", n)
        # Services: everyone sees them; only the admin restarts one, after confirming.
        n = q.mark(); q.click(135, 240); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("services", r"out: [^\n]*Units \(as initd reports them\)"); require(r"out:     health ", n)
        units = re.findall(r"out:\s+(\S+) ", log()[n:].split("Units (as initd reports them)")[1].split("out:     health ")[0])
        def configd():
            n = q.mark(); q.mon("sendkey ctrl-shift-esc"); require(r"wm: (focus|open) Task Manager", n)  # a new account closes it
            n = q.mark(); q.click(628, 250); require(rf"tasks: services \({len(units)} listed\)", n)
            for _ in range(units.index("configd") + 1):
                q.mon("sendkey down", 0.25)
            n = q.mark(); q.mon("sendkey ret"); time.sleep(1.5)
            q.shot("task-manager-services")
            return n
        n = configd()
        if re.search(r"tasks: (confirm )?restart", log()[n:]):
            raise RuntimeError("someone who is not the admin was offered a restart")
        n = q.mark(); q.click(135, 240); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"out: [^\n]*admin")
        n = configd()
        require(r"tasks: confirm restart configd", n)
        if re.search(r"configd: running [^\n]*-> stopping", log()[n:]):
            raise RuntimeError("the service restarted before it was confirmed")
        n = q.mark(); q.click(970, 610); require(r"tasks: restart configd", n)
        require(r"configd: \S[^\n]* -> running", n)
        q.shot("task-manager-services-restarted")
    finally:
        q.quit()


def accessibility_smoke():
    """Use real guest input and screenshots; do not inject desktop events."""
    def require(pat, after=0):
        m = wait_for(pat, after, 30)
        if not m:
            raise RuntimeError(f"keyboard workflow did not reach {pat!r}")
        return m

    def shelf_top(name):
        with open(f"target/shots/{name}.ppm", "rb") as f:
            assert f.readline().strip() == b"P6"
            assert f.readline().split() == [b"1280", b"800"]
            assert f.readline().strip() == b"255"
            pixels = f.read()
        # First icon, just below the top edge of the keyboard-only outline.
        return pixels[(728 * 1280 + 477) * 3:(728 * 1280 + 505) * 3]

    for transport in ("full", "ps2"):
        tag = f"keyboard-{transport}"
        disk = f"target/{tag}-root.img"
        with open(disk, "wb") as image:
            image.truncate(48 * 1024 * 1024)
        q = Qemu(tag, args=("-trace", "ps2_set_ledstate"), DISK=disk, USBSET=transport)
        q.key_delay = 0.17
        try:
            require(r"frame: [^\n]*locked=true")
            n = q.mark()
            for chord in ("meta_l-f6", "alt-tab", "alt-f4", "meta_l-up", "meta_l-spc", "meta_l-equal", "meta_l-0"):
                q.mon(f"sendkey {chord} 160", 0.40)
            require(r"magnifier: off", n)
            signin(q)
            locked = re.split(r"lock: signed in", log()[n:], maxsplit=1)[0]
            assert not re.search(r"keyboard:|shelf:|wm:|find: open", locked), locked
            assert re.search(r"magnifier: 2x\n(.*\n)*.*magnifier: off", locked), "magnifier did not work on the lock screen"
            assert ("first keystroke received from the USB keyboard" in log()) == (transport == "full")

            def key(chord, expect):
                n = q.mark()
                q.mon(f"sendkey {chord} 160", 0.40)
                require(expect, n)
                require(r"frame: [^\n]*locked=false", n)

            key("meta_l-f6", r"keyboard: shelf focus Files")
            q.shot(tag + "-focus")
            key("shift-tab", r"keyboard: shelf focus Public folder")
            key("home", r"keyboard: shelf focus Files")
            key("end", r"keyboard: shelf focus Public folder")
            key("esc", r"keyboard: shelf focus cleared")
            q.shot(tag + "-clear")
            if shelf_top(tag + "-focus").count(b"\xff\xff\xff") < 20 or shelf_top(tag + "-clear").count(b"\xff\xff\xff") >= 20:
                raise RuntimeError("shelf outline missing or still visible after Escape")

            key("meta_l-f6", r"keyboard: shelf focus Files")
            key("tab", r"keyboard: shelf focus Terminal")
            key("right", r"keyboard: shelf focus Find")
            key("spc", r"find: open")
            key("esc", r"find: closed")
            key("meta_l-f6", r"keyboard: shelf focus Files")
            key("right", r"keyboard: shelf focus Terminal")
            key("right", r"keyboard: shelf focus Find")
            key("right", r"keyboard: shelf focus Settings")
            key("ret", r"wm: open Settings")
            key("alt-tab", r"wm: focus Terminal")
            key("alt-tab", r"wm: focus Files")
            key("alt-tab", r"wm: focus Settings")
            key("alt-shift-tab", r"wm: focus Files")
            key("meta_l-up", r"wm: maximise Files")
            key("meta_l-up", r"wm: restore Files")
            # Halves and quarters of the display, and back; then step by step, kept and put back.
            key("meta_l-left", r"wm: left half Files 628x672 at 8,40")
            key("meta_l-left", r"wm: top left Files 628x332 at 8,40")
            key("meta_l-right", r"wm: right half Files 628x672 at 644,40")
            key("meta_l-down", r"wm: restore Files")
            key("alt-f7", r"wm: move Files with the keys")
            q.mon("sendkey right 160", 0.40); q.mon("sendkey up 160", 0.40)
            q.shot(tag + "-moving")
            key("ret", r"wm: moved Files to \d+,\d+")
            key("alt-f8", r"wm: size Files with the keys")
            q.mon("sendkey left 160", 0.40)
            key("esc", r"wm: put Files back to \d+,\d+ \d+x\d+")
            key("alt-f4", r"wm: close Files")
            key("alt-shift-tab", r"wm: focus Terminal")
            # Screen magnifier: the enlarged screen must be the unmagnified one, scaled from the view's corner on.
            def pixels(name):
                with open(f"target/shots/{name}.ppm", "rb") as f:
                    assert f.readline().strip() == b"P6"
                    w, h = map(int, f.readline().split())
                    f.readline()
                    return w, h, f.read()
            def same(a, b, mapping):
                w, h, pa = a; _, _, pb = b
                pts = [(x, y) for y in range(5, h, 23) for x in range(7, w, 29)]
                ok = sum(1 for x, y in pts if pb[(y * w + x) * 3:(y * w + x) * 3 + 3] == pa[(lambda u, v: (v * w + u) * 3)(*mapping(x, y)):(lambda u, v: (v * w + u) * 3 + 3)(*mapping(x, y))])
                return ok / len(pts)
            def smooth(a, b, ox, oy, z):
                """How much of picture `b` is `a` enlarged from (ox, oy) on, each pixel mixed from the four nearest."""
                w, h, pa = a; _, _, pb = b
                def between(i, o, n):
                    at = max(2 * (o * z + i) + 1 - z, 0)
                    return min(at // (2 * z), n - 1), min(at // (2 * z) + 1, n - 1), at % (2 * z) / (2 * z)
                pts = [(x, y) for y in range(5, h, 23) for x in range(7, w, 29)]; ok = 0
                for x, y in pts:
                    (l, r, fx), (t, u, fy) = between(x, ox, w), between(y, oy, h)
                    at = lambda c, v, k: pa[(v * w + c) * 3 + k]
                    ok += all(abs((at(l, t, k) * (1 - fx) + at(r, t, k) * fx) * (1 - fy) + (at(l, u, k) * (1 - fx) + at(r, u, k) * fx) * fy - pb[(y * w + x) * 3 + k]) <= 2 for k in range(3))
                return ok / len(pts)
            # The window switcher from the last Alt+Tab hides on its own after 1.2 s (centre::SWITCHER_MS); the
            # reference shot must not include it.
            time.sleep(2); q.shot(tag + "-zoom-off")
            n = q.mark()
            key("meta_l-equal", r"magnifier: 2x")
            m = require(r"frame: [^\n]*zoom=2 view=(\d+),(\d+)", n)
            ox, oy = int(m.group(1)), int(m.group(2))
            time.sleep(1); q.shot(tag + "-zoom-2x")
            r = smooth(pixels(tag + "-zoom-off"), pixels(tag + "-zoom-2x"), ox, oy, 2)
            print(f"  magnifier 2x: {r:.1%} of sampled pixels match the scaled screen")
            if r < 0.9: failures.append(f"{tag}: magnified screen matches only {r:.1%}")
            # It goes where the keyboard is: down to the shelf, and back up to the command line.
            key("meta_l-f6", r"magnifier: moves to \d+,400 with the keyboard")
            key("esc", r"magnifier: moves to \d+,[123]?\d?\d with the keyboard")
            key("meta_l-equal", r"magnifier: 3x")
            key("meta_l-minus", r"magnifier: 2x")
            key("meta_l-0", r"magnifier: off")
            time.sleep(1); q.shot(tag + "-zoom-back")
            r = same(pixels(tag + "-zoom-off"), pixels(tag + "-zoom-back"), lambda x, y: (x, y))
            if r < 0.97: failures.append(f"{tag}: screen after the magnifier is off matches only {r:.1%}")
            # Each pixel repeated, for who prefers that; while the view stays, only what changed is drawn again, and it is right.
            q.run("a11y smooth off", r"a11y: [^\n]*magnifier sharp edges")
            time.sleep(1); q.shot(tag + "-zoom-off")
            n = q.mark(); key("meta_l-equal", r"magnifier: 2x"); m = require(r"frame: [^\n]*zoom=2 view=(\d+),(\d+)", n)
            time.sleep(1); q.shot(tag + "-zoom-2x")
            r = same(pixels(tag + "-zoom-off"), pixels(tag + "-zoom-2x"), lambda x, y: (int(m.group(1)) + x // 2, int(m.group(2)) + y // 2))
            print(f"  magnifier 2x, sharp edges: {r:.1%} of sampled pixels match the scaled screen")
            if r < 0.9: failures.append(f"{tag}: magnified screen with sharp edges matches only {r:.1%}")
            q.run("a11y smooth on", r"a11y: [^\n]*magnifier smooth edges")
            n = q.mark(); q.type("echo what is new shows"); m = require(r"frame: [^\n]*zoom=2 view=(\d+),(\d+)", n)
            time.sleep(2); q.shot(tag + "-zoom-2x"); v = re.findall(r"frame: [^\n]*zoom=2 view=(\d+),(\d+)", log()[n:])[-1]
            key("meta_l-0", r"magnifier: off"); time.sleep(1); q.shot(tag + "-zoom-off")
            r = smooth(pixels(tag + "-zoom-off"), pixels(tag + "-zoom-2x"), int(v[0]), int(v[1]), 2)
            print(f"  magnifier 2x, drawn in parts: {r:.1%} of sampled pixels match the scaled screen")
            if r < 0.9: failures.append(f"{tag}: magnified screen drawn in parts matches only {r:.1%}")
            n = q.mark()
            q.run("run hello", r"proc: hello from user mode: pid \d+, ring 3")
            require(r"proc: console ABI 1\.\d+", n)
            require(r"proc: hello \(pid \d+\) exited with code 0", n)
            n = q.mark()
            q.run("run ticker")
            require(r"proc: ticker\[\d+\]: tick 3", n)
            accessibility_walkthrough(q, tag, key, require, pixels)
        finally:
            q.quit()


def accessibility_walkthrough(q, tag, key, require, pixels):
    """Screen reader, Settings > Appearance and > Accessibility without a pointer, high contrast, text size,
    keyboard layouts with dead keys, and right-to-left locales (roadmap 11.4)."""
    def black(name):
        w, h, px = pixels(name)
        return sum(1 for i in range(0, len(px), 3 * 97) if px[i:i + 3] == b"\0\0\0") / (len(px) // (3 * 97))
    n = q.mark()
    q.run("a11y reader on", r"reader: Screen reader on")
    q.run("a11y tree", r'a11y: \s*toolbar "Shelf"')
    tree = log()[n:]
    for want in (r'a11y: \s*menubar "Bar"', r'a11y: \s*button "Files" \(1/6\)', r'a11y: \s*window "Terminal"',
                 r'a11y: \s*textfield "Command line" = "\d+ characters" \[focused\]'):
        if not re.search(want, tree): failures.append(f"{tag}: accessibility tree lacks {want!r}")
    # The command line can hold a PIN: the tree and the reader give its length, never its text.
    if re.search(r'a11y: [^\n]*"a11y tree"', tree): failures.append(f"{tag}: the tree shows typed text")
    # The bar's menus, each opened at the first line that can be chosen; Escape goes back to where the keyboard was.
    key("meta_l-f10", r"reader: New Text Document, menu item, 1 of 1")
    key("right", r"reader: Select All, menu item, 3 of 3")
    key("right", r"reader: Clear, menu item, Ctrl\+L, 1 of 9")
    key("esc", r"reader: Command line, text field")
    key("meta_l-f6", r"reader: Files, button, 1 of 6")
    key("right", r"reader: Terminal, button, running, 2 of 6")
    key("right", r"reader: Find, button, 3 of 6")
    key("right", r"reader: Settings, button, running, 4 of 6")
    key("ret", r"wm: focus Settings")
    require(r"reader: About, tab, selected, 1 of 9")
    # Tab goes through what is in the window; Enter and Space press it. Ctrl+Tab is for the window's tabs.
    key("ctrl-tab", r"reader: Status, tab, selected, 2 of 9")
    key("ctrl-tab", r"reader: Mode, slider, (Light|Dark), 1 of 5")
    key("right", r"theme: (dark|light)")
    key("left", r"theme: (dark|light)")
    key("down", r"reader: Size of text and windows, slider, Auto \(100%\), 2 of 5")
    key("down", r"reader: Wallpaper, slider, [^\n]*3 of 5")
    key("down", r"reader: Accent, slider, [^\n]*4 of 5")
    key("right", r"look: [^\n]*accent (?!auto)")
    key("left", r"look: [^\n]*accent auto")
    key("ctrl-tab", r"reader: Screen reader, check box, checked, 1 of 8")
    time.sleep(1); q.shot(tag + "-a11y-page")
    before = black(tag + "-a11y-page")
    key("down", r"reader: Text size, slider, 100%, 2 of 8")
    key("right", r"a11y: [^\n]*text 115%")
    require(r"reader: Text size, slider, 115%, 2 of 8")
    key("left", r"a11y: [^\n]*text 100%")
    key("down", r"reader: Magnifier, slider, off, 3 of 8")
    key("right", r"magnifier: 2x")
    require(r"reader: Magnifier, slider, 2x, 3 of 8")
    key("left", r"magnifier: off")
    key("down", r"reader: High contrast, check box, not checked, 4 of 8")
    key("spc", r"a11y: [^\n]*high contrast on")
    require(r"reader: High contrast, check box, checked, 4 of 8")
    time.sleep(1); q.shot(tag + "-contrast")
    after = black(tag + "-contrast")
    print(f"  high contrast: black share {before:.1%} -> {after:.1%}")
    if after < before + 0.05: failures.append(f"{tag}: high contrast did not darken the screen ({before:.1%} -> {after:.1%})")
    key("spc", r"a11y: [^\n]*high contrast off")
    key("down", r"reader: Reduce motion, check box, not checked, 5 of 8")
    key("spc", r"a11y: [^\n]*reduce motion on")
    key("spc", r"a11y: [^\n]*reduce motion off")
    key("down", r"reader: Language and formats, slider, English \(UK\), 6 of 8")
    key("down", r"reader: Keyboard layout, slider, English \(US\), 7 of 8")
    key("down", r"reader: Key repeat, slider, normal, 8 of 8")
    key("right", r"a11y: [^\n]*key repeat fast")
    key("left", r"a11y: [^\n]*key repeat normal")
    # Back to the Terminal (it is behind Settings) without the pointer.
    key("alt-tab", r"wm: focus Terminal")
    system_controls(q, tag, key, require)
    held_keys(q, tag, require)
    # German layout from the shell: Y and Z swap, [ types u-umlaut, and the acute dead key composes.
    q.run("keyboard de", r"keyboard: layout de")
    n = q.mark()
    for k in ("s", "a", "z", "spc", "y", "bracket_left", "equal", "e", "ret"):
        q.mon("sendkey " + k, q.key_delay)
    require("cmd: [^\\n]*say z\u00fc\u00e9", n)
    for k in ("k", "e", "z", "b", "o", "a", "r", "d", "spc", "u", "s", "ret"):
        q.mon("sendkey " + k, q.key_delay)
    require(r"keyboard: layout us", n)
    keyboards(q, tag, key, require)
    # Arabic: shaped, right to left, Arabic-Indic digits; the reader speaks Arabic.
    time.sleep(1); q.shot(tag + "-latin")
    q.run("locale ar-EG", r"locale: ar-EG")
    key("meta_l-f6", "reader: \u0627\u0644\u0645\u0644\u0641\u0627\u062a")
    time.sleep(1); q.shot(tag + "-arabic")
    key("esc", r"keyboard: shelf focus cleared")
    key("meta_l-f10", "reader: \u0645\u0633\u062a\u0646\u062f \u0646\u0635\u064a \u062c\u062f\u064a\u062f, ")
    time.sleep(0.6); q.shot(tag + "-arabic-menu"); key("esc", r"menu: closed")
    _, _, a = pixels(tag + "-latin"); _, _, b = pixels(tag + "-arabic")
    bar = 1280 * 3 * 34
    if a[:bar] == b[:bar]: failures.append(f"{tag}: the bar did not change with the Arabic locale")
    q.run("locale en-GB", r"locale: en-GB")
    # Choices are kept per person (~/.aura-prefs) and come back at sign-in; the reader says notifications.
    q.run("a11y text 130", r"a11y: [^\n]*text 130%")
    q.run("a11y zoom 5", r"1 \(off\) to 4")
    q.run("a11y zoom 2", r"magnifier: 2x")
    n = q.mark()
    q.mon("sendkey meta_l-l 160", 0.4)
    require(r"frame: [^\n]*locked=true", n)
    signin(q)
    require(r"a11y: [1-9]\d* saved preference\(s\) for alice", n)
    require(r"reader: Welcome back, alice", n)
    n = q.mark(); q.run("read /home/alice/.aura-prefs", r"out: [^\n]*text 130"); require(r"out: [^\n]*zoom 2", n)
    q.run("a11y zoom off", r"magnifier: off")
    # Unicode input method: Ctrl+U, the code, Space.
    n = q.mark()
    q.type("say ", enter=False)
    for k in ("ctrl-u", "2", "0", "a", "c", "spc", "ret"):
        q.mon("sendkey " + k, q.key_delay)
    require(r"ime: U\+20AC typed", n)
    require("cmd: [^\\n]*say \u20ac", n)
    q.run("a11y text 100", r"a11y: [^\n]*text 100%")
    accessible_app(q, tag, key, require)
    q.run("a11y reader off", r"reader: Screen reader off")


def held_keys(q, tag, require):
    """A key that is held types again and again, at the person's pace; a held Enter runs a command once. USB keyboards do
    not repeat by themselves, and QEMU's PS/2 keyboard does not either."""
    def hold(ms):
        n = q.mark()
        q.mon(f"sendkey x {ms}", ms / 1000 + 1.0)
        q.mon("sendkey ret 1400", 2.4)
        require(r"cmd: [^\n]*\$ x+\n", n)
        runs = re.findall(r"cmd: [^\n]*\$ (x*)\n", log()[n:])
        if len(runs) != 1: failures.append(f"{tag}: a held Enter ran {len(runs)} commands")
        return len(runs[0])
    typed = hold(2000)
    print(f"  held key: {typed} times in 2 s")
    if not 5 <= typed <= 45: failures.append(f"{tag}: a key held for 2 s typed {typed} times")
    q.run("a11y repeat off", r"a11y: [^\n]*key repeat off")
    typed = hold(1200)
    if typed != 1: failures.append(f"{tag}: with repeating off a held key typed {typed} times")
    q.run("a11y repeat normal", r"a11y: [^\n]*key repeat normal")


def keyboards(q, tag, key, require):
    """Two layouts: Super+Shift+Space goes from one to the other, also on the sign-in screen. Hebrew letters, Ctrl's keys while
    the letters are Hebrew, and Caps Lock with its light on the keyboard (QEMU's PS/2 keyboard, which every machine here has; the
    usb suite looks at a USB one's)."""
    def light(on):
        end = time.monotonic() + 5
        while time.monotonic() < end:
            said = re.findall(r"ps2_set_ledstate .*ledstate (\d+)", open(f"target/qemu-{tag}.out", errors="replace").read())
            if said and int(said[-1]) == (4 if on else 0): return
            time.sleep(0.1)
        failures.append(f"{tag}: the light of Caps Lock is not {'on' if on else 'off'}: {said}")
    def keys(names):
        for k in names: q.mon("sendkey " + k, q.key_delay)
    q.run("keyboard us he", r"keyboard: layout us,he")
    n = q.mark(); q.type("say ", enter=False)
    key("meta_l-shift-spc", r"keyboard: he,us")
    keys(("a", "k", "u", "o", "spc", "1", "shift-f")); time.sleep(0.5); q.shot(tag + "-hebrew-keys")
    keys(("ret",))
    require("cmd: [^\\n]*say \u05e9\u05dc\u05d5\u05dd 1", n)
    # (Ctrl+C is where C is on an English keyboard.)
    keys(("a", "ctrl-c")); key("meta_l-shift-spc", r"keyboard: us,he")
    n = q.mark(); q.type("say ", enter=False)
    light(False)
    key("caps_lock", r"keyboard: caps lock on")
    light(True)
    keys(("a", "b", "1", "shift-c")); time.sleep(0.5); q.shot(tag + "-caps")
    key("caps_lock", r"keyboard: caps lock off")
    light(False)
    keys(("d", "ret")); require(r"cmd: [^\n]*say AB1cd", n)
    # The layouts are there before anybody has signed in, and the person's come back.
    n = q.mark(); q.run("away"); require(r"frame: [^\n]*locked=true", n)
    for chord, says in (("meta_l-shift-spc", "he,us"), ("caps_lock", "caps lock on"), ("caps_lock", "caps lock off")):
        k = q.mark(); q.mon(f"sendkey {chord} 160", 0.40); require("keyboard: " + says, k); require(r"frame: [^\n]*locked=true", k)
        if says == "caps lock on": time.sleep(0.5); q.shot(tag + "-sign-in-keys")
    signin(q)
    require(r"keyboard: layout us,he", n)
    q.run("keyboard", r"out: [^\n]*\* us "); q.run("keyboard us", r"keyboard: layout us\b(?!,)")


def system_controls(q, tag, key, require):
    """The system's own windows by keyboard alone, with the reader: every button and field is reached with Tab, said by
    name, and pressed with Enter or Space. (The host test gfx/tests/controls.rs goes through all of them.)"""
    # Files: the button to the folder above, the way there, the search, the places at the side.
    key("meta_l-f6", r"reader: Files, button, (?:running, )?1 of \d")
    key("ret", r"reader: Files, window")
    key("tab", r"reader: Enclosing Folder, button")
    n = q.mark()
    for _ in range(6):
        if re.search(r"reader: Sort by Name, ", log()[n:]): break
        key("tab", r"reader: [^\n]+")
    require(r"reader: Folders as Cards, list item, selected, 1 of 3", n); require(r"reader: Search, button", n); require(r"reader: Home, list item, selected, \d of \d", n)
    # The headings of its columns: along them with the arrows, and sorted with Enter.
    require(r"reader: Sort by Name, list item, ascending, selected, 1 of \d", n)
    key("right", r"reader: Sort by [^\n]*, list item, 2 of \d"); key("left", r"reader: Sort by Name, list item, ascending, selected"); key("ret", r"files: view name down(?=\s)")
    key("ret", r"files: view name(?=\s)")
    key("alt-shift-tab", r"reader: Terminal, window")
    # Task Manager: a process is chosen with the arrows, End process is a button, and what it asks is said.
    key("ctrl-shift-esc", r"reader: Task Manager, window")
    key("ctrl-tab", r"reader: Processes, tab, selected, 2 of 4")
    key("down", r"reader: [^\n]*, list item, PID \d+, [^\n]*selected, 1 of \d+")
    time.sleep(0.5); q.shot(tag + "-task-row")
    key("shift-tab", r"reader: Processes, tab, selected, 2 of 4")
    time.sleep(0.5); q.shot(tag + "-focus-ring")
    key("right", r"reader: Performance, tab, selected, 3 of 4")
    key("tab", r"reader: [^\n]+")
    key("alt-f4", r"wm: close Task Manager")
    # Software: typing goes to the search from anywhere, Down to the list, Enter opens the app's sheet.
    q.run("open Software", r"reader: Software, window")
    key("tab", r"reader: [^\n]+")
    key("down", r"reader: [^\n]+")
    key("alt-f4", r"wm: close Software")
    # Notifications: opened with Super+N; the newest first, then what the panel has.
    key("meta_l-n", r"reader: Notifications, dialog")
    key("tab", r"reader: [^\n]+")
    time.sleep(0.5); q.shot(tag + "-notifications")
    key("esc", r"reader: Command line, text field")


def accessible_app(q, tag, key, require):
    """A program's window (SDK 1.3, SURF_ACCESS): the reader follows the keyboard through its controls. What is typed or
    chosen in it is the person's: the log has the control and how much it holds, never what."""
    n = q.mark(); q.run("run sdkpad", r"started sdkpad as pid")
    require(r"reader: Write something, text field, 0 characters", n)
    # The magnifier shows the caret in it.
    key("meta_l-equal", r"frame: [^\n]*zoom=2 view=(\d+),(\d+)")
    key("meta_l-equal", r"frame: [^\n]*zoom=3 view=(\d+),(\d+)")
    time.sleep(0.5); q.shot(tag + "-magnified-text")
    key("meta_l-0", r"magnifier: off")
    key("q", r"reader: Write something, text field, 1 character")
    key("shift-left", r"reader: Write something, text field, 1 character, 1 selected")
    key("tab", r"reader: Cover, choice\n")
    key("down", r"reader: Cover, choice\n")
    key("tab", r"reader: File, menu, 1 of 2")
    key("ret", r"reader: New, menu item, Ctrl\+N, 1 of 4")
    key("down", r"reader: Open\.\.\., menu item, Ctrl\+O, 2 of 4")
    key("esc", r"reader: File, menu, 1 of 2")
    key("alt-tab", r"reader: Command line, text field")
    n = q.mark(); q.run("a11y tree", r'a11y: \s*window "Terminal"')
    require(r'a11y: \s*window "Pad"', n); time.sleep(0.5)
    tree = log()[n:]
    for want in (r'a11y: \s*menu "Edit" \(2/2\)', r'a11y: \s*textfield "Write something" = "1 character', r'a11y: \s*choice "Cover" = "\u2026"', r'a11y: \s*image "\u2026"'):
        if not re.search(want, tree): failures.append(f"{tag}: the tree of a program's window lacks {want!r}")
    if "Forest" in tree: failures.append(f"{tag}: the tree shows what was chosen in a program's window")
    key("alt-shift-tab", r"reader: File, menu, 1 of 2")
    key("ctrl-q", r'wm: app window "Pad" gone')


if os.environ.get("ONLY") == "accessibility":
    accessibility_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("KEYBOARD ACCESSIBILITY AND CONSOLE ABI SMOKE PASSED")
    sys.exit(1 if failures else 0)

def app_permissions_smoke():
    """App bundles, the package manager, SIP, and the graphical permission prompt, settings page and Software app."""
    def require(pat, after=0):
        if not wait_for(pat, after, 40):
            raise RuntimeError(f"app workflow did not reach {pat!r}")

    # Dialog buttons (1280x800 screen, centred card from gfx::sysui::prompt_layout).
    DENY, ONCE, ALWAYS = (476, 448), (629, 448), (793, 448)

    def focus_term():
        q.click(300, 300); time.sleep(0.6)

    def start_app():
        n = q.mark()
        q.run("run appdemo", r"out: [^\n]*started appdemo")
        return n

    def finish_app(n):
        require(r"proc: appdemo \(pid \d+\) exited with code 0", n)
        return log()[n:]

    def answer(n, perm, button, word):
        require(rf"prompt: show appdemo {re.escape(perm)}", n)
        time.sleep(0.5)
        q.click(*button)
        require(rf"prompt: answered appdemo {re.escape(perm)} {word}", n)

    disk = "target/apps-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("apps", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        cat = "/System/Library/Packages"
        q.run("look /System/Applications", r"out: [^\n]*Task Manager\.app")
        q.run(f"install {cat}/appdemo.aap --system", r"out: [^\n]*only the admin")
        q.run("become admin 0000", r"admin")
        time.sleep(1.5)  # keys typed while the new session settles can be lost under emulation
        q.run("put /System/Applications/x.txt hi", r"out: [^\n]*sealed by System Integrity")
        q.run("pkg list", r"out: [^\n]*appdemo[^\n]*not installed")
        q.run("pkg install hello-tool --system", r"out: [^\n]*installed appdemo[^\n]*hello-tool")
        q.run("look /Applications", r"out: [^\n]*appdemo\.app")
        q.run("look /opt/aura", r"out: [^\n]*hello-tool\.app")
        q.run("become alice 1111", r"alice")
        time.sleep(2)
        focus_term()
        # Run 1: ask each time, refuse both.
        n = start_app()
        answer(n, "files.read", DENY, "deny")
        answer(n, "files.write", DENY, "deny")
        t = finish_app(n)
        for pat in (r"appdemo say: allowed", r"appdemo read: DENIED[^\n]*was refused files\.read", r"appdemo write: DENIED[^\n]*was refused files\.write",
                    r"appdemo network: DENIED[^\n]*may not make call 0x73", r"appdemo become: DENIED[^\n]*may not make call 0x32"):
            assert re.search(pat, t), (pat, t)
        q.run("apps", r"out: [^\n]*allowed: none")
        # Run 2: this time for read, always for write; the screen shows the dialog first.
        n = start_app()
        require(r"prompt: show appdemo files\.read", n); time.sleep(1.0); q.shot("app-permission-prompt")
        # The prompt names what exactly is asked (roadmap 7.3): the file, as an absolute path.
        require(r"prompt: appdemo asks to read your files \(pid \d+; /[^)]+\)", n)
        q.click(*ONCE); require(r"prompt: answered appdemo files\.read once", n)
        answer(n, "files.write", ALWAYS, "always")
        t = finish_app(n)
        assert re.search(r"appdemo read: allowed", t) and re.search(r"appdemo write: allowed", t), t
        assert re.search(r"appdemo system folder: DENIED[^\n]*may not touch system folders", t), t
        assert not re.search(r"appdemo (network|become): allowed", t), t
        # Run 3: read asks again (once ends with the process); write is remembered.
        n = start_app()
        answer(n, "files.read", ALWAYS, "always")
        t = finish_app(n)
        assert "prompt: show appdemo files.write" not in t and re.search(r"appdemo write: allowed", t), t
        q.run("apps", r"out: [^\n]*allowed: files\.read,files\.write")
        # A permission taken away while a request waits: the lock the app waited for is not given to it.
        n = q.mark(); q.run("run appdemo hold"); require(r"appdemo hold: locked", n)
        holder = re.search(r"started appdemo[^\n]*pid (\d+)", log()[n:]).group(1)
        n = q.mark(); q.run("run appdemo wait"); require(r"appdemo lock: waiting", n)
        q.run("revoke appdemo files.read", r"out: [^\n]*appdemo")
        n = q.mark(); q.run(f"end {holder}"); require(r"appdemo lock: answered 13 ", n)
        require(r"\[deny\] app appdemo pid \d+: a lock it waited for needs files\.read", n)
        # The refused request left no lock behind, and with the permission back the same wait succeeds.
        q.run("permit appdemo files.read", r"out: [^\n]*appdemo")
        n = q.mark(); q.run("run appdemo hold"); require(r"appdemo hold: locked", n)
        holder = re.search(r"started appdemo[^\n]*pid (\d+)", log()[n:]).group(1)
        n = q.mark(); q.run("run appdemo wait"); require(r"appdemo lock: waiting", n)
        n = q.mark(); q.run(f"end {holder}"); require(r"appdemo lock: answered ok", n)
        # Settings > Permissions.
        n = q.mark(); q.click(20, 16); require(r"wm: open Settings", n)
        n = q.mark(); q.click(*settings_tab("Permissions")); require(r"settings: page Permissions", n)
        # After the built-in apps, the Text Editor, Pictures and the PDF Viewer, which come with the system too, then what was installed.
        n = q.mark(); q.click(*settings_at(120, 431)); require(r"settings: permissions of edit", n)
        n = q.mark(); q.click(*settings_at(120, 471)); require(r"settings: permissions of pictures", n)
        n = q.mark(); q.click(*settings_at(120, 511)); require(r"settings: permissions of pdfview", n)
        # One more than show at once: the wheel moves the list by a row. (After the apps come what is at work without one.)
        q.move(*settings_at(120, 471)); q.wheel(1); time.sleep(0.4)
        n = q.mark(); q.click(*settings_at(120, 511)); require(r"settings: permissions of appdemo", n)
        time.sleep(0.5); q.shot("settings-permissions")
        n = q.mark(); q.click(*settings_at(611, 258)); require(r"permission: appdemo files\.read off", n)
        time.sleep(0.5); q.shot("settings-permission-off")
        # The next run asks again, because the setting was switched off.
        focus_term()
        n = start_app()
        answer(n, "files.read", DENY, "deny")
        finish_app(n)
        # Software: installed list and the details sheet.
        n = q.mark(); q.run("open Software"); require(r"wm: open Software", n)
        n = q.mark(); q.click(500, 154); time.sleep(0.5)
        n = q.mark(); q.click(630, 205); require(r"software: details appdemo", n)
        time.sleep(0.5); q.shot("software-details")
        q.click(370, 156); q.click(395, 154); time.sleep(0.5)
        # Grants are per user: bob has none, and is asked for himself.
        focus_term()
        q.run("become bob 2222", r"bob"); time.sleep(2)
        focus_term()
        n = start_app()
        answer(n, "files.read", DENY, "deny")
        answer(n, "files.write", DENY, "deny")
        finish_app(n)
        q.run("become admin 0000", r"admin"); time.sleep(2)
        focus_term()
        q.run("pkg update", r"out: [^\n]*(up to date|updated)")
        q.run("pkg rollback appdemo", r"out: [^\n]*no earlier version of appdemo")
        q.run("pkg remove appdemo", r"out: [^\n]*needed by hello-tool|out: [^\n]*hello-tool")
        q.run("pkg remove hello-tool", r"out: [^\n]*removed hello-tool")
        q.run("pkg remove appdemo", r"out: [^\n]*removed appdemo")
        q.run("apps", r"out: [^\n]*none installed")
        # Phase 7: provenance before installing, and a history of what happened.
        q.run(f"pkg inspect {cat}/appdemo.aap", r"out: [^\n]*verdict     can be installed")
        q.run(f"pkg inspect {cat}/appdemo.aap", r"out: [^\n]*signed by   the AuroraOS build key")
        q.run("pkg history", r"out: [^\n]*admin  install  hello-tool [\d.]+  ok")
        q.run("pkg history", r"out: [^\n]*admin  remove  appdemo [\d.]+  ok")
        q.run("services", r"out: [^\n]*aush[^\n]*running")
        # A person installs for themselves from the Software app.
        q.run("become alice 1111", r"alice"); time.sleep(2)
        focus_term()
        n = q.mark(); q.run("open Software"); require(r"wm: focus Software|wm: open Software", n)
        n = q.mark(); q.click(630, 205); require(r"software: details appdemo", n)
        n = q.mark(); q.click(850, 576); require(r"software: installed appdemo", n)
        time.sleep(0.5); q.shot("software-installed")
        # Typing searches the list; Escape clears the search; the switch right of it sorts.
        n = q.mark()
        for k in "demo": q.mon(f"sendkey {k}", 0.2)
        require(r'software: search "demo", [1-9]\d* shown', n)
        time.sleep(0.5); q.shot("software-search")
        n = q.mark(); q.mon("sendkey x", 0.3); require(r'software: search "demox", 0 shown', n)
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"software: search cleared", n)
        n = q.mark(); q.click(900, 154); require(r"software: sorted updates first", n)
        n = q.mark(); q.click(900, 154); require(r"software: sorted a to z", n)
        n = q.mark()
        q.mon("sendkey ctrl-tab", 0.3); q.mon("sendkey ctrl-tab", 0.3)
        require(r"software: history, [1-9]\d* entr", n)
        time.sleep(0.5); q.shot("software-history")
        # Recovery from Software: an update installed from a file keeps the version it replaced, and the
        # app's sheet rolls back to it.
        focus_term()
        q.run("install /System/Library/Testing/appdemo-1.1.0.aap", r"out: [^\n]*installed appdemo 1\.1\.0")
        n = q.mark(); q.run("open Software"); require(r"wm: focus Software|wm: open Software", n)
        q.click(395, 154); time.sleep(0.5)
        n = q.mark(); q.click(630, 205); require(r"software: details appdemo", n)
        time.sleep(0.5); q.shot("software-rollback")
        n = q.mark(); q.click(536, 576); require(r"software: appdemo rolled back from 1\.1\.0 to 1\.0\.0", n)
        n = q.mark(); q.click(607, 154); require(r"software: history, [1-9]\d* entr", n)
        focus_term()
        q.run("pkg history", r"out: [^\n]*alice  rollback  appdemo 1\.0\.0  ok")
        q.run("look ~/Applications", r"out: [^\n]*appdemo\.app")
    finally:
        q.quit()


if os.environ.get("ONLY") == "app-permissions":
    app_permissions_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("APP PACKAGE AND PERMISSION SMOKE PASSED")
    sys.exit(1 if failures else 0)

def prism_smoke():
    """Kernel ABI 1.2 probe and the Prism Appearance settings page."""
    def require(pat, after=0):
        if not wait_for(pat, after, 40):
            raise RuntimeError(f"prism workflow did not reach {pat!r}")
    disk = "target/prism-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("prism", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark()
        q.run("run sysprobe", r"sysprobe: done")
        for pat in [r"mem_grow ok", r"oversized[^\n]*refused", r"queued 4", r"full queue refused",
                    r"first message from \d+ is m0", r"unknown process refused", r"short buffer refused"]:
            require(pat, n)
        for pat in [r"mem_shrink ok, anonymous pages 2 to 1", r"oversized shrink refused", r"random ok", r"wait timed out", r"kernel protected"]:
            require(pat, n)
        q.run("syscalls memory", r"out: [^\n]*mem_grow")
        # A process blocked in msg_recv is woken by a message from the process started after it.
        n = q.mark(); q.run("run msgwait", r"msgwait\[\d+\]: waiting for a message")
        q.run("run msgsend", r"msgsend: wake sent")
        require(r"msgwait\[\d+\]: woke with wake from pid \d+", n)
        require(r"msgsend: peer already gone", n)
        # kill ends a process of the same user.
        n = q.mark(); q.run("run spin", r"spin\[\d+\]: running until ended")
        q.run("run msgsend", r"msgsend: wake sent")
        require(r"msgsend: peer ended", n)
        require(r"proc: spin \(pid \d+\) ended by request", n)
        # Ctrl+C interrupts the programs started from the Terminal; the typed line is dropped.
        n = q.mark(); q.run("run spin", r"spin\[\d+\]: running until ended")
        q.type("say not run", enter=False)
        q.mon("sendkey ctrl-c", 0.3)
        require(r"terminal: ctrl-c sent SIGINT to 1 program", n)
        require(r"spin \(pid \d+\) (?:exited|ended)", n)
        if re.search(r"cmd: [^\n]*say not run", log()[n:]): failures.append("ctrl-c ran the typed line")
        # Job control: Ctrl+Z stops the Terminal's programs, fg continues them (ABI 1.13 signals).
        n = q.mark(); q.run("run spin", r"spin\[(\d+)\]: running until ended")
        q.mon("sendkey ctrl-z", 0.3)
        require(r"terminal: ctrl-z sent SIGTSTP to 1 program", n)
        q.run("tasks", r"out: [^\n]*stopped[^\n]*spin|out: [^\n]*spin[^\n]*stopped")
        q.type("fg"); require(r"terminal: fg sent SIGCONT to 1 program", n)
        q.mon("sendkey ctrl-c", 0.3)
        require(r"spin \(pid \d+\) (?:exited|ended)", n)
        # Line editing: the cursor moves back, a letter goes in where it stands, Delete removes forward.
        n = q.mark(); q.type("say helo worldx", enter=False)
        for _ in range(8): q.mon("sendkey left", q.key_delay)
        q.mon("sendkey l", q.key_delay); q.mon("sendkey end", q.key_delay); q.mon("sendkey left", q.key_delay); q.mon("sendkey delete", q.key_delay)
        q.mon("sendkey ret", 0.04)
        require(r"cmd: [^\n]*say hello world\n", n)
        n = q.mark(); q.click(20, 16); require(r"wm: open Settings", n)
        n = q.mark(); q.click(*settings_tab("Appearance")); require(r"settings: page Appearance", n)
        time.sleep(0.5); q.shot("settings-appearance")
        n = q.mark(); q.click(*settings_at(251, 226)); require(r"look: Bloom wallpaper", n)
        n = q.mark(); q.click(*settings_at(341, 371)); require(r"accent Violet", n)
        time.sleep(0.5); q.shot("look-bloom")
        n = q.mark(); q.click(*settings_at(413, 226)); require(r"look: Dusk wallpaper", n)
        time.sleep(0.5); q.shot("look-dusk")
    finally:
        q.quit()


if os.environ.get("ONLY") == "prism":
    prism_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("PRISM KERNEL ABI AND APPEARANCE SMOKE PASSED")
    sys.exit(1 if failures else 0)

def process_smoke():
    """ABI 1.3: threads, futex, thread-local storage, spawn and wait, priorities, affinity and the CPU limit."""
    def require(pat, after=0, t=60):
        if not wait_for(pat, after, t):
            raise RuntimeError(f"process workflow did not reach {pat!r}")
    disk = "target/process-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("process", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run threads", r"threads: done")
        for pat in [r"started thread \d+ of group \d+", r"threads: counter 3000, thread-local ok 3 of 3", r"threads: leader grow ok", r"threads: futex timeout ok"]:
            require(pat, n)
        n = q.mark(); q.run("run spawner", r"spawner: done", timeout=15)
        for pat in [r"spawner: hello collected, code 0", r"spawner: crash collected, code -11", r"unknown program refused", r"spawner: shell refused",
                    r"spawner: no children", r"my parent is \d+", r"priority low, was 1", r"high priority needs the admin", r"child still running",
                    r"spawner: spin killed collected, code -9", r"spawner: burn collected, code -24", r"ninth child refused", r"CPU 0 is reserved", r"pinned to CPU 1", r"CPU now 1"]:
            require(pat, n)
        # The crash report of spawner's faulting child: program offset, the address it touched, the stack, the file.
        for pat in [r"crash\| program   crash \(pid \d+, user alice", r"crash\| at        rip 0x[0-9a-f]+ = program offset 0x[0-9a-f]+",
                    r"crash\| touching  0x100000", r"crash\|[^\n]* r12 0x123456789abcdef0 r13 0x000000000badcafe", r"crash\| stack \(from rsp\)\n(crash\|   0x[0-9a-f]+: 0x[0-9a-f]{16}[^\n]*\n)+",
                    r"crash\| likely return addresses", r"crash: crash \(pid \d+\) stopped by a fault; report in /var/log/crash/\d{4}-crash-\d+\.txt",
                    r"crash\| core      /var/log/crash/\d{4}-crash-\d+\.core \(\d+ KiB, ELF"]:
            if not re.search(pat, log()[n:]): failures.append(f"crash report: {pat}")
        # Roadmap §14.2: the report's offsets resolve to function names on the host.
        report = "\n".join(l[len("crash| "):] for l in log()[n:].splitlines() if l.startswith("crash| "))
        sys.path.insert(0, "scripts"); import symbolize
        try:
            _, names = symbolize.symbolize(report)
            if not any("crash::main" in v for v in names.values()): failures.append(f"crash report: no offset resolved to crash::main ({names})")
            else: print("host: crash report symbolized:", ", ".join(sorted(set(v.split()[0] for v in names.values()))))
        except SystemExit as e: failures.append(f"crash report: symbolize: {e}")
        # It holds what the program had in memory: its owner reads it, and nobody else but an administrator.
        m = re.search(r"report in (/var/log/crash/\d{4}-crash-\d+)\.txt", log()[n:])
        if m:
            q.run(f"read {m.group(1)}.txt", r"out: AuroraOS crash report", 10)
            q.run("become bob 2222", r"signed in as bob", 15); time.sleep(1.5)   # keys typed while the session changes are lost
            for end in ("txt", "core"):
                k = q.mark(); q.run(f"read {m.group(1)}.{end}", r"out: [^\n]*denied", 10)
                if re.search(r"out: AuroraOS crash report|out: \x7fELF", log()[k:]): failures.append(f"another account could read a crash .{end} file")
            q.run("become alice " + ALICE_PIN, r"signed in as alice", 15); time.sleep(1.5)
        # ABI 1.14: system-call tracing, its rules, and a traced program's calls.
        n = q.mark(); q.run("run trace test", r"trace: done, \d+ failed", timeout=40)
        for pat in [r"trace: tracing initd is refused\n", r"trace: tracing itself is refused\n", r"trace: tracing a missing process is Srch\n",
                    r"trace: reading an untraced process is Srch\n", r"trace: tracing a child starts\n", r"trace: a second trace of it is refused\n",
                    r"trace: a buffer smaller than a record is refused\n", r"trace: ticker made \d+ traced calls: [4-9] sleep\(1000\), [4-9] say",
                    r"trace: its sleeps and lines were all seen\n", r"trace: the trace is gone once read to the end\n", r"trace: done, 0 failed"]:
            require(pat, n)
        n = q.mark(); q.run("run trace run ticker", r"trace: ticker ended with code 0", timeout=40)
        for pat in [r"trace: following ticker \(pid \d+\)", r"trace: ticker ended with code 0 after \d+ traced calls", r"trace: \[\d+\] sleep\(1000, 0, \d+\) = blocked", r"trace: \[\d+\] end\(0, 0, \d+\) = blocked", r"trace: \[\d+\] say\(0x[0-9a-f]+, \d+, \d+\) = \d+"]:
            require(pat, n)
        if "trace: stopped after" in log()[n:]: failures.append("trace: the trace did not end with the traced program")
        # ABI 1.5: signals, process groups and sessions.
        # ABI 1.6 channels: large messages, limits, capability transfer to a child, a wait across sources, closing.
        n = q.mark(); q.run("run chantest"); wait_for(r"chantest: done", n, 120)
        for pat in ["a 4096-byte message arrives whole", "4097 bytes are refused", "the queue holds 16 messages, then Again", "an empty channel reads Again",
                    "a small buffer is refused and the message stays", "polling an idle channel is Again", "a wait times out after its deadline",
                    "an unknown handle is BadF", "an end cannot be sent through itself", "the handle left this process with the child",
                    "a handle sent along with a message", "the sent handle left this process", "the child answered on its handle 0",
                    "the child answered through the handle it was sent", "one wait covers a channel and the message queue", "closing an end",
                    "the child read what was left, then saw the end closed", "an ended process's handles are closed", "the handle table is limited",
                    "handles are reusable after closing", "a full receiver does not consume a capability message",
                    "both capabilities arrive after slots are freed", "moving an endpoint wakes its blocked waiter", "unreachable channels are collected",
                    "account-wide quota across children", "releasing a child restores channel capacity"]:
            if not re.search(r"chantest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"chantest: {pat}")
        # ABI 1.7 pipes and local sockets.
        n = q.mark(); q.run("run socktest"); wait_for(r"socktest: done", n, 120)
        for pat in ["a pipe write takes at most 4096 bytes a call", "a read takes what fits", "then the rest", "an empty pipe reads Again",
                    "the read end cannot write", "the write end cannot read", "handles cannot go through a pipe", "a pipe holds 64 KiB, then Again",
                    "a full pipe's write end is not ready", "a pipe with bytes is ready to read", "reading makes room for the writer",
                    "closing the write end", "the reader gets what was left, then Pipe", "writing with the reader gone is Pipe",
                    "a name is taken once", "an unknown name is NoEnt", "a 65-byte name is refused", "no connection yet",
                    "a connection makes the listener ready", "accept names the connector", "a connection carries bytes both ways",
                    "the server sees the client close", "the backlog holds 8, then Again", "closing the listener",
                    "connections never accepted see Pipe", "the name went with the listener", "the child's bytes came through the pipe in order",
                    "the child connected by name and was answered", "the child saw the server close", "the pipe reads Pipe once the child has ended"]:
            if not re.search(r"socktest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"socktest: {pat}")
        # Roadmap 10.2 (docs/IPC.md): the byte budget, all-or-nothing handle transfer, timeouts and cancellation, and the
        # peer ending at each stage.
        n = q.mark(); q.run("run ipctest"); wait_for(r"ipctest: done", n, 120)
        for pat in ["the budget stops an account before its queues are full", "reading pays the bytes back", "closing channels pays everything back",
                    "a send to a closed peer fails with Pipe", "and the handle stays with the sender", "a bad handle in the list fails the whole send",
                    "a handle goes along with a message", "a reader with a full table gets NoMem", "the message waited with its handle",
                    "a wait ends with Again at its deadline", "a message wait ends with Again at its deadline", "a handled signal ends a wait with Intr",
                    "messages queued by a peer that ended are all read", "then the channel reads Pipe", "a send to it fails with Pipe and keeps the handle",
                    "a handle queued to a peer that ended is closed with it", "a peer ended in a wait closes its end",
                    "a connection whose connector ended is still accepted", "its bytes are read, then Pipe", "a pipe's bytes outlive its writer"]:
            if not re.search(r"ipctest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"ipctest: {pat}")
        n = q.mark(); q.run("ipc", r"out:   refused  [1-9]\d* write\(s\) over the byte budget")
        if not re.search(r"out:   queued   \d+ message\(s\), \d+ bytes of 16777216 \(peak [1-9]\d*\); each account at most 4194304", log()[n:]): failures.append("ipc: no budget line")
        if not re.search(r"out:   moved    [1-9]\d* handle\(s\) between processes", log()[n:]): failures.append("ipc: no handle count")
        q.run("ipc trace 1", r"only the admin can trace IPC")
        # IPC tracing: the admin follows one process; its handle transfer is named by channel ends.
        q.run("become admin 0000", r"admin"); time.sleep(2)
        n = q.mark(); q.run("run ipctest trace", r"ipctest: pid \d+, sending a handle in 3 s")
        m = re.search(r"ipctest: pid (\d+), sending", log()[n:])
        if m:
            q.run("ipc trace " + m.group(1), r"out: ipc: tracing the IPC of pid " + m.group(1))
            wait_for(r"ipctest: trace done", n, 30)
            t = log()[n:]
            for pat, what in [(r"ipc: pid " + m.group(1) + r" chan_create\(0x[0-9a-f]+, 0x0, 0x0\) = 0", "a traced call"),
                              (r"ipc: group \d+ sent a handle through channel \d+ end 0: handle \d+ \(channel \d+ end 0\)", "the transfer's audit line"),
                              (r"ipc: group \d+ received through channel \d+ end 1: channel \d+ end 0 as handle \d+", "the receipt"),
                              (r"ipctest: a traced handle transfer ok", "the traced program's own check")]:
                if not re.search(pat, t): failures.append(f"ipc trace: {what}")
            q.run("ipc trace off", r"out: ipc: trace off")
        else: failures.append("ipc trace: ipctest did not give its pid")
        q.run("become alice " + ALICE_PIN, r"alice"); time.sleep(2)
        # ABI 1.7 system-call filter.
        n = q.mark(); q.run("run filtertest"); wait_for(r"filtertest: done", n, 120)
        for pat in ["a process starts with every group", "an unknown bit or flag is refused", "giving up sockets, files and signals",
                    "a socket call is refused with Perm", "a file mapping is refused", "a spawn by path is refused", "kill is refused",
                    "pipes still work", "anonymous memory still works", "a group cannot be taken back", "a thread shares the filter",
                    "a child inherits the filter", "the child's socket call is refused", "kill mode ends the child on a forbidden call",
                    "the child's narrowing left this process alone"]:
            if not re.search(r"filtertest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"filtertest: {pat}")
        if "filterkid: still running" in log()[n:]: failures.append("filterkid ran on after a forbidden call")
        # ABI 1.7 versioning and the clock page.
        n = q.mark(); q.run("run timetest"); wait_for(r"timetest: done", n, 120)
        for pat in ["abi reports the kernel's version", "abi_query names a call's version and group", "abi_query of a call that does not exist is NoSys",
                    "has_call finds the calls this kernel has", "every process has a clock page", "the page carries its magic and version",
                    "its milliseconds agree with the up call", "its Unix seconds agree with the clock call", "the machine's time zone is in it", "it advances while the process sleeps",
                    "it is outside every mapping: munmap refuses it", "mprotect cannot make it writable", "reading the page is cheaper than the system call",
                    "writing the page ends the writer with a fault"]:
            if not re.search(r"timetest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"timetest: {pat}")
        if "timekid: wrote the clock page" in log()[n:]: failures.append("timekid wrote the clock page")
        # getrandom from the kernel generator and its seeding.
        require(r"\[ ok \] random: ChaCha20 DRBG seeded from the CPU generator mixed with the entropy pool", 0)
        n = q.mark(); q.run("run randtest"); wait_for(r"randtest: done", n, 60)
        for pat in ["getrandom answers", "two draws differ and are not zero", "bits are balanced", "257 bytes are refused"]:
            if not re.search(r"randtest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"randtest: {pat}")
        # Block cache and read-ahead.
        n = q.mark(); q.run("run iotest"); wait_for(r"iotest: done", n, 60)
        for pat in ["the file reads twice", "the cache holds blocks", "the second read came from memory", "read-ahead was used since boot",
                    "device requests since boot are fewer than the blocks they brought",
                    "a long file opens", "and is removed", "a part from its middle reads", "a part from its beginning reads", "and its end reads", "closed, it is gone",
                    "16 KiB pieces are taken whole", "and are in the file",
                    "a long file maps without its pages", "its pages come in any order", "what is written stays the program's own",
                    "pages that are in the file need no swap", "changed pages come back from the swap", "a page made writable later is not lost",
                    "with a hole in it the rest reads", "mapped, it is still there"]:
            if not re.search(r"iotest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"iotest: {pat}")
        wait_for(r"mmap: a file is let go of; 0 still held", n, 10)
        # A mapped page that can no longer be read ends the program that touches it, and only that.
        n = q.mark(); q.run("run iotest shredded"); wait_for(r"iotest: mapped, its first byte is 97; shred it now", n, 60)
        q.run('shred "~/Library/Application Support/iotest/data.txt"', r"out: [^\n]*block\(s\) overwritten", 30)
        wait_for(r"\[warn\] mmap: a page of a file pid \d+ has mapped cannot be read", n, 60)
        wait_for(r"proc: iotest \(pid \d+\) was stopped: page fault", n, 30)
        # Asynchronous requests and the IO scheduler counters.
        n = q.mark(); q.run("run aiotest"); wait_for(r"aiotest: done", n, 120)
        for pat in ["eight requests go out without waiting", "a ninth is refused with Again", "a blocking call works meanwhile",
                    "all eight answers came, each tag once", "an answer carries the reply", "a long answer is cut and says its full length",
                    "each request is either withdrawn or answered", "an unknown handle is BadF", "a pipe is refused", "answers to a closed channel are dropped and the limit frees", "the counters moved"]:
            if not re.search(r"aiotest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"aiotest: {pat}")
        # File locks and change watches.
        n = q.mark(); q.run("run locktest"); wait_for(r"locktest: done", n, 120)
        for pat in ["a watch on the folder", "a missing path is NoEnt", "an unknown handle is BadF", "another user's home is Acces", "a change before a watch is not sent to it",
                    "create is noticed", "append is noticed as modify", "a move is two notices with one cookie", "remove is noticed",
                    "changes below its entries are not sent", "ending the watch", "no notices after it ends",
                    "watching caller narrowed its veil", "unchanged watch receives the edit",
                    "veiled watch receives no notice", "revoked watch is removed",
                    "an exclusive lock", "taking it again converts it", "a missing file is NoEnt", "a bad mode is Inval",
                    "the holder still writes", "unlocking wakes the waiter", "the other process could not lock at once",
                    "its write was refused while the file was locked", "its waiting lock was granted after the unlock", "the waiter ended",
                    "its shared lock went with it", "a timed lock gives up with Again", "shared locks go together",
                    "another reader takes a shared lock", "the other process holds the lock", "two lock requests wait",
                    "a waiting request is withdrawn", "withdrawing it again finds nothing", "an unknown tag finds nothing",
                    "only the other one is answered", "an answered request cannot be withdrawn", "an exclusive lock elsewhere refuses ours", "a process's locks go when it ends",
                    "exclusive lock before mmap", "exclusive owner cannot map shared writable", "exclusive owner cannot map writeback",
                    "exclusive owner can map shared read only", "exclusive owner can map private copy",
                    "shared writable mmap blocks exclusive lock", "shared writable mmap allows shared lock",
                    "exclusive request waits for shared writable mapping", "exclusive waiter stops read only reattach to dirty mapping",
                    "exclusive lock waits for implicit writeback", "implicit writeback retained bytes",
                    "explicit writeback mmap blocks exclusive lock", "exclusive request waits for explicit mapping",
                    "exclusive waiter stops new writable mmap", "existing mapping can sync before exclusive grant",
                    "exclusive waiter granted after last mapping", "waiting caller narrowed its veil", "veiled waiter was denied at grant",
                    "denied waiter did not retain a lock", "owner may unlock after tightening veil"]:
            if not re.search(r"locktest: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"locktest: {pat}")
        n = q.mark(); q.run("run sigtest", r"sigtest: done")
        for pat in [r"sigtest: USR1 handler ran once", r"sigtest: USR2 ignored, still running", r"sigkid\[\d+\]: group \d+, session \d+, parent \d+",
                    r"sigkid: TERM handled, wait interrupted", r"sigtest: sigkid exited with code 7", r"sigtest: spin ended by TERM with code -15",
                    r"sigtest: child moved to its own group", r"sigtest: group signal ended its group, other child still running",
                    r"sigtest: empty group refused", r"sigtest: stopkid ran, stopped on STOP, ran again on CONT",
                    r"sigtest: TSTP stopped it by default", r"sigtest: wait reported the stop and the continue once each", r"sigtest: stopped stopkid ended by KILL with code -9(?!\d)",
                    r"sigtest: STOP cannot be handled or ignored", r"sigtest: blocked USR1 ran once it was unblocked",
                    r"sigtest: blocked TERM did not end it", r"sigtest: pending TERM dropped when ignored",
                    r"sigtest: KILL and STOP cannot be blocked", r"sigtest: bad sigmask refused", r"sigtest: group leader cannot start a session", r"sigtest: setpgid of a stranger refused",
                    r"sigtest: initd cannot be signalled", r"sigtest: unknown signal refused", r"sigtest: KILL cannot be handled",
                    r"sigtest: sigreturn outside a handler refused", r"sigtest: SIGCHLD handler ran [1-9]\d* times"]:
            require(pat, n)
        if re.search(r"sigtest: [^\n]*BAD|sigtest: [^\n]*WRONG|GONE", log()[n:]):
            raise RuntimeError("signal test reported a failure")
        # Arguments and environment (ABI 1.13): from the shell, and from spawn with SPAWN_ARGS.
        n = q.mark(); q.run("run argv hello world", r"argv: hello \| world")
        require(r"argv: environment HOME=/home/\w+", n); require(r"argv: environment PWD=/", n)
        n = q.mark(); q.run("run argv", r"argv: oversized and unreadable blocks refused|argv: block limits BAD")
        for pat in [r"argv: child \| two words", r"argv: environment COLOUR=blue", r"argv: child exited with code 0",
                    r"argv: oversized and unreadable blocks refused"]:
            require(pat, n)
        # ABI 1.13: exec replaces the program and keeps the pid; a missing program leaves the caller running.
        n = q.mark(); q.run("run argv exec", r"argv: exec kept pid|argv: exec changed pid BAD|argv: exec failed")
        for pat in [r"argv: exec from pid \d+", r"argv: exec of a missing program: ", r"argv: exec kept pid", r"proc: pid \d+ now runs argv"]:
            require(pat, n)
        # ABI 1.13: priority-inheritance locks.
        n = q.mark(); q.run("run pitest", r"pitest: done|pitest: thread failed")
        for pat in [r"pitest: owner class 0 -> 1 while", r"pitest: handed over 1, class after unlock 0",
                    r"pitest: unlock by a non-owner refused", r"pitest: count 3000 of 3000"]:
            require(pat, n)
        # Writes through a user pointer need a page the program may write (KERNEL-INVARIANTS.md U-1).
        check_uaccess(q)
        # ABI 1.5: nice values and the real-time class, first as the user, then as the admin.
        n = q.mark(); q.run("run rttest"); require(r"rttest: done", n)
        for pat in [r"rttest: running as a user", r"rttest: nice raised to 5, was 0", r"rttest: nice 20 refused", r"rttest: nice of initd refused",
                    r"rttest: lowering nice needs the admin", r"rttest: real-time needs the admin", r"rttest: nice 5 ran \d+ ticks, nice 19 ran \d+ ticks",
                    r"rttest: nice share ok", r"rttest: 10 spawns in \d+ ms; \d+ scheduler passes, \d+ timer scans, \d+ reschedule interrupts",
                    r"rttest: timer scan only when due ok"]:
            require(pat, n)
        n = q.mark(); q.run("run sharetest", r"sharetest: done"); require(r"sharetest: own weight 1024", n); require(r"sharetest: setting a weight needs the admin", n)
        n = q.mark(); q.run("run vmpolicy", r"vmpolicy: done"); require(r"vmpolicy: mode 0, ratio 300%, limit \d+ pages", n); require(r"vmpolicy: changing the policy needs the admin", n)
        # ABI 1.5: spawn of signed program and package files by path.
        q.run("dup /bin/hello /home/alice/hello"); q.run("dup /bin/hello /home/alice/renamed")
        n = q.mark(); q.run("run execer"); require(r"execer: done", n)
        for pat in [r"execer: /bin/hello ran, code 0", r"execer: /home/alice/hello ran, code 0", r"execer: /System/Library/Packages/hello-tool.aap ran, code 0",
                    r"execer: bin/hello refused \(relative path\)", r"execer: /bin/\.\./bin/hello refused \(dotted path\)",
                    r"execer: /bin/nosuch refused \(no such file\)", r"execer: /bin/aush refused \(the shell\)", r"execer: /bin/initd refused \(initd\)",
                    r"execer: /home/alice/renamed refused \(signature names another program\)"]:
            require(pat, n)
        if re.search(r"execer: [^\n]*BAD", log()[n:]):
            raise RuntimeError("spawn by path reported a failure")
        q.run("become admin 0000", r"admin"); time.sleep(1.5)
        n = q.mark(); q.run("run rttest"); require(r"rttest: done", n)
        for pat in [r"rttest: running as the admin", r"rttest: admin lowered nice to -5", r"rttest: normal ran \d+ ticks, real-time ran \d+ ticks",
                    r"rttest: real-time first ok", r"rttest: real-time limit left the normal task CPU time"]:
            require(pat, n)
        # CPU time of every process before and after (FLAKY-TESTS: what else ran on CPU 1 during the races).
        def ps_ms(after):
            n = q.mark(); q.run("ps", r"context switches"); out = log()[n:]
            return {m.group(1) + " " + m.group(3): int(m.group(2)) for m in re.finditer(r"out:\s+(\d+)\s+\S+\s+\S+\s+\S+\s+(\d+)\s+\d+\s+(\S+)", out)}
        ps0 = ps_ms(0)
        n = q.mark(); q.run("run sharetest", r"sharetest: done", timeout=15)
        ps1 = ps_ms(0)
        grew = sorted(((v - ps0.get(k, 0), k) for k, v in ps1.items() if v - ps0.get(k, 0) >= 100 and not k.endswith(" ps")), reverse=True)
        print("  CPU ms during sharetest: " + ", ".join(f"{k} +{d}" for d, k in grew[:8]))
        for pat in [r"sharetest: weight 8 refused", r"sharetest: equal weights: admin spinners ran \d+ ticks each, the user's one \d+",
                    r"sharetest: fair share ok", r"sharetest: user weight 128", r"sharetest: low weight ok", r"sharetest: weight restored"]:
            require(pat, n)
        n = q.mark(); q.run("run vmpolicy", r"vmpolicy: done")
        for pat in [r"vmpolicy: limits follow the policy", r"vmpolicy: bad modes and ratios refused", r"vmpolicy: default restored",
                    r"proc: commit policy strict ratio 300%"]:
            require(pat, n)
        if re.search(r"sharetest: [^\n]*BAD", log()):
            raise RuntimeError("CPU share test reported a failure")
        if re.search(r"rttest: [^\n]*BAD", log()):
            raise RuntimeError("scheduling test reported a failure")
        # The other CPU's timer goes silent: programs there still share it evenly, because CPU 0's clock steps in.
        n = q.mark(); q.run("kselftest lost-ticks", r"timer interrupts of the other processors ignored")
        q.run("run schedbench short"); require(r"schedbench: short round done, 0 problems ok", n, 120)
        q.run("cpu", r"late timers [1-9]\d* ")
        # Priority inheritance and child waits were served from the timer tick with the heap's lock possibly held by
        # the kernel task it had stopped: a hang (pitest, CI 2026-12-24).
        require(r"out:   heap used in a tick that stopped the kernel 0\b", n)
        q.run("kselftest lost-ticks", r"timer interrupts of the other processors taken again")
        for l in re.findall(r"schedbench: [^\n]*", log()[n:]): print("  without timer: " + l)
        # A processor that switches from a task is on its kernel stack a little longer: here, much longer. No other may
        # run the task until then (a general protection fault at boot, 2026-12-25).
        # File-system servers move between the processors (the kernel lends them CPU 0 while it waits), and programs that
        # hand the CPU to each other are picked again at once.
        def slow_exit(where):
            n = q.mark(); q.run("kselftest slow-exit", r"processors leave a task's stack slowly")
            q.run("kselftest list /media/qemu-vvfat", r"kselftest: /media/\S+ read 300 times", 60)
            q.run("run schedbench yield"); require(r"schedbench: yield rounds done, all 5 ok", n, 60)
            n = q.mark(); q.run("kselftest slow-exit", r"switches watched"); require(r"\d+ waits for one", n)
            m = re.search(r"kselftest: (\d+) switches watched, (\d+) stacks in use by two processors, (\d+) waits for one", log()[n:])
            print(f"  slow exit, {where}: " + m.group(0))
            if int(m.group(1)) < 200 or int(m.group(2)): raise RuntimeError("two processors on one kernel stack: " + m.group(0))
            return int(m.group(3))
        slow_exit("2 processors")
        # Roadmap 6.2: scheduler measurements (scale, fairness, nice, wake-up latency, lifecycle leaks).
        n = q.mark(); q.run("run schedbench"); require(r"schedbench: done", n, 300)
        for l in re.findall(r"schedbench: [^\n]*", log()[n:]): print("  " + l)
        for pat in [r"schedbench: scale 32 programs: 32 reported, 32 reaped", r"schedbench: nice 0 against nice 10",
                    r"schedbench: wake-up late by \(\d+ spinners\)", r"schedbench: lifecycle 100 programs, 100 exited cleanly",
                    r"schedbench: done, 0 problems ok"]:
            require(pat, n)
        # Performance baselines (roadmap §13), after the scheduler measurements so neither disturbs the other:
        # printed, kept in target/perf-latest.txt, compared with the baseline by scripts/perf-compare.py.
        pn = q.mark(); q.run("run perfbase"); require(r"perfbase: done, 0 problems ok", pn, 120)
        # Collected from perfbase's own output: until 2026-12-23 the next step reused its mark, so only the
        # boot time reached perf-latest.txt and the comparison compared nothing. Too few lines now fail the suite.
        perf = re.findall(r"perf: ([a-z][\w.]* \d+ [^\s]+)", log()[pn:])
        if len(perf) < 20: raise RuntimeError(f"perfbase: only {len(perf)} measurement lines")
        # Reads from the disk itself (roadmap: caching and read-ahead from measurements): a 512 KiB file read right
        # after `sync drop` empties the block cache, then again from the cache.
        n = q.mark(); q.run("run perfbase make 512", r"perfbase make: 524288 bytes written", 60)
        q.run("sync drop", r"out: [^\n]*synced; \d+ cached block\(s\) dropped", 30)
        for key in ("file.read.cold", "file.read.warm"):
            q.run(f"run perfbase read 524288 {key}", rf"perf: {key} \d+ KB/s", 60)
        # 4000 bytes from its middle: only the blocks they are in are read.
        q.run("sync drop", r"out: [^\n]*synced; \d+ cached block\(s\) dropped", 30)
        q.run("run perfbase part 260000 file.part.cold", r"perf: file.part.cold \d+ us", 60)
        q.run("run perfbase clean")
        perf += re.findall(r"perf: (file\.(?:read\.(?:cold|warm) \d+ KB/s|part\.cold \d+ us))", log()[n:])
        m = re.search(r"synced; (\d+) cached block", log()[n:])
        if m: print(f"  sync drop: {m.group(1)} cached block(s) dropped")
        for l in re.findall(r"perfbase read: [^\n]*", log()[n:]): print("  " + l)
        # Where the kernel loop's passes went meanwhile: a service call waits for the loop to reach it.
        k = q.mark(); q.run("cpu", r"out:   kernel loop \d+ passes")
        for l in re.findall(r"out:   (kernel loop [^\n]*|service calls [^\n]*)", log()[k:]): print("  cpu: " + l)
        # Roadmap §6.2: children ended in the middle of IPC, pipe writes, shared memory and memory growth; nothing leaks.
        n = q.mark(); q.run("run exitstorm"); require(r"exitstorm: done, 48 children ended mid-operation, 0 leaks", n, 180)
        m = re.search(r"exitstorm: after 48 exits: [^\n]*", log()[n:])
        if m: print("  " + m.group(0))
        boot = re.search(r"boot: first frame after (\d+) ms", log())
        if boot: perf.append(f"boot {boot.group(1)} ms")
        # Graphics: the time to draw and present a frame, from the kernel's frame lines over the whole run,
        # whole-screen frames and partial ones apart (microseconds). The lower quartile, not the median: a run has
        # about ten whole-screen frames, half of them drawn while heavy test programs run (130 to 520 ms against
        # 25 to 75 ms), and the median jumped between the two from run to run.
        frames = [(int(k), int(u)) for k, u in re.findall(r"frame: [^\n]*\(\d+ ms, \d+ rect\(s\), (\d+) kpx, (\d+) us\)", log())]
        for key, sel in (("frame.full", [u for k, u in frames if k >= 1000]), ("frame.part", [u for k, u in frames if k < 1000])):
            if len(sel) >= 5: perf.append(f"{key} {sorted(sel)[len(sel) // 4] * 1000} ns")
        for l in perf: print("  perf: " + l)
        with open(os.path.join("target", "perf-latest.txt"), "w") as fh: fh.write("\n".join(perf) + "\n")
        # Reported, not enforced: QEMU timing moves with the host (see docs/PERFORMANCE.md).
        cmp = subprocess.run([sys.executable, "scripts/perf-compare.py"], capture_output=True, text=True)
        for l in cmp.stdout.splitlines(): print("  " + l)
        time.sleep(0.5); q.shot("process-model")
    finally:
        q.quit()
    # Two processors run programs here (CPU 0 is the kernel's), so three programs that hand the CPU to each other do meet
    # a stack that another processor is still on. With one, whether anyone does is luck.
    q = Qemu("process-smp", DISK=disk, SMP="3")
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin " + ADMIN_PIN, r"signed in as admin"); time.sleep(1.5)
        if not slow_exit("3 processors"): raise RuntimeError("no processor ever came near a stack in use: the test shows nothing")
        # What keeps an idle machine awake: with nothing to run the other processors sleep without a timer, and no program
        # looks for work many times a second. The counts are of whole stretches of ten seconds: the second is all idle.
        time.sleep(21)
        n = q.mark(); q.run("power wakes", r"out: +\d+\.\d +all programs"); time.sleep(1)
        rates = re.findall(r"out: +(\d+)\.\d +(CPU \d+|all programs|[\w-]+ \(pid \d+\))", log()[n:])
        print("  wake-ups a second, idle: " + ", ".join(f"{who} {r}" for r, who in rates[:12]))
        for r, who in rates:
            most = {"CPU 0": 200, "all programs": 100}.get(who, 120 if who.startswith("CPU") else 15)
            if int(r) > most: failures.append(f"idle: {who} wakes {r} times a second (at most {most})")
        if len([1 for _, who in rates if who.startswith("CPU")]) != 3: failures.append("power wakes: not every processor is listed")
    finally:
        q.quit()


def services_smoke():
    """initd as pid 1: started by the kernel before drivers and sign-in; dependency order, readiness, on-demand activation,
    endpoint grants and refusals, restart budget and blocking; it cannot be started twice or ended."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"services workflow did not reach {pat!r}")
        return m
    disk = "target/services-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    # The clock at the start, a Friday noon, for the calendar job.
    q = Qemu("services", DISK=disk, RTC="2026-12-25T12:00:00")
    powered_off = False
    try:
        require(r"\[ ok \] initd: service manager started as pid 1 \(user system, uid 901\)")
        for pat in [r"initd\[1\]: supervising as uid 901", r"initd: 25 units, start order: ", r"devd\[\d+\]: ready; decides restarts for drivers started after boot", r"setup: running \(pid \d+\) -> done",
                    r"echod: idle -> starting", r"echod\[\d+\]: ready", r"echod: starting \(pid \d+\) -> running",
                    r"echod: init admitted pid \d+", r'echoc\[\d+\]: reply "echo: hello"', r"echoc: running \(pid \d+\) -> done",
                    r"echoc\[\d+\]: refused: not-permitted", r"nosy: running \(pid \d+\) -> failed",
                    r"flaky: running \(pid \d+\) -> backoff", r"flaky: \S+ [^\n]*-> failed", r"waiter: [^\n]*-> blocked",
                    # The timed job: waits 2 s, runs, waits for the next run 4 s after the last start, runs again.
                    # The daemon tree: notifyd and logd first, configd after them, then the client that checks it.
                    r"notifyd\[\d+\]: ready", r"logd\[\d+\]: ready", r"configd\[\d+\]: ready, \d+ keys; notifyd connected, logd connected",
                    r"daemonc: watching config.hostname ok", r"daemonc: hostname starts as aurora ok", r"daemonc: configd took the change ok",
                    r"daemonc: notifyd told the watcher ok", r"daemonc: hostname reads back ok", r"daemonc: a malformed request is refused ok",
                    r"logd: \[\d+ ms\] pid \d+: configd: hostname set by pid \d+", r"daemonc: logd has configd's change and this line ok",
                    r"daemonc: all checks passed", r"daemonc: running \(pid \d+\) -> done",
                    r"tick: inactive -> waiting \(next run at \d+ ms\)", r"tick: waiting \(next run at \d+ ms\) -> running \(pid \d+\)",
                    r"tick: running \(pid \d+\) -> waiting \(next run at \d+ ms\)(.|\n)*tick: waiting \(next run at \d+ ms\) -> running",
                    # Supervision: limits set before the first instruction, a CPU limit, health checks, restart-loop
                    # detection and state saved with init across restarts.
                    r"svctest: a 16 MiB mapping past the 8 MiB limit is refused ok", r"svctest: a small mapping is allowed ok",
                    r"svctest: starting a program \(calls not kept\) is refused ok", r"svctest: a limit cannot be raised, only kept or lowered ok",
                    r"svctest: a limit can be lowered ok", r"svctest\[\d+\]: limits all held",
                    r"svctest\[\d+\]: cpu: spinning", r"cpuhog: running \(pid \d+\) -> failed",
                    r"svctest\[\d+\]: stash: run 1 \(0 entry restored", r"svctest\[\d+\]: stash: run 3 \(1 entry restored from init\)",
                    r"looper: \S+ [^\n]*-> failed", r"silent: running \(pid \d+\) -> backoff", r"silent: \S+ [^\n]*-> failed"]:
            require(pat)
        if re.search(r"svctest: [^\n]* BAD", log()):
            raise RuntimeError("a unit's limits did not hold: " + re.search(r"svctest: [^\n]* BAD", log()).group(0))
        # The runs keep their period: next run = 4000 ms after the previous run started.
        runs = [int(x) for x in re.findall(r"initd: \[(\d+) ms\] tick: waiting \(next run at \d+ ms\) -> running", log())]
        if len(runs) >= 2 and not 3500 <= runs[1] - runs[0] <= 5500:
            raise RuntimeError(f"timed job ran {runs[1] - runs[0]} ms after the previous run, not about 4000")
        boot = log()
        if re.search(r"echod: ignored pid", boot):
            raise RuntimeError("echod received a message from a client init did not admit")
        if re.search(r"proc: spawned \S+ pid 1 ", boot):
            raise RuntimeError("another process took pid 1")
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run initd", r"initd is started by the kernel at boot and is running as pid 1")
        n = q.mark(); q.run("end 1", r"pid 1 is initd, the service manager; it cannot be ended")
        n = q.mark(); q.run("services", r"initd\s+running\s+pid 1, 0 restart")
        require(r"echod\s+running\s+pid \d+, started by initd", n)
        require(r"out:\s+looper\s+failed \(restart loop\), 3 restart", n)
        # Anyone may look at a unit's details: state, starts, health, limits, saved state and its last exits.
        n = q.mark(); q.run("services status looper", r"out:\s+unit looper")
        require(r"out:\s+state\s+failed \(restart loop", n); require(r"out:\s+starts\s+4 \(3 restart\(s\) after failures\)", n)
        require(r"crashed or was killed \(code -?\d+\)", n)
        n = q.mark(); q.run("services status silent", r"out:\s+unit silent"); require(r"missed a health check", n)
        require(r"out:\s+health\s+ping every 1 s, answer within 500 ms", n)
        n = q.mark(); q.run("services status limited", r"out:\s+unit limited")
        require(r"out:\s+limits\s+memory 8 MiB, calls console memory ipc", n); require(r"out:\s+state\s+running", n)
        n = q.mark(); q.run("services status cpuhog", r"out:\s+unit cpuhog"); require(r"code -24", n)
        n = q.mark(); q.run("services status stasher", r"out:\s+saved\s+1 state entry")
        n = q.mark(); q.run("services status nobody", r"initd has no unit named nobody")
        # Per-user services: initd started agentd for this person; it runs ~/Library/LaunchAgents as them.
        q.run("nest ~/Library"); q.run("nest ~/Library/LaunchAgents")
        q.run("put ~/Library/LaunchAgents/mine.toml [service]", r"wrote")
        for l in ["name = 'mine'", "exec = 'svctest'", "args = ['stash']", "[restart]", "backoff = 'fixed'", "base_ms = 200"]:
            q.run(f"add ~/Library/LaunchAgents/mine.toml {l}", r"wrote")
        n = q.mark(); q.run("run agents reload", r"agentd: stopping every unit, then reading")
        require(r"svctest\[\d+\]: stash: run 3 \(1 entry restored from init\)", n, 30)
        require(r"proc: spawned svctest pid \d+ uid 1\d\d\d", n)
        n = q.mark(); q.run("run agents", r"agentd \d+ for uid 1\d\d\d: 1 unit"); require(r"mine\s+running \(pid \d+\), 2 restart", n)
        n = q.mark(); q.run("run agents status mine", r"unit mine"); require(r"saved\s+1 state entry", n); require(r"exited with code 3", n)
        # The Task Manager lists them first, as theirs to control: stopped only when asked twice, started at once.
        n = q.mark(); q.mon("sendkey ctrl-shift-esc"); require(r"wm: (focus|open) Task Manager", n)
        for _ in range(3):
            q.mon("sendkey ctrl-tab", 0.4)
        require(r"tasks: services \(\d+ listed\)", n)
        q.mon("sendkey down", 0.4)
        n = q.mark(); q.mon("sendkey spc"); require(r"tasks: details of mine \(\d\d? lines\)", n); time.sleep(1); q.shot("services-details")
        n = q.mark(); q.mon("sendkey spc"); require(r"tasks: back to the services", n)
        n = q.mark(); q.mon("sendkey s"); require(r"tasks: confirm stop mine", n); time.sleep(1); q.shot("services-own")
        n = q.mark(); q.mon("sendkey s"); require(r"tasks: stop mine", n); time.sleep(2.5)
        n = q.mark(); q.mon("sendkey s"); require(r"tasks: start mine", n); require(r"svctest\[\d+\]: stash: run \d+ \(1 entry restored from init\)", n)
        n = q.mark(); q.mon("sendkey esc"); require(r"frame: [^\n]*focus=Terminal", n)
        n = q.mark(); q.run("run agents stop mine", r"asked agentd to stop mine")
        n = q.mark(); q.run("run agents", r"mine\s+stopped")
        # initd supervises it: a crash brings it back, with the units; after `quit` it stays away.
        n = q.mark(); q.run("run agents", r"agentd \d+ for uid 1\d\d\d: 1 unit")
        first = require(r"agentd (\d+) for uid 1\d\d\d: 1 unit", n).group(1)
        n = q.mark(); q.run(f"kill {first}")
        require(rf"initd: \[\d+ ms\] agentd of uid 1\d\d\d: ended \(-?\d+\); again in 500 ms", n)
        again = require(r"proc: spawned agentd pid (\d+) uid 1\d\d\d \(by initd\)", n).group(1)
        ended = int(require(r"initd: \[(\d+) ms\] agentd of uid 1\d\d\d: ended", n).group(1))
        back = int(require(r"initd: \[(\d+) ms\] agentd of uid 1\d\d\d: started", n).group(1))
        if back - ended < 500:
            raise RuntimeError(f"agentd was started again after {back - ended} ms, not 500")
        require(r"svctest\[\d+\]: stash: run 1", n, 30)
        n = q.mark(); q.run("run agents", rf"agentd {again} for uid 1\d\d\d: 1 unit")
        # Nobody but initd starts one for an account.
        n = q.mark(); q.run("run agentd-1001"); time.sleep(1)
        if re.search(r"proc: spawned agentd", log()[n:]):
            raise RuntimeError("a person's program started agentd for an account by name")
        # A person's own job makes up for a missed run too: seen here for the first time, missed before the second start below.
        q.run("put ~/Library/LaunchAgents/weekend.toml [service]", r"wrote")
        for l in ["name = 'weekend'", "exec = 'hello'", "kind = 'oneshot'", "[timer]", "at = '03:30'", "days = ['sat', 'sun']", "catch_up = true"]:
            q.run(f"add ~/Library/LaunchAgents/weekend.toml {l}", r"wrote")
        n = q.mark(); q.run("run agents reload", r"agentd: stopping every unit, then reading"); require(r"svctest\[\d+\]: stash: run \d", n, 30)
        n = q.mark(); q.run("run agents status weekend", r"timer\s+sat, sun at 03:30 \(UTC\+2\), catches up; next 2026-12-26 03:30")
        q.run("read ~/.aura-timers", r"out: weekend \d{10}")
        n = q.mark(); q.run("run agents quit", r"agentd: stopping every unit, then ending")
        require(r"agentd of uid 1\d\d\d: ended by its person; not started again", n, 30)
        if re.search(r"out: [^\n]*(echod\[|initd:)", log()):
            raise RuntimeError("service output reached the user's terminal")
        if re.search(r"no exit notices", log()):
            raise RuntimeError("initd fell back to polling for exits")
        # Admin control: stop and start a unit, see initd's own table, reload initd.
        q.run("become admin 0000", r"admin"); time.sleep(1.5)  # keys typed during the session change are lost
        n = q.mark(); q.run("services stop echod", r"asked initd to stop echod")
        require(r"echod: running \(pid \d+\) -> stopping", n); require(r"echod: stopping -> stopped", n)
        n = q.mark(); q.run("services start echod", r"asked initd to start echod")
        require(r"echod: stopped -> idle", n)
        # `services start` runs a waiting timed job at once.
        n = q.mark(); q.run("services start tick", r"asked initd to start tick")
        require(r"tick: waiting \(next run at \d+ ms\) -> running \(pid \d+\)", n, 10)
        n = q.mark(); q.run("services", r"Units \(as initd reports them\)")
        require(r"out:\s+tick\s+(waiting \(next run at \d+ ms\)|running \(pid \d+\))", n)
        require(r"out:\s+echod\s+idle", n); require(r"out:\s+health degraded: cpuhog, flaky, looper, nosy, silent, waiter", n)
        # configd is the authority for the system's settings: the kernel applies what it says (daemonc set the
        # host name), and the shell's `config set` and `locale` go through it.
        require(r"\[ ok \] config: hostname testbox \(from configd\)")
        n = q.mark(); q.run("config", r"configd is their authority")
        require(r"out:\s+hostname\s+testbox", n); require(r"out:\s+timezone\s+UTC\+2", n)
        n = q.mark(); q.run("config set timezone UTC-5", r"asked configd to set timezone to UTC-5")
        require(r"configd: apply timezone UTC-5", n); require(r"\[ ok \] config: timezone UTC-5 \(from configd\)", n)
        n = q.mark(); q.run("config set timezone Mars", r"asked configd")
        require(r"configd: refused timezone from pid 0: not a value the system can use", n)
        require(r"out: [^\n]*timezone not changed: that is not a value the system can use", n, 10)
        n = q.mark(); q.run("locale de-DE", r"locale: ")
        require(r"configd: apply locale de-DE", n)
        n = q.mark(); q.run("config set colour blue", r"no setting colour")
        # configd saved the changes with init: a restarted configd gets them back, and the system keeps them.
        n = q.mark(); q.run("services restart configd", r"asked initd to restart configd")
        require(r"configd: restored 3 changed key\(s\) saved before a restart", n, 30)
        require(r"configd\[\d+\]: ready", n); require(r"configd: apply timezone UTC-5", n)
        n = q.mark(); q.run("config", r"configd is their authority")
        require(r"out:\s+timezone\s+UTC-5", n); require(r"out:\s+locale\s+de-DE", n)
        q.run("config set timezone UTC+2", r"asked configd"); require(r"config: timezone UTC\+2 \(from configd\)", n)
        q.run("locale en-GB", r"locale: ")
        # Units on disk: initd reads /Library/LaunchDaemons at each start; a bad file is left out, the rest run.
        if re.search(r"initd: /Library/LaunchDaemons: not read", log()):
            raise RuntimeError("initd could not read the unit folder at boot")
        D = "/Library/LaunchDaemons"
        q.run(f"look {D}", r"out: ")  # made by the file-system layout
        q.run(f"put {D}/hello.toml [service]", r"wrote")
        for l in ["name = 'diskhello'", "exec = 'hello'", "[deps]", "after = ['echod']"]:
            q.run(f"add {D}/hello.toml {l}", r"wrote")
        q.run(f"put {D}/bad.toml [service]", r"wrote"); q.run(f"add {D}/bad.toml name = 'bad'", r"wrote")
        q.run(f"put {D}/notes.txt not a unit", r"wrote")
        # A job of the week's last days that makes up for a missed run: see the second start below.
        q.run(f"put {D}/weekly.toml [service]", r"wrote")
        for l in ["name = 'weekly'", "exec = 'hello'", "kind = 'oneshot'", "[timer]", "at = '03:30'", "days = ['sat', 'sun']", "catch_up = true"]:
            q.run(f"add {D}/weekly.toml {l}", r"wrote")
        n = q.mark(); q.run("services reload", r"reloading initd \(pid 1\) and every service")
        require(r"initd: /Library/LaunchDaemons/hello.toml: loaded unit diskhello", n)
        require(r"initd: /Library/LaunchDaemons/bad.toml: skipped: [^\n]*service.exec", n)
        require(r"diskhello: (running \(pid \d+\)|inactive) -> done", n)   # hello may end before initd logs "running"
        require(r"weekly: inactive -> waiting \(next run at \d+ ms\)", n)
        if re.search(r"notes.txt", log()[n:]):
            raise RuntimeError("initd read a file that is not a unit")
        require(r"initd \(pid 1\) stopped for reload", n)
        new = require(r"initd: service manager started as pid (\d+)", n).group(1)
        # What services saved with the old initd is there for them with the new one (the kernel kept it).
        require(r"initd: took over [1-9]\d* saved state entries from the initd before", n, 30)
        require(r"configd: restored \d+ changed key\(s\) saved before a restart", n, 30)
        # The new initd supervises powerd again: it takes over the running one, or starts a new one.
        require(r"power: (initd took over the running powerd \(pid \d+\)|powerd \(pid \d+, uid 905, console/memory/messages only\) started by initd)", n, 30)
        require(r"net: (initd took over the running netd \(pid \d+\)|netd \(pid \d+\) started by initd took over the adapter)", n, 30)
        require(r"acpi: (initd took over the running acpid \(pid \d+\)|power devices read by acpid \(pid \d+[^\n]*started by initd)", n, 30)
        if new == "1":
            raise RuntimeError("reloaded initd reused pid 1")
        require(r"initd\[" + new + r"\]: supervising as uid 901", n); require(r"echoc\[\d+\]: reply \"echo: hello\"", n)
        n = q.mark(); q.run("services", r"initd\s+running\s+pid " + new + r", 0 restart")
        k = q.mark(); q.run("services status weekly", r"out:\s+unit weekly")
        require(r"out:\s+timer\s+sat, sun at 03:30 \(UTC\+2\), catches up; next 2026-12-26 03:30\n", k)
        if re.search(r"weekly: missed", log()): raise RuntimeError("a job seen for the first time missed nothing")
        time.sleep(1.5)  # logd gathers a burst for 250 ms before it writes
        n = q.mark(); q.run("read /var/log/services.log", r"stopped for reload")
        require(r"out: \d{4}-\d\d-\d\d \d\d:\d\d \[ ok \] initd: service manager started as pid 1 ", n)
        # logd owns the file: the kernel handed it these lines (also those from before it started and while it
        # restarted during the reload), path-limited to the log and the older one.
        require(r"out: \d{4}-\d\d-\d\d \d\d:\d\d logd: \[\d+ ms\] pid \d+: configd: hostname set by pid \d+", n)
        require(r"logd\[\d+\]: ready; keeps /var/log/services\.log \(\d+ bytes, path-limited to its two files\)")
        if re.search(r"logd: could not write", log()):
            raise RuntimeError("logd could not write the services log")
        time.sleep(0.5); q.shot("services")
        # Roadmap §14.2: an exportable diagnostic report, made of the read-only calls, as plain text.
        n = q.mark(); q.run("diag to diag-report.txt", r"diagnostic report \(19 sections, \d+ lines\) written to")
        n = q.mark(); q.run("read diag-report.txt", r"== log")
        wait_for(r"out: \[\s+\d+\.\d\d\] \[ ok \] Desktop ready", n, 30)
        # (Long text comes in parts, and what others write may stand between two of its lines.)
        for pat in [r"out: AuroraOS diagnostic report", r"out: == tasks", r"out: == devices", r"out: == services", r"out: == look /var/log/crash",
                    r"Disk I/O\s+[1-9]\d* KiB read in \d+ requests, \d+ KiB written in [1-9]\d* requests since boot",
                    r"Net I/O\s+\d+ packets received, \d+ sent", r"last switches \(tick:cpu from->to pid, 0 = idle\): \d+:cpu\d \d+->\d+",
                    r"out: \[\s+\d+\.\d\d\] \[ ok \] Desktop ready", r"out: Boot: first frame after \d+ ms of kernel uptime; longest steps before it:\n(?:(?!out: )[^\n]*\n)*out:\s+\d+ ms  until "]:
            require(pat, n)
        # The admin PIN (0000) is too common a number to search for alone (PCI IDs hold it); look for it beside a
        # word that would introduce one.
        if re.search(r"out: [^\n]*(pin|PIN|passphrase|become admin)[^\n]*\b0000\b", log()[n:]): raise RuntimeError("diagnostic report contains a PIN")
        # Its time is the machine's: in another zone the job is due at another moment, and shown as the same.
        q.run("config set timezone UTC-5", r"asked configd"); require(r"config: timezone UTC-5 \(from configd\)", n)
        for _ in range(20):
            k = q.mark(); q.run("services status weekly", r"out:\s+unit weekly")
            m = wait_for(r"out:\s+timer\s+([^\n]*)", k, 10)
            if m and m.group(1) == "sat, sun at 03:30 (UTC-5), catches up; next 2026-12-26 03:30": break
            time.sleep(1)
        else: raise RuntimeError(f"the job does not follow the time zone: {m and m.group(1)}")
        # Orderly power off: initd stops its units, dependents first, then the machine turns off.
        n = q.mark(); q.run("keyboard us gr", r"keyboard: layout us,gr")
        for _ in range(20):
            k = q.mark(); q.run("read /etc/aura/settings", r"out: [^\n]*timezone UTC-5|timezone UTC-5\n")
            if re.search(r"keyboard us,gr\b", log()[k:]): break
            time.sleep(0.5)
        else: raise RuntimeError("configd did not keep the keyboard layouts")
        n = q.mark(); q.run("power off", r"asking initd \(pid " + new + r"\) to stop every service first")
        for pat in [r"initd: shutdown requested", r"initd: shutdown: stopping echod", r"initd: every unit stopped; exiting",
                    r"initd \(pid " + new + r"\) stopped every service and exited", r"power off requested \(ACPI S5\)"]:
            require(pat, n)
        q.p.wait(60); powered_off = True
        import shutil; shutil.copy(SER, "target/serial-services.log")
        # On again the next Wednesday: the weekend's runs were missed, and one makes up for them after a while. The
        # next one is on Saturday again.
        q = Qemu("services-2", DISK=disk, RTC="2026-12-30T12:00:00"); powered_off = False
        # The settings are kept across restarts of the machine too.
        require(r"configd: [1-9]\d* setting\(s\) from /etc/aura/settings", 0, 240)
        require(r"\[ ok \] config: timezone UTC-5 \(from configd\)", 0, 30)
        # (So the sign-in screen has the keyboard that was used last.)
        require(r"\[ ok \] config: keyboard us,gr \(from configd\)", 0, 30)
        # It waits until the time zone is known: only then is it clear what was missed.
        m = require(r"initd: weekly: missed its run of 2026-12-27 03:30; it runs soon", 0, 240)
        t = require(r"initd: \[(\d+) ms\] weekly: [^\n]*-> waiting \(next run at (\d+) ms\)", m.end(), 10)
        if not 28000 <= int(t.group(2)) - int(t.group(1)) <= 31000: raise RuntimeError(f"the missed run is not due in 30 s: {t.group(0)}")
        n = q.mark(); require(r"weekly: (waiting [^\n]* -> running|[^\n]*-> waiting \(next run at 2\d{8} ms\))", n, 60)
        require(r"weekly: [^\n]*-> waiting \(next run at 2\d{8} ms\)", n, 10)
        # A zone by its name, whose clocks change: found, shown with the change, and kept.
        require(r"frame: [^\n]*locked=true"); q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        # (This image starts a person's session, and so their agentd, before they sign in: their files are still locked then.)
        q.run("run agents reload", r"agentd: stopping every unit, then reading"); time.sleep(1.5)
        q.run("run agents log", r"weekend: missed its run of 2026-12-27 03:30; it runs soon")
        q.run("become admin " + ADMIN_PIN); time.sleep(1.5)
        n = q.mark(); q.run("config zones berlin", r"out:\s+Europe/Berlin\s+UTC\+1, UTC\+2 from 2027-03-28 03:00")
        q.run("config zones Atlantis", r"no time zone with atlantis in its name")
        q.run("config set timezone Europe/Berlin", r"asked configd"); require(r"config: timezone Europe/Berlin \(from configd\)", n)
        q.run("config", r"out:\s+timezone\s+Europe/Berlin"); q.run("time", r"out: 2026-12-30 13:\d\d \(Europe/Berlin, UTC\+1\)")
        # Settings > Region: a zone is found by a part of its name, and Enter makes it the system's; then the computer's name.
        n = q.mark(); q.run("open settings"); require(r"wm: open Settings", n); time.sleep(0.5)
        n = q.mark(); q.click(*settings_tab("Region")); require(r"settings: page Region", n, 10)
        time.sleep(0.6); q.shot("settings-region")
        q.type("kolk", enter=False); time.sleep(0.3); q.mon("sendkey ret")
        require(r"\[ ok \] config: timezone Asia/Kolkata \(from configd\)", n, 10); require(r"region: timezone Asia/Kolkata: done", n, 10)
        n = q.mark(); q.type("berlin", enter=False); time.sleep(0.3); q.mon("sendkey ret")
        require(r"region: timezone Europe/Berlin: done", n, 10)
        n = q.mark(); q.click(*settings_at(100, 290)); q.type("-lab", enter=False); time.sleep(0.3); q.mon("sendkey ret")
        require(r"\[ ok \] config: hostname testbox-lab \(from configd\)", n, 10); require(r"region: hostname testbox-lab: done", n, 10)
        time.sleep(0.6); q.shot("settings-region-done")
        n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n)
        q.run("shut settings"); q.run("config", r"out:\s+hostname\s+testbox-lab")
        # Files are dated by the clock now, not by the machine's start.
        for _ in range(70):
            k = q.mark(); q.run("time", r"out: 2026-12-30 \d\d:\d\d"); at = re.search(r"out: (2026-12-30 \d\d:\d\d)", log()[k:]).group(1)
            if at > "2026-12-30 13:01": break
            time.sleep(1)
        q.run("put ~/dated.txt now", r"wrote"); k = q.mark(); q.run("info ~/dated.txt", r"modified")
        m = require(r"modified\s+(2026-12-30 \d\d:\d\d)", k, 10).group(1)
        if m < at: raise RuntimeError(f"a file written at {at} is dated {m}")
        n = q.mark(); q.run("power off"); require(r"power off requested \(ACPI S5\)", n); q.p.wait(60); powered_off = True
        # The night the clocks change, from a minute before.
        q = Qemu("services-3", DISK=disk, RTC="2027-03-28T00:59:00"); powered_off = False
        require(r"\[ ok \] config: timezone Europe/Berlin \(from configd\)", 0, 240)
        require(r"\[ ok \] clock: Europe/Berlin is UTC\+2 now, it was UTC\+1", 0, 120)
    finally:
        if not powered_off: q.quit()


def small_memory(q):
    """People's programs share 48 MiB from now on, as on the smallest machine: for tests that use it all up."""
    n = q.mark(); q.run("become admin 0000", r"session: user admin"); q.run("config set program-memory 48", r"asked configd")
    if not wait_for(r"\[ ok \] config: program-memory 48 \(from configd\)", n, 30): raise RuntimeError("the memory for programs was not set")
    q.run("become alice 1111", r"session: user alice"); time.sleep(0.5)


def memory_smoke():
    """ABI 1.4: mmap, demand paging, shared memory, copy-on-write, file mapping, guard pages, ASLR and the memory policy."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"memory workflow did not reach {pat!r}")
        return m
    # (The swap leaves 6 MiB of the disk free, and what is installed takes 26 already.)
    disk = "target/memory-root.img"
    with open(disk, "wb") as image:
        image.truncate(64 * 1024 * 1024)
    q = Qemu("memory", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        # ABI 1.41: programs share what the machine has, and one of them may have a third of it.
        together = int(require(r"apart from the \d+ MiB kernel heap; people's programs may use (\d+) MiB together").group(1))
        if not 400 < together < 700: failures.append(f"programs may use {together} MiB together on a machine with 1 GiB")
        large_memory(q, require, "", together)
        small_memory(q)
        layouts = []
        for _ in range(2):
            n = q.mark(); q.run("run memtest"); require(r"memtest: done", n, 90)
            m = require(r"memtest: layout code=(\w+) stack=(\w+) map=(\w+)", n)
            layouts.append(m.groups() if hasattr(m, "groups") else m)
        if len(layouts) == 2 and layouts[0] == layouts[1]:
            failures.append("program, stack and mapping addresses were identical across two runs")
        n = q.mark(); q.run("run guard"); require(r"was stopped: page fault[^\n]*guard page", n, 90)
        n = q.mark(); q.run("run stackbomb"); require(r"was stopped: page fault[^\n]*guard page", n, 90)
        n = q.mark(); q.run("run shmtest"); require(r"shmtest: done", n, 90)
        n = q.mark(); q.run("run filemap"); require(r"filemap: done", n, 90)
        n = q.mark(); q.run("run hugetest"); require(r"hugetest: done", n, 90)
        # ABI 1.5: executable (W^X) and fixed-address mappings.
        n = q.mark(); q.run("run jittest"); require(r"jittest: done", n, 90)
        for pat in [r"jittest: write and execute together refused ok", r"jittest: made executable ok", r"jittest: generated code returned 42",
                    r"jittest: changed code returned 7", r"jittest: shared memory cannot be executable ok",
                    r"jittest: code on a writable page ended the child with code -11", r"jittest: writing an executable page ended the child with code -11",
                    r"jittest: MAP_FIXED at the requested address ok", r"jittest: MAP_FIXED over a mapping refused ok", r"jittest: MAP_FIXED on a guard page refused ok",
                    r"jittest: MAP_FIXED unaligned refused ok", r"jittest: MAP_FIXED outside the mapping area refused ok", r"jittest: MAP_FIXED reuses the freed range ok"]:
            require(pat, n)
        if re.search(r"jittest: [^\n]*BAD|jitkid: [^\n]*BAD", log()[n:]):
            raise RuntimeError("executable mapping test reported a failure")
        # ABI 1.5: global commit accounting refuses a chain of untouched 16 MiB mappings at the limit.
        n = q.mark(); q.run("run lazymap"); require(r"lazymap: done", n, 120)
        m = require(r"lazymap: mapping refused at (\d+) of (\d+) committed pages", n)
        m2 = require(r"lazymap: (\d+) mappings of 16 MiB were granted, using (\d+) more resident pages", n)
        if not (7 <= int(m2.group(1)) <= 10 and int(m2.group(2)) < 2048):
            raise RuntimeError(f"commit accounting out of range: {m.group(0)}; {m2.group(0)}")
        n = q.mark(); q.run("run swaptest"); require(r"swaptest: done", n, 90)
        time.sleep(0.5); q.shot("swap-and-huge-pages")
        n = q.mark(); q.run("run swapdisk"); require(r"swapdisk: done", n, 240)
        n = q.mark(); q.run("run threadmem"); require(r"threadmem: done", n, 120)
        n = q.mark(); q.run("run threadmem gone"); require(r"threadmem \(pid \d+\) was stopped: page fault", n, 60); require(r"threadmem: gone", n, 30)
        n = q.mark(); q.run("run blocktest"); require(r"blocktest: done", n, 300)
        n = q.mark(); q.run("memprobe 12"); require(r"memprobe: holding 3072 pages", n, 120)
        n = q.mark(); q.run("run readtest"); require(r"readtest: done", n, 300)
        n = q.mark(); q.run("memprobe check"); require(r"memprobe: \d+ of 3072 pages were taken while the shell waited in a console read, 0 mismatches ok", n, 120)
        n = q.mark(); q.run("run spintest"); require(r"spintest: done", n, 300)
        n = q.mark(); q.run("run oomtest"); require(r"oomtest: done", n, 400)
        # With the swap nearly full, a search for pages to swap out must not go through every page of every program:
        # it holds the scheduler, so nothing else runs meanwhile (15 s here, before it asked for room first).
        n = q.mark(); q.run("cpu", r"pages to swap out searched for \d+ times"); searches, longest = map(int, require(r"pages to swap out searched for (\d+) times, longest (\d+) us", n).groups())
        print(f"  swap: {searches} searches, the longest {longest} us")
        if not searches or longest > 2_000_000: raise RuntimeError(f"a search for pages to swap out took {longest} us")
        time.sleep(0.5); q.shot("reclaim-and-disk-swap")
    finally:
        q.quit()
    text = log()
    bad = re.findall(r"(?:memlarge|memtest|shmtest|filemap|shmkid|hugetest|swaptest|swapdisk|oomtest|spintest|spinhog|threadmem|blocktest|blockhog|readtest|memprobe): [^\n]*\bBAD\b", text)
    if bad:
        failures.append(f"checks failed: {bad[:5]}")
    for pat in [r"shmtest: copy-on-write keeps the edit private ok", r"shmtest: a second mapping sees the write ok", r"shmtest: the child's write is visible here ok",
                r"filemap: a file outside the app's folder is refused ok", r"filemap: own file mapped with its contents ok", r"filemap: the file on disk is unchanged ok",
                r"filemap: write-back mapping leaves the file alone until msync ok", r"filemap: msync wrote the change to the file ok", r"filemap: msync after unmap refused ok",
                r"filemap: msync of anonymous memory refused ok", r"filemap: write-back needs write access ok", r"filemap: write-back outside the app's folder is refused ok", r"filemap: shared mapping starts with the file's contents ok", r"filemap: a second process sees the write through its own mapping ok", r"filemap: its write is seen here without msync ok", r"filemap: a read sees the shared pages before msync ok", r"filemap: a put is seen in the mapping at once ok", r"filemap: unmapping wrote the pages back ok", r"filemap: msync wrote the shared pages to the file ok", r"filemap: a new shared mapping reads the file again ok", r"filemap: a writable mapping that was only read ok", r"filemap: a 300 KiB private mapping ok", r"filemap: a 300 KiB shared mapping ok", r"pcache: [^\n]*filemap/data.txt unchanged, not written back", r"filemap: MAP_SHARED needs MAP_FILE ok", r"blockhog: message arrived intact in the pinned buffer ok", r"blockhog: contents identical after waiting ok", r"blocktest: the blocked program ended with code 0 ok", r"memprobe: [1-9]\d* of 3072 pages were taken", r"threadmem: munmap with running threads ok", r"threadmem: mprotect read-only with running threads ok", r"threadmem: SMP W\^X transitions ok", r"threadmem: pageout with running threads ok", r"threadmem: no increment lost ok", r"threadmem: reused frames intact ok", r"spintest: all programs intact ok", r"spintest: pages taken from running programs ok", r"swapdisk: pages written to disk ok", r"swapdisk: contents identical after page-in from disk ok", r"swapdisk: system call into a disk-swapped page ok", r"swapdisk: unmap releases the swap ok", r"oomtest: hogrand: [^\n]*disk writes [1-9]", r"oomtest: hog: reclaimed [1-9]", r"hugetest: whole unmap ok", r"hugetest: frames returned ok", r"swaptest: contents identical after swap-in ok", r"swaptest: unmap releases the swap ok"]:
        if not re.search(pat, text):
            failures.append(f"missing {pat!r}")
    # A machine with memory above 4 GiB: that is used too (first), and the setting is kept over the restart.
    q = Qemu("memory-6g", DISK=disk, MEM="6G")
    try:
        pool = int(require(r"\[ ok \] Frames: (\d+) MiB of free RAM", 0, 240).group(1))
        if pool < 5000: failures.append(f"only {pool} MiB of 6 GiB are used")
        require(r"frame: [^\n]*locked=true")
        require(r"\[ ok \] config: program-memory 48 \(from configd\)", 0, 60)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run memlarge"); require(r"memlarge: programs may have 48 MiB together, this one 16 MiB", n); require(r"memlarge: done", n, 60)
        n = q.mark(); q.run("become admin 0000", r"session: user admin"); q.run("config set program-memory 47", r"program-memory not changed"); q.run("config set program-memory auto", r"asked configd")
        require(r"\[ ok \] config: program-memory auto \(from configd\)", n, 30)
        q.run("become alice 1111", r"session: user alice"); time.sleep(0.5)
        large_memory(q, require, " 700", pool * 3 // 4)
        n = q.mark(); q.run("run memtest"); require(r"memtest: done", n, 90)
    finally:
        q.quit()
    bad = re.findall(r"(?:memlarge|memtest): [^\n]*\bBAD\b", log())
    if bad: failures.append(f"with 6 GiB: {bad[:5]}")


def large_memory(q, require, args, together):
    """`memlarge`: a heap of hundreds of MiB, and a mapping of 64 MiB filled, protected and given back in slices."""
    n = q.mark(); q.run("run memlarge" + args)
    m = require(r"memlarge: programs may have (\d+) MiB together, this one (\d+) MiB", n)
    if abs(int(m.group(1)) - together) > 2 or abs(int(m.group(2)) - together // 3) > 2: failures.append(f"memory for programs: {m.group(0)}, not {together}")
    require(r"memlarge: done", n, 300)
    for what in ("a heap of", "64 MiB filled", "the thread waited"): print("  " + require(rf"memlarge: {what}[^\n]*", n).group(0))
    for what in ("the heap grew to what was asked", "blocks that were freed are given back", "300 blocks of one size", "a large mapping filled at once", "a range with a hole is refused", "three times more with a thread beside it"):
        require(rf"memlarge: {what} ok", n)
    # What it had is free again, and nothing was swapped out or ended for it.
    require(r"memlarge \(pid \d+\) exited with code 0", n)


def smp_memory_smoke():
    """Focused regression gate for VMA limits, shared-object accounting and SMP heap/TLB ownership."""
    def require(pat, after=0, t=120):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"SMP memory workflow did not reach {pat!r}")
        return m
    disk = "target/smp-memory-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("smp-memory", DISK=disk, SMP="5")
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        for prog, checks in [
            ("memtest", ["region splits respect the quota", "refused split unmap preserves data", "split regions can still be released"]),
            ("shmtest", ["overflow-sized object refused before reclaim", "unlinked live objects still count against quota", "quota returned after unmap"]),
            ("threadmem", ["heap shrink with running threads", "SMP W^X transitions", "reused frames intact", "no increment lost"]),
        ]:
            n = q.mark(); q.run("run " + prog)
            require(rf"{prog}: done", n, 180)
            for check in checks:
                require(rf"{prog}: {re.escape(check)} ok", n)
            if re.search(rf"{prog}: [^\n]*\bBAD\b", log()[n:]):
                failures.append(f"smp-memory: {prog} reported a failed check")
        # Acknowledgement loss, after actual IPIs: first check the no-grant guarantee with a child
        # that must fault; then retry both the revocation and the publication failure paths.
        q.run("become admin " + ADMIN_PIN, r"admin")
        for point, mode, result in [
            ("protectrevoke", "fault-revoke", r"threadmem: unconfirmed revocation withholds executable permission ok"),
            ("protectrevoke", "fault-retry", r"threadmem: retry restores executable mapping on a peer ok"),
            ("protectpublish", "fault-retry", r"threadmem: retry restores executable mapping on a peer ok"),
        ]:
            n = q.mark(); q.type(f"kselftest fault {point} 1 1 threadmem")
            require(rf"kselftest: fault: {point} fails every 1", n, 20)
            n = q.mark(); q.run("run threadmem " + mode)
            require(r"threadmem: missing protection acknowledgement returns Again ok", n, 120)
            if mode == "fault-revoke":
                require(r"threadmem: attempting execution after refused revocation", n, 30)
            require(result, n, 120)
            if re.search(r"threadmem: [^\n]*\bBAD\b", log()[n:]):
                failures.append(f"smp-memory: {point}/{mode} reported a failed check")
            n = q.mark(); q.type("kselftest fault off")
            require(r"kselftest: fault: all points off", n, 20)
        # Deferred dirty pages must survive a failed persistence attempt and then be synced.
        n = q.mark(); q.type("kselftest fault cachewrite 1 1")
        require(r"kselftest: fault: cachewrite fails every 1", n, 20)
        n = q.mark(); q.run("run filemap")
        require(r"pcache: retrying [^\n]*filemap/data.txt after device error", n, 120)
        require(r"pcache: wrote \d+ bytes back to [^\n]*filemap/data.txt as uid \d+: ok", n, 120)
        require(r"filemap: done", n, 120)
        if re.search(r"filemap: [^\n]*\bBAD\b", log()[n:]):
            failures.append("smp-memory: filemap reported a failure during writeback retry")
        n = q.mark(); q.type("kselftest fault off")
        require(r"kselftest: fault: all points off", n, 20)
    finally:
        q.quit()


def swap_partition_smoke():
    """A GPT disk with a Linux swap partition: the kernel claims it and disk swap goes there instead of /var/swap."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"swap partition workflow did not reach {pat!r}")
        return m
    disk, swapimg = "target/swappart-root.img", "target/swappart-swap.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    with open(swapimg, "wb") as image:
        image.truncate(64 * 1024 * 1024)
    r = subprocess.run(["sfdisk", "--quiet", swapimg], input="label: gpt\nstart=2048, type=0657FD6D-A4AB-43C4-84E5-0933C84B4F4F\n",
                       text=True, capture_output=True)
    if r.returncode:
        raise RuntimeError("sfdisk failed: " + r.stderr)
    q = Qemu("swap-partition", DISK=disk, SWAPDISK=swapimg)
    try:
        require(r"swap: using partition [^\n]*\(\d+ MiB, \d+ slots of 32 pages\)", 0, 120)
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run swapdisk"); require(r"swapdisk: done", n, 240)
    finally:
        q.quit()
    text = log()
    for pat in [r"swapdisk: pages written to disk ok", r"swapdisk: contents identical after page-in from disk ok",
                r"swapdisk: system call into a disk-swapped page ok", r"swapdisk: unmap releases the swap ok"]:
        if not re.search(pat, text):
            failures.append(f"missing {pat!r}")
    if re.search(r"swapdisk: [^\n]*\bBAD\b", text):
        failures.append("swapdisk reported a failure")
    raw = open(swapimg, "rb").read()
    start = 2048 * 512
    if raw[start:start + 8] != b"AURASWAP":
        failures.append("swap partition has no AURASWAP header")
    if not any(raw[start + 8 * 512:start + 8 * 512 + 264 * 512 * 4]):
        failures.append("nothing was written to the swap partition's slots")


def sync_reclaim_smoke():
    """4 CPUs: a 16 MiB MAP_POPULATE request takes pages synchronously from three programs running flat out."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"sync reclaim workflow did not reach {pat!r}")
        return m
    disk = "target/syncreclaim-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("sync-reclaim", DISK=disk, SMP="5")
    try:
        require(r"frame: [^\n]*locked=true")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        small_memory(q)
        n = q.mark(); q.run("run synctest"); require(r"synctest: done", n, 300)
    finally:
        q.quit()
    text = log()
    for pat in [r"synctest: the running programs hold their memory ok", r"synctest: the request was granted ok", r"synctest: pages were taken from the running programs ok",
                r"synctest: nobody was ended ok", r"synctest: the running programs' data is intact ok"]:
        if not re.search(pat, text):
            failures.append(f"missing {pat!r}")
    # A program that waits for its pages sleeps (R-18): 4 s of work and a walk through 12 MiB cost no more than 9 s
    # of CPU. When a fault on a page on disk spun until the page came, this was 17 to 75 s.
    used = [int(ms) for ms in re.findall(r"synchog \(pid \d+\) exited with code 0 after \d+ ms, (\d+) ms on CPU", text)]
    print("  synchog CPU ms:", used, "memory checked in ms:", re.findall(r"memory checked in (\d+) ms", text))
    if not used or len(used) % 3: failures.append(f"expected 3 synchog exit lines per round, saw {len(used)}")
    if any(ms > 9000 for ms in used): failures.append(f"a program spun while its pages came in: {used} ms of CPU")


def kaslr_smoke():
    """Two boots: the kernel moves itself to a random address each time, and the boot carries on to the sign-in screen."""
    disk = "target/kaslr-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    seen = []
    for k in range(2):
        q = Qemu(f"kaslr{k}", DISK=disk)
        try:
            m = wait_for(r"KASLR: kernel image \((\d+) KiB\) moved from (0x[0-9a-f]+) to (0x[0-9a-f]+)", 0, 120)
            wait_for(r"frame: [^\n]*locked=true", 0, 240)
            if m: seen.append(int(m.group(3), 16)); print("  kernel at", m.group(3), "from", m.group(2))
        finally:
            q.quit()
    if len(seen) != 2: failures.append("KASLR line missing")
    elif seen[0] == seen[1]: failures.append(f"kernel at the same address on both boots: {seen[0]:#x}")
    elif any(a % 4096 or a < 16 << 20 for a in seen): failures.append(f"kernel address out of range: {seen}")


def flush_order_smoke():
    """Roadmap §8.2: the write barriers reach the device. QEMU traces the commands the AHCI and NVMe devices receive;
    while a file is saved on the system volume, every journaled commit must reach the disk as write groups each
    closed by FLUSH CACHE, and the operation must end with a flush: only the write that marks the journal as done may
    be left in the device's cache.
    A sync of the FAT volume on NVMe must send NVMe Flush."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"flush-order workflow did not reach {pat!r}")
        return m
    trace = "target/blk-trace.log"
    if os.path.exists(trace): os.remove(trace)
    disk = "target/flush-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("flush-order", ["-trace", "ide_bus_exec_cmd", "-trace", "pci_nvme_flush_ns", "-D", trace], DISK=disk)
    def events():
        try:
            with open(trace, errors="replace") as f: t = f.read()
        except OSError: return []
        out = []
        for m in re.finditer(r"ide_bus_exec_cmd [^\n]*cmd 0x([0-9a-f]{2})|pci_nvme_flush_ns", t):
            if m.group(1) is None: out.append("N")
            else:
                c = int(m.group(1), 16)
                out.append("F" if c in (0xea, 0xe7) else "W" if c in (0x35, 0xca, 0x61, 0x30, 0x34, 0x3d) else "r" if c in (0x25, 0xc8, 0x60, 0x20, 0x24) else "?")
        return out
    def settle(t=6):
        # Until the trace stops growing (background writes such as logs and the audit log finish too).
        last, quiet = -1, 0
        for _ in range(t * 4):
            n = len(events())
            quiet = quiet + 1 if n == last else 0
            if quiet >= 4: return
            last = n; time.sleep(0.25)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        settle(10)
        for i in range(3):
            before = len(events())
            n = q.mark(); q.run(f"put ~/barrier{i}.txt saved with barriers {i}", r"out: wrote")
            settle()
            ev = [e for e in events()[before:] if e in "WF"]
            pattern = "".join(ev)
            # Write groups and the flushes between them: W+ F W+ F ...
            groups = [g for g in re.split(r"F+", pattern) if g]
            flushes = len(re.findall(r"F+", pattern))
            print(f"  put {i}: {pattern.count('W')} write(s), {pattern.count('F')} flush(es), {len(groups)} write group(s): {pattern[:80]}")
            if not pattern: failures.append(f"put {i}: no device writes traced"); continue
            # The last write, which says that the journal's change is done, waits for the next flush: a cut before it only
            # has that change written once more.
            if re.search(r"FW$", pattern): pattern, groups = pattern[:-1], groups[:-1]
            else: print("  (nothing after the last flush)")
            if not pattern.endswith("F"): failures.append(f"put {i}: writes left unflushed at the end ({pattern[-20:]})")
            if flushes < 3: failures.append(f"put {i}: only {flushes} flush point(s); a journaled commit needs at least 3 (data and journal, header, home)")
            if flushes < len(groups): failures.append(f"put {i}: {len(groups)} write groups but {flushes} flushes")
        # The FAT32 volume on NVMe (admin-only until shared): a sync sends NVMe Flush.
        q.run("become admin 0000", r"admin")
        before = len(events())
        q.run("put /media/aurora-data/barrier.txt fat barrier", r"out: wrote")
        q.run("sync")
        settle()
        nv = events()[before:].count("N")
        print(f"  nvme: {nv} flush(es) after a FAT write and sync")
        if nv < 1: failures.append("sync of the NVMe FAT volume sent no NVMe Flush")
        with open(trace, errors="replace") as f:
            other = sorted({c for c in re.findall(r"ide_bus_exec_cmd [^\n]*cmd 0x([0-9a-f]{2})", f.read())} - {"ea", "e7", "35", "ca", "61", "30", "34", "3d", "25", "c8", "60", "20", "24"})
        if other: print("  other ATA commands seen (setup, identify, SMART, TRIM):", " ".join("0x" + c for c in other))
    finally:
        q.quit()


# QEMU's AMD IOMMU accepts its tables but lets all DMA through untranslated unless told otherwise.
AMD_REMAP = ",dma-remap=on"


def driver_recovery_smoke():
    """An unresponsive audio request and a replacement that never starts must be contained, with storage
    still usable. Legacy character devices must also work with DMA confinement advertised."""
    def require(pat, after=0, t=120):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"driver recovery workflow did not reach {pat!r}")
        return m
    disk = "target/driver-recovery-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("driver-recovery", ["-device", "intel-iommu", "-parallel", "file:target/recovery-lpt.out",
                                   "-serial", "file:target/recovery-com2.out"], DISK=disk, SMP="5", NIC="e1000")
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin " + ADMIN_PIN, r"admin")
        q.run("serial test", r"out: [^\n]*COM2 loopback passed", 30)
        require(r"lifecycle: \S+ hda: assigned -> active", 0, 120)
        nic = require(r"lifecycle: \S+ (e1000-[0-9a-f]{4}): assigned -> active", 0, 120).group(1)
        q.run("put ~/before-recovery.txt preserved", r"out: [^\n]*wrote")
        # A failed sync must cancel a sleep before asking drivers to suspend or parking CPUs.
        n = q.mark(); q.type("kselftest fault sleepflush 1 1")
        require(r"kselftest: fault: sleepflush fails every 1", n, 20)
        n = q.mark(); q.run("power sleep 5")
        require(r"power: sleep cancelled: storage flush failed", n, 60)
        require(r"power: state preparing -> running", n, 20)
        if re.search(r"power: state preparing -> quiescing|power: going to sleep", log()[n:]):
            failures.append("driver-recovery: suspend proceeded despite a failed storage barrier")
        n = q.mark(); q.type("kselftest fault off")
        require(r"kselftest: fault: all points off", n, 20)
        q.run("read ~/before-recovery.txt", r"out: [^\n]*preserved")
        # A missing driver-side DMA containment result likewise prevents ACPI S3.
        n = q.mark(); q.type("kselftest fault sleepdma 1 1")
        require(r"kselftest: fault: sleepdma fails every 1", n, 20)
        n = q.mark(); q.run("power sleep 5")
        require(r"power: sleep cancelled: DMA containment unconfirmed", n, 60)
        require(r"power: state quiescing -> resuming", n, 20)
        require(r"power: state resuming -> running", n, 20)
        if re.search(r"power: going to sleep|power: state quiescing -> suspended", log()[n:]):
            failures.append("driver-recovery: unresolved DMA containment did not prevent sleep")
        n = q.mark(); q.type("kselftest fault off")
        require(r"kselftest: fault: all points off", n, 20)
        # The network driver does not receive the suspend request. The round fails closed,
        # then the device is recovered by the existing supervisor without spending HDA's restart budget.
        n = q.mark(); q.type("kselftest fault pmlate 1 1 " + nic)
        require(r"kselftest: fault: pmlate fails every 1", n, 20)
        n = q.mark(); q.run("power sleep 5")
        old_nic = require(r"power: suspend request to " + re.escape(nic) + r" \(pid (\d+)\) dropped on purpose", n, 60).group(1)
        require(r"power: sleep cancelled: driver suspend handshake incomplete", n, 60)
        require(r"power: state quiescing -> resuming", n, 20)
        require(r"power: state resuming -> running", n, 20)
        if re.search(r"power: going to sleep|power: state quiescing -> suspended", log()[n:]):
            failures.append("driver-recovery: incomplete driver suspend handshake did not prevent sleep")
        require(r"drivers: " + re.escape(nic) + r" \(pid " + old_nic + r"\) ended; restarted as pid \d+", n, 90)
        require(r"lifecycle: \S+ " + re.escape(nic) + r": assigned -> active", n, 90)
        n = q.mark(); q.type("kselftest fault off")
        require(r"kselftest: fault: all points off", n, 20)
        q.run("read ~/before-recovery.txt", r"out: [^\n]*preserved")
        # Force cancellation after the drivers suspended, while APs are waiting for a park decision.
        n = q.mark(); q.type("kselftest fault sleeppark 1 1")
        require(r"kselftest: fault: sleeppark fails every 1", n, 20)
        n = q.mark(); q.run("power sleep 5")
        require(r"power: state quiescing -> resuming", n, 60)
        require(r"power: state resuming -> running", n, 30)
        require(r"power: sleep cancelled: not every CPU parked", n, 20)
        if re.search(r"power: going to sleep|power: state quiescing -> suspended", log()[n:]):
            failures.append("driver-recovery: incomplete AP parking did not prevent sleep")
        n = q.mark(); q.type("kselftest fault off")
        require(r"kselftest: fault: all points off", n, 20)
        # A fresh SMP test exercises scheduling and global TLB flushes on every resumed AP.
        n = q.mark(); q.run("run threadmem")
        require(r"threadmem: SMP W\^X transitions ok", n, 120)
        require(r"threadmem: no increment lost ok", n, 120)
        require(r"threadmem: done", n, 120)
        if re.search(r"threadmem: [^\n]*\bBAD\b", log()[n:]):
            failures.append("driver-recovery: SMP memory after cancelled parking failed")
        q.run("read ~/before-recovery.txt", r"out: [^\n]*preserved")
        n = q.mark(); q.type("kselftest fault sndhang 1 1")
        require(r"kselftest: fault: sndhang fails every 1", n, 20)
        n = q.mark(); q.run("record ~/interrupted.wav 2")
        old = require(r"audio: driver pid (\d+) did not answer command \d+ in \d+ ms; ending it", n).group(1)
        current = require(r"drivers: hda \(pid " + old + r"\) ended; restarted as pid (\d+)", n).group(1)
        require(r"lifecycle: \S+ hda: assigned -> active", n)
        # Exercise a replacement that never gets past setup, rather than injecting the end itself.
        n = q.mark(); q.type("kselftest fault drvstart 1 1 hda")
        require(r"kselftest: fault: drvstart fails every 1", n, 20)
        n = q.mark(); q.run("end " + current, r"ended pid " + current)
        hung = require(r"drivers: hda \(pid (\d+)\) setup held on purpose", n).group(1)
        require(r"drivers: hda \(pid " + hung + r"\) did not report ready within 30000 ms; ending it", n, 120)
        require(r"drivers: hda \(pid " + hung + r"\) ended; restarted as pid \d+", n)
        require(r"lifecycle: \S+ hda: assigned -> active", n)
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        q.run("read ~/before-recovery.txt", r"out: [^\n]*preserved")
        n = q.mark(); q.run("record ~/recovered.wav 2", r"out: [^\n]*recording 2 s from the ", 20)
        require(r"\[ ok \] audio: recorded \d+ ms \(\d+ bytes", n, 40)
        # Storage's own synchronous recovery path continues to work after a driver is contained.
        n = q.mark(); q.type("kselftest fault blkhang 1 1")
        require(r"kselftest: fault: blkhang fails every 1", n, 20)
        q.run("put ~/after-recovery.txt still writable"); q.run("sync")
        require(r"storage: driver pid \d+ did not answer a request to \S+ \(injected\); ending it", n, 60)
        require(r"drivers: \S+ \(pid \d+\) ended; restarted as pid \d+", n, 60)
        q.run("read ~/after-recovery.txt", r"out: [^\n]*still writable")
    finally:
        q.quit()


def hostile_driver_smoke():
    """Roadmap §7.2 and §9.1: a hostile ring-3 driver (baddrv, for QEMU's edu device) tries every route past its grant and is
    refused each time; it crashes, is restarted three times and then given up; the other drivers and the disk keep working."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"hostile-driver workflow did not reach {pat!r}")
        return m
    def device_attacks(unit):
        # A hostile device (roadmap 7.1): DMA inside the driver's buffer works; the IOMMU blocks writes to kernel
        # memory, to memory past the buffer, and (from the second instance on) to the freed buffer of the
        # instance before (a stale mapping).
        require(r"baddrv: device DMA inside its own buffer works", 0, 30)
        edu = require(r"drivers: started baddrv for (\S+) QEMU edu", 0, 5).group(1)
        for what in ["kernel memory at 0x100000", "memory 16 MiB past its buffer"]:
            at = require(r"baddrv: device write to " + re.escape(what) + r" sent to (0x[0-9a-f]+)", 0, 30).group(1)
            require(r"\[deny\] iommu: blocked DMA (?:write|access) by " + re.escape(edu) + r" at " + hex(int(at, 16) & ~0xFFF), 0, 30)
        stale = require(r"baddrv: device write to the previous instance's freed buffer sent to (0x[0-9a-f]+)", 0, 60).group(1)
        require(r"\[deny\] iommu: blocked DMA (?:write|access) by " + re.escape(edu) + r" at " + hex(int(stale, 16) & ~0xFFF), 0, 30)
        print(f"  hostile device ({unit}): writes to 0x100000, past its buffer and to the stale buffer {stale} were all blocked")
    disk = "target/hostile-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    # VT-d on, and edu's DMA engine not clamped to 28 bits, so the device itself can attack (roadmap 7.1).
    q = Qemu("hostile-driver", ["-device", "intel-iommu", "-device", "edu,dma_mask=0xffffffffffffffff"], DISK=disk)
    try:
        require(r"drivers: started baddrv for \S+ QEMU edu device \(hostile-driver test\) as pid \d+", 0, 120)
        attempts = ["moving BAR0", "moving the expansion ROM", "a config offset past 255", "an unaligned config offset",
                    "the PCI config address port 0xcf8", "the keyboard controller port 0x60", "writing the COM1 port 0x3f8",
                    "a port access 3 bytes wide", "mapping an empty BAR", "mapping BAR 9", "registering as a network driver",
                    "registering as a storage driver", "registering as a sound driver", "registering as a USB controller",
                    "registering as a character device", "taking the screen", "1 GiB of DMA memory",
                    "the physical address of its stack", "the physical address of kernel memory"]
        for a in attempts:
            require(r"baddrv: " + re.escape(a) + r" refused ok")
        require(r"baddrv: 19 attempts, 0 BAD; edu id 0x10000ed")
        device_attacks("intel-iommu")
        # A message in VT-d's own format that names an entry no device has. (QEMU lets plain messages through, which
        # real units refuse, and does not say which device a message written by DMA came from.)
        require(r"baddrv: device sent a made-up interrupt message, by table entry", 0, 30)
        require(r"\[deny\] iommu: blocked interrupt by \S+ entry 15 \(fault reason 0x22\)", 0, 30)
        if "baddrv: BAD" in log(): failures.append("hostile driver: " + re.search(r"baddrv: BAD[^\n]*", log()).group(0))
        for k in (1, 2, 3):
            require(r"drivers: baddrv \(pid \d+\) ended; restarted as pid \d+ \(restart " + str(k) + r" of 3\)", 0, 60)
        require(r"\[fail\] drivers: baddrv \(pid \d+\) ended; not restarted again after 3 restarts", 0, 60)
        # devd, under initd, decided each restart (backing off) and the end.
        for k, ms in ((1, 250), (2, 500), (3, 1000)):
            require(r"devd: baddrv at \S+ ended; restarting it in " + str(ms) + r" ms \(restart " + str(k) + r" of 3\)", 0, 10)
        require(r"devd: baddrv at \S+ ended after 3 restarts; left stopped", 0, 10)
        if "devd did not answer" in log(): failures.append("devd did not answer the kernel about baddrv")
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("devices", r"lifecycle: ")
        require(r"1234:11e8  QEMU Unclassified device failed", n, 10)
        n = q.mark(); q.run("drivers", r"baddrv")
        require(r"baddrv\s+\S+\s+0\s+stopped\s+3 ", n, 10)
        for pat in [r"at \d+s: pid \d+ ended; restarted as pid \d+", r"at \d+s: pid \d+ ended; given up after 3 restarts",
                    r"ahci\s+\S+\s+\d+\s+running\s+0 ", r"nvme\s+\S+\s+\d+\s+running\s+0 "]:
            require(pat, n, 10)
        # The disk and the file system are unaffected.
        n = q.mark(); q.run("put ~/hostile.txt still here", r"wrote"); q.run("read ~/hostile.txt", r"still here")
        if re.search(r"(panic|double fault|\[fail\] (ahci|nvme|hda|ps2))", log(), re.I): failures.append("hostile driver: another part failed")
        time.sleep(0.5); q.shot("hostile-driver")
    finally:
        q.quit()
    # No IOMMU: the interrupt message the device made up arrives (so the attack is a real one), and the kernel says so.
    q = Qemu("hostile-driver-bare", ["-device", "edu,dma_mask=0xffffffffffffffff"], DISK=disk)
    try:
        require(r"baddrv: device sent a made-up interrupt message, plain", 0, 120)
        require(r"\[warn\] irq: a message on vector 0x5f, which no driver has", 0, 30)
    finally:
        q.quit()
    # The same device behind an AMD IOMMU.
    q = Qemu("hostile-driver-amd", ["-device", "amd-iommu" + AMD_REMAP, "-device", "edu,dma_mask=0xffffffffffffffff"], DISK=disk)
    try:
        device_attacks("amd-iommu")
        require(r"baddrv: device sent a made-up interrupt message, by table entry", 0, 30); time.sleep(1)
        if "on vector 0x5f, which no driver has" in log(): failures.append("hostile driver: AMD-Vi let a made-up interrupt message through")
        require(r"\[fail\] drivers: baddrv \(pid \d+\) ended; not restarted again after 3 restarts", 0, 60)
        if "baddrv: BAD" in log(): failures.append("hostile driver: " + re.search(r"baddrv: BAD[^\n]*", log()).group(0))
        require(r"frame: [^\n]*locked=true", 0, 240)
    finally:
        q.quit()


def entropy_smoke():
    """A CPU without RDRAND or RDSEED: the kernel seeds its generator from the entropy pool alone, KASLR still
    moves the kernel, and getrandom and address randomisation work."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"entropy workflow did not reach {pat!r}")
        return m
    disk = "target/entropy-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("entropy", DISK=disk, CPU="max,rdrand=off,rdseed=off")
    runs = []
    try:
        m = require(r"\[warn\] random: no CPU generator; ChaCha20 DRBG seeded from the entropy pool alone \((\d+) events, (\d+) jitter samples", 0, 180)
        print("  pool:", m.group(1), "events,", m.group(2), "jitter samples")
        require(r"\[ ok \] KASLR: kernel image", 0, 10)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        for _ in range(2):
            n = q.mark(); q.run("run randtest"); require(r"randtest: done", n, 60)
            text = log()[n:]
            for pat in ["getrandom answers", "two draws differ and are not zero", "bits are balanced", "257 bytes are refused"]:
                if not re.search(r"randtest: " + re.escape(pat) + r" ok", text): failures.append(f"randtest: {pat}")
            a = re.search(r"randtest: addresses stack (0x[0-9a-f]+) clock (0x[0-9a-f]+) heap (0x[0-9a-f]+)", text)
            if a: runs.append(a.groups()); print("  addresses", *a.groups())
    finally:
        q.quit()
    if len(runs) != 2: failures.append("randtest addresses missing")
    elif any(x == y for x, y in zip(*runs)): failures.append(f"an address repeated between runs: {runs}")


def acl_smoke():
    """AuraFS access lists, extended attributes and quotas through the shell, kept across a reboot."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"acl workflow did not reach {pat!r}")
        return m
    disk = "target/acl-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("acl", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("nest ~/Shared")
        q.run("put ~/Shared/plan.txt the plan")
        q.run("put ~/private.txt mine only")
        q.run("allow ~/Shared bob write", r"out: [^\n]*bob may now read and change")
        q.run("allow ~/Shared/plan.txt bob", r"out: [^\n]*bob may now read")
        q.run("info ~/Shared", r"out: [^\n]*allowed   bob \(read and change\)")
        # look, info and tree are laid out by the shell program from CALL_LIST and CALL_STAT (ABI 1.12).
        q.run("tree ~", r"out: \s+plan\.txt")
        q.run("look /home/alice/Nope", r"out: [^\n]*look: no such file or folder")
        q.run("tag ~/Shared/plan.txt user.status draft", r"out: [^\n]*user.status set")
        q.run("tag ~/Shared/plan.txt user.status", r"out: draft")
        q.run("tag ~/Shared/plan.txt system.x 1", r"out: [^\n]*set by the admin")
        q.run("quota bob 64", r"out: [^\n]*only the admin")
        q.run("become admin 0000", r"signed in as admin")
        q.run("quota bob 64", r"out: bob[^\n]*of 256\.0 KiB used")
        q.run("sync")
    finally:
        q.quit()
    q = Qemu("acl2", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("info ~/Shared", r"out: [^\n]*allowed   bob")
        q.run("tag ~/Shared/plan.txt", r"out: user.status\s+draft")
        q.run("become bob 2222", r"signed in as bob")
        q.run("look /home/alice/Shared", r"out: [^\n]*plan\.txt")
        q.run("put /home/alice/Shared/from-bob.txt hello alice", r"out: ")
        q.run("look /home/alice/Shared", r"out: [^\n]*from-bob\.txt")
        q.run("read /home/alice/private.txt", r"out: [^\n]*denied")
        q.run("quota", r"out: bob[^\n]*of 256\.0 KiB used")
    finally:
        q.quit()


def fde_smoke():
    """An encrypted AuraFS disk made from a blank one, used, re-keyed while mounted, locked, unlocked with a second
    passphrase on the next boot and erased; file key rotation, shred and free-space scrub on the system volume."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"fde workflow did not reach {pat!r}")
        return m
    disk, extra = "target/fde-root.img", "target/fde-extra.img"
    # (The system's programs with overflow checks take more than 32 MiB.)
    for path, mib in ((disk, 64), (extra, 16)):
        with open(path, "wb") as image:
            image.truncate(mib * 1024 * 1024)
    q = Qemu("fde", DISK=disk, SWAPDISK=extra)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("put ~/diary.txt dear diary")
        q.run("vault rotate 1111", r"out: [^\n]*re-encrypted; the old key opens nothing now")
        q.run("read ~/diary.txt", r"out: dear diary")
        q.run("become admin 0000", r"signed in as admin")
        n = q.mark(); q.run("volumes", r"volumes encrypt \S+ <passphrase>")
        src = re.search(r"volumes encrypt (\S+) <passphrase>", log()[n:]).group(1)
        print("  blank disk:", src)
        q.run(f"volumes encrypt {src} short", r"out: [^\n]*at least 8 characters")
        n = q.mark(); q.run(f"volumes encrypt {src} first-passphrase Vault", r"out: [^\n]*encrypted AuraFS disk, mounted at /media/\S+")
        vol = re.search(r"mounted at /media/(\S+)", log()[n:]).group(1)
        print("  mounted as:", vol)
        q.run(f"put /media/{vol}/secret.txt classified material")
        q.run(f"volumes keys {vol} add second-passphrase", r"out: [^\n]*added in slot 1; 2 of 8")
        q.run(f"volumes rekey {vol}", r"out: [^\n]*rotating the data key")
        q.run(f"put /media/{vol}/during.txt written mid rotation")
        for _ in range(30):
            n = q.mark(); q.run(f"volumes keys {vol}")
            if re.search(r"rotation  none running", log()[n:]): break
            time.sleep(1)
        else:
            failures.append("the rotation did not finish")
        q.run(f"read /media/{vol}/secret.txt", r"out: classified material")
        q.run("put /public/old.txt AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
        q.run("shred /public/old.txt", r"out: [^\n]*1 block\(s\) overwritten")
        q.run("disk scrub", r"out: [^\n]*free block\(s\) and the journal overwritten")
        q.run("sync")
    finally:
        q.quit()
    raw = open(extra, "rb").read()
    if b"classified" in raw or b"secret.txt" in raw or b"AURAFS" in raw: failures.append("plain text on the encrypted disk")
    if b"A" * 40 in open(disk, "rb").read(): failures.append("shredded bytes still on the system disk")
    q = Qemu("fde2", DISK=disk, SWAPDISK=extra)
    try:
        require(r"vfs: \S+ is an encrypted AuraFS disk, locked", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run(f"volumes unlock {src} second-passphrase", r"out: [^\n]*only the admin")
        q.run("become admin 0000", r"signed in as admin")
        q.run(f"volumes unlock {src} wrong-passphrase", r"out: [^\n]*wrong passphrase")
        q.run(f"volumes unlock {src} second-passphrase", rf"out: [^\n]*unlocked and mounted at /media/{vol}")
        q.run(f"read /media/{vol}/secret.txt", r"out: classified material")
        q.run(f"read /media/{vol}/during.txt", r"out: written mid rotation")
        q.run(f"volumes lock {vol}", r"out: [^\n]*synced and locked")
        q.run(f"read /media/{vol}/secret.txt", r"out: [^\n]*(no such|denied|not found)")
        q.run(f"volumes erase {src}", r"out: [^\n]*keys destroyed")
        q.run(f"volumes unlock {src} second-passphrase", r"out: [^\n]*no such disk")
    finally:
        q.quit()
    raw = open(extra, "rb").read()
    if b"AURAFDE1" in raw: failures.append("an encryption header survived the erase")


def make_nvme_fixture(path):
    """The NVMe data disk as scripts/run.sh first creates it (GPT, FAT32 AURORA-DATA, the sample files)."""
    if os.path.exists(path): os.remove(path)
    with open(path, "wb") as f: f.truncate(64 * 1024 * 1024)
    subprocess.run(["sfdisk", "-q", path], input='label: gpt\nstart=2048, size=124928, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name="Aurora Data"\n',
                   text=True, check=True)
    subprocess.run(["mkfs.fat", "-F", "32", "-s", "1", "-n", "AURORA-DATA", "--offset", "2048", path, "62464"], capture_output=True, check=True)
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    with tempfile.TemporaryDirectory() as t:
        files = {"Read me first.txt": "Written on the host by mtools. AuroraOS reads and edits this FAT32 volume.\n",
                 "Holiday plan 2027.md": "Victoria Falls, Hwange, Kariba\n", "budget.csv": "month,amount\nJan,120\nFeb,95\n"}
        for name, text in files.items():
            with open(os.path.join(t, name), "w") as f: f.write(text)
        img = path + "@@1M"
        subprocess.run(["mmd", "-i", img, "::/Photos", "::/Projects"], env=env, check=True)
        subprocess.run(["mcopy", "-i", img, os.path.join(t, "Read me first.txt"), os.path.join(t, "budget.csv"), "::/"], env=env, check=True)
        subprocess.run(["mcopy", "-i", img, os.path.join(t, "Holiday plan 2027.md"), "::/Projects/"], env=env, check=True)

def damage_exfat(img):
    """What a stick that was pulled out, or one that is wearing out, looks like: a boot sector with a wrong bit, the
    description of a file and the kind of one of its name's entries, and a cluster marked used that nothing has."""
    import struct
    b = bytearray(open(img, "rb").read())
    sec, clu = 1 << b[108], 1 << (b[108] + b[109])
    heap, clusters, root = struct.unpack_from("<I", b, 88)[0], struct.unpack_from("<I", b, 92)[0], struct.unpack_from("<I", b, 96)[0]
    at = lambda c: heap * sec + (c - 2) * clu
    b[200] ^= 4
    entries = range(at(root), at(root) + clu, 32)
    bitmap = next(e for e in entries if b[e] == 0x81)
    last = at(struct.unpack_from("<I", b, bitmap + 20)[0]) + (clusters - 1) // 8
    b[last] |= 1 << ((clusters - 1) % 8)
    letter = b.index("letter.txt".encode("utf-16-le")) - 66      # 64 bytes for the two entries before the name's, two in it
    assert b[letter] == 0x85, "no letter on the stick"
    b[letter + 12] ^= 0x10                                       # its date
    long = b.index("A photo with".encode("utf-16-le")) - 66
    assert b[long] == 0x85 and b[long + 96] == 0xC1, "no photo on the stick"
    b[long + 96] = 0x41                                          # the second part of its name: as if not there
    open(img, "wb").write(b)

def damage_ext4(img):
    """A superblock with a number that cannot be, a journal that is not one, a file whose kind is lost, and a map of
    the blocks with nothing in it."""
    def ask(what): return sh(f"debugfs -R '{what}' {img}").stdout
    b = bytearray(open(img, "rb").read())
    bs = 1024 << int.from_bytes(b[1024 + 24:1024 + 28], "little")
    m = re.search(r"located at block (\d+), offset 0x([0-9a-f]+)", ask("imap /letter.txt"))
    letter = int(m.group(1)) * bs + int(m.group(2), 16)
    journal = int(ask("bmap <8> 0").strip()) * bs
    groups = (1 + (bs == 1024)) * bs
    blocks = int.from_bytes(b[groups:groups + 4], "little") * bs
    b[1024 + 32:1024 + 36] = b"\0" * 4                            # how many blocks a group has
    b[letter:letter + 2] = b"\0" * 2
    b[journal:journal + 1024] = b"Z" * 1024
    b[blocks:blocks + bs] = b"\0" * bs
    open(img, "wb").write(b)

def storage_smoke():
    """Drive health (SMART on SATA and NVMe), TRIM of free space that the host image really gives back."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"storage workflow did not reach {pat!r}")
        return m
    disk = "target/storage-root.img"
    with open(disk, "wb") as image:
        image.truncate(96 * 1024 * 1024)
    # A copy of the NVMe FAT32 disk with a lost cluster and a stale FSInfo free count, for `check repair`
    # (the driver recounts small volumes itself; fsck.fat checks the FSInfo afterwards).
    nvme = "target/storage-nvme.img"
    make_nvme_fixture(nvme)  # fresh: other suites move and delete files on target/nvme-fat.img
    # Files that once took all of the kernel's memory to be shown: nothing but line ends, and nothing that is text.
    for name, byte in (("LINES.TXT", b"\n"), ("JUNK.BIN", b"\xff")):
        with open("target/storage-long", "wb") as f: f.write(byte * (6 << 20))
        subprocess.run(["mcopy", "-i", nvme + "@@1M", "target/storage-long", "::/" + name], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    # And one longer than the kernel or a file server keeps in memory.
    long_text = b"".join(((i * 0x9E3779B1) & 0xFFFFFFFF).to_bytes(4, "little") for i in range(26 * (1 << 18) + 25))
    long_sum = hashlib.sha256(long_text).hexdigest()
    with open("target/storage-long", "wb") as f: f.write(long_text)
    subprocess.run(["mcopy", "-i", nvme + "@@1M", "target/storage-long", "::/LONG.BIN"], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    os.remove("target/storage-long")
    part = 2048 * 512
    with open(nvme, "r+b") as f:
        f.seek(part); bpb = f.read(512)
        bps, reserved, nfats = int.from_bytes(bpb[11:13], "little"), int.from_bytes(bpb[14:16], "little"), bpb[16]
        fatsz, fsinfo = int.from_bytes(bpb[36:40], "little"), int.from_bytes(bpb[48:50], "little")
        for k in range(nfats):
            f.seek(part + (reserved + k * fatsz) * bps + 90000 * 4); f.write((0x0FFFFFFF).to_bytes(4, "little"))
        f.seek(part + fsinfo * bps + 488); f.write((5).to_bytes(4, "little"))
    stick_img = "target/storage-exfat.img"
    if os.path.exists(stick_img): os.remove(stick_img)
    sh(f"truncate -s 32M {stick_img} && mkfs.exfat -L Camera {stick_img}")
    ext_img = "target/storage-ext4.img"
    if os.path.exists(ext_img): os.remove(ext_img)
    sh(f"truncate -s 64M {ext_img} && mkfs.ext4 -q -F -b 1024 -L Backup {ext_img}")
    q = Qemu("storage", DISK=disk, DISK_OPTS=",discard=unmap", NVME=nvme)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("drives health", r"out: [^\n]*system disk  SMART passed")
        q.run("drives health", r"out: [^\n]*nvme\S*  SMART passed")
        q.run("drives health", r"out: [^\n]*temperature\s+\d+ C")
        q.run("drives health", r"out: [^\n]*power-on hours")
        q.run("disk trim", r"out: [^\n]*only the admin can trim")
        q.run("become admin 0000", r"signed in as admin")
        q.run("sync")
        time.sleep(1)
        before = os.stat(disk).st_blocks * 512
        n = q.mark(); q.run("disk trim", r"out: /: \d+ free block\(s\) in \d+ range\(s\) discarded")
        after = os.stat(disk).st_blocks * 512
        m = re.search(r"out: /: (\d+) free block", log()[n:])
        print(f"  trim: {m.group(1)} blocks discarded; image holds {before // 1024} KiB before, {after // 1024} KiB after")
        if before - after < 512 * 1024: failures.append(f"trim gave back only {(before - after) // 1024} KiB of the image")
        if re.search(r"out: /media/aurora-data", log()[n:]): failures.append("a FAT volume was offered for trim")
        # Four programs at once on the same files, while the desktop works; then the volume is checked.
        n = q.mark(); q.run("run fsrace"); require(r"fsrace: done", n, 240)
        for pat in ["four copies worked in one folder without an error", "they read files the others had written", "every record added is in the log once, whole and in order", "each file left is one whole write"]:
            if not re.search(r"fsrace: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"fsrace: {pat}: " + "; ".join(re.findall(r"fsrace: copy [^\n]*", log()[n:])[:3]))
        # One file longer than the kernel keeps in memory for a program.
        n = q.mark(); q.run("run fsrace long 40"); require(r"fsrace: done", n, 300)
        for pat in ["a long file is not there before it is whole", "a long file is as it was written", "a write that is given up leaves the file as it was", "a write that is finished replaces it at once"]:
            if not re.search(r"fsrace: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"fsrace: {pat}: " + "; ".join(re.findall(r"fsrace: [^\n]*BAD[^\n]*", log()[n:])[:3]))
        for t in re.findall(r"fsrace: (\d+ bytes written in [^\n]*)", log()[n:]): print("  long file:", t)
        q.run("check", r"out: [^\n]*clean: no errors")
        # Files that are no text to be shown whole: the beginning is, and the rest is said.
        n = q.mark(); q.run("read /media/aurora-data/lines.txt", r"out: [^\n]*and more: only the first 50000 lines are shown of 6")
        q.run("read /media/aurora-data/junk.bin", r"out: [^\n]*and more: only the first 341\S* KiB are shown of 6", 60)
        q.run("put ~/after-trim.txt still writable", r"out: wrote")
        q.run("read ~/after-trim.txt", r"out: still writable")
        # Checks and repair of the damaged FAT32 volume.
        q.run("check", r"out: [^\n]*cluster 90000 is allocated but belongs to no file")
        n = q.mark(); q.run("check repair", r"out: /media/aurora-data \(FAT32\): \d+ repair")
        if not re.search(r"out: /: nothing to repair", log()[n:]): failures.append("the system disk needed repair")
        if not re.search(r"lost cluster", log()[n:]): failures.append("the lost cluster was not freed")
        n = q.mark(); q.run("check", r"out: [^\n]*FAT32 check")
        time.sleep(2)
        if re.search(r"out: [^\n]*(belongs to no file|free count)", log()[n:]): failures.append("check still finds problems after repair")
        q.run("read /media/aurora-data/budget.csv", r"out: Jan,120")
        q.run("check repair", r"out: /media/aurora-data \(FAT32\): nothing to repair")
        # A file longer than what is read whole, off that volume.
        q.run("dup /media/aurora-data/long.bin ~/long.bin"); q.run("sum ~/long.bin", r"out: [^\n]*" + long_sum, 180)
        q.run("drop /media/aurora-data/long.bin")
        q.run("sync")
        # FAT32 is parsed in fsd: ended, the next call starts another and the volume reads as before.
        m = re.search(r"vfs: FAT32 volume served by fsd \(pid (\d+)", log())
        if not m: failures.append("the FAT32 volume is not served by fsd")
        else:
            n = q.mark(); q.run("end " + m.group(1), r"ended pid " + m.group(1) + r" \(fsd\)")
            q.run("read /media/aurora-data/budget.csv", r"out: Jan,120")
            require(r"vfs: fsd for FAT32 \"AURORA-DATA\" ended; started again \(pid \d+, restart 1 of 3\)", n, 20)
            q.run("put /media/aurora-data/after-fsd.txt fsd came back", r"out: wrote")
            q.run("read /media/aurora-data/after-fsd.txt", r"out: fsd came back")
        # An exFAT stick: written, pulled out, damaged on the host, put in again, repaired; fsck.exfat has the last word.
        def stick(k, img=stick_img, what='exFAT "Camera"', at="camera"):
            n = q.mark()
            q.mon(f"drive_add 0 if=none,id=ex{k},file={img},format=raw", 0.5); q.mon(f"device_add usb-storage,bus=xhci.0,port=6,drive=ex{k},id=exstick", 1.0)
            require(rf'vfs: mounted {what} usb\d+ at /media/{at}', n, 60)
        def pull(at="camera"):
            q.run("sync"); n = q.mark(); q.mon("device_del exstick", 1.0); require(rf"vfs: usb\d+ unplugged, /media/{at} removed", n, 60)
        # The person at the screen is told, as far as they may see the disk: the administrator can open it there and then.
        k = q.mark(); stick(1); require(r"toast: Camera: Disk plugged in: \d+\.\d [KM]iB, exFAT\n", k, 20); require(r"toast: 1 button\(s\)", k, 5); time.sleep(0.6); q.shot("disk-plugged-in")
        k = q.mark(); q.click(1205, 126); require(r"notification: button 1", k, 10); require(r"files: /media/camera \(\d+ items", k, 10)
        q.click(300, 300); pull(); q.run("become alice 1111", r"signed in as alice")
        k = q.mark(); stick("a"); require(r"toast: Disk plugged in: \d+\.\d [KM]iB\. Only an administrator can open it", k, 20)
        pull(); q.run("become admin 0000", r"signed in as admin"); stick("b")
        q.run("put /media/camera/letter.txt dear reader", r"out: wrote")
        q.run("put \"/media/camera/A photo with a rather long name.txt\" a picture", r"out: wrote")
        q.run("mkdir /media/camera/Trip"); q.run("put /media/camera/Trip/day1.txt sunny", r"out: wrote")
        pull(); damage_exfat(stick_img); stick(2)
        n = q.mark(); q.run("check", r"out: [^\n]*exFAT check"); time.sleep(2)
        for what in ["the boot sectors are damaged", r"letter.txt: its entry is damaged", r"rather long name.txt: its entry is damaged", r"1 cluster\(s\) are marked used and belong to nothing"]:
            if not re.search(r"out: [^\n]*" + what, log()[n:]): failures.append(f"exFAT check does not say: {what}")
        q.run("check repair", r"out: /media/camera \(exFAT\): 4 repair")
        q.run("check repair", r"out: /media/camera \(exFAT\): nothing to repair")
        q.run("read \"/media/camera/A photo with a rather long name.txt\"", r"out: a picture")
        q.run("read /media/camera/letter.txt", r"out: dear reader"); q.run("read /media/camera/Trip/day1.txt", r"out: sunny")
        q.run("dup ~/long.bin /media/camera/long.bin"); q.run("sum /media/camera/long.bin", r"out: [^\n]*" + long_sum, 180)
        pull()
        r = sh(f"fsck.exfat -n {stick_img}"); print("  fsck.exfat after repair:", (r.stdout + r.stderr).strip().splitlines()[-1])
        if r.returncode != 0: failures.append("fsck.exfat finds problems after the repair: " + (r.stdout + r.stderr)[-300:])
        # The same with ext4. A damaged one can be read and is not written to until an administrator has it repaired.
        stick(3, ext_img, 'ext4 "Backup"', "backup")
        q.run("put /media/backup/letter.txt dear reader", r"out: wrote")
        q.run("mkdir /media/backup/Trip"); q.run("put /media/backup/Trip/day1.txt sunny", r"out: wrote")
        pull("backup"); damage_ext4(ext_img)
        n = q.mark(); stick(4, ext_img, 'ext4 "Backup"', "backup")
        if not re.search(r'ext4 read-only: it is damaged \(an administrator can repair it with "check repair"\)', log()[n:]): failures.append("the damaged ext4 volume is not said to be read-only")
        q.run("read /media/backup/Trip/day1.txt", r"out: sunny")
        q.run("put /media/backup/more.txt not yet", r"out: [^\n]*read-only")
        n = q.mark(); q.run("check", r"out: [^\n]*ext4 check"); time.sleep(2)
        for what in ["the superblock is damaged", "the journal is damaged", r"/letter.txt: its inode is damaged", r"the map of the blocks of group 0 is damaged"]:
            if not re.search(r"out: [^\n]*" + what, log()[n:]): failures.append(f"ext4 check does not say: {what}")
        q.run("check repair", r"out: /media/backup \(ext4\): \d+ repair")
        q.run("check repair", r"out: /media/backup \(ext4\): nothing to repair")
        q.run("read /media/backup/letter.txt", r"out: dear reader")
        q.run("put /media/backup/more.txt now it is written to", r"out: wrote")
        q.run("read /media/backup/more.txt", r"out: now it is written to")
        q.run("dup ~/long.bin /media/backup/long.bin"); q.run("sum /media/backup/long.bin", r"out: [^\n]*" + long_sum, 180)
        pull("backup")
        r = sh(f"e2fsck -E journal_only -fy {ext_img} >/dev/null 2>&1; e2fsck -fn {ext_img}"); print("  e2fsck after repair:", (r.stdout.strip() or r.stderr.strip()).splitlines()[-1])
        if r.returncode != 0: failures.append("e2fsck finds problems after the repair: " + (r.stdout + r.stderr)[-300:])
        if "now it is written to" not in sh(f"debugfs -R 'cat /more.txt' {ext_img}").stdout: failures.append("the repaired ext4 volume does not have the new file")
        # From FAT32 to AuraFS to ext4, and read by another program.
        sh(f"debugfs -R 'dump /long.bin target/storage-long' {ext_img}")
        with open("target/storage-long", "rb") as f: same = f.read() == long_text
        print("  a file of", len(long_text), "bytes over three disks:", "the same" if same else "NOT the same")
        if not same: failures.append("the long file on ext4 is not what it was on FAT32")
        os.remove("target/storage-long")
        # Block-layer faults (roadmap 8.2): a device error reaches the caller and leaves the volume usable once the
        # device works again; an unanswered request ends the driver and is sent again to its replacement.
        q.run("sync")
        n = q.mark(); q.type("kselftest fault blkerr 1 3 nvme0n1"); require(r"kselftest: fault: blkerr fails every 1 call\(s\), 3 time\(s\), for nvme0n1 only", n, 20)
        n = q.mark(); q.run("put /media/aurora-data/fault.txt during the fault"); q.run("sync")
        require(r"storage: injected device error on a \w+ of block \d+ on nvme0n1", n, 20)
        time.sleep(1)
        if not re.search(r"(?i)out: [^\n]*(device error|i/o|error)", log()[n:]): failures.append("blkerr: no error reached the shell")
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        q.run("put /media/aurora-data/after-fault.txt device works again", r"out: wrote")
        q.run("sync")
        q.run("read /media/aurora-data/after-fault.txt", r"out: device works again")
        n = q.mark(); q.type("kselftest fault blkhang 1 1 nvme0n1"); require(r"kselftest: fault: blkhang fails every 1", n, 20)
        n = q.mark(); q.run("put /media/aurora-data/hang.txt sent again"); q.run("sync")
        require(r"storage: driver pid \d+ did not answer a request to nvme0n1 \(injected\); ending it", n, 30)
        require(r"drivers: nvme \(pid \d+\) ended; restarted as pid \d+", n, 30)
        n2 = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n2, 20)
        q.run("read /media/aurora-data/hang.txt", r"out: sent again")
        q.run("drives health", r"out: [^\n]*nvme\S*  SMART passed")
        # The SATA driver runs in ring 3: ending it costs nothing but a restart, and the root disk keeps working.
        m = re.search(r"drivers: started ahci for \S+ AHCI SATA controller as pid (\d+) \(ring 3", log())
        if not m: failures.append("the AHCI driver was not started in ring 3")
        else:
            pid = m.group(1)
            q.run("drivers", r"ahci\s+\S+\s+" + pid + r"\s+running\s+0\s+kernel image/ahci")
            n = q.mark(); q.run("drivers", r"servers: \d+ wake-up")
            m3 = re.search(r"servers: (\d+) wake-up\(s\), average (\d+) us, worst (\d+) us to run; (\d+) busy CPU\(s\) preempted; (\d+) doorbell", log()[n:])
            if m3: print("server wake-ups:", m3.groups())
            if not m3 or int(m3.group(1)) == 0 or int(m3.group(5)) == 0: failures.append("storage: no server wake-ups or doorbell rings measured")
            n = q.mark(); q.run(f"end {pid}", r"ended pid " + pid)
            m2 = require(r"drivers: ahci \(pid " + pid + r"\) ended; restarted as pid (\d+) \(restart 1 of 3\)", n, 30)
            require(r"drivers: pid " + m2.group(1) + r" registered its storage mailbox", n, 30)
            time.sleep(1)
            q.run("put ~/after-restart.txt disk still here", r"out: wrote")
            q.run("sync")
            q.run("read ~/after-restart.txt", r"out: disk still here")
            q.run("drives health", r"out: [^\n]*system disk  SMART passed")
            q.run("check", r"out: [^\n]*clean: no errors")
    finally:
        q.quit()
    subprocess.run(["dd", f"if={nvme}", f"of={nvme}.part", "bs=1M", "skip=1", "status=none"], check=True)
    r = subprocess.run(["fsck.fat", "-n", f"{nvme}.part"], capture_output=True, text=True)
    print("  fsck.fat after repair:", r.stdout.strip().splitlines()[-1] if r.stdout.strip() else r.returncode)
    if r.returncode != 0: failures.append("fsck.fat finds problems after the repair: " + r.stdout[-300:])


def hotswap_smoke():
    """An NVMe drive put into a PCIe hot-plug slot while running: mounted, used, ejected with the slot's button
    (QEMU device_del), then put in again."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"hot-swap workflow did not reach {pat!r}")
        return m
    hot = "target/hotswap-nvme.img"
    if os.path.exists(hot): os.remove(hot)
    subprocess.run(f"truncate -s 32M {hot} && mkfs.fat -F 16 -n HOTSWAP {hot} >/dev/null", shell=True, check=True)
    with open("target/hotswap-note.txt", "w") as f: f.write("written before the drive went in\n")
    subprocess.run(["mcopy", "-i", hot, "target/hotswap-note.txt", "::/note.txt"], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    # Its own blank root disk: the shared one keeps PINs other suites changed.
    root = "target/hotswap-root.img"
    with open(root, "wb") as image: image.truncate(48 * 1024 * 1024)
    q = Qemu("hotswap", DISK=root, args=["-device", "pcie-root-port,id=rp1,chassis=1,slot=1",
                              "-global", "ICH9-LPC.acpi-pci-hotplug-with-bridge-support=off"])
    try:
        require(r"hotplug: PCIe slot \S+ \(bus \w+\) watched for drives", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"signed in as admin")
        # Repeated enumeration (roadmap 9.1): five rounds in and out of the same slot, then a sixth in which
        # the drive is ejected while a program is still saving files to it.
        enum_ms = []
        for round in (1, 2, 3, 4, 5, 6):
            n = q.mark()
            t_add = time.time()
            q.mon(f"drive_add 0 if=none,file={hot},format=raw,id=hot{round}", 0.3)
            reply = q.mon(f"device_add nvme,drive=hot{round},serial=HOT{round},bus=rp1,id=hotnvme", 1.0)
            # The same id again in round 2 is refused unless the first drive really left the machine.
            if re.search(r"(?i)error|duplicate|failed", reply): failures.append(f"round {round}: device_add refused: {reply.strip()[-200:]}")
            m = require(r"hotplug: (nvme\d+n1)  [^\n]*hot-plugged in slot", n, 30)
            dev = m.group(1)
            # devd, under initd, chose the driver; the kernel checked it against the driver's signed identity.
            require(r"hotplug: slot \S+: device \S+ \(class 0108\) arrived; devd chooses its driver", n, 10)
            require(r"devd: \S+ in hot-plug slot \S+ is an NVMe drive; binding nvme", n, 10)
            require(r"hotplug: slot \S+: device \S+ gets nvme \(chosen by devd\)", n, 10)
            require(r"vfs: mounted FAT16 \"HOTSWAP\" " + dev + r" at /media/hotswap", n, 30)
            # Lifecycle (roadmap 9.1): a new card is discovered (again, in round 2), assigned and active.
            if round >= 2: require(r"lifecycle: \S+ device: removed -> discovered", n, 10)
            require(r"lifecycle: \S+ nvme: discovered -> assigned", n, 10)
            slot = require(r"lifecycle: (\S+) nvme: assigned -> active", n, 30).group(1)
            enum_ms.append(int((time.time() - t_add) * 1000))
            if round == 1:
                # Device identity and resources (roadmap 9.1): the same description for every device.
                q.run(f"devices {slot}", r"out:\s+stable id\s+pci-1b36-0010-[0-9a-f]{4}-[0-9a-f]{4}@" + re.escape(slot))
                q.run(f"devices {slot}", r"out:\s+granted\s+[^\n]*mailbox blk")
                q.run(f"devices {slot}", r"out:\s+state\s+active")
            q.run("read /media/hotswap/note.txt", r"out: written before the drive went in")
            q.run(f"put /media/hotswap/round{round}.txt written in round {round}", r"out: wrote")
            q.run("drives", r"out: [^\n]*" + dev + r"[^\n]*hot-plugged")
            if round == 6:
                # Revocation during active I/O: the writer keeps saving while the slot is ejected. Its saves
                # must start failing cleanly; the kernel, the root disk and the next round must not notice.
                # iowriter is a test package (the perfbase binary) that declares files.write, as a real app must.
                q.run("pkg install iowriter", r"out: [^\n]*installed[^\n]*iowriter")
                q.run("permit iowriter all", r"out: [^\n]*iowriter may now use")
                q.run("mkdir /media/hotswap/busy")
                w = q.mark(); q.run("run iowriter writer /media/hotswap/busy 15000")
                time.sleep(3)
            n = q.mark()
            q.mon("device_del hotnvme", 0.5)
            require(r"hotplug: " + dev + r" ejected from slot \S+: 1 volume\(s\) synced and unmounted", n, 30)
            require(r"lifecycle: \S+ nvme: active -> removed", n, 10)
            if round == 1: q.run(f"devices {slot}", r"out: devices: [^\n]*(no longer present|no PCI function)")
            if round == 6:
                m = require(r"perfbase writer: (\d+) saved, (\d+) failed[^\n]*", w, 40)
                print(f"  eject during writes: {m.group(0).split('perfbase writer: ')[-1]}")
                if int(m.group(1)) == 0: failures.append("round 6: the writer saved nothing before the eject")
                if int(m.group(2)) == 0: failures.append("round 6: no save failed after the eject")
                if re.search(r"(?i)panic|page fault in kernel|double fault", log()[w:]): failures.append("round 6: a kernel fault during the eject")
                q.run("put ~/after-eject.txt the root disk still works", r"out: wrote")
                q.run("read ~/after-eject.txt", r"out: the root disk still works")
            time.sleep(1)
            q.run("read /media/hotswap/note.txt", r"out: [^\n]*(no such|not found|denied)")
            if re.search(r"\[warn\] hotplug", log()[n:]): failures.append(f"round {round}: a warning during the eject")
            time.sleep(1)
        print(f"  enumeration, drive_add to active: {enum_ms} ms")
        bad = len(re.findall(r"\[warn\] lifecycle", log()))
        if bad: failures.append(f"{bad} lifecycle move(s) the table does not allow")
    finally:
        q.quit()
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    for r in (1, 2, 3, 4, 5, 6):
        out = subprocess.run(["mtype", "-i", hot, f"::/round{r}.txt"], capture_output=True, text=True, env=env).stdout
        if f"written in round {r}" not in out: failures.append(f"round {r}: the file written before the eject is not on the drive ({out!r})")
    fsck = subprocess.run(["fsck.fat", "-n", hot], capture_output=True, text=True)
    if fsck.returncode != 0: failures.append("fsck.fat finds problems on the ejected drive: " + fsck.stdout[-300:])


def backup_smoke():
    """Encrypted, incremental backups to another disk: set up, a second run, browse, restore, verify; after a
    restart the store key stays closed until the admin signs in, then reopens without the passphrase."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"backup workflow did not reach {pat!r}")
        return m
    disk = "target/backup-root.img"
    with open(disk, "wb") as image:
        image.truncate(96 * 1024 * 1024)
    dest = "target/backup-nvme.img"
    # Stand-alone RUN_BUILD=0 suites have no run.sh-created data disk.
    make_nvme_fixture(dest)
    # A film longer than what is read whole: it is copied and backed up in pieces.
    film = b"".join(((i * 0x9E3779B1) & 0xFFFFFFFF).to_bytes(4, "little") for i in range(9 * (1 << 18) + 25))
    film_sum = hashlib.sha256(film).hexdigest()
    with open("target/backup-film", "wb") as f: f.write(film)
    subprocess.run(["mcopy", "-i", dest + "@@1M", "target/backup-film", "::/FILM.BIN"], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    os.remove("target/backup-film")
    q = Qemu("backup", DISK=disk, NVME=dest)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("backup", r"out: backups are off")
        q.run("backup to aurora-data correct-horse-battery", r"out: [^\n]*only the admin")
        q.run("put ~/notes.txt a private note", r"out: wrote")
        q.run("become admin 0000", r"signed in as admin")
        q.run("put /public/plan.txt version one", r"out: wrote")
        # A long copy goes on in the main loop: the desktop is drawn and answers meanwhile, and Ctrl-C ends it.
        n = q.mark(); q.type("dup /media/aurora-data/film.bin /public/film.bin"); q.mon("sendkey ctrl-c", 0.3)
        # (However early the keys come: before the shell has the line, before it asks for the copy, or while it is made.)
        require(r"cmd: [^\n]*\$ dup ", n, 20); require(r"terminal: ctrl-c (?:stops 1 call|left out 1 line)\(s\)", n, 30)
        if not re.search(r"ctrl-c left out", log()[n:]): require(r"out: [^\n]*dup: stopped", n, 30)
        q.run("read /public/film.bin", r"out: [^\n]*(?:no such|not found)")
        q.run("dup /media/aurora-data/film.bin /public/film.bin"); q.run("sum /public/film.bin", r"out: [^\n]*" + film_sum, 120)
        # The same in Files: it says how far it is, can be stopped there, and does not write over what has the name.
        n = q.mark(); q.run("open /media/aurora-data"); require(r"files: /media/aurora-data \(", n, 20); time.sleep(1)
        q.mon("sendkey f", 0.3); require(r"files: select FILM\.BIN", n, 15); q.mon("sendkey ctrl-c", 0.3); require(r"clipboard: a file from Files \(copied\)", n, 15)
        q.mon("sendkey backspace", 0.8); q.mon("sendkey backspace", 0.8); q.mon("sendkey p", 0.3); q.mon("sendkey ret", 0.3); require(r"files: /public \(", n, 20)
        # The pointer waits over Stop: the copy takes a second or two.
        q.move(1193, 619); time.sleep(0.6); n = q.mark(); q.mon("sendkey ctrl-v", 0.15); q.mon("mouse_button 1", 0.1); q.mon("mouse_button 0", 0.1); require(r"files: copy FILM\.BIN: stopped", n, 30)
        n = q.mark(); q.mon("sendkey ctrl-v", 0.1); require(r"files: copying FILM\.BIN", n, 15); q.shot("files-copying"); require(r"files: copy FILM\.BIN: done", n, 60)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n, 10); q.run('sum "/public/FILM copy.BIN"', r"out: [^\n]*" + film_sum, 120)
        # Two copies between the same two disks at once: neither stops the other.
        n = q.mark(); q.type("dup /media/aurora-data/film.bin /public/beside.bin"); q.mon("sendkey alt-tab", 0.15); q.mon("sendkey ctrl-v", 0.1)
        require(r"files: copying FILM\.BIN", n, 15); require(r"files: copy FILM\.BIN: done", n, 90)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n, 10)
        q.run("sum /public/beside.bin", r"out: [^\n]*" + film_sum, 120); q.run('sum "/public/FILM copy 2.BIN"', r"out: [^\n]*" + film_sum, 120)
        if re.search(r"changed; retry", log()[n:]): raise RuntimeError("one copy stopped the other")
        q.run("drop /public/beside.bin"); q.run('drop "/public/FILM copy 2.BIN"')
        n = q.mark(); q.run("open files"); require(r"wm: focus Files", n, 10); q.mon("sendkey f", 0.3); require(r"files: select FILM copy\.BIN", n, 10)
        q.mon("sendkey shift-delete", 0.3); q.mon("sendkey tab", 0.3); q.mon("sendkey ret", 0.3); require(r"files: delete FILM copy\.BIN: done", n, 20)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n, 10); q.run("shut files")
        q.run("drop /media/aurora-data/film.bin")
        q.run("put /public/codes.txt four numbers", r"out: wrote"); q.run("label /public/codes.txt secret", r"out: [^\n]*labelled secret")
        q.run("backup to aurora-data correct-horse-battery", r"out: [^\n]*new backups on /media/aurora-data", timeout=60)
        require(r"out: [^\n]*backup \d{4}-\d\d-\d\d \d\d:\d\d: \d+ files \(\d+ new")
        q.run("put /public/plan.txt version two", r"out: wrote")
        q.run("put ~/admin-note.txt kept by the admin", r"out: wrote")
        n = q.mark(); q.run("backup now", r"out: [^\n]*backup [^\n]*files \((\d+) new, (\d+) unchanged\)", timeout=60)
        m = re.search(r"files \((\d+) new, (\d+) unchanged\)", log()[n:])
        print(f"  second backup: {m.group(1)} new object(s), {m.group(2)} unchanged")
        if int(m.group(2)) == 0: failures.append("the second backup was not incremental")
        q.run("backup list", r"out:\s+2\s+\d{4}-")
        q.run("backup show 1 /public", r"out:\s+plan.txt")
        q.run("backup restore /public/plan.txt 1 to /public/old-plan.txt", r"out: [^\n]*1 file\(s\) from snapshot 1")
        q.run("read /public/old-plan.txt", r"out: version one")
        q.run("read /public/plan.txt", r"out: version two")
        # The film comes back whole, and what has a label with it, wherever it is put.
        q.run("backup restore /public/film.bin 2 to /public/film2.bin", r"out: [^\n]*1 file\(s\) from snapshot 2", 120)
        q.run("sum /public/film2.bin", r"out: [^\n]*" + film_sum, 120); q.run("drop /public/film2.bin")
        q.run("backup restore /public/codes.txt 2 to /public/codes2.txt", r"out: [^\n]*1 file\(s\) from snapshot 2")
        q.run("label /public/codes2.txt", r"out: [^\n]*secret")
        q.run("backup verify", r"out: [^\n]*every snapshot and object opens and matches", 120)
        q.run("backup", r"out:\s+key\s+open")
        # The graphical restore (roadmap 8.3): Settings > Backups lists the snapshots; Restore home folder
        # copies the admin's home from the newest one into a new folder and shows it in Files.
        q.run("rm ~/admin-note.txt")
        q.run("open settings")
        time.sleep(1.0)
        n = q.mark(); q.click(*settings_tab("Backups")); require(r"settings: page Backups", n, 10)
        require(r"backups: 2 snapshot\(s\) shown", n, 20)
        time.sleep(0.5); q.shot("backup-settings")
        n = q.mark(); q.click(*settings_at(332, 243))
        require(r"backups: restore home from snapshot 2: done", n, 60)
        require(r"wm: (?:focus|open) Files", n, 10)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n, 10)
        q.run("shut files"); q.run("shut settings")
        n = q.mark(); q.run("ls ~", r"out: [^\n]*Restored-")
        m = re.search(r"(Restored-[0-9A-Za-z.\-]+)", log()[n:])
        if not m: failures.append("Settings > Backups: no Restored- folder in the home folder")
        else: q.run(f"read ~/{m.group(1)}/admin-note.txt", r"out: kept by the admin")
        # Off, and on again in Settings: the disk with the backups is chosen, and only their own passphrase opens them.
        q.run("open settings"); time.sleep(1.0)
        n = q.mark(); q.click(*settings_tab("Backups")); require(r"backups: 2 snapshot\(s\) shown", n, 20)
        n = q.mark(); q.click(*settings_at(546, 243)); time.sleep(0.5)
        if re.search(r"backups: turned off", log()[n:]): raise RuntimeError("one press turned the backups off")
        q.click(*settings_at(546, 243)); require(r"backups: turned off: done", n, 20); require(r"backups: off, \d+ disk\(s\) to choose", n, 10)
        n = q.mark(); q.mon("sendkey ret", 0.3); q.type("wrong-horse-battery"); require(r"backups: turned on: failed", n, 30)
        time.sleep(0.5); q.shot("backup-settings-off")
        n = q.mark(); q.type("correct-horse-battery"); require(r"backups: turned on: done", n, 30)
        require(r"backups: back up now: done", n, 90); require(r"backups: 3 snapshot\(s\) shown", n, 10)
        if re.search(r"horse", log()[n:]): raise RuntimeError("the passphrase is in the log")
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n, 10); q.run("shut settings")
        n = q.mark(); q.run("audit", r"out: [^\n]*backup to aurora-data")
        if re.search(r"horse", log()[n:]): raise RuntimeError("the passphrase is in the audit log")
        q.run("sync")
        time.sleep(1)
    finally:
        q.quit()
    raw = open(dest, "rb").read()
    if b"version one" in raw or b"version two" in raw: failures.append("the backup disk holds plaintext")
    q = Qemu("backup2", DISK=disk, NVME=dest)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("backup", r"out:\s+key\s+closed until the admin signs in")
        q.run("backup list", r"out: [^\n]*key is closed")
        n = q.mark(); q.run("become admin 0000", r"signed in as admin")
        require(r"out: [^\n]*backup key opened", n, 10)
        q.run("backup list", r"out:\s+2\s+\d{4}-")
        q.run("backup restore /public/plan.txt 2 to /public/again.txt", r"out: [^\n]*restored to /public/again.txt")
        q.run("read /public/again.txt", r"out: version two")
    finally:
        q.quit()
    # Recovery without AuroraOS (roadmap 8.3): the host tool opens the store on the backup disk with the
    # passphrase, verifies it and copies files out of a chosen snapshot; a missing or damaged object is reported.
    tool = ["cargo", "run", "-q", "-p", "aurafs-tool", "--"]
    env = dict(os.environ, AURAFS_BACKUP_PASSPHRASE="correct-horse-battery")
    stores = subprocess.run(tool + ["tm-stores", dest], capture_output=True, text=True).stdout.split()
    if not stores: failures.append("tm-stores: no backup store found on the backup disk")
    else:
        st = stores[0]
        def tm(*a, pw=env):
            return subprocess.run(tool + list(a), capture_output=True, text=True, env=pw)
        r = tm("tm-list", dest, st)
        if not re.search(r"^\s+2\s+\d{4}-", r.stdout, re.M): failures.append(f"tm-list: {r.stdout or r.stderr}")
        r = tm("tm-verify", dest, st)
        if r.returncode != 0 or "every snapshot and object opens" not in r.stdout: failures.append(f"tm-verify: {r.stdout or r.stderr}")
        for snap, want in [("1", "version one"), ("latest", "version two")]:
            out = f"target/tm-restore-{snap}"
            shutil.rmtree(out, ignore_errors=True)
            r = tm("tm-restore", dest, st, snap, "/public/plan.txt", out)
            got = open(f"{out}/public/plan.txt").read() if os.path.exists(f"{out}/public/plan.txt") else r.stderr
            if want not in got: failures.append(f"tm-restore {snap}: got {got!r}")
        out = "target/tm-restore-film"
        shutil.rmtree(out, ignore_errors=True)
        r = tm("tm-restore", dest, st, "1", "/public/film.bin", out)
        try: same = open(out + "/public/film.bin", "rb").read() == film
        except OSError: same = False
        if not same: failures.append(f"tm-restore: the long file is not what it was: {r.stdout or r.stderr}")
        shutil.rmtree(out, ignore_errors=True)
        r = tm("tm-list", dest, st, pw=dict(os.environ, AURAFS_BACKUP_PASSPHRASE="wrong"))
        if r.returncode == 0: failures.append("tm-list opened the store with a wrong passphrase")
        # Damage a copy: one object deleted, one with a byte changed.
        bad = "target/backup-damaged.img"
        shutil.copyfile(dest, bad)
        img = bad + "@@1M"
        objs = [l for l in subprocess.run(["mdir", "-i", img, "-/", "-b", "::/Aurora Backups"], capture_output=True, text=True).stdout.splitlines()
                if re.search(r"/objects/../.", l)]
        if len(objs) < 2: failures.append(f"backup disk: only {len(objs)} object(s) found with mdir")
        else:
            subprocess.run(["mdel", "-i", img, objs[0]], check=True)
            subprocess.run(["mcopy", "-n", "-i", img, objs[1], "target/tm-object"], check=True)
            b = bytearray(open("target/tm-object", "rb").read()); b[len(b) // 2] ^= 0x40
            open("target/tm-object", "wb").write(b)
            subprocess.run(["mcopy", "-o", "-i", img, "target/tm-object", objs[1]], check=True)
            r = tm("tm-verify", bad, st)
            if r.returncode == 0 or "missing from the store" not in r.stdout or "damaged" not in r.stdout:
                failures.append(f"tm-verify did not report the missing and the damaged object: {r.stdout or r.stderr}")
            else: print("  tm-verify on a damaged copy:", r.stdout.strip().replace("\n", " | "))
        # Full-system recovery onto replacement storage (roadmap 8.3): a new system volume rebuilt from the
        # latest snapshot boots, alice signs in with her PIN and finds her private file, and the admin's
        # files are back.
        rebuilt = "target/backup-rebuilt.img"
        if os.path.exists(rebuilt): os.remove(rebuilt)
        r = tm("tm-rebuild", dest, st, "latest", rebuilt, "64")
        print("  tm-rebuild:", (r.stdout or r.stderr).strip().replace("\n", " | "))
        if r.returncode != 0 or not os.path.exists(rebuilt): failures.append(f"tm-rebuild: {r.stdout or r.stderr}")
        else:
            q = Qemu("backup3", DISK=rebuilt)
            try:
                require(r"frame: [^\n]*locked=true", 0, 240)
                q.home()
                signin(q)
                n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
                q.run("read ~/notes.txt", r"out: a private note")
                q.run("become admin 0000", r"signed in as admin")
                q.run("read /public/plan.txt", r"out: version two")
                q.run("sum /public/film.bin", r"out: [^\n]*" + film_sum, 120)
                q.run("label /public/codes.txt", r"out: [^\n]*secret")
                q.run("sync")
                time.sleep(1)
            finally:
                q.quit()


def sandbox_smoke():
    """Path limits (ABI 1.8 unveil) from a program, and an app package started inside the app sandbox."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"sandbox workflow did not reach {pat!r}")
        return m
    disk = "target/sandbox-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("sandbox", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run veiltest"); require(r"veiltest: done", n, 120)
        text = log()[n:]
        for pat in ["a process starts without limits", "before limits the whole data folder can be read", "a relative path is refused", "a path with .. is refused", "an unknown mode is refused",
                    "naming paths", "getid reports three paths", "a file inside can be read", "a file outside cannot be read",
                    "a file in a hidden part cannot be read", "a read-only part cannot be written", "a writable part can be written",
                    "a copy out of a read-only part works", "a move out of a read-only part is refused", "search of the whole disk is refused",
                    "starting another program through the shell is refused", "a file mapping inside works", "a file mapping outside is refused",
                    "a writable shared mapping of a read-only part is refused", "a spawn by path outside is refused", "a lock outside is refused",
                    "a lock inside works", "a child inherits the limits", "locking", "nothing can be added once locked",
                    "nothing can be changed once locked", "the limits still hold", "the child's narrowing left this process alone"]:
            if not re.search(r"veiltest: " + re.escape(pat) + r" ok", text): failures.append(f"veiltest: {pat}")
        print("  veiltest:", len(re.findall(r"veiltest: [^\n]* ok", text)), "checks ok,", len(re.findall(r"veiltest: [^\n]* BAD", text)), "bad")
        if not re.search(r"\[deny\] pid \d+: call 0x13 reaches a path outside its limits", text): failures.append("no deny line for a refused read")
        q.run('read "~/Library/Application Support/veiltest/out/c.txt"', r"out: written")
        q.run('read "~/Library/Application Support/veiltest/out/copy.txt"', r"out: inside")
        q.run("syscalls", r"out: [^\n]*unveil")
        q.run("become admin 0000", r"signed in as admin")
        q.run("pkg install sandboxapp --system", r"out: [^\n]*installed[^\n]*sandboxapp")
        n = q.mark(); q.run("run sandboxapp"); require(r"sandboxapp: done", n, 60)
        text = log()[n:]
        if not re.search(r"proc: spawned app sandboxapp [^\n]*sandbox app", text): failures.append("sandboxapp was not started in the app sandbox")
        for pat in ["it starts with locked path limits", "it starts without drivers, service reports or signals", "signals to other processes are refused",
                    "a file outside its paths is refused by the kernel", "its paths cannot be widened",
                    # Escape attempts (roadmap 7.3).
                    "a path that climbs out with .. is refused", "its system-call filter cannot be widened",
                    "the file service will not open a system file for it", "the file service will not list a system folder for it",
                    "the file service will not describe a system file for it", "the file service refuses .. out of its paths",
                    "the shell's read call is refused on a system file", "the shell's delete call is refused on a system file",
                    "the shell's run call is refused (no programs outside the sandbox)", "the shell's grant call is refused (no permissions for itself)", "a network connection is refused without the network permission",
                    "a signal to the program that started it is refused", "a program it starts has the same limits"]:
            if not re.search(r"sandboxapp: " + re.escape(pat) + r" ok", text): failures.append(f"sandboxapp: {pat}")
        require(r"escapekid: after exec the limits are kept ok", n, 30)
        if re.search(r"sandboxapp: [^\n]*BAD", log()[n:]): failures.append("sandboxapp: an escape attempt was not refused")
        # The shell itself has no limits.
        q.run('read "/home/alice/Library/Application Support/veiltest/outside.txt"', r"out: outside")
    finally:
        q.quit()


def audit_smoke():
    """Sensitivity labels and clearances, and the audit log: events recorded, the chain verified, and verified
    again after a restart."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"audit workflow did not reach {pat!r}")
        return m
    disk = "target/audit-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("audit", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run fsrace labels new"); require(r"fsrace: the files for the labels are made ok", n, 60)
        q.run("become admin 0000", r"signed in as admin")
        q.run('label "/home/alice/Library/Application Support/fsrace/vault" confidential', r"out: [^\n]*fsrace/vault labelled confidential")
        q.run("nest /public/vault")
        q.run("put /public/vault/plan.txt launch at dawn", r"out: wrote")
        q.run("label /public/vault confidential", r"out: [^\n]*/public/vault labelled confidential")
        q.run("label /public/vault/plan.txt", r"out: [^\n]*confidential \(from a folder above\)")
        q.run("become alice " + ALICE_PIN, r"signed in as alice")
        q.run("read /public/vault/plan.txt", r"out: [^\n]*is confidential; your clearance is public")
        n = q.mark(); q.run("seek plan.txt"); time.sleep(2)
        if "/public/vault/plan.txt" in log()[n:]: failures.append("search showed a file above alice's clearance")
        q.run("label /public/vault public", r"out: [^\n]*only the admin sets labels")
        q.run("audit", r"out: [^\n]*only the admin reads the audit log")
        q.run("become admin 0000", r"signed in as admin")
        q.run("clearance alice confidential", r"out: [^\n]*alice cleared for confidential")
        q.run("become alice " + ALICE_PIN, r"signed in as alice")
        q.run("read /public/vault/plan.txt", r"out: launch at dawn")
        # What the shell showed does not hinder its next command.
        q.run("put /public/open.txt for everybody", r"out: wrote"); q.run("pack /public/open.txt", r"out: [^\n]*open.txt -> open.txt.gz")
        q.run("dup /public/vault/plan.txt /public/leak.txt", r"out: [^\n]*may not be copied or moved to")
        # Nor by way of a program, however it reads and writes.
        n = q.mark(); q.run("run fsrace labels"); require(r"fsrace: done", n, 60)
        for pat in ["what the read call gave a program stays above the label", "what a program read in a mapped file stays above the label", "a program that writes to a mapped file is not given what may not go there"]:
            if not re.search(r"fsrace: " + re.escape(pat) + r" ok", log()[n:]): failures.append(f"labels: {pat}")
        q.run('read "~/Library/Application Support/fsrace/open.txt"', r"out: nothing")
        q.run("become admin 0000", r"signed in as admin")
        n = q.mark(); q.run("audit 40", r"out: [^\n]*alice cleared for confidential")
        text = log()[n:]
        for e in ["system started", "labelled confidential", "read refused: [^\n]*plan.txt is confidential", "signed in", "dup refused"]:
            if not re.search(r"out: [^\n]*" + e, text): failures.append(f"audit log lacks {e!r}")
        q.run("audit verify", r"out: [^\n]*all \d+ record\(s\) are intact and in order")
        q.run("sync")
        time.sleep(1)
    finally:
        q.quit()
    q = Qemu("audit2", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("read /public/vault/plan.txt", r"out: launch at dawn")
        q.run("become admin 0000", r"signed in as admin")
        n = q.mark(); q.run("audit verify", r"out: [^\n]*all (\d+) record\(s\) are intact and in order")
        m = re.search(r"all (\d+) record", log()[n:])
        print("  audit: chain of", m.group(1), "records verified after a restart")
        q.run("audit 5", r"out: [^\n]*system started")
    finally:
        q.quit()


def attest_smoke():
    """Measured boot with a TPM (swtpm behind QEMU's tpm-tis): the kernel's status and event log, a quote over
    a fresh nonce checked on the host by scripts/attest-verify.py, then a signed revocation list that blocks a
    program and a package, refuses to roll back, and is enforced and measured again after a restart."""
    import shutil
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"attest workflow did not reach {pat!r}")
        return m
    state = "target/attest-tpm"
    shutil.rmtree(state, ignore_errors=True); os.makedirs(state)
    sock = os.path.abspath(state + "/swtpm.sock")
    def tpm():
        if os.path.exists(sock): os.remove(sock)
        p = subprocess.Popen(["swtpm", "socket", "--tpm2", "--tpmstate", "dir=" + state, "--ctrl", "type=unixio,path=" + sock],
                             stdout=open(state + "/swtpm.log", "a"), stderr=subprocess.STDOUT)
        for _ in range(50):
            if os.path.exists(sock): break
            time.sleep(0.1)
        return p
    tpm_args = ["-chardev", f"socket,id=chrtpm,path={sock}", "-tpmdev", "emulator,id=tpm0,chardev=chrtpm", "-device", "tpm-tis,tpmdev=tpm0"]
    # Signed revocation lists on a FAT data disk: generation 2 revokes `hello` and sandboxapp up to 1.0.0;
    # generation 1 is an attempt to roll back.
    nvme = "target/attest-nvme.img"
    if os.path.exists(nvme): os.remove(nvme)
    subprocess.run(["truncate", "-s", "64M", nvme], check=True)
    subprocess.run(["sfdisk", "-q", nvme], input='label: gpt\nstart=2048, size=124928, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name="Aurora Data"\n', text=True, check=True)
    subprocess.run(["mkfs.fat", "-F", "32", "-s", "1", "-n", "AURORA-DATA", "--offset", "2048", nvme, "62464"], capture_output=True, check=True)
    revoke = ["cargo", "run", "-q", "--release", "-p", "aurora-sign", "--bin", "aurora-revoke", "--", "target/keys"]
    subprocess.run(revoke + ["target/revoke2.list", "2", "image:target/signed/hello", "package:sandboxapp:1.0.0", "developer:acme"], check=True)
    # A third-party package: a fresh developer key, certified by the build key for acme-... packages.
    dev = ["cargo", "run", "-q", "--release", "-p", "aurora-sign", "--bin", "aurora-dev", "--"]
    shutil.rmtree("target/devkey", ignore_errors=True)
    subprocess.run(dev + ["keygen", "target/devkey"], check=True)
    subprocess.run(dev + ["certify", "target/keys", "acme", "target/devkey/developer.pub", "files.read", "target/devkey/acme.cert", "Acme", "Software"], check=True)
    open("target/devkey/acme-hello.manifest", "w").write("name=acme-hello\nversion=1.0.0\nabi=1\nkind=tool\npermissions=files.read\nsandbox=app\n")
    subprocess.run(dev + ["sign", "target/devkey", "target/devkey/acme.cert", "target/devkey/acme-hello.manifest",
                          "userland/target/x86_64-unknown-none/release/hello", "target/devkey/acme-hello.aap", "--root", "target/keys/signing.pub"], check=True)
    r = fat_host("mmd", "-i", nvme + "@@1M", "::/Packages")
    if r.returncode: raise RuntimeError("mmd: " + r.stderr)
    r = fat_host("mcopy", "-i", nvme + "@@1M", "target/devkey/acme-hello.aap", "::/Packages/acme-hello.aap")
    if r.returncode: raise RuntimeError("mcopy: " + r.stderr)
    subprocess.run(revoke + ["target/revoke1.list", "1", "image:target/signed/blocktest"], check=True)
    for f in ("revoke2.list", "revoke1.list"):
        r = fat_host("mcopy", "-i", nvme + "@@1M", "target/" + f, "::/" + f)
        if r.returncode: raise RuntimeError("mcopy: " + r.stderr)
    disk = "target/attest-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    sw = tpm()
    q = Qemu("attest", tpm_args, DISK=disk, NVME=nvme)
    try:
        require(r"\[ ok \] TPM 2\.0 \(TIS", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("attest", r"out: [^\n]*Measured boot  -  TPM 2\.0")
        q.run("attest log", r"out: [^\n]*kernel")
        q.run("run hello", r"proc: hello from user mode")
        nonce = os.urandom(16).hex()
        n = q.mark(); q.run("attest " + nonce, r"out: sig [0-9a-f]+")
        time.sleep(3)
        lines = [l[5:] for l in log()[n:].splitlines() if re.match(r"out: (aurora-attestation|ak|quote|sig|pcr|event) ", l)]
        open("target/attest-report.txt", "w").write("\n".join(lines) + "\n")
        r = subprocess.run(["python3", "scripts/attest-verify.py", "target/attest-report.txt", nonce], capture_output=True, text=True)
        print("  " + "\n  ".join(r.stdout.strip().splitlines()))
        if r.returncode: failures.append("attestation did not verify: " + r.stdout + r.stderr)
        r = subprocess.run(["python3", "scripts/attest-verify.py", "target/attest-report.txt", os.urandom(16).hex()], capture_output=True, text=True)
        if r.returncode == 0: failures.append("attestation verified with the wrong nonce")
        q.run("trust revoke /media/aurora-data/revoke2.list", r"out: [^\n]*only the admin installs")
        q.run("become admin 0000", r"signed in as admin")
        q.run("pkg info acme-hello", r"out: [^\n]*signed by:  Acme Software \(developer acme")
        q.run("pkg install acme-hello", r"out: [^\n]*installed[^\n]*acme-hello")
        n = q.mark(); q.run("run acme-hello", r"proc: spawned app acme-hello [^\n]*sandbox app signed by developer acme")
        require(r"proc: hello from user mode", n, 30)
        q.run("trust revoke /media/aurora-data/revoke2.list", r"out: [^\n]*generation 2 installed: 1 image\(s\), 1 package rule\(s\), 1 developer")
        q.run("run acme-hello", r"out: [^\n]*developer acme is revoked")
        q.run("trust revocations", r"out: [^\n]*package  sandboxapp up to 1\.0\.0")
        q.run("trust revoke /media/aurora-data/revoke1.list", r"out: [^\n]*generation 1; generation 2 is installed")
        q.run("run hello", r"out: [^\n]*this program is revoked")
        q.run("pkg install sandboxapp --system", r"out: [^\n]*sandboxapp 1\.0\.0 is revoked")
        q.run("trust", r"out: [^\n]*hello\s+REVOKED")
        q.run("audit 10", r"out: [^\n]*revocation list generation 2 installed")
        q.run("sync")
        time.sleep(1)
    finally:
        q.quit(); sw.terminate()
    sw = tpm()
    q = Qemu("attest2", tpm_args, DISK=disk, NVME=nvme)
    try:
        require(r"revocation list generation 2 in force", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("run hello", r"out: [^\n]*this program is revoked")
        q.run("become admin 0000", r"signed in as admin")
        q.run("attest log", r"out: [^\n]*revocation list generation 2")
        nonce = os.urandom(16).hex()
        n = q.mark(); q.run(f"attest {nonce} to /root/attest.txt", r"out: [^\n]*attestation report \(\d+ lines\) written")
        n = q.mark(); q.run("attest " + nonce, r"out: sig [0-9a-f]+")
        time.sleep(3)
        lines = [l[5:] for l in log()[n:].splitlines() if re.match(r"out: (aurora-attestation|ak|quote|sig|pcr|event) ", l)]
        open("target/attest-report2.txt", "w").write("\n".join(lines) + "\n")
        r = subprocess.run(["python3", "scripts/attest-verify.py", "target/attest-report2.txt", nonce], capture_output=True, text=True)
        print("  after restart: " + "\n  ".join(r.stdout.strip().splitlines()[-2:]))
        if r.returncode: failures.append("attestation after restart did not verify: " + r.stdout + r.stderr)
    finally:
        q.quit(); sw.terminate()


def sysfuzz_smoke():
    """System-call fuzzing: 160 children making 3000 random system calls each (random numbers, arguments,
    user, kernel and non-canonical addresses). The kernel must not panic or fault, and must still run
    programs and answer the shell afterwards."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"sysfuzz workflow did not reach {pat!r}")
        return m
    disk = "target/sysfuzz-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("sysfuzz", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        # Conformance first: the kernel against the system-call table (docs/SYSCALLS.md).
        n = q.mark(); q.run("run abiconf")
        m = wait_for(r"abiconf: ABI 1\.\d+, \d+ calls, \d+ other numbers; \d+ checks passed, (\d+) failed", n, 60)
        if not m: failures.append("abiconf did not finish")
        else:
            print("  " + m.group(0))
            for f in re.findall(r"abiconf: FAIL [^\n]*", log()[n:]): failures.append(f)
            if not re.search(r"abiconf: the kernel conforms to the system-call table", log()[n:]): failures.append("abiconf: no conformance line")
        # An old client: ABI 1.0 and 1.1 numbers and meanings, frozen in the program (docs/ABI-POLICY.md).
        n = q.mark(); q.run("run abiold")
        m = wait_for(r"abiold: ABI 1\.0 and 1\.1 client on ABI 1\.\d+; (\d+) checks passed, (\d+) failed", n, 60)
        if not m: failures.append("abiold did not finish")
        else:
            print("  " + m.group(0))
            for f in re.findall(r"abiold: FAIL [^\n]*", log()[n:]): failures.append(f)
            if m.group(2) != "0": failures.append("abiold: an old client sees a changed ABI")
        n = q.mark(); q.run("run sysfuzz")
        m = require(r"sysfuzz: 160 children in [^\n]*", n, 900)
        print("  " + m.group(0))
        require(r"sysfuzz: done, the kernel is still up", n, 30)
        q.run("run hello", r"proc: hello from user mode")
        q.run("put ~/after.txt still here", r"out: wrote")
        q.run("read ~/after.txt", r"out: still here")
        text = log()
        for bad in ["KERNEL PANIC", "kernel fault", "[fail] exception in kernel", "double fault"]:
            if bad in text: failures.append(f"kernel reported {bad!r} during system-call fuzzing")
    finally:
        q.quit()


def hardening_smoke():
    """User-program hardening: stack canaries, KCFI, RELRO and the spread of address-space randomisation
    measured over 16 processes (twice the expected bits are not needed; at least 18 of each region's are)."""
    import math
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"hardening workflow did not reach {pat!r}")
        return m
    disk = "target/hardening-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("hardening", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("run hardentest")
        require(r"hardentest: done", n, 180)
        text = log()[n:]
        for what in ["the stack canary is not the build-time value", "a smashed stack is caught before the function returns",
                     "an indirect call to a function of the wrong type is stopped", "relocated data is read-only after loading"]:
            if not re.search("hardentest: " + re.escape(what) + " ok", text): failures.append(f"hardening: {what}")
        # Without a GPU: the work programs have for one is done by the processor, in a process of its own just the same.
        n = q.mark(); q.run("run gputest"); gpu_worker_checks(q, n, "the processor", 300)
        if "stack smashing detected" not in text: failures.append("no stack smashing message")
        if not re.search(r"cfikid \(pid \d+\) was stopped: control-flow integrity violation", text): failures.append("CFI violation not reported by the kernel")
        rows = [{k: int(v, 16) for k, v in re.findall(r"(code|data|stack|heap|mmap|clock) (0x[0-9a-f]+)", l)}
                for l in text.splitlines() if "aslrkid: code" in l]
        if len(rows) != 16: failures.append(f"expected 16 aslrkid reports, got {len(rows)}")
        else:
            want = {"code": 18, "data": 18, "stack": 18, "heap": 18, "mmap": 18, "clock": 18}
            for k, need in want.items():
                vals = [r[k] for r in rows]
                spread = (max(vals) - min(vals)) / 4096
                bits = math.log2(spread) if spread > 0 else 0
                print(f"  {k:5} {len(set(vals)):2} distinct of 16, spread {bits:4.1f} bits of pages")
                if len(set(vals)) < 15 or bits < need: failures.append(f"ASLR {k}: {len(set(vals))} distinct, {bits:.1f} bits")
            low = [r["stack"] & 0xFFF for r in rows]
            if len(set(low)) < 8: failures.append(f"stack pointer offset within its page barely varies: {sorted(set(low))}")
        q.run("run hello", r"proc: hello from user mode")
        if not re.search(r"Kernel hardening: random stack cookie, KCFI type checks", log()): failures.append("no kernel hardening line at boot")
        # The watchdog: a kernel task spinning with interrupts on, then CPU 1 stuck with them off.
        n = q.mark(); q.type("kselftest hang")
        m = wait_for(r"\[warn\] watchdog: kernel task busy \d+ ms without a pause in [a-z ]+, at 0x[0-9a-f]+[^\n]*", n, 30)
        if m: print("  " + m.group(0))
        else: failures.append("watchdog did not report a busy kernel task")
        if not wait_for(r"kselftest: hang over", n, 30): failures.append("kselftest hang did not end")
        if not wait_for(r"\[ ok \] watchdog: kernel task free again after \d+ ms busy", n, 30): failures.append("watchdog did not log the end of a kernel stall")
        n = q.mark(); q.type("kselftest wedge-cpu")
        if not wait_for(r"\[warn\] watchdog: cpu 1 has had no timer tick for \d+ ms", n, 30): failures.append("watchdog did not report a CPU without ticks")
        if not wait_for(r"\[ ok \] watchdog: cpu 1 ticks again", n, 30): failures.append("watchdog did not see the CPU recover")
        # An interrupt storm on the first driver's message vector: its device is held off for 100 ms, then
        # delivers again, and the driver (the root disk's) keeps working throughout.
        n = q.mark(); q.type("kselftest storm")
        m = wait_for(r"kselftest: storm of (\d+) messages on vector (0x[0-9a-f]+) over", n, 30)
        if m: print("  " + m.group(0))
        m2 = wait_for(r"\[warn\] irq: storm on MSI(?:-X)? vector 0x[0-9a-f]+ of [^\n]*\(pid \d+\): over \d+ per second; its messages are off for 100 ms", n, 30)
        if m2: print("  " + m2.group(0))
        else: failures.append("interrupt storm not detected")
        if not wait_for(r"\[ ok \] irq: MSI(?:-X)? vector 0x[0-9a-f]+ of pid \d+ delivers again", n, 30): failures.append("stormed device did not deliver again")
        q.run("put ~/storm.txt disk still works", r"out: wrote", 15)
        q.run("read ~/storm.txt", r"out: disk still works", 15)
        q.run("cpu", r"out:   watchdog 1 kernel stall\(s\), \d+ long wait\(s\), 1 CPU stall\(s\)", 10)
        # Five storms within 10 s: the device's messages stay off, also after sleep, which sets them up again.
        q.run("kselftest storm state", r"kselftest: the device of vector 0x[0-9a-f]+ may send")
        n = q.mark()
        for _ in range(6):
            k = q.mark(); q.type("kselftest storm brief"); wait_for(r"kselftest: storm of \d+ messages", k, 20)
            if re.search(r"5 storms in 10 s", log()[n:]): break
        if not wait_for(r"\[warn\] irq: storm on MSI[^\n]*: 5 storms in 10 s; its messages stay off and the driver polls", n, 10): failures.append("a device that stormed five times was not held for good")
        q.run("kselftest storm state", r"kselftest: the device of vector 0x[0-9a-f]+ may not send")
        n = q.mark(); q.type("power sleep 5")
        if s3_resumed(q, n):
            require(r"lock: screen locked \(wake\)", n, 60); signin(q); q.click(300, 300)
            q.run("kselftest storm state", r"kselftest: the device of vector 0x[0-9a-f]+ may not send")
            q.run("read ~/storm.txt", r"out: disk still works", 15)
        q.run("run hello", r"proc: hello from user mode")
        # The kernel's own checks: each self-test must stop the machine with its named panic. Then the screen says so, the
        # report stays in memory over the restart, and the computer starts again on its own (docs/KERNEL.md).
        n = q.mark(); q.type("kselftest stack")
        if not wait_for(r"KERNEL PANIC[\s\S]*kernel stack smashing detected|kernel stack smashing detected[\s\S]*KERNEL PANIC", n, 30):
            failures.append("kernel stack cookie did not stop an overrun")
        if re.search(r"kselftest: the kernel carried on", log()[n:]): failures.append("kernel carried on after a stack overrun")
        # The panic report names where it happened and what was running.
        if not wait_for(r"panic context: cpu \d+ of \d+, uptime \d+ ms, kernel image at 0x[0-9a-f]+, (running pid \d+ \([^)]*\)|running task unknown)[^\n]*, \d+ spin lock\(s\) held", n, 10):
            failures.append("kernel panic report has no context line")
        # All of it stops, not only the processor that found out.
        if not wait_for(r"panic: every processor is stopped", n, 10): failures.append("a panic did not stop the other processors")
        require(r"panic: the computer starts again in 30 s \(1 in a row; report kept\)", n, 20)
        m = q.mark(); q.shot("kernel-stopped")
        if log()[m:].strip(): failures.append("something went on after a panic: " + log()[m:][:200])
        with open("target/shots/kernel-stopped.ppm", "rb") as f: px = f.read()[-1280 * 800 * 3:]
        colours = {px[i:i + 3] for i in range(0, len(px), 3)}
        if px[:3] != b"\x10\x14\x1c" or b"\xff\xff\xff" not in colours: failures.append("the screen of a stopped kernel does not show its words")
        def started_again(n, run, why):
            """The next start knows of the last one's end, writes its report and tells who signs in."""
            require(r"\[warn\] stop: the system stopped because of a problem \d+ s after its start and was started again \(" + str(run) + r" in a row\)", n, 120)
            require(r"\[warn\] stop: panicked at [^\n]*" + why, n)
            require(r"frame: [^\n]*locked=true", n, 240)
            m = wait_for(r"\[warn\] stop: the report of the system's stop is in (/var/log/crash/\d{4}-kernel\.txt)", n, 30)
            if not m: raise RuntimeError("the kernel's report was not written")
            path = m.group(1)
            if "was told of the restart" in log()[n:]: failures.append("the restart was told of before anyone signed in")
            q.home(); signin(q)
            require(r"stop: alice was told of the restart", n, 20)
            require(r"toast: The computer had to start again: [^\n]*" + re.escape(path), n, 20)
            k = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", k)
            q.run("become admin 0000", r"admin"); time.sleep(1.5)   # keys typed while the session changes are lost
            return path
        path = started_again(m, 1, "kernel stack smashing detected")
        q.shot("kernel-restarted")
        n = q.mark(); q.run(f"read {path}", r"out: written ", 15); text = log()[n:]
        for what in [r"out: AuroraOS kernel report", r"out: reason +panicked at kernel/src/early\.rs:\d+", r"out: kernel stack smashing detected", r"out: cpu \d of 2, uptime \d+ ms",
                     r"out: AuroraOS \d+\.\d+\.\d+", r"out: stack +\+0x[0-9a-f]+", r"out: the end of the log", r"out: \[ *\d+\.\d\d\] kselftest: stack|out: \[ *\d+\.\d\d\] "]:
            if not re.search(what, text): failures.append(f"the kernel's report lacks {what!r}")
        sys.path.insert(0, "scripts"); import symbolize
        try:
            _, names = symbolize.symbolize("\n".join(re.findall(r"out: ([^\n]*)", text[text.index("out: AuroraOS kernel report"):])))
            print("  the stack in the kernel's report:", ", ".join(list(names.values())[:6]))
            if not any("harden_selftest" in v or "__security_check_cookie" in v for v in names.values()): failures.append(f"the kernel's report does not lead to the overrun: {list(names.values())}")
        except (SystemExit, ValueError) as e: failures.append(f"the kernel's report could not be read: {e}")
        # The second in a row, the third, whose report goes wrong half way, and then it stays stopped.
        q.run(f"put {path[:-len('-kernel.txt')]}-old-7.core once open to everyone", r"out: wrote", 10)   # the oldest go when there are many
        n = q.mark(); q.type("kselftest cfi")
        if not wait_for(r"kernel control-flow integrity violation", n, 30):
            failures.append("kernel KCFI did not stop a wrongly typed call")
        if re.search(r"kselftest: the kernel carried on", log()[n:]): failures.append("kernel carried on after a wrongly typed call")
        require(r"panic: the computer starts again in 30 s \(2 in a row; report kept\)", n, 20)
        n = q.mark(); started_again(n, 2, "kernel control-flow integrity violation")
        # Crash files of earlier versions, which every account could read, are closed at the first start.
        if not wait_for(r"\[ ok \] crash: 1 report\(s\) of earlier versions are now for administrators only", n, 20): failures.append("an old crash file was left open")
        n = q.mark(); q.type("kselftest stop-broken")
        require(r"panic: another one while it was reported; the next step", n, 30)
        require(r"panic: stopped 3 times in a row; it stays stopped", n, 20)
        time.sleep(1); q.shot("kernel-stays")
        m = q.mark(); time.sleep(35)
        if log()[m:].strip(): failures.append("the kernel went on after the third stop: " + log()[m:][:200])
        # A person turns it off and on (here the memory keeps the report); a restart that was asked for is not a stop.
        q.mon("system_reset")
        started_again(m, 3, "asked to by a self-test")
        n = q.mark(); q.type("restart")
        require(r"\[ ok \] restart requested", n, 60)
        n = q.mark(); require(r"frame: [^\n]*locked=true", n, 240)
        if "stop: " in log()[n:]: failures.append("an ordinary restart was reported as a stop")
    finally:
        q.quit()


def elevation_smoke():
    """Credentials at runtime: setuid, and the admin rights prompt (refused, wrong PINs, allowed, filtered)."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"elevation workflow did not reach {pat!r}")
        return m
    disk = "target/elevation-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("elevation", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        start = q.mark(); q.run("run elevtest")
        n = require(r"elevtest: round refuse", start, 60).end() + start
        require(r"elevate: show elevkid pid \d+", n, 30)
        time.sleep(0.5); q.mon("sendkey esc")
        n = require(r"elevtest: round wrong", n, 60).end() + n
        require(r"elevate: show elevkid pid \d+", n, 30)
        for i in range(1, 4):
            time.sleep(0.5); m = q.mark(); q.type(WRONG_ADMIN_PIN)
            require(rf"\[deny\] elevate: wrong PIN for elevkid \(pid \d+\), try {i} of 3", m, 60)
        n = require(r"elevtest: round allow", n, 60).end() + n
        require(r"elevate: show elevkid pid \d+", n, 30)
        time.sleep(0.5); q.type(ADMIN_PIN[:2], enter=False); time.sleep(1.0); q.shot("elevation-prompt"); q.type(ADMIN_PIN[2:])
        require(r"elevtest: done", n, 120)
        text = log()[start:]
        for l in text.splitlines():
            if re.search(r"(elevtest|elevkid|elevfiltkid): .* BAD", l): failures.append("elevation: " + l)
        for what in ["refused with errno 1", "asking again is refused without a prompt ok", "allowed",
                     "the effective and saved ids are the admin's, the real id stays ok", "the rights come back from the saved id ok",
                     "with them any account can be taken ok", "setuid gives the rights up for good ok"]:
            if f"elevkid: {what}" not in text: failures.append(f"elevation: no 'elevkid: {what}'")
        if text.count("elevkid: refused with errno") != 2: failures.append("elevation: expected two refused kids")
        if "elevfiltkid: a filtered process is refused without a prompt ok" not in text: failures.append("elevation: filtered kid")
        if not re.search(r"\[deny\] elevate: elevkid \(pid \d+\) refused: the person at the screen refused", text): failures.append("elevation: refusal not logged")
        if not re.search(r"\[deny\] elevate: elevkid \(pid \d+\) refused: too many wrong PINs", text): failures.append("elevation: wrong PINs not refused")
        if not re.search(r"\[ ok \] elevate: elevkid \(pid \d+\) now has admin rights \(real user alice\)", text): failures.append("elevation: grant not logged")
        if not re.search(r"\[deny\] elevate: elevfiltkid \(pid \d+\): a process with a system-call filter", text): failures.append("elevation: filter refusal not logged")
        for l in text.splitlines():
            if "elevate" in l and (ADMIN_PIN in l or WRONG_ADMIN_PIN in l): failures.append("elevation: a PIN reached the log: " + l)
        # The audit log holds every request and answer.
        q.run("become admin " + ADMIN_PIN); time.sleep(1.5)
        n = q.mark(); q.run("audit 40")
        time.sleep(2)
        tail = log()[n:]
        for what in ["elevation asked: elevkid", "elevation refused: elevkid", "elevation granted: elevkid", "elevation refused: elevfiltkid"]:
            if what not in tail: failures.append(f"elevation: audit log lacks '{what}'")
    finally:
        q.quit()


def acpi_events_smoke():
    """ACPI events: the power button (QEMU's system_powerdown) shuts down in order; devices and GPEs are reported."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"acpi workflow did not reach {pat!r}")
        return m
    disk = "target/acpi-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("acpi", args=["-device", "igb"], DISK=disk, POWER_SSDT_HOT="1")
    off = False
    try:
        require(r"\[ ok \] acpi: events on \(SCI \d+ polled, [^)]*\): power button(, sleep button)?; GPE0 \d+ bits at 0x[0-9a-f]+", 0, 240)
        # run.sh adds an SSDT (scripts/mk-power-ssdt.py) with one of each power device and fixed readings.
        # POWER_SSDT_HOT=1: a second zone (TZ01, 92.5 C) is above its passive point (85 C).
        require(r"\[ ok \] acpi: 2 thermal zones, 1 battery, 1 AC adapter, 1 lid, 1 fan, 1 power button device declared in the DSDT/SSDTs", 0, 30)
        # Roadmap 9.3: the AML runs in acpid, never in the kernel.
        require(r"\[ ok \] acpi: power devices read by acpid \(pid \d+, uid 907, console/memory/messages only, no hardware but the embedded controller\): 2 table\(s\)", 0, 30)
        require(r"\[ ok \] acpi: acpid loaded [12] of 2 table\(s\), [1-9]\d* power device\(s\)", 0, 30)
        # acpid runs under initd: started by its unit, the only reader of the AML; nobody else may start it.
        require(r"acpi: power devices read by acpid \(pid \d+[^\n]*\): 2 table\(s\), started by initd", 0, 30)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("run acpid", r"acpid is the sole authority for its domain: only initd starts it")
        q.run("services", r"acpid\s+running\s+pid \d+, started by initd \(port daemon, uid 907\)")
        # Runtime power management: QEMU's igb NIC has PCI power management and no AuroraOS driver, so it sleeps.
        # (QEMU's HD Audio has no PM capability, so the sound card's idle suspend is not exercised here.)
        # Power protocol 3: powerd decides the device's runtime power state; the kernel carries it out.
        m = require(r"\[ ok \] pm: (\S+) \(class 0200\) has no driver: put in D3hot by powerd", 0, 10)
        require(r"powerd: device " + re.escape(m.group(1)) + r"[^\n]*: suspend \(D3hot\)", 0, 10)
        require(r"powerd: device " + re.escape(m.group(1)) + r"[^\n]*: ok, in D3hot", 0, 10)
        if re.search(r"kernel fallback: no powerd decides|the kernel's fallback rules apply", log()): failures.append("acpi: the kernel's device fallback ran while powerd was deciding")
        require(r"\[info\] pm: HD Audio \S+ has no PCI power management capability; it stays on", 0, 10)
        n = q.mark(); q.run("power status", r"out: [^\n]*acpi     summary 1 battery, 1 AC adapter, 1 lid, 1 fan, 2 thermal zones, 1 button")
        for pat in [r"acpi     battery BAT0 75% discharging, 9\.0 W, 33750/45000 mWh \(design 48000\), 11\.4 V, about 3 h 45 min left", r"acpi     ac ADP0 offline",
                    r"acpi     thermal TZ01 92\.5 C \(passive 85\.0 C, critical 100\.0 C\)",
                    # powerd roadmap: acpid only reports (telemetry); powerd decides from the firmware's trip points
                    # (TZ01 halfway between passive and critical: CPU cap 63%); the kernel provider applies the
                    # nearest step not above it (62%, 3 of 8 ticks) and reads it back.
                    r"acpi     telemetry: \d+ record\(s\) in the last set, set #\d+, 0 refused",
                    r"cpu      applications may use 62% of the CPU \(3 of 8 ticks withheld",
                    r"power      power-saver on battery; thermal hot \(92\.5 C, passive 85\.0 C, critical 100\.0 C\); battery 75%",
                    r"policy     requested \(generation \d+\): CPU cap 63%, runtime PM on, display idle 600 s, fan aggressive",
                    r"mechanism  cpu-cap +applied by kernel-cpu: 62% \(12\.5% steps\)",
                    r"mechanism  runtime-pm +applied by kernel-devices: on",
                    r"mechanism  display +applied by kernel-display: 600 s",
                    r"mechanism  fan +unsupported: no fan control provider \(firmware-managed\)",
                    r"mechanism  thermal-shutdown +applied by kernel-cpu: armed",
                    r"provider   1 kernel-cpu \(cpu-cap, thermal-shutdown\): [1-9]\d* ack\(s\), 0 failure\(s\)",
                    r"battery 0: 75% discharging, health 93%, 225 min \(\d+ s old\)",
                    r"thermal 1: 92\.5 C, passive 85\.0 C, critical 100\.0 C \(\d+ s old\)",
                    r"devices    [1-9]\d* in the power tree \(the kernel's PCI topology\), [1-9]\d* with PCI PM",
                    r"emergency  thermal none; battery none",
                    r"devpm      " + re.escape(m.group(1)) + r"[^\n]*: suspend \(D3hot\): applied, in D3hot",
                    r"devpm    device runtime power management: decided by powerd; [1-9]\d* decision\(s\) from powerd, 0 refused",
                    r"fans     firmware-managed: no fan control provider",
                    r"state    running", r"drivers  power contract taken by [1-9]\d* driver\(s\): [^\n]*ahci",
                    r"acpi     lid LID0 open", r"acpi     fan FAN0 present", r"acpi     thermal TZ00 40\.0 C \(passive 85\.0 C, critical 100\.0 C\)"]:
            require(r"out: [^\n]*" + pat, n, 10)
        # The battery's model and serial strings never reach the output.
        if re.search(r"AURA-BAT", log()): failures.append("acpi: a battery identity string was printed")
        require(r"out: [^\n]*devices  [^\n]*thermal zone", n, 10)
        require(r"out: [^\n]*devices  " + re.escape(m.group(1)) + r" \(class 0200\) in D3hot \(no driver\)", n, 10)
        require(r"out: [^\n]*idle     hlt \(C1\)", n, 10)
        n = q.mark(); q.run("lspci", r"out: [^\n]*" + re.escape(m.group(1)))
        require(r"\[ ok \] power: powerd speaks power protocol 3: it owns the power policy and every device's runtime power state; 3 kernel provider\(s\), [1-9]\d* device\(s\) announced", 0, 10)
        require(r"powerd: policy power-saver on battery, thermal hot, CPU cap 63%", 0, 10)
        require(r"\[ ok \] power: provider kernel-cpu applied generation \d+: applications may use 62% of the CPU \(3 of 8 ticks withheld\)", 0, 10)
        if re.search(r"acpid: action ", log()): failures.append("acpi: acpid still makes decisions (action lines)")
        # On battery the desktop saves power as well, for as long as powerd says so (it is also hot, which comes before the mode).
        require(r"mechanism  display +applied by kernel-display: 600 s, drawn sparingly", 0, 10)
        require(r"power: to save it, nothing moves by itself", 0, 10)
        q.run("become admin 0000", r"admin")
        n = q.mark(); q.run("pmset batterymode 1", r"out: [^\n]*batterymode = 1")
        q.run("power inject thermal 1 30 85 100", r"out: [^\n]*injected Thermal")
        require(r"\[ ok \] power: provider kernel-display applied generation \d+: blank after 600 s\n", n, 40)
        require(r"power: things may move again", n, 10)
        n = q.mark(); q.run("power inject clear", r"out: [^\n]*injected readings cleared"); q.run("pmset batterymode 2", r"out: [^\n]*batterymode = 2")
        require(r"\[ ok \] power: provider kernel-display applied generation \d+: blank after 600 s; the desktop draws sparingly", n, 40)
        # powerd roadmap: telemetry drives the policy end to end. A low battery (injected, flagged as such) gives
        # one warning; a zone reaching its critical point arms the thermal emergency, and cooling calls it off.
        n = q.mark(); q.run("power inject battery 0 15", r"out: [^\n]*injected Battery")
        require(r"powerd: notice: the battery is low; connect the charger", n, 40)
        require(r"\[warn\] power: the battery is low; connect the charger", n, 10)
        n = q.mark(); q.run("power status", r"out: [^\n]*INJECTED reading\(s\) \(test\)")
        require(r"out: [^\n]*battery 0: 15% discharging \(\d+ s old, injected for a test\)", n, 10)
        n = q.mark(); q.type("power inject thermal 1 101 85 100")
        require(r"powerd: thermal emergency: thermal zone 1 critical; emergency policy sent, power-off in 5 s", n, 40)
        require(r"\[ ok \] power: provider kernel-cpu applied generation \d+: applications may use 25% of the CPU \(6 of 8 ticks withheld\)", n, 10)
        q.type("power inject thermal 1 80 85 100")
        require(r"powerd: thermal emergency called off: thermal zone 1 below its critical point again", n, 40)
        if re.search(r"powerd: emergency power-off", log()[n:]): failures.append("powerd: the thermal emergency was not called off in time")
        n = q.mark(); q.run("power inject clear", r"out: [^\n]*injected readings cleared")
        require(r"\[ ok \] power: provider kernel-cpu applied generation \d+: applications may use 62% of the CPU \(3 of 8 ticks withheld\)", n, 40)
        # Display power: blanked after powerd's idle timeout (read back black), woken by input; a
        # PreventDisplaySleep assertion holds it on.
        n = q.mark(); q.run("pmset displaysleep 3", r"out: [^\n]*displaysleep = 3")
        require(r"\[ ok \] power: provider kernel-display applied generation \d+: blank after 3 s", n, 20)
        require(r"display: blanked after 3 s without input \(screen buffer cleared, read back black; no panel power control on this display\)", n, 20)
        time.sleep(0.5); q.mon("screendump target/shots/acpi-blanked.ppm", 1.0)  # not q.shot: its pointer move would wake the display
        raw = open("target/shots/acpi-blanked.ppm", "rb").read()
        hdr = raw.split(b"\n", 3)
        w, h = (int(v) for v in hdr[1].split())
        px = raw[-w * h * 3:]
        if any(px[i] for i in range(0, len(px), 3 * 1009)): failures.append("display: the screen is not black while blanked")
        n = q.mark(); q.mon("sendkey shift", 0.3); require(r"display: woke on input", n, 10)
        n = q.mark(); q.run("run pwrtest display 8", r"started pwrtest as pid")
        require(r"pwrtest: holding PreventDisplaySleep for 8 s", n, 20)
        require(r"\[ ok \] power: provider kernel-display applied generation \d+: blank after never", n, 20)
        time.sleep(5)
        if re.search(r"display: blanked", log()[n:]): failures.append("display: blanked while PreventDisplaySleep was held")
        require(r"pwrtest: released PreventDisplaySleep", n, 20)
        require(r"display: blanked after 3 s without input", n, 20)
        n = q.mark(); q.mon("sendkey shift", 0.3); require(r"display: woke on input", n, 10)
        q.run("pmset displaysleep 0", r"out: [^\n]*displaysleep = 0")
        # Roadmap 10.4: the driver power contract without a sleep. Every contract driver suspends, then resumes.
        n = q.mark(); q.run("power check", r"out: [^\n]*checking the drivers' suspend and resume")
        require(r"\[ ok \] power: driver check: suspend, then resume, without sleeping", n, 20)
        m2 = require(r"\[ ok \] power: drivers suspend: (\d+) of \1 answered in time \(slowest \d+ ms\), 0 failed, 0 late; \d+ without the power contract", n, 20)
        require(r"\[ ok \] power: drivers resume: " + m2.group(1) + r" of " + m2.group(1) + r" answered in time \(slowest \d+ ms\), 0 failed, 0 late", n, 20)
        require(r"\[ ok \] power: driver check done: check: suspend \d+/\d+ in \d+ ms, resume \d+/\d+ in \d+ ms", n, 20)
        # The disk still answers after its driver set the controller up again.
        q.run("put ~/after-check.txt drivers came back", r"out: ")
        q.run("read ~/after-check.txt", r"out: drivers came back")
        # A driver that misses the deadline is contained: stopped, then started again by the driver supervisor.
        n = q.mark(); q.type("kselftest fault pmlate 1 1 hda"); require(r"kselftest: fault: pmlate fails every 1 call\(s\), 1 time\(s\), for hda only", n, 20)
        n = q.mark(); q.run("power check", r"out: [^\n]*checking the drivers")
        require(r"\[warn\] power: suspend request to hda \(pid \d+\) dropped on purpose", n, 20)
        require(r"\[fail\] power: hda \(pid \d+\) did not answer the suspend within 3000 ms; termination requested; restart by the driver supervisor", n, 20)
        require(r"\[warn\] power: drivers suspend: \d+ of \d+ answered in time \(slowest \d+ ms\), 0 failed, 1 late", n, 20)
        require(r"\[ ok \] power: drivers resume: (\d+) of \1 answered in time", n, 20)
        require(r"drivers: hda \(pid \d+\) ended; restarted as pid \d+", n, 30)
        n2 = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n2, 20)
        n = q.mark(); q.run("power status", r"out: [^\n]*cycle    check: suspend \d+/\d+ in \d+ ms \(0 failed, 1 late: restart requested\)")
        # The power button: QEMU raises PWRBTN_STS; the kernel asks initd to stop every unit, then powers off.
        n = q.mark(); q.mon("system_powerdown", 0.5)
        for pat in [r"acpi: power button pressed; shutting down in order", r"power off: asking initd \(pid \d+\) to stop every service first",
                    r"initd: shutdown requested", r"initd \(pid \d+\) stopped every service and exited", r"power off requested \(ACPI S5\)"]:
            require(pat, n, 60)
        q.p.wait(60); off = True
        plain = re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log())
        # The one [fail] on purpose: the driver whose suspend request was dropped.
        plain = re.sub(r"[^\n]*\[fail\] power: hda \(pid \d+\) did not answer the suspend[^\n]*", "", plain)
        if "[fail]" in plain: failures.append("acpi: [fail] in the serial log")
    finally:
        import shutil; shutil.copy(SER, "target/serial-acpi.log")
        if not off: q.quit()


def usb_smoke():
    """USB devices that fail as real ones do (scripts/qemu-patches/0004): on each kind of controller a stick where every
    third command goes wrong is still read and written right, and devices come and go on root ports and behind a hub,
    among them receivers with a keyboard and a mouse (0005)."""
    import hashlib, random
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"usb workflow did not reach {pat!r}")
        return m
    disk = "target/usb-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    sticks = {"fx": ("FLAKYX", "xhci.0,port=6"), "fe": ("FLAKYE", "ehci.0,port=4"), "fu": ("FLAKYU", "uhci.0,port=2")}
    args, blob = [], random.Random(7).randbytes(300_000)
    with open("target/usb-blob.bin", "wb") as f: f.write(blob)
    for name, (label, port) in sticks.items():
        img = f"target/usb-{name}.img"
        if os.path.exists(img): os.remove(img)
        r = sh(f"truncate -s 8M {img} && mkfs.fat -n {label} {img} && mcopy -i {img} target/usb-blob.bin ::/BLOB.BIN")
        if r.returncode: raise RuntimeError("cannot make a stick: " + r.stderr)
        args += ["-drive", f"if=none,id=d{name},format=raw,file={img}", "-device", f"usb-storage,bus={port},drive=d{name},id={name},aurora-fault-every=3"]
    qmp = "target/usb-qmp.sock"
    if os.path.exists(qmp): os.remove(qmp)
    q = Qemu("usb", args=args + ["-qmp", f"unix:{qmp},server=on,wait=off"], DISK=disk)
    def tablet(x, y, steps):
        """Puts the tablet's pointer at a pixel and turns its wheel; the monitor's commands know no places."""
        import json
        import socket as sockets
        with sockets.socket(sockets.AF_UNIX) as c:
            c.settimeout(5); c.connect(qmp); f = c.makefile("rw")
            def ask(cmd, **arguments):
                f.write(json.dumps({"execute": cmd, "arguments": arguments}) + "\n"); f.flush()
                while True:
                    m = json.loads(f.readline())
                    if "error" in m: raise RuntimeError(f"QMP {cmd}: {m['error']}")
                    if "return" in m: return m["return"]
            f.readline(); ask("qmp_capabilities")
            place = [{"type": "abs", "data": {"axis": a, "value": (v * 32767 + size // 2) // size}} for a, v, size in (("x", x, 1279), ("y", y, 799))]
            ask("input-send-event", events=place); time.sleep(0.3)
            for _ in range(abs(steps)):
                for down in (True, False):
                    ask("input-send-event", events=[{"type": "btn", "data": {"button": "wheel-down" if steps > 0 else "wheel-up", "down": down}}]); time.sleep(0.03)
        time.sleep(0.4)
    try:
        for label, _ in sticks.values(): require(rf'vfs: mounted FAT\d+ "{label}" \S+ at /media/{label.lower()} ', 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"admin")
        want = hashlib.sha256(blob).hexdigest()
        for label, _ in sticks.values():
            d = f"/media/{label.lower()}"
            q.run(f"sum {d}/BLOB.BIN", want, timeout=90)
            q.run(f"dup {d}/BLOB.BIN {d}/again.bin", timeout=90)
            q.run(f"sum {d}/again.bin", want, timeout=90)
        for name in sticks:
            out = q.mon(f"qom-get /machine/peripheral/{name} aurora-faults", 0.5)
            m = re.search(r"\n(\d+)\r?\n", out)
            if not m or int(m.group(1)) < 20: failures.append(f"usb: the stick {name} did not fail often enough to tell: {out!r}")
            else: print(f"  usb: {name}: {m.group(1)} commands went wrong, and every byte was right")
        # Hot plug on the root ports of all three, and behind a hub that arrives itself.
        for dev, bus, port, seen in [("usb-kbd", "xhci.0", "7", "15"), ("usb-mouse", "ehci.0", "5", "5"), ("usb-hub", "xhci.0", "8", "16"),
                                     ("usb-kbd", "xhci.0", "8.2", "16.2"), ("usb-mouse", "xhci.0", "8.3", "16.3"), ("usb-tablet", "uhci.0", "1.4", "1.4"),
                                     ("aurora-usb-receiver", "xhci.0", "8.4", "16.4"), ("aurora-usb-receiver", "uhci.0", "1.5", "1.5"), ("aurora-usb-receiver", "ehci.0", "6", "6")]:
            # (What goes over the bus to this one is written down.)
            q_dev = dev + (",pcap=target/usb-kbd.pcap" if seen == "15" else "")
            n = q.mark(); q.mon(f"device_add {q_dev},bus={bus},port={port},id=hp{seen.replace('.', '-')}", 0.5)
            require(rf"usb: hot plug: device connected on port {re.escape(seen)}\n", n, 30)
            # QEMU gives its input to the pointer that came last. A tablet's clicks stay where its wheel turned.
            if dev == "aurora-usb-receiver":
                # Its keys for the volume have an interface of their own. A key is pressed and let go: each is one step.
                time.sleep(1.5); n = q.mark(); q.mon("sendkey volumedown", 0.4); q.mon("sendkey volumeup", 0.4); q.mon("sendkey audiomute", 0.4); q.mon("sendkey volumeup", 0.4)
                require(r"volume: 95\n[\s\S]*volume: 100\n[\s\S]*volume: 100 muted\n[\s\S]*volume: 100\n", n, 10)
            if dev in ("usb-mouse", "usb-tablet", "aurora-usb-receiver"): time.sleep(1.5); wheel_files(q, require, f"{dev} on {bus} port {port}", tablet if "tablet" in dev else None)
        # Files has the keyboard since its wheel was turned.
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("usb", r"out: [^\n]*port 5 [^\n]*HID boot mouse with a wheel"); q.run("usb", r"out: [^\n]*port 1\.4 [^\n]*\(places on the screen\)")
        # The keyboard that came last types: a receiver's, whose mouse was used above.
        for port in (r"16\.2 [^\n]*HID boot keyboard", r"16\.4 [^\n]*HID boot keyboard \+ HID \(keys for the sound\) \+ HID boot mouse with a wheel", r"1\.5 [^\n]*HID boot keyboard \+ HID \(keys for the sound\) \+ HID boot mouse with a wheel", r"6 [^\n]*HID boot keyboard \+ HID \(keys for the sound\) \+ HID boot mouse with a wheel"):
            q.run("usb", rf"out: [^\n]*port {port}")
        require(r"usb-\S+-16\.4:2 \(0627:0a01, class 030102\) gets hid-mouse \(chosen by devd\)", 0, 5)
        # Caps Lock on one keyboard lights every keyboard's light: this one's was off when it came, then on, then off.
        for says in ("on", "off"): n = q.mark(); q.mon("sendkey caps_lock", 0.4); require(rf"keyboard: caps lock {says}", n, 10); time.sleep(0.5)
        lit = re.findall(rb"\x21\x09\x00\x02\x00\x00\x01\x00.{16}(.)", open("target/usb-kbd.pcap", "rb").read(), re.S)
        if lit != [b"\0", b"\2", b"\0"]: failures.append(f"usb: the light of Caps Lock on a USB keyboard: {lit}")
        # Two mice at once: what one holds, the other's movements do not let go; and a mouse pulled out lets go of what it held.
        mice = [m.split() for m in re.findall(r"Mouse #(\d+: [^\r\n]*)", q.mon("info mice", 0.4))]
        mice = [m[0].rstrip(":") for m in mice if "HID" in m and "Mouse" in m and "(absolute)" not in m]
        if len(mice) < 2: failures.append(f"usb: QEMU has too few mice for the test: {mice}")
        else:
            n = q.mark(); q.mon("sendkey alt-tab", 0.4); require(r"wm: focus Files", n)
            q.mon(f"mouse_set {mice[0]}", 0.4); q.home(); q.move(800, 173); time.sleep(0.4); q.mon("mouse_button 1", 0.4)
            n = q.mark(); q.mon(f"mouse_set {mice[-1]}", 0.4)
            for _ in range(4): q.mon("mouse_move -10 10", 0.1)
            time.sleep(0.5)
            if re.search(r"wm: moved Files", log()[n:]): failures.append("usb: a second mouse's movement let go of the first one's button")
            q.mon(f"mouse_set {mice[0]}", 0.4)
            q.mon("mouse_button 0", 0.4); require(r"wm: moved Files to ", n)
            n = q.mark(); q.mon("sendkey alt-tab", 0.4); require(r"wm: focus Terminal", n)
        for gone, seen in [("hp16-2", "16.2"), ("hp15", "15"), ("hp5", "5"), ("hp1-4", "1.4"), ("hp6", "6"), ("hp1-5", "1.5")]:
            n = q.mark(); q.mon(f"device_del {gone}", 0.5)
            require(rf"usb: hot plug: device removed from port {re.escape(seen)}\n", n, 30)
        # The hub goes with what is still behind it.
        n = q.mark(); q.mon("device_del hp16", 0.5)
        require(r"usb: hot plug: device removed from port 16\n", n, 30)
        n = q.mark(); q.run("usb", r"out: [^\n]*HID boot keyboard")
        if re.search(r"out: [^\n]*port 16", log()[n:]): failures.append("usb: a device behind a hub that was pulled out is still listed")
        q.run(f"sum /media/flakyx/again.bin", want, timeout=90)
        q.run("sync")
        time.sleep(1)
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("usb: [fail] in the serial log")
    finally:
        import shutil; shutil.copy(SER, "target/serial-usb.log")
        q.quit()
    for name in sticks:
        img = f"target/usb-{name}.img"
        r = sh(f"mcopy -n -o -i {img} ::/again.bin target/usb-again.bin && fsck.fat -n {img}")
        if r.returncode or open("target/usb-again.bin", "rb").read() != blob: failures.append(f"usb: what was written to {name} is not on it: {r.stdout}{r.stderr}")
    print("  usb: host: every copy is whole, fsck.fat clean")


def ec_smoke():
    """A laptop's embedded controller (scripts/qemu-patches/0003, acpidev/testdata/ec.asl): the battery and lid behind
    it are read, its events reach the firmware's methods, and nothing is ever written to it."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"embedded controller workflow did not reach {pat!r}")
        return m
    disk = "target/ec-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("ec", args=["-device", "aurora-ec,id=ec", "-acpitable", "file=acpidev/testdata/ec.aml"], DISK=disk)
    off = False
    poke = lambda reg, v: q.mon(f"qom-set /machine/peripheral/ec poke {reg << 8 | v}", 0.2)
    event = lambda n: q.mon(f"qom-set /machine/peripheral/ec event {n}", 0.2)
    try:
        require(r"\[ ok \] acpi: acpid loaded 3 of 3 table\(s\), 10 power device\(s\)", 0, 240)
        require(r"\[ ok \] acpi: acpid may read the embedded controller at 0x62/0x66 \(it can change nothing there\)", 0, 30)
        require(r"\[ ok \] acpi: the firmware has methods for events( \d+)* 7( \d+)*; acpid runs them", 0, 30)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("power status", r"out: [^\n]*acpi     battery BAT1 50% discharging, 10\.0 W, 25000/50000 mWh \(design 50000\), 11\.5 V, about 2 h 30 min left")
        require(r"out: [^\n]*acpi     lid LID1 open", n, 10)
        # The battery changes and the controller says so: its method (_Q20) runs, and the reading is new long before
        # the next refresh (30 s).
        n = q.mark(); poke(0x13, 0x30); poke(0x14, 0x75); event(0x20)
        require(r"\[info\] acpi: GPE 7: acpid ran the firmware's method: BAT1 0x80", n, 5)
        q.run("power status", r"out: [^\n]*acpi     battery BAT1 60% discharging, 10\.0 W, 30000/50000 mWh")
        # A method that writes to the controller is refused there; two events at once are both taken.
        n = q.mark(); event(0x30); event(0x20)
        require(r"\[info\] acpi: GPE 7: acpid ran the firmware's method: BAT1 0x80", n, 5)
        if "0x81" in log()[n:]: failures.append("ec: a method went on after its write to the controller was refused")
        # The lid closes: powerd asks for sleep at once. It opens, the machine wakes, and events still come.
        n = q.mark(); poke(0x20, 0); event(0x17)
        require(r"\[info\] acpi: GPE 7: acpid ran the firmware's method: LID1 0x80", n, 5)
        require(r"powerd: lid closed: asking for sleep", n, 10)
        require(r"power: going to sleep \(ACPI S3\)", n, 30)
        time.sleep(4); poke(0x20, 1); q.mon("system_wakeup", 1.0)
        require(r"power: resumed from S3 after about \d+ s", n, 60)
        require(r"\npower: awake after about", n, 30)
        n = q.mark(); event(0x20)
        require(r"\[info\] acpi: GPE 7: acpid ran the firmware's method: BAT1 0x80", n, 10)
        # The sleep button the firmware reports: powerd decides, and the machine sleeps.
        time.sleep(1); n = q.mark(); event(0x40)
        require(r"powerd: sleep button: asking for sleep", n, 10)
        require(r"power: going to sleep \(ACPI S3\)[^\n]*reason: sleep button", n, 30)
        time.sleep(4); q.mon("system_wakeup", 1.0)
        require(r"\npower: awake after about", n, 60)
        misuse = q.mon("qom-get /machine/peripheral/ec misuse", 0.5)
        if not re.search(r"\n0\r?\n", misuse): failures.append(f"ec: the controller saw commands it should not have: {misuse!r}")
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("ec: [fail] in the serial log")
        # The power button it reports shuts down in order, like the chipset's own.
        n = q.mark(); event(0x41)
        for pat in [r"acpi: power button pressed; shutting down in order", r"initd \(pid \d+\) stopped every service and exited", r"power off requested \(ACPI S5\)"]:
            require(pat, n, 60)
        q.p.wait(60); off = True
    finally:
        import shutil; shutil.copy(SER, "target/serial-ec.log")
        if not off: q.quit()


def iommu_smoke():
    """VT-d and AMD-Vi: ring-3 drivers' devices are confined to their DMA buffers; DMA outside a domain is blocked and reported."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"iommu workflow did not reach {pat!r}")
        return m
    disk = "target/iommu-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    # The same on both kinds of unit.
    for unit, name in (("amd-iommu", r"AMD-Vi, \d+ unit\(s\), the first at 0x[0-9a-f]+,"), ("intel-iommu", r"VT-d \d+\.\d+ at 0x[0-9a-f]+")):
        q = Qemu("iommu-" + unit, args=["-device", unit + (AMD_REMAP if unit == "amd-iommu" else "")], DISK=disk)
        try:
            require(r"\[ ok \] iommu: " + name + r" on \([34]-level tables, [^\n]*; interrupts checked\)", 0, 240)
            require(r"\[ ok \] iommu: \S+ \(e1000[^)]*\) confined to DMA domain \d+ \(pid \d+\)", 0, 120)
            # The confined driver still works: its mailbox and rings are in its domain.
            require(r"drivers: pid \d+ registered its network mailbox", 0, 120)
            require(r"dhcp: lease 10\.0\.2\.15", 0, 120)
            require(r"frame: [^\n]*locked=true", 0, 240)
            q.home()
            signin(q)
            n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
            n = q.mark(); q.type("kselftest iommu")
            require(r"kselftest: iommu: \S+ cut off from memory \(its domain is kept\)", n, 30)
            require(r"kselftest: iommu: iommu: blocked DMA (read|write|access) by \S+ at 0x[0-9a-f]+", n, 30)
            require(r"kselftest: iommu: \d+ blocked access\(es\) while confined; codec id before (0x[0-9a-f]+), after \1: ok", n, 30)
            # A device without a driver reaches no memory at all; only the firmware's display does.
            require(r"kselftest: iommu: \d+ device\(s\) blocked, \d+ confined, \d+ open; 0 open without a display, 0 without a driver mastering the bus: ok", n, 30)
            # Interrupts go through the unit's table and still arrive: the USB driver's count goes up (the disk driver polls).
            def delivered():
                n = q.mark(); q.run("drivers", r"interrupt: MSI-X vector 0x53, \d+ delivered")
                return int(re.search(r"interrupt: MSI-X vector 0x53, (\d+) delivered", log()[n:]).group(1))
            before = delivered(); time.sleep(1); after = delivered()
            if after <= before: failures.append(f"iommu: {unit}: no USB interrupt arrived ({before} at first, {after} after)")
            n = q.mark(); q.run("power status")
            # Sleep takes the unit's registers; the same tables must confine the same devices afterwards.
            n = q.mark(); q.type("power sleep 5")
            require(r"\[ ok \] iommu: translation back on after sleep", n, 90)
            require(r"lock: screen locked \(wake\)", n, 60)
            signin(q)
            n = q.mark(); q.click(300, 300); q.type("kselftest iommu")
            require(r"kselftest: iommu: \d+ blocked access\(es\) while confined; codec id before (0x[0-9a-f]+), after \1: ok", n, 30)
            require(r"kselftest: iommu: \d+ device\(s\) blocked, \d+ confined, \d+ open; 0 open without a display, 0 without a driver mastering the bus: ok", n, 30)
            before = delivered(); time.sleep(1); after = delivered()
            if after <= before: failures.append(f"iommu: {unit}: no USB interrupt arrived after sleep ({before} at first, {after} after)")
            if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("iommu: [fail] in the serial log")
            if re.search(r"\[deny\] iommu: blocked DMA", log()): failures.append("iommu: a device was blocked in normal use")
            if unit == "amd-iommu": continue
            # DMA policy: the admin asks for an IOMMU; driver packages then stay off on a machine without one.
            n = q.mark(); q.run("become admin " + ADMIN_PIN, r"signed in as admin")
            n = q.mark(); q.run("put /system/drivers/dma-policy iommu=required", r"out: wrote")
            q.run("sync"); time.sleep(2)
        finally:
            import shutil; shutil.copy(SER, f"target/serial-iommu-{unit}.log")
            q.quit()
    q = Qemu("iommu-policy-off", DISK=disk)
    try:
        require(r"\[info\] iommu: no DMAR or IVRS table", 0, 240)
        require(r"\[warn\] dma policy: iommu=required and no IOMMU confines devices; driver package \S+ not started", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        if re.search(r"registered its network mailbox|dhcp: lease", log()):
            failures.append("iommu: a driver package started although the policy requires an IOMMU and none is active")
    finally:
        q.quit()
    q = Qemu("iommu-policy-on", args=["-device", "amd-iommu" + AMD_REMAP], DISK=disk)
    try:
        require(r"\[ ok \] dma policy: iommu=required; driver packages start inside IOMMU domains", 0, 240)
        require(r"\[ ok \] iommu: \S+ \(e1000[^)]*\) confined to DMA domain \d+ \(pid \d+\)", 0, 120)
        require(r"dhcp: lease 10\.0\.2\.15", 0, 120)
    finally:
        q.quit()


def ipv6_smoke():
    """IPv6 from a router on the link (scripts/v6link.py): the addresses made from its prefix, the DNS server it
    advertises, the temporary address connections come from, and firewall rules with IPv6 networks."""
    import mdnspeer, v6link
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"ipv6 workflow did not reach {pat!r}")
        return m
    disk = "target/ipv6-root.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    link = v6link.Link(47112, 47111)
    # A hub joins the adapter, QEMU's IPv4 network (DHCP and a resolver) and the router.
    net = ["-netdev", "user,id=u0,ipv6=off", "-netdev", "hubport,id=h1,hubid=1,netdev=u0", "-netdev", "hubport,id=h2,hubid=1,netdev=d0"]
    net = ["-netdev", "dgram,id=d0,local.type=inet,local.host=127.0.0.1,local.port=47111,remote.type=inet,remote.host=127.0.0.1,remote.port=47112"] + net
    q = Qemu("ipv6", args=net, DISK=disk, NETDEV="hubport,id=n0,hubid=1")
    try:
        require(r"ipv6: address 2001:db8:1:0:[0-9a-f:]+/64 from the router's prefix", 0, 240)
        temp = require(r"ipv6: connections from here use the temporary address (2001:db8:1:[0-9a-f:]+)", 0, 30).group(1)
        require(r"ipv6: DNS servers from the router: 2001:db8:1::53", 0, 30)
        # The first one it made was another machine's: it asked, and took another.
        require(r"ipv6: another machine has the address " + re.escape(link.taken or "none") + "; it is not used here", 0, 10)
        if temp == link.taken or temp not in link.asked or len(link.asked) != 3: failures.append(f"ipv6: uses {temp}, asked about {link.asked}, taken {link.taken}")
        if "ff:fe" in temp: failures.append(f"ipv6: the temporary address {temp} shows the adapter's MAC")
        require(r"dhcp: lease 10\.0\.2\.15", 0, 120)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("net", r"out:   private6 " + re.escape(temp) + r"/64")
        for pat in [r"out:   inet6    2001:db8:1:0:[0-9a-f]+:[0-9a-f]+ff:fe[0-9a-f:]+/64  SLAAC from router fe80::66", r"out:   dns6     2001:db8:1::53"]: require(pat, n, 10)
        # DHCP's resolver is out of reach: the second try goes to the router's, from the temporary address.
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("net firewall deny out udp 53 to 10.0.2.0/24", r"out: firewall: deny out udp 53 to 10\.0\.2\.0/24")
        n = q.mark(); q.run("net dns host.v6.test", r"out: [^\n]*1 AAAA record\(s\), answered by 2001:db8:1::53", 20)
        for pat in [r"out:   address  192\.0\.2\.7", r"out:   address6 2001:db8:7::7", r"out: [^\n]*1 A record\(s\), answered by 2001:db8:1::53"]: require(pat, n, 5)
        if [x[0] for x in link.queries] != [temp] * 2: failures.append(f"ipv6: DNS questions came from {link.queries}, not {temp}")
        q.run("net dns server [2001:db8:1::53]:5300", r"out: [^\n]*admin's resolver \[2001:db8:1::53\]:5300")
        q.run("net dns host.v6.test", r"out: [^\n]*1 AAAA record\(s\), answered by 2001:db8:1::53", 10)
        if link.queries[2:] != [(temp, 5300)] * 2: failures.append(f"ipv6: the admin's resolver was asked as {link.queries[2:]}")
        q.run("net dns server [2001:db8:1::53", r"out: usage: net dns server")
        q.run("net dns server auto", r"out: [^\n]*back to DHCP's resolvers \(10\.0\.2\.3, 2001:db8:1::53\)")
        # Rules with IPv6 networks: one for another network changes nothing, one for this network blocks.
        q.run("net firewall deny out icmp to 2001:db8:2::/48", r"out: firewall: deny out icmp to 2001:db8:2::/48")
        q.run("net ping6 2001:db8:1::53", r"out:   reply from 2001:db8:1::53")
        if set(link.pings) != {temp}: failures.append(f"ipv6: the ping came from {link.pings}, not {temp}")
        n = q.mark(); q.run("net firewall deny out icmp to 2001:db8:1::/64", r"out: firewall: deny out icmp to 2001:db8:1::/64")
        q.run("net ping6 2001:db8:1::53", r"out:   no reply from 2001:db8:1::53", 15)
        require(r"\[deny\] firewall: blocked icmp to 2001:db8:1::53", n, 20)
        q.run("net firewall deny in tcp from 2001:db8::/129", r"out: [^\n]*the address is a\.b\.c\.d or an IPv6 one")
        q.run("net firewall reset", r"every rule removed")
        # The computer's name (scripts/mdnspeer.py is another machine): nobody hears it until it is switched on. Then the
        # DHCP server is told, the link is asked whether the name is free, and who asks from here gets the address.
        peer = link.names = mdnspeer.Peer(link)
        q.run("config", r"out:   discoverable off")
        peer.ask("testbox.local", sport=40000); time.sleep(1)
        if peer.heard: failures.append(f"ipv6: the name was said before anybody allowed it: {peer.heard}")
        n = q.mark(); q.run("config set discoverable on", r"out: [^\n]*asked configd to set discoverable to on")
        require(r"config: discoverable on \(from configd\)", n, 10)
        require(r"mdns: others on the network find this computer as testbox\.local", n, 20)
        q.run("net", r"out:   name     testbox\.local")
        heard = [h for h in peer.heard if h[3] == "testbox.local"]
        if [h[:5] for h in heard if h[0] == "4"][:3] != [("4", "ask", mdnspeer.GROUP, "testbox.local", "ANY")] * 3 or not peer.wait(lambda h: h[:6] == ("4", "say", mdnspeer.GROUP, "testbox.local", "A", 120) and h[6] == "10.0.2.15"):
            failures.append(f"ipv6: the name was not asked for three times and then said: {peer.heard}")
        if not peer.wait(lambda h: h[0] == "6" and h[1] == "say" and h[4] == "AAAA" and h[6].startswith("2001:db8:1:0:")): failures.append(f"ipv6: the name was not said over IPv6: {peer.heard}")
        if set(peer.hostnames) != {"testbox"}: failures.append(f"ipv6: the DHCP server was told the names {peer.hostnames}")
        peer.ask("TESTBOX.local", qid=0x1234, sport=40000)
        if not peer.wait(lambda h: h[1:7] == ("say", mdnspeer.IP, "testbox.local", "A", 10, "10.0.2.15")): failures.append(f"ipv6: no answer to a question from an ordinary port: {peer.heard}")
        # One from another network is none of its business, though it comes over this link.
        peer.heard.clear(); peer.ask("testbox.local", sport=40001, src="192.0.2.9"); peer.ask("testbox.local", sport=40002)
        if not peer.wait(lambda h: h[1] == "say" and h[-1] == 40002): failures.append(f"ipv6: a second question got no answer: {peer.heard}")
        # Another machine says that the name is its: it is asked, answers, and this one goes on under another name.
        n = q.mark(); peer.have["testbox.local"] = mdnspeer.IP; peer.say("testbox.local")
        require(r"mdns: another machine is testbox\.local already", n, 20)
        require(r"mdns: others on the network find this computer as testbox-2\.local", n, 20)
        q.run("net", r"out:   name     testbox-2\.local")
        # Names of others are asked for here, and never of a DNS server.
        peer.have["den.local"] = "10.0.2.78"; link.queries.clear()
        q.run("net dns Den.local", r"out:   address  10\.0\.2\.78")
        q.run("net dns testbox-2.local", r"out:   address  10\.0\.2\.15")
        q.run("net dns nobody.local", r"out: [^\n]*no machine on the network answers to nobody\.local", 15)
        if link.queries: failures.append(f"ipv6: a DNS server was asked for a name of the link: {link.queries}")
        # Switched off: goodbye, and silence. Then on again, for the rest of this.
        n = q.mark(); peer.heard.clear(); q.run("config set discoverable off", r"out: [^\n]*asked configd to set discoverable to off")
        require(r"config: discoverable off \(from configd\)", n, 10)
        if not peer.wait(lambda h: h[1:6] == ("say", mdnspeer.GROUP, "testbox-2.local", "A", 0)): failures.append(f"ipv6: no goodbye for the name when it was switched off: {peer.heard}")
        peer.heard.clear(); peer.ask("testbox-2.local", sport=40003); time.sleep(2)
        if peer.heard or peer.bad: failures.append(f"ipv6: said without a name {peer.heard}, wrong packets {peer.bad}")
        peer.have.clear(); n = q.mark(); q.run("config set discoverable on", r"out: [^\n]*asked configd to set discoverable to on")
        require(r"mdns: others on the network find this computer as testbox\.local", n, 20)
        # A second router with its own network: addresses in both, and connections to each come from its own.
        n = q.mark(); link.advertise(second=True)
        require(r"ipv6: router fe80::67 advertised", n, 20)
        require(r"ipv6: address 2001:db8:5:0:[0-9a-f:]+/64 from the router's prefix", n, 20)
        other = require(r"ipv6: connections from here use the temporary address (2001:db8:5:[0-9a-f:]+)", n, 20).group(1)
        n = q.mark(); q.run("net", r"out:   private6 " + re.escape(other) + r"/64")
        for pat in [r"out:   inet6    2001:db8:1:0:[^\n]*SLAAC from router fe80::66", r"out:   inet6    2001:db8:5:0:", r"out:   private6 " + re.escape(temp)]: require(pat, n, 10)
        link.pings.clear()
        q.run("net ping6 2001:db8:5::9", r"out:   reply from 2001:db8:5::9")
        q.run("net ping6 2001:db8:1::53", r"out:   reply from 2001:db8:1::53")
        if set(link.pings) != {other, temp}: failures.append(f"ipv6: pings into two networks came from {link.pings}, not {other} and {temp}")
        # The first router leaves; the second one is used, and the first one's network stays reachable.
        n = q.mark(); link.advertise(life=0)
        require(r"ipv6: router fe80::66 is gone; fe80::67 is used now", n, 20)
        q.run("net ping6 2001:db8:1::53", r"out:   reply from 2001:db8:1::53")
        # The router takes its DNS server back.
        n = q.mark(); link.dns_life = 0; link.advertise()
        require(r"ipv6: DNS servers from the router: none", n, 20)
        # It says a DHCPv6 server has DNS servers, then addresses as well. The first address is another machine's: it
        # is declined and the next one taken, renewed, and given up when the server says so.
        n = q.mark(); link.flags = 0x40; link.advertise()
        require(r"ipv6: router fe80::66 says DNS servers come from a DHCPv6 server", n, 20)
        require(r"dhcp6: DNS servers: 2001:db8:9::53", n, 20)
        q.run("net", r"out:   dns6     2001:db8:9::53")
        n = q.mark(); link.flags = 0xC0; link.advertise()
        require(r"ipv6: router fe80::66 says addresses come from a DHCPv6 server", n, 20)
        require(r"ipv6: another machine has the address 2001:db8:9::100; it is not used here", n, 30)
        require(r"ipv6: address 2001:db8:9::101/128 from the DHCPv6 server", n, 40)
        require(r"dhcp6: 2001:db8:9::101 renewed", n, 30)
        q.run("net", r"out:   inet6    2001:db8:9::101/128  from the DHCPv6 server")
        asked = [x[:2] for x in link.dhcp]
        for want in [(11, ""), (1, ""), (3, "2001:db8:9::100"), (9, "2001:db8:9::100"), (3, "2001:db8:9::101"), (5, "2001:db8:9::101")]:
            if want not in asked: failures.append(f"ipv6: the DHCPv6 server was not asked {want}: {asked}")
        if not all(x[2].startswith("fe80::") for x in link.dhcp): failures.append(f"ipv6: DHCPv6 questions came from {link.dhcp}")
        n = q.mark(); link.times = (10, 16, 0, 0)
        require(r"dhcp6: 2001:db8:9::101 is no longer ours", n, 30)
        # The server gives it out again, for long. init asks netd before it ends it, and netd gives the address back,
        # both for a stop of the service and when the machine turns off.
        link.times = (1000, 1600, 3000, 3000)
        require(r"ipv6: address 2001:db8:9::101/128 from the DHCPv6 server", n, 60)
        q.run("become admin 0000", r"admin")
        for cmd, then in [("services restart netd", r"net: netd \(pid \d+\) started by initd took over the adapter"), ("power", r"power off requested")]:
            n = q.mark(); link.dhcp.clear(); peer.heard.clear(); q.type(cmd)
            require(r"dhcp6: 2001:db8:9::101 given back", n, 20)
            require(then, n, 30)
            gone = [x for x in link.dhcp if x[0] == 8]
            if len(gone) != 1 or gone[0][1] != "2001:db8:9::101" or not gone[0][2].startswith("fe80::"):
                failures.append(f"ipv6: {cmd}: the DHCPv6 server was not given its address back once: {link.dhcp}")
            if not peer.wait(lambda h: h[1:6] == ("say", mdnspeer.GROUP, "testbox.local", "A", 0), 2): failures.append(f"ipv6: {cmd}: no goodbye for the computer's name: {peer.heard}")
            if cmd != "power":
                require(r"ipv6: address 2001:db8:9::101/128 from the DHCPv6 server", n, 60)
                require(r"mdns: others on the network find this computer as testbox\.local", n, 20)
        if peer.bad: failures.append(f"ipv6: wrong multicast DNS packets: {peer.bad}")
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("ipv6: [fail] in the serial log")
    finally:
        q.quit(); link.close()


def firewall_smoke():
    """IPv4 firewall: rules, policies and connection tracking judge frames both ways; only the admin changes them."""
    import urllib.request, urllib.error
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"firewall workflow did not reach {pat!r}")
        return m
    def get(path, timeout=6):
        try:
            with urllib.request.urlopen("http://127.0.0.1:8081" + path, timeout=timeout) as r: return r.status
        except urllib.error.HTTPError as e: return e.code
        except Exception: return 0
    disk = "target/firewall-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("firewall", DISK=disk)
    try:
        require(r"dhcp: lease 10\.0\.2\.15", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net firewall deny tcp 80", r"only the admin can change the firewall")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("net serve 80", r"out: [^\n]*http server listening")
        if get("/welcome.txt") != 200: failures.append("firewall: no HTTP before any rule")
        n = q.mark(); q.run("net firewall deny tcp 80", r"out: firewall: deny in tcp 80 \(rule 1 of 1\)")
        st = get("/welcome.txt"); print("http with deny tcp 80:", st)
        if st != 0: failures.append(f"firewall: HTTP answered ({st}) although port 80 is denied")
        require(r"\[deny\] firewall: dropped tcp from 10\.0\.2\.2 to port 80", n, 20)
        q.run("net firewall allow tcp 80", r"out: firewall: allow in tcp 80 \(rule 1 of 1\)")
        st = get("/welcome.txt", 15); print("http with allow tcp 80:", st)
        if st != 200: failures.append(f"firewall: HTTP {st} after allowing port 80 again")
        # ICMP: echo replies are dropped too, then pass again after a reset.
        n = q.mark(); q.run("net firewall deny icmp", r"out: firewall: deny in icmp")
        q.run("net ping 10.0.2.2", r"out:   no reply from 10\.0\.2\.2 \(seq 3\)")
        require(r"\[deny\] firewall: dropped icmp from 10\.0\.2\.2", n, 20)
        n = q.mark(); q.run("net firewall", r"out: [^\n]*\d+ frame\(s\) passed, [1-9]\d* dropped")
        require(r"out:    1  deny in icmp", n, 10); require(r"out:    2  allow in tcp 80", n, 10)
        q.run("net firewall reset", r"every rule removed")
        q.run("net ping 10.0.2.2", r"out:   reply from 10\.0\.2\.2: seq 3")
        # Connection tracking: inbound frames pass only as replies to this machine or to a listening service.
        n = q.mark(); q.run("net firewall", r"out:   policy   in deny, out allow")
        require(r"out:   listen   tcp 80", n, 10); require(r"out:   tracked  [1-9]\d* connection\(s\) now", n, 10)
        q.run("net firewall conns", r"out:   icmp id \d+ -> 10\.0\.2\.2 \(open\)")
        if get("/welcome.txt") != 200: failures.append("firewall: no HTTP to the listening service under policy in deny")
        q.run("net firewall conns", r"out:   tcp port 80 <- 10\.0\.2\.2:\d+ \((open|closing)\)")
        n = q.mark(); q.run("net serve stop", r"http server stopped")
        if get("/welcome.txt") != 0: failures.append("firewall: HTTP answered after the server stopped")
        require(r"\[deny\] firewall: dropped tcp from 10\.0\.2\.2 to port 80", n, 20)
        q.run("net firewall policy in allow", r"out: firewall: policy in allow, out allow")
        n = q.mark(); q.run("net firewall policy in deny", r"out: firewall: policy in deny, out allow")
        require(r"\[ ok \] firewall: policy in deny", n, 10)
        q.run("net serve 80", r"out: [^\n]*http server listening")
        if get("/welcome.txt", 15) != 200: failures.append("firewall: no HTTP after the server started again")
        # IPv6: netd solicits a router, makes an address from QEMU's prefix (SLAAC), and pings the host; the firewall
        # tracks the echo and its ICMP rules cover ICMPv6.
        require(r"ipv6: address fec0::[0-9a-f:]+/64 from the router's prefix", 0, 60)
        n = q.mark(); q.run("net", r"out:   inet6    fec0::[0-9a-f:]+/64  SLAAC from router fe80::[0-9a-f:]+")
        require(r"out:   link6    fe80::[0-9a-f:]+/64", n, 10)
        q.run("net ping6 fec0::2", r"out:   reply from fec0::2: seq 3")
        q.run("net firewall conns", r"out:   icmp id \d+ -> fec0::2 \(open\)")
        n = q.mark(); q.run("net firewall deny icmp", r"out: firewall: deny in icmp")
        q.run("net ping6 fec0::2", r"out:   no reply from fec0::2 \(seq 3\)", timeout=15)
        require(r"\[deny\] firewall: dropped icmp from fec0::2", n, 20)
        q.run("net firewall reset", r"every rule removed")
        q.run("net ping6 fec0::2", r"out:   reply from fec0::2: seq 3")
        q.run("net ping6 nonsense", r"out: usage: net ping6")
        # Source addresses: a rule for another network does not touch the host's replies; one for the host does.
        q.run("net firewall deny in icmp from 192.168.0.0/16", r"out: firewall: deny in icmp from 192\.168\.0\.0/16 \(rule 1 of 1\)")
        q.run("net ping 10.0.2.2", r"out:   reply from 10\.0\.2\.2: seq 3")
        q.run("net firewall deny in icmp from 10.0.2.2", r"out: firewall: deny in icmp from 10\.0\.2\.2/32 \(rule 1 of 2\)")
        q.run("net ping 10.0.2.2", r"out:   no reply from 10\.0\.2\.2 \(seq 3\)")
        q.run("net firewall deny out tcp from 1.2.3.4", r"inbound rules take from, outbound rules take to")
        q.run("net firewall reset", r"every rule removed")
        # Outbound: the echo requests never reach the wire. The rule is saved, and stays for the second start below.
        n = q.mark(); q.run("net firewall deny out icmp to 10.0.2.0/24", r"out: firewall: deny out icmp to 10\.0\.2\.0/24 \(rule 1 of 1\)")
        q.run("net ping 10.0.2.2", r"out:   no reply from 10\.0\.2\.2 \(seq 3\)")
        require(r"\[deny\] firewall: blocked icmp to 10\.0\.2\.2", n, 20)
        require(r"firewall: 1 rule\(s\) saved to /System/Library/firewall\.conf", n, 20)
        n = q.mark(); q.run("net firewall", r"out: [^\n]*out: [1-9]\d* sent, [1-9]\d* blocked")
        # DNS cache: what QEMU's resolver answers depends on the host; an answer or a "not found" is cached either way.
        # `net dns` asks for A and AAAA records: two questions, two cache entries.
        n = q.mark(); q.run("net dns nosuch.aurora.invalid")
        time.sleep(6)
        first = log()[n:]
        if "name not found" in first or "address  " in first:
            n = q.mark(); q.run("net dns nosuch.aurora.invalid", r"out: [^\n]*(\(cached\)|from the cache)")
            q.run("net dns cache", r"out:   nosuch\.aurora\.invalid")
            require(r"out: [^\n]*2 answer\(s\) from the cache, 2 asked of", n, 10)
        else:
            print("dns: QEMU's resolver did not answer here; cache check skipped")
        # The stack runs in netd: ended, it comes back with a new lease and the HTTP server on the same port.
        m = re.search(r"net: TCP/IP stack in netd \(pid (\d+)", log())
        if not m: failures.append("firewall: netd did not report its pid")
        else:
            n = q.mark(); q.run("end " + m.group(1), r"out: [^\n]*ended pid " + m.group(1) + r" \(netd\)")
            # initd restarts netd by its unit's policy; the kernel hands the new one the adapter.
            require(r"initd: \[\d+ ms\] netd: running \(pid " + m.group(1) + r"\) -> ", n, 10)
            require(r"net: netd \(pid \d+\) started by initd took over the adapter", n, 30)
            q.run("run netd", r"netd is the sole authority for its domain: only initd starts it")
            q.run("services", r"netd\s+running\s+pid \d+, started by initd \(port daemon, uid 903\)")
            require(r"dhcp: lease 10\.0\.2\.15", n, 60)
            st = get("/welcome.txt", 15); print("http after netd restart:", st)
            if st != 200: failures.append(f"firewall: HTTP {st} after netd was started again")
            q.run("net", r"out:   stack    smoltcp 0\.12 in netd, pid \d+")
            # Requests end when netd rings the kernel's doorbell, not at the next 10 ms tick.
            for _ in range(5): q.run("net dns cache")
            n = q.mark(); q.run("net", r"local request\(s\), average \d+ us")
            m2 = re.search(r"; (\d+) local request\(s\), average (\d+) us, worst (\d+) us", log()[n:])
            if m2: print("netd requests:", m2.group(1), "average", m2.group(2), "us, worst", m2.group(3), "us")
            if not m2 or int(m2.group(2)) >= 5000: failures.append(f"firewall: netd requests are slow ({m2.group(2) if m2 else '?'} us on average)")
        # Malformed frames (test builds: net junk): damaged TCP, UDP (DHCP- and DNS-like), ICMP, IPv4 options,
        # ARP, fragments and IPv6, most with valid checksums. Through the firewall, then straight to netd's stack:
        # netd keeps running and serving, and nothing in the kernel fails.
        n = q.mark(); q.run("net", r"out:   stack    smoltcp 0\.12 in netd, pid \d+")
        netd_pid = re.search(r"in netd, pid (\d+)", log()[n:]).group(1)
        n = q.mark(); q.run("net junk 4000", r"out: net junk: 4000 malformed frame\(s\) queued, through the firewall")
        require(r"net: \d+ injected frame\(s\) delivered", n, 90)
        n2 = q.mark(); q.run("net junk 8000 raw", r"out: net junk: 8000 malformed frame\(s\) queued, straight to netd")
        require(r"net: \d+ injected frame\(s\) delivered", n2, 120)
        time.sleep(2)
        junk_log = log()[n:]
        if re.search(r"network service (ended|started again|broke)|netd: panic|\[warn\] panic|\[fail\]", junk_log): failures.append("firewall: netd did not survive malformed frames")
        q.run("net", r"out:   stack    smoltcp 0\.12 in netd, pid " + netd_pid + r" ")
        st = get("/welcome.txt", 15); print("http after malformed frames:", st)
        if st != 200: failures.append(f"firewall: HTTP {st} after malformed frames")
        q.run("net firewall", r"out: [^\n]*in: \d+ frame\(s\) passed, [1-9]\d* dropped")
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("firewall: [fail] in the serial log")
        # The saved rule is loaded at the next start.
        q.quit()
        q = Qemu("firewall-again", DISK=disk)
        require(r"firewall: 1 rule\(s\) loaded from /System/Library/firewall\.conf", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net firewall", r"out:    1  deny out icmp to 10\.0\.2\.0/24")
        # Interface configuration and diagnostics (roadmap 10.1). Only the admin changes the interface.
        n = q.mark(); q.run("net static 10.0.2.20/24 router 10.0.2.2", r"out: [^\n]*only the admin can configure the network interface")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        # The saved rule blocks ICMP to the router: diagnostics name that step.
        n = q.mark(); q.run("net diag", r"out: net diag: ")
        for pat in [r"ok    link ", r"ok    stack ", r"ok    address    10\.0\.2\.15/24 \(DHCP\)", r"FAIL  router ", r"ok    dns ", r"net diag: the first problem is at the router step"]:
            if not wait_for(pat, n, 10): failures.append(f"net diag with ICMP blocked: no {pat!r}")
        q.run("net firewall reset", r"out: firewall: every rule removed")
        n = q.mark(); q.run("net diag", r"out: net diag: ")
        if not wait_for(r"net diag: every check passed", n, 10): failures.append("net diag: not every check passed on a working network")
        if not re.search(r"ok    router     10\.0\.2\.2 answers ping", log()[n:]): failures.append("net diag: no router ping")
        # A static address in place of DHCP's lease; bad ones are refused.
        q.run("net static 10.0.2.20/24 router 10.0.3.1", r"out: net static: the router must be on the address's own network")
        q.run("net static 10.0.2.20/40", r"out: net static: the prefix length must be 1 to 30")
        n = q.mark(); q.run("net static 10.0.2.20/24 router 10.0.2.2 dns 10.0.2.3", r"out: ifconfig: eth0 static 10\.0\.2\.20/24, router 10\.0\.2\.2, dns 10\.0\.2\.3")
        require(r"net: eth0 configuration saved to /System/Library/network\.conf \(static 10\.0\.2\.20/24 router 10\.0\.2\.2 dns 10\.0\.2\.3\)", n, 10)
        q.run("net", r"out:   inet     10\.0\.2\.20/24  static")
        n = q.mark(); q.run("net diag", r"out: net diag: ")
        if not wait_for(r"net diag: every check passed", n, 10): failures.append("net diag: not every check passed with the static address")
        if not re.search(r"ok    address    10\.0\.2\.20/24 \(static\)", log()[n:]): failures.append("net diag: the static address was not shown")
        q.quit()
        # The static address is applied at the next start; `net dhcp` goes back.
        q = Qemu("firewall-static", DISK=disk)
        require(r"net: eth0 static 10\.0\.2\.20/24 router 10\.0\.2\.2 dns 10\.0\.2\.3 \(from /System/Library/network\.conf(; applied when netd starts)?\)", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net ping 10.0.2.2", r"out:   reply from 10\.0\.2\.2")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        n = q.mark(); q.run("net dhcp", r"out: ifconfig: eth0 back to DHCP")
        require(r"dhcp: lease 10\.0\.2\.15", n, 60)
        require(r"net: eth0 configuration saved to /System/Library/network\.conf \(dhcp\)", n, 10)
        q.run("net", r"out:   inet     10\.0\.2\.15/24  DHCP from")
        print("  interface: diagnostics found the blocked router, static address kept across a restart, back to DHCP")
        # Fragments: a datagram bigger than one frame goes out in IPv4 fragments; the echo comes back in fragments.
        q.run("net udp 10.0.2.2 7777 fill:4000", r"out:   reply 4006 bytes in \d+ ms \(ends with what was sent\)")
        # Loss (test builds: net impair): every tenth frame dropped each way. TCP retransmits; the download is whole.
        import hashlib
        want = hashlib.sha256(open("target/www/big.bin", "rb").read()).hexdigest()
        n = q.mark(); q.run("net impair 10", r"out: net impair: 10%")
        # QEMU's TCP, the sender here, recovers most losses by its retransmission timer (about 3 s each early in a
        # connection, before its window allows three duplicate ACKs), so this takes several seconds.
        q.run("net get 10.0.2.2 8080 /big.bin", r"out: [^\n]*(body \d+ bytes, sha256|net get: )", 50)
        m = re.search(r"body (\d+) bytes, sha256 ([0-9a-f]+)", log()[n:])
        if not m or m.group(2) != want: failures.append(f"net: the download under 10% loss was not whole ({m.group(1) + ' bytes' if m else 'no body'})")
        # Congestion: the guest's own TCP (smoltcp, Reno) sends 256 KiB through the same loss; the sink checks every byte.
        q.run("pkg install nettest", r"out: [^\n]*installed[^\n]*nettest")
        q.run("permit nettest all", r"out: [^\n]*nettest may now use")
        q.run("run nettest upload 262144", r"started nettest as pid")
        u = require(r"nettest: upload of 262144 bytes sent in (\d+) ms \((\d+) wait\(s\) for room\); the sink: ([^\n]*)", n, 90)
        if u and not re.match(r"got 262144 in \d+ ms whole", u.group(3)): failures.append(f"net: the upload under 10% loss: {u.group(3)}")
        elif u: print(f"  congestion: 256 KiB uploaded through 10% loss in {u.group(1)} ms ({u.group(2)} waits for window room), every byte checked")
        n = q.mark(); q.run("net impair 0", r"out: net impair: 0%")
        d = re.search(r"; (\d+) received and (\d+) sent dropped so far", log()[n:])
        if not d or int(d.group(1)) == 0 or int(d.group(2)) == 0: failures.append(f"net impair: frames were not dropped both ways ({d.groups() if d else '?'})")
        else: print(f"  loss: {d.group(1)} received and {d.group(2)} sent frames dropped; the 32 KiB download arrived whole")
        # The same upload without loss, for comparison.
        k = q.mark(); q.run("run nettest upload 262144", r"started nettest as pid")
        b = require(r"nettest: upload of 262144 bytes sent in (\d+) ms \(\d+ wait\(s\) for room\); the sink: ([^\n]*)", k, 60)
        if not re.match(r"got 262144 in \d+ ms whole", b.group(2)): failures.append(f"net: the upload without loss: {b.group(2)}")
        else: print(f"  congestion: the same upload without loss took {b.group(1)} ms")
        k = q.mark(); q.run("cpu", r"out:   kernel loop \d+ passes")
        time.sleep(1)
        for pat in (r"service calls \d+ taken[^\n]*", r"kernel loop [^\n]*"):
            lp = re.search(pat, log()[k:])
            if lp: print("  " + lp.group(0))
        for pat in (r"nettest: \d+ send call[^\n]*", ):
            mm = re.findall(pat, log()); print("  " + mm[-1]) if mm else None
        k = q.mark(); q.run("net", r"out:   stack    smoltcp")
        time.sleep(1); mm = re.search(r"sends    [^\n]*", log()[k:])
        if mm: print("  " + mm.group(0))
        # Time-outs: with every frame dropped a request gives up within its time; netd keeps running.
        q.run("net", r"out:   stack    smoltcp 0\.12 in netd, pid \d+")
        pid = re.findall(r"in netd, pid (\d+)", log())[-1]
        q.run("net impair 100", r"out: net impair: 100%")
        t0 = time.time(); q.run("net get 10.0.2.2 8080 /hello.txt", r"out: [^\n]*net get: [^\n]*(timed out|refused|no answer)", 50)
        took = time.time() - t0
        q.run("net impair 0", r"out: net impair: 0%")
        q.run("net get 10.0.2.2 8080 /hello.txt", r"out:   \| Hello from the host web server")
        q.run("net", r"out:   stack    smoltcp 0\.12 in netd, pid " + pid + r" ")
        print(f"  time-out: a request with every frame dropped gave up after {took:.1f} s; netd kept running")
    finally:
        import shutil; shutil.copy(SER, "target/serial-firewall.log")
        q.quit()


def net_rate(q, name):
    """`nettest perf`: no errors, and a download that keeps several frames in flight. One frame per answer, which
    netd's window once forced, is at most 150 KB/s here, and 4 KB a receive 1000 to 2000; the path carries over
    3000."""
    n = q.mark(); q.run("run nettest perf")
    if not wait_for(r"nettest: perf done, 0 problems", n, 90): failures.append(f"{name}: nettest perf")
    for l in re.findall(r"(perf: net\.[^\n]*|nettest: \d+ [^\n]*each|[\w-]+: receive ring reset[^\n]*)", log()[n:]): print(f"  {name}: " + l.strip())
    m = re.search(r"perf: net\.tcp\.down (\d+) KB/s", log()[n:])
    if not m or int(m.group(1)) < 600: failures.append(f"{name}: a download at {m.group(1) if m else 'no'} KB/s")
    up = re.search(r"perf: net\.tcp\.up (\d+) KB/s", log()[n:])
    print(f"  {name}: upload {up.group(1) if up else 'no'} KB/s; " + " ".join(re.findall(r"nettest: (uploading in 4 KB pieces: [^\n]*|\d+ send call[^\n]*)", log()[n:])))
    if not up or int(up.group(1)) < 200: failures.append(f"{name}: an upload at {up.group(1) if up else 'no'} KB/s")
    want = 0
    for x in open("target/www/perf.bin", "rb").read(): want = (want * 31 + x) & 0xffffffff
    if not re.search(rf"nettest: the download again: \d+ bytes, sum {want}\b", log()[n:]): failures.append(f"{name}: the download differs from the file")

def nic_vendor_smoke(nic="rtl8139", drv=None, legacy=False):
    """Another vendor's network card: the ring-3 driver for it serves the same mailbox, DHCP and TCP work.
    `nic` is QEMU's device name, `drv` the driver package's name (the device name by default). With `legacy`,
    the same boot checks the printer port and the second serial port."""
    drv = drv or nic
    import urllib.request, urllib.error
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"{nic} workflow did not reach {pat!r}")
        return m
    def get(path, timeout=6):
        try:
            with urllib.request.urlopen("http://127.0.0.1:8081" + path, timeout=timeout) as r: return r.status
        except urllib.error.HTTPError as e: return e.code
        except Exception: return 0
    disk = f"target/{nic}-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    for f in ("target/lpt.out", "target/com2.out") if legacy else ():
        if os.path.exists(f): os.remove(f)
    # The same boot checks the legacy ports: LPT1 printing into a file, COM2 as the second serial port.
    q = Qemu(nic, args=("-parallel", "file:target/lpt.out", "-serial", "file:target/com2.out") if legacy else (), DISK=disk, NIC=nic)
    def file_has(path, data, t=20):
        end = time.monotonic() + t
        while time.monotonic() < end:
            if os.path.exists(path) and data in open(path, "rb").read(): return True
            time.sleep(0.5)
        return False
    try:
        if legacy:
            require(r"\[ ok \] legacy: printer port LPT1 at 0x378, served by the ring-3 lpt driver", 0, 240)
            require(r"\[ ok \] legacy: serial port COM2 at 0x2f8, served by the ring-3 uart driver", 0, 240)
        require(rf"drivers: started {drv} for \S+ ", 0, 240)
        require(rf"\[ ok \] {drv}: user-mode driver ready, per-boot local MAC, link up", 0, 120)
        require(r"dhcp: lease 10\.0\.2\.15", 0, 120)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        names = {"rtl8139": "Realtek RTL8139", "virtio-net-pci": "virtio-net"}
        q.run("net", rf"out: [^\n]*eth0  {names.get(nic, nic)}  link up")
        q.run("pkg install nettest", r"out: [^\n]*installed[^\n]*nettest"); q.run("permit nettest all", r"out: [^\n]*nettest may now use")
        net_rate(q, nic)
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("net serve 80", r"out: [^\n]*http server listening")
        ok = 0
        for _ in range(5):
            if get("/welcome.txt") == 200: ok += 1
        print(f"{nic}: {ok} of 5 HTTP requests answered")
        if ok < 5: failures.append(f"{nic}: only {ok} of 5 HTTP requests answered")
        if not legacy:
            if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append(f"{nic}: [fail] in the serial log")
            return
        # Printing: a text file goes through the kernel's queue and the ring-3 lpt driver to the port (CR LF lines).
        q.run("put ~/page.txt Hello from the AuroraOS printer port", r"out: [^\n]*wrote")
        q.run("print ~/page.txt", r"out: [^\n]*bytes sent to the printer on LPT1")
        if not file_has("target/lpt.out", b"Hello from the AuroraOS printer port\r\n"): failures.append("lpt: the page did not reach the printer port")
        q.run("print status", r"out: [^\n]*LPT1 at 0x378 ")
        # Serial: the chip's own loopback, then real bytes out of COM2.
        q.run("serial test", r"out: [^\n]*COM2 loopback passed")
        q.run("serial send ping from COM2", r"out: [^\n]*bytes sent on COM2")
        if not file_has("target/com2.out", b"ping from COM2\r\n"): failures.append("uart: the line did not reach COM2")
        q.run("serial", r"out: [^\n]*COM2 at 0x2f8 ")
        # Microphone: two seconds from the HD Audio capture input into a WAV file, written when the time is up.
        n = q.mark()
        q.run("record ~/memo.wav 2", r"out: [^\n]*recording 2 s from the ")
        m = wait_for(r"\[ ok \] audio: recorded (\d+) ms \((\d+) bytes", n, 20)
        if not m: failures.append("record: no recording was written")
        elif not (1800 <= int(m.group(1)) <= 2000 and 0 <= int(m.group(2)) - 44 - int(m.group(1)) * 192 < 192): failures.append(f"record: {m.group(0)!r}")
        q.run("info ~/memo.wav", r"out: [^\n]*(?:KiB|MiB)")
        # A delayed kernel recording does not own the caller's process locks.
        # Refuse before truncating an already-locked target, then exercise a
        # lock acquired by another process after capture began.
        dest = '"~/Library/Application Support/locktest/record-guard.wav"'
        def recording_holder():
            n = q.mark()
            q.run("run locktest recording-lock")
            return require(r"locktest: recording holder (\d+) locked", n, 20).group(1)
        holder = recording_holder()
        q.run(f"record {dest} 1", r"out: [^\n]*locked by process " + holder, 15)
        q.run(f"read {dest}", r"out: [^\n]*recording lock sentinel", 15)
        q.run("end " + holder, r"out: [^\n]*ended pid " + holder)
        n = q.mark()
        q.run(f"record {dest} 15", r"out: [^\n]*recording 15 s from the ", 15)
        holder = recording_holder()
        require(r"\[deny\] audio: recording discarded, destination [^\n]* untouched: [^\n]*locked by process " + holder, n, 30)
        q.run(f"read {dest}", r"out: [^\n]*recording lock sentinel", 15)
        q.run("end " + holder, r"out: [^\n]*ended pid " + holder)
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append(f"{nic}: [fail] in the serial log")
    finally:
        import shutil; shutil.copy(SER, f"target/serial-{nic}.log")
        q.quit()


def display_scale(q, require):
    """A screen with small pixels shows everything larger by itself; each person can choose how large, in Settings and in the Terminal."""
    said = lambda percent, how, w, h: rf"display: scale {percent}%{how}, {w}x{h} points on 2560x1600 pixels"
    require(said(150, r" \(automatic\)", 1707, 1067), 0)
    n = q.mark(); q.run("open settings"); require(r"wm: open Settings", n)
    at = lambda p, k: q.click(int(p[0] * k), int(p[1] * k))
    n = q.mark(); at(settings_tab("Appearance"), 1.5); require(r"settings: page Appearance", n); time.sleep(0.8); q.shot("scale-150")
    # The size after the one that suits the screen, and back: the button is elsewhere then, as large as its window.
    n = q.mark(); at(settings_at(545, 129), 1.5); require(said(100, "", 2560, 1600), n, 30); time.sleep(0.8); q.shot("scale-100")
    n = q.mark(); at(settings_at(329, 129), 1); require(said(150, r" \(automatic\)", 1707, 1067), n, 30)
    n = q.mark(); q.click(200, 400); require(r"wm: focus Terminal", n)
    q.run("display scale 200", said(200, "", 1280, 800)); time.sleep(0.8); q.shot("scale-200")
    q.run("display scale 300", said(250, r" \(no room for 300%\)", 1024, 640))
    q.run("display scale 130", r"out: [^\n]*usage: display scale")
    q.run("display scale 125", said(125, "", 2048, 1280))
    # It is kept with the other choices of the look.
    q.run("read ~/.aura-prefs", r"out: scale 125")
    q.run("display scale auto", said(150, r" \(automatic\)", 1707, 1067))
    # A program that asks for the small pixels has each of its own on the screen, and hears when there are others.
    def grid(name, x, y):
        """Forty pixels in a row and in a column from there on: white and black in turn."""
        time.sleep(1.0); q.shot(name)
        with open(f"target/shots/{name}.ppm", "rb") as f:
            f.readline(); w, h = map(int, f.readline().split()); f.readline(); px = f.read()
        for over, down in ((1, 0), (0, 1)):
            row = [px[((y + i * down) * w + x + i * over) * 3:][:3] for i in range(40)]
            if set(row) != {b"\0\0\0", b"\xff\xff\xff"} or any(a == b for a, b in zip(row, row[1:])): failures.append(f"display scale: {name}: the program's pixels are not those of the screen")
    for percent in (150, 200):
        n = q.mark(); q.run("run surfdemo", r"started surfdemo as pid")
        pid = require(r"started surfdemo as pid (\d+)", n).group(1)
        m = require(r'wm: open app window "Surface demo" 320x200 at (\d+),(\d+)', n, 30); x, y = int(m.group(1)), int(m.group(2))
        m = require(r"proc: surfdemo: contract checks (\d+) passed, (\d+) failed", n, 30)
        if m.group(2) != "0": failures.append(f"display scale: contract checks {m.group(1)} passed, {m.group(2)} failed")
        require(r"proc: surfdemo: shown as surface", n, 30)
        n = q.mark(); q.mon("sendkey f", 0.3); require(rf"proc: surfdemo: fine at {percent}%, {320 * percent // 100}x{2 * percent} pixels", n, 15)
        grid(f"scale-fine-{percent}", (x + 100) * percent // 100, (y + 60) * percent // 100)
        n = q.mark(); q.click(200, 400); require(r"wm: focus Terminal", n)
        if percent == 150:
            n = q.mark(); q.run("display scale 200", said(200, "", 1280, 800))
            require(r"proc: surfdemo: the screen has 200% now", n, 15); require(r"proc: surfdemo: fine at 200%, 640x400 pixels", n, 15)
        n = q.mark(); q.run(f"end {pid}"); require(r'wm: app window "Surface demo" gone', n, 15)
    # Apps do so by themselves.
    q.run("put ~/letter.txt Sharp letters on a screen with small pixels"); q.run("permit edit files.read", r"out: [^\n]*edit may now use")
    n = q.mark(); q.run("run edit /home/alice/letter.txt", r"started edit as pid \d+"); require(r"\[ ok \] surface: \d+ of pid \d+ drawn at 200%, \d+x\d+ pixels", n, 30); time.sleep(1.5); q.shot("scale-editor-200")
    n = q.mark(); q.mon("sendkey alt-f4", 0.3); require(r"wm: closed app window", n, 15)
    n = q.mark(); q.click(200, 400); time.sleep(0.5); q.run("display scale auto", said(150, r" \(automatic\)", 1707, 1067))
    for name in ("scale-150", "scale-100", "scale-200"):
        with open(f"target/shots/{name}.ppm", "rb") as f: head = f.read(20).split()[1:3]
        if head != [b"2560", b"1600"]: failures.append(f"display scale: {name} is {head}")


def fine_pages(q, require):
    """On a screen with small pixels PDF Viewer has the pages drawn with as many of them, and shows them no larger (150 %)."""
    q.run("permit pdfview files.read", r"out: [^\n]*pdfview may now use: files\.read")
    k = q.mark(); q.run("open /media/aurora-data/DOCS/TEST.PDF")
    m = require(r'wm: open app window "TEST\.PDF" 760x640 at (-?\d+),(-?\d+)', k, 60); x, y = int(m.group(1)), int(m.group(2))
    require(r"\[ ok \] surface: \d+ of pid \d+ drawn at 150%, 1140x960 pixels", k, 30)
    require(r"pdfd: drew a page of 1086 by \d+ pixels", k, 60); require(r"proc: pdfview: page 1 of 12, 91%", k, 30)
    time.sleep(1.5); q.shot("scale-pdf-150")
    with open("target/shots/scale-pdf-150.ppm", "rb") as f:
        f.readline(); w, h = map(int, f.readline().split()); f.readline(); px = f.read()
    for across, down, colour in ((255, 316, "ff0000"), (140, 262, "ff0000"), (500, 316, "ffffff"), (14, 14, "ffffff")):
        got = px[((y + down) * 3 // 2 * w + (x + across) * 3 // 2) * 3:][:3].hex()
        if got != colour: failures.append(f"display scale: PDF Viewer has {got} at {across},{down}, not {colour}")
    n = q.mark(); q.mon("sendkey alt-f4", 0.3); require(r"wm: closed app window", n, 15)
    n = q.mark(); q.click(200, 400); time.sleep(0.5)


def display_smoke():
    """Screen sizes: a mode set on the boot volume is applied at start, the desktop works at that size, and
    `display mode` stores another one for the next start."""
    conf = "target/esp-test-serial/aurora/display.conf"
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"display workflow did not reach {pat!r}")
        return m
    try:
        for (w, h), nxt in (((2560, 1600), "1024x768"), ((1024, 768), None)):
            with open(conf, "w") as f: f.write(f"mode {w}x{h}\n")
            disk = "target/display-root.img"
            with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
            pictures_volume("target/display-nvme.img")
            q = Qemu(f"display-{w}", DISK=disk, NVME="target/display-nvme.img")
            try:
                require(rf"\[ ok \] UEFI GOP {w}x{h} ", 0, 240)
                require(r"\[ ok \] desktop: window manager and apps in desktopd", 0, 240)   # and not in the kernel, as when it cannot start
                require(r"frame: [^\n]*locked=true", 0, 240)
                q.home(); signin(q)
                n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n)
                q.run("display", rf"out: \s*{w}x{h}, ")
                q.run("display", rf"out: [^\n]*set on the boot volume: {w}x{h} \(applied\)")
                q.run("display", r"out: [^\n]*modes offered: [^\n]*1024x768")
                q.shot(f"display-{w}x{h}")
                if nxt: display_scale(q, require)
                if not nxt: files_aside(q); q.click(100, 300); app_surfaces(q, require); sdk_app(q, require); desktop_fundamentals(q, require); sdk_pad(q, require); text_editor(q, require); shelf_work(q, require); text_drag(q, require); menu_bar(q, require); files_work(q, require); context_menus(q, require); terminal_select(q, require); taken = screenshots(q, require); pictures(q, require); pdf_viewer(q, require); own_look(q, require); desktops(q, require); own_keys(q, require); wheel_desktop(q, require); advanced_output(q, require)
                if nxt:
                    q.run("display mode " + nxt, r"out: [^\n]*only the admin")
                    q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
                    q.run("display mode 1234x567", r"out: [^\n]*not offered by the firmware")
                    fine_pages(q, require)
                    q.run("display mode " + nxt, rf"out: [^\n]*{nxt} from the next start")
                if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append(f"display {w}x{h}: [fail] in the serial log")
            finally:
                import shutil; shutil.copy(SER, f"target/serial-display-{w}.log")
                q.quit()
        same_picture(disk, *taken)
    finally:
        if os.path.exists(conf): os.remove(conf)


def screens_smoke():
    """What a monitor says about itself (EDID): with its real size the desktop picks the size of things, with its refresh rate the
    pace of frames; `display` tells its name, the log does not. Once from the adapter's registers, once from the display driver."""
    conf = "target/esp-test-serial/aurora/display.conf"
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"screens workflow did not reach {pat!r}")
        return m
    def boot(tag, name, terminal, **more):
        disk = f"target/{tag}.img"
        with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
        q = Qemu(tag, DISK=disk, **more)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(*terminal); require(r"wm: focus Terminal", n)
        if name in log(): failures.append(f"{tag}: the monitor's name is in the log")
        return q
    # A laptop's panel, 13.3 inches with 2560x1600 pixels: larger than the count of its rows says (that would be 150 %).
    try:
        with open(conf, "w") as f: f.write("mode 2560x1600\n")
        q = boot("screens-panel", "Panel 13", (300, 300), SCREEN="xres=2560,yres=1600,refresh_rate=48000,edid_vendor=AUO,edid_name=Panel 13,edid_width_mm=286,edid_height_mm=179")
        try:
            require(r"\[ ok \] UEFI GOP 2560x1600 ")
            require(r"\[ ok \] display: the screen says what it is \(EDID\), 13\.3 inches, made for 2560x1600 at 48 Hz; a frame every 20\d\d\d us at most")
            require(r"display: scale 175% \(automatic\), 1463x915 points on 2560x1600 pixels")
            q.run("display", r"out: [^\n]*output 0  2560x1600  primary: [^\n]*, Panel 13, 13\.3 inches, made for 2560x1600 at 48 Hz")
            q.run("display", r"out: [^\n]*pacing: at most one frame every 21 ms")
            q.shot("screens-panel")
            n = q.mark(); q.run("display scale 100", r"display: scale 100%, 2560x1600 points"); q.run("display scale auto", r"display: scale 175% \(automatic\)")
        finally: q.quit()
    finally:
        if os.path.exists(conf): os.remove(conf)
    # The driver of a virtio-gpu asks each of its outputs. The first is a small tablet; the other, a window on another computer, has no size.
    # (On 1024x640 points Files opens over most of the Terminal; at its left there is some to press.)
    q = boot("screens-driver", "Tablet 8", (125, 375), BOOT="media", VGA="virtio", VGA_OUTPUTS="2", SCREEN="refresh_rate=60000,edid_vendor=TST,edid_name=Tablet 8,edid_width_mm=172,edid_height_mm=108")
    try:
        require(r"\[ ok \] display: the screen says what it is \(EDID\), 8\.0 inches, made for 1280x800 at 60 Hz; a frame every 16\d\d\d us at most")
        require(r"display: scale 125% \(automatic\), 1024x640 points on 1280x800 pixels")
        q.run("display", r"out: [^\n]*output 0  1280x800  primary: [^\n]*, Tablet 8, 8\.0 inches, made for 1280x800 at 60 Hz")
        q.shot("screens-driver")
        # The desktop's program ends: the next one has the size at once.
        n = q.mark(); q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        pid = require(r"desktop: window manager and apps in desktopd \(pid (\d+)").group(1)
        n = q.mark(); q.type("end " + pid); require(r"starting another \(screen locked\)", n, 30)
        require(r"display: scale 125% \(automatic\), 1024x640 points", n, 60)
    finally: q.quit()
    # A firmware that says what the screen is, as those of real computers do (tools/edid-shim stands in for it), and starts it in a
    # coarser mode than its own: the system sets that one, unless the boot volume says otherwise.
    fixture_sh("cargo build -q --locked -p aurora-edid-shim --release --target kernel/x86_64-aurora-uefi.json --target-dir target/edid-shim "
               "-Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec")
    import shutil
    media = "target/screens-firmware-boot.img"; shutil.copy(INSTALL, media)
    b = bytearray(128); b[1:7] = b"\xff" * 6; b[8:10] = (2 << 10 | 15 << 5 | 5).to_bytes(2, "big"); b[18:23] = bytes([1, 4, 0, 29, 18])   # BOE, EDID 1.4
    w, bw, h, bh, mmw, mmh = 1920, 160, 1200, 35, 286, 179
    b[54:56] = ((w + bw) * (h + bh) * 60 // 10000).to_bytes(2, "little")
    b[56:62] = bytes([w & 255, bw & 255, w >> 8 << 4 | bw >> 8, h & 255, bh & 255, h >> 8 << 4 | bh >> 8]); b[66:69] = bytes([mmw & 255, mmh & 255, mmw >> 8 << 4 | mmh >> 8])
    b[72:90] = b"\0\0\0\xfc\0" + b"Notebook\n    "; b[127] = -sum(b) & 255
    with open("target/screens-edid.bin", "wb") as f: f.write(b)
    fixture_sh(f"export MTOOLS_SKIP_CHECK=1; I={media}@@1M; mren -i $I ::/EFI/BOOT/BOOTX64.EFI ::/EFI/BOOT/KERNEL.EFI && "
               "mcopy -i $I target/edid-shim/x86_64-aurora-uefi/release/aurora-edid-shim.efi ::/EFI/BOOT/BOOTX64.EFI && mcopy -i $I target/screens-edid.bin ::/edid.bin")
    q = boot("screens-firmware", "Notebook", (370, 370), BOOT="media", BOOTIMG=media)
    try:
        require(r"\[ ok \] UEFI GOP 1920x1200 ")
        require(r"\[ ok \] display: the screen says what it is \(EDID\), 13\.3 inches, made for 1920x1200 at 60 Hz")
        require(r"display: scale 125% \(automatic\), 1536x960 points on 1920x1200 pixels")
        q.run("display", r"out: \s*the mode that the screen says it is made for \(no setting on the boot volume\)")
        q.run("display", r"out: [^\n]*output 0  1920x1200  primary: [^\n]*, Notebook, 13\.3 inches")
        q.shot("screens-firmware")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("display mode firmware", r"out: [^\n]*the mode that the firmware sets stays from the next start")
    finally: q.quit()
    q = boot("screens-kept", "Notebook", (300, 300), BOOT="media", BOOTIMG=media)
    try:
        if re.search(r"UEFI GOP 1920x1200 ", log()): failures.append("the firmware's mode was not kept")
        q.run("display", r"out: \s*mode chosen by the firmware, as set on the boot volume")
    finally: q.quit()
    os.remove(media)


def files_aside(q):
    """On a screen of 1024x768 Files opens with all of it on the screen (at 246, 150), over most of the Terminal. It goes further to the
    right, so that both can be pressed."""
    q.shot("small-files"); q.drag(746, 160, 970, 160); time.sleep(0.5)


def app_surfaces(q, require):
    """App windows (ABI 1.15 CALL_SURFACE): a program opens a window, its pixels are shown, keys and clicks reach
    it, a commit damages only what changed, and the window goes when the person closes it, when the program
    destroys it, and when the program ends."""
    def pixel(name, x, y):
        with open(f"target/shots/{name}.ppm", "rb") as f:
            assert f.readline().strip() == b"P6"
            w, h = map(int, f.readline().split()); f.readline()
            d = f.read()
        return tuple(d[(y * w + x) * 3:(y * w + x) * 3 + 3])
    n = q.mark(); q.run("run surfdemo", r"started surfdemo as pid")
    m = require(r"proc: surfdemo: checks (\d+) passed, (\d+) failed", n, 30)
    if m.group(2) != "0": failures.append(f"surfaces: {m.group(2)} of the program's checks failed")
    m = require(r'wm: open app window "Surface demo" 320x200 at (\d+),(\d+) \(surface (\d+)\)', n, 30)
    x0, y0, sid = map(int, m.groups())
    # Roadmap 11.1: the surface contract (generation, stride, sequence, presentation notice, resize).
    m = require(r"proc: surfdemo: contract checks (\d+) passed, (\d+) failed", n, 30)
    if m.group(2) != "0" or int(m.group(1)) < 12: failures.append(f"surfaces: contract checks {m.group(1)} passed, {m.group(2)} failed")
    require(r"proc: surfdemo: seq 2 presented at \d+ ms", n, 30)
    require(rf"\[ ok \] surface: {sid} of pid \d+ resized to 240x150 \(generation 2\)", n, 30)
    require(r'wm: app window "Surface demo" resized to 320x200', n, 30)
    require(r"proc: surfdemo: shown as surface", n, 30)
    require(r'surface: "Surface demo" first commit', n, 30)
    time.sleep(1.5); q.shot("surface-shown")
    if pixel("surface-shown", x0 + 200, y0 + 150) != (0x20, 0x60, 0xC0):
        failures.append(f"surfaces: the window does not show the program's pixels (at {x0 + 200},{y0 + 150}: {pixel('surface-shown', x0 + 200, y0 + 150)})")
    # A key reaches the program; its commit changes only a 32x32 square, and only that much is composed.
    k = q.mark(); q.mon("sendkey a", 0.3)
    require(r"proc: surfdemo: key a, commit 2 \(32x32 at 8,8\)", k, 15)
    time.sleep(1.0); q.shot("surface-key")
    if pixel("surface-key", x0 + 24, y0 + 24) != (0xFF, 0xFF, 0xFF): failures.append("surfaces: the committed square is not shown")
    if pixel("surface-key", x0 + 200, y0 + 150) != (0x20, 0x60, 0xC0): failures.append("surfaces: the rest of the window changed")
    # The window's body changed in exactly the committed square (Terminal, under it, scrolls with the program's
    # own output line in the same frame, so the frame as a whole is larger).
    if not re.search(r"compose: App body changed in 32x32 of 320x\d+", log()[k:]): failures.append("surfaces: the 32x32 commit did not damage just 32x32 of the window")
    # A click in the content arrives in the window's own coordinates.
    k = q.mark(); q.click(x0 + 100, y0 + 120)
    mc = require(r"proc: surfdemo: click (-?\d+),(-?\d+)", k, 15)
    if abs(int(mc.group(1)) - 100) > 3 or abs(int(mc.group(2)) - 120) > 3: failures.append(f"surfaces: a click at 100,120 arrived as {mc.group(1)},{mc.group(2)}")
    # The person closes the window: the program is told, the surface is gone.
    k = q.mark(); q.mon("sendkey alt-f4", 0.3)
    require(r'wm: closed app window "Surface demo"', k, 15)
    require(r"proc: surfdemo: closed by the person at the screen", k, 15)
    require(rf"\[ ok \] surface: {sid} of pid \d+ gone", k, 15)
    # The program destroys its window ('q').
    n = q.mark(); q.click(100, 300); q.run("run surfdemo", r"started surfdemo as pid")
    require(r"proc: surfdemo: shown as surface", n, 30)
    k = q.mark(); q.mon("sendkey q", 0.3)
    require(r"proc: surfdemo: quit after 1 commit\(s\)", k, 15)
    require(r'wm: app window "Surface demo" gone', k, 15)
    # The program ends while its window is open: the window goes.
    n = q.mark(); q.click(100, 300); q.run("run surfdemo", r"started surfdemo as pid (\d+)")
    pid = re.search(r"started surfdemo as pid (\d+)", log()[n:]).group(1)
    require(r"proc: surfdemo: shown as surface", n, 30)
    k = q.mark(); q.click(100, 300); q.run(f"end {pid}")
    require(rf"\[ ok \] surface: \d+ of pid {pid} gone", k, 15)
    require(r'wm: app window "Surface demo" gone', k, 15)
    q.run("display", r"out: [^\n]*app surfaces: 0 open, 12 created, \d+ commit\(s\), 6 resize\(s\), [1-9]\d* presented notice\(s\), \d+ refused")


def sdk_app(q, require):
    """Roadmap 11.2, the application SDK: sdkdemo (built on appkit and aurora-sdk only) checks the ABI 1.22
    services itself, then is driven like a person would: typing, clicks on its controls, the clipboard keys,
    a notification, the save dialog, losing and regaining the focus, and closing it."""
    n = q.mark(); q.click(100, 300); q.run("run sdkdemo", r"started sdkdemo as pid")
    m = require(r'wm: open app window "SDK demo" 360x300 at (\d+),(\d+)', n, 30)
    x0, y0 = map(int, m.groups())
    require(r"proc: sdkdemo: lifecycle Running", n, 30)
    require(r"proc: sdkdemo: focus true", n, 30)
    m = require(r"proc: sdkdemo: checks (\d+) passed, (\d+) failed", n, 60)
    if m.group(2) != "0" or int(m.group(1)) < 13: failures.append(f"sdk: the app's own checks: {m.group(1)} passed, {m.group(2)} failed")
    require(r"proc: sdkdemo: every SDK 1.0 service \((?:2[2-9]|[3-9]\d)\)", n, 30)
    require(r"clipboard: \d+ character\(s\) from surface \d+", n, 30)
    require(r"toast: SDK demo .{1,3} SDK demo: checks running", n, 30)
    time.sleep(1.2)
    # Typing reaches the focused text field.
    k = q.mark()
    for key in ["h", "i"]: q.mon(f"sendkey {key}", 0.3)
    require(r"proc: sdkdemo: key Char\('i'\)", k, 15)
    # Controls by the pointer: Copy, then Paste (the field holds "hihi" after it).
    k = q.mark(); q.click(x0 + 60, y0 + 65)
    md = require(r"proc: sdkdemo: pointer Down (\d+),(\d+)", k, 15)
    if abs(int(md.group(1)) - 60) > 3 or abs(int(md.group(2)) - 65) > 3: failures.append(f"sdk: a press at 60,65 arrived at {md.group(1)},{md.group(2)}")
    require(r"proc: sdkdemo: pointer Up \d+,\d+", k, 15)
    require(r"proc: sdkdemo: copy: Ok\(2\)", k, 15)
    k = q.mark(); q.click(x0 + 260, y0 + 65)
    require(r"proc: sdkdemo: pasted 2 character\(s\)", k, 15)
    # The clipboard keys of a text field: Ctrl-X empties it onto the clipboard, Ctrl-V brings it back.
    k = q.mark(); q.click(x0 + 150, y0 + 27); q.mon("sendkey ctrl-x", 0.3)
    require(r'proc: sdkdemo: action Copy\("hihi"\)', k, 15)
    k = q.mark(); q.mon("sendkey ctrl-v", 0.3)
    require(r"proc: sdkdemo: action Paste\(1\)", k, 15)
    # A notification, the check box and the list.
    k = q.mark(); q.click(x0 + 60, y0 + 103)
    require(r"proc: sdkdemo: notify: shown", k, 15)
    require(r"toast: SDK demo .{1,3} From the SDK demo: hihi", k, 15)
    k = q.mark(); q.click(x0 + 20, y0 + 139)
    require(r"proc: sdkdemo: action Toggled\(7, true\)", k, 15)
    k = q.mark(); q.click(x0 + 100, y0 + 160 + 24 + 12)
    require(r"proc: sdkdemo: action Selected\(8, 1\)", k, 15)
    # The save dialog, in the app's window: type a name, Enter, and the app writes the file.
    k = q.mark(); q.click(x0 + 179, y0 + 103)
    require(r"proc: sdkdemo: save dialog", k, 15)
    time.sleep(0.5)
    for key in ["s", "a", "v", "e", "d", "dot", "t", "x", "t", "ret"]: q.mon(f"sendkey {key}", 0.25)
    require(r"proc: sdkdemo: saved 4 byte\(s\) to /home/\w+/Library/Application Support/sdkdemo/saved\.txt \(read back Ok\(4\)\)", k, 20)
    time.sleep(1.0); q.shot("sdk-app")
    # Another window takes the focus: the app is in the background, and the clipboard is not its own.
    k = q.mark(); q.mon("sendkey alt-tab", 0.5)
    require(r"proc: sdkdemo: lifecycle Background", k, 15)
    require(r"proc: sdkdemo: background clipboard: Err\(Acces\)", k, 15)
    # The bytes it wrote and read back are counted.
    q.click(100, 300)
    q.run("tasks io", r"out: \s+\d+\s+\w+\s+[1-9][\d.]* \w+\s+[1-9][\d.]* \w+\s+0 B\s+0 B\s+sdkdemo")
    # Back to it: Alt-Tab goes through the windows in turn.
    k = q.mark()
    for _ in range(3):
        q.mon("sendkey alt-tab", 0.5)
        time.sleep(3)
        if re.search(r"proc: sdkdemo: lifecycle Running", log()[k:]): break
    require(r"proc: sdkdemo: lifecycle Running", k, 15)
    # The person closes it.
    k = q.mark(); q.mon("sendkey alt-f4", 0.3)
    require(r"proc: sdkdemo: lifecycle Closing", k, 15)
    require(r'wm: app window "SDK demo" gone|wm: closed app window "SDK demo"', k, 15)
    q.click(100, 300)
    q.run("display", r"out: [^\n]*app services: [1-9]\d* notification\(s\), [1-9]\d* clipboard use\(s\), [1-9]\d* appearance ask\(s\), 0 play\(s\)")
    # Roadmap 12.3: the app's own log, named by the kernel after the app, read back in the Terminal.
    q.run("applog show sdkdemo", r"out: [^\n]*\[\d+\] SDK checks ran \(showing in ~/Library/Logs\)")
    q.run("applog line show is plain text here", r"applog: logged")
    q.run("applog list", r"out: [^\n]*aush\s+\d+ bytes(?:\n[^\n]*)*?\nout: [^\n]*sdkdemo\s+\d+ bytes")
    q.run("applog show ../etc", r"that program name cannot name a log")


def sdk_pad(q, require):
    """SDK 1.3: sdkpad, a notepad with menus, their shortcuts, a text area that scrolls and whose text is selected, a choice and a picture."""
    n = q.mark(); q.click(100, 300); q.run("run sdkpad", r"started sdkpad as pid")
    m = require(r'wm: open app window "Pad" 420x320 at (\d+),(\d+)', n, 30)
    x0, y0 = map(int, m.groups())
    require(r"proc: sdkpad: lifecycle Running|proc: sdkpad: ready", n, 30); time.sleep(1.0)
    # Lines are typed with Enter; Up goes back into the line above, so the last word lands in the middle.
    for key in ["o", "n", "e", "ret", "t", "h", "r", "e", "e", "up", "spc", "t", "w", "o"]: q.mon(f"sendkey {key}", 0.2)
    k = q.mark(); q.mon("sendkey ctrl-s", 0.3)
    require(r"proc: sdkpad: saved \(13 bytes\)", k, 20)
    # The Edit menu with the pointer: everything onto the clipboard, then pasted often enough to scroll.
    k = q.mark(); q.click(x0 + 75, y0 + 16); time.sleep(0.5); q.shot("sdk-pad-menu"); q.click(x0 + 100, y0 + 30 + 5 + 26 + 13)
    require(r"proc: sdkpad: copy: 13 bytes done", k, 15)
    q.mon("sendkey right", 0.2)
    for i in range(1, 7):
        k = q.mark(); q.mon("sendkey ret", 0.2); q.mon("sendkey ctrl-v", 0.3)
        time.sleep(0.5)
    k = q.mark(); q.mon("sendkey ctrl-s", 0.3)
    require(r"proc: sdkpad: saved \(97 bytes\)", k, 20)
    # Part of it (SDK 1.3), cut and pasted back: the last letters with Shift and the arrows, then the last line with the
    # pointer. Nine lines of 20 pixels show, so that line is the ninth.
    def cut(what, left):
        q.shot(f"sdk-pad-{what}")
        for key, size in (("ctrl-x", left), ("ctrl-v", 97)):
            k = q.mark(); q.mon(f"sendkey {key}", 0.5); q.mon("sendkey ctrl-s", 0.3)
            require(rf"proc: sdkpad: saved \({size} bytes\)", k, 20)
    for i in range(3): q.mon("sendkey shift-left", 0.2)
    cut("shift", 94)
    row = y0 + 38 + 6 + 8 * 20 + 10
    q.drag(x0 + 100, row, x0 + 14, row)
    cut("drag", 92)
    # New, from the File menu with the keyboard: Shift-Tab goes to the menu bar, which stands before the text.
    k = q.mark(); q.mon("sendkey shift-tab", 0.3)
    for key in ["left", "ret", "ret"]: q.mon(f"sendkey {key}", 0.3)
    require(r"proc: sdkpad: new \(0 bytes\)", k, 15)
    # Open brings the saved text back, through the dialog; then the scroll bar and another cover.
    k = q.mark(); q.mon("sendkey ctrl-o", 0.3)
    require(r"proc: sdkpad: open dialog", k, 15); time.sleep(0.5)
    for key in ["p", "a", "d", "dot", "t", "x", "t", "ret"]: q.mon(f"sendkey {key}", 0.25)
    require(r"proc: sdkpad: opened \(97 bytes\)", k, 20); time.sleep(1.0)  # The line comes before the text is on the screen.
    # The wheel in the text (fourteen lines, about ten of them showing), then the scroll bar.
    text = (x0 + 16, y0 + 44, 360, 190)
    end = q.region("sdk-pad-end", *text)
    q.move(x0 + 100, y0 + 100); q.wheel(-10); top = q.region("sdk-pad-top", *text)
    q.move(x0 + 100, y0 + 100); q.wheel(10); again = q.region("sdk-pad-again", *text)
    if top == again: failures.append("sdk: the wheel does not scroll the text")
    if end not in (top, again): failures.append("sdk: the text was not at one of its ends before the wheel turned")
    q.drag(x0 + 400, y0 + 60, x0 + 400, y0 + 225)
    k = q.mark(); q.click(x0 + 200, y0 + 262); time.sleep(0.4)
    for key in ["down", "ret"]: q.mon(f"sendkey {key}", 0.3)
    require(r"proc: sdkpad: cover Forest", k, 15)
    time.sleep(0.8); q.shot("sdk-pad")
    k = q.mark(); q.mon("sendkey ctrl-q", 0.3)
    require(r"proc: sdkpad: quit", k, 15)
    require(r'wm: app window "Pad" gone|wm: closed app window "Pad"', k, 15)
    q.click(100, 300)


def shelf_items(q):
    """The names of what is on the shelf, from the left, as the keyboard finds them."""
    n = q.mark(); q.mon("sendkey meta_l-f6", 0.3)
    if not wait_for(r"keyboard: shelf focus Files", n, 15): raise RuntimeError("the keyboard does not get to the shelf")
    names = ["Files"]
    while len(names) < 33:
        n = q.mark(); q.mon("sendkey right", 0.2)
        m = wait_for(r"keyboard: shelf focus ([^\n]+)", n, 15)
        if not m: raise RuntimeError(f"nothing after {names[-1]} on the shelf")
        if m.group(1).strip() == "Files": break
        names.append(m.group(1).strip())
    n = q.mark(); q.mon("sendkey esc", 0.3); wait_for(r"keyboard: shelf focus cleared", n, 15)
    return names


def on_shelf(q, name, items=None, w=1024, h=768):
    """Where the icon of `name` is: the shelf grows with what is open (`chrome::shelf_layout`)."""
    items = items or shelf_items(q); i, n = items.index(name), len(items)
    left = (w - (28 + 44 * n + 12 * (n - 1) + 18)) / 2
    return int(left + 14 + 22 + 56 * i + (18 if name == "Public folder" else 0)), h - 47


def shelf_work(q, require):
    """The shelf shows what is open; a program kept there stays when it is closed and when the person comes back, and a click starts it."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    def menu(at, items):
        k = q.mark(); q.right(*at); require(rf"menu: of the shelf \({items} item", k, 15); time.sleep(0.5)
    def dot(name, at):
        """Whether the shelf says that it is open: the dot under the icon."""
        time.sleep(1.0); q.shot(name)
        with open(f"target/shots/{name}.ppm", "rb") as f:
            f.readline(); w, h = map(int, f.readline().split()); f.readline(); px = f.read()
        r, g, b = px[((h - 19) * w + at[0]) * 3:][:3]
        return max(r, g, b) > 120
    q.click(100, 300); q.run("permit edit all", r"out: [^\n]*edit may now use: files\.read,files\.write")
    before = shelf_items(q)
    if before != ["Files", "Terminal", "Find", "Settings", "Notes", *before[5:-1], "Public folder"] or "app/edit" in before: failures.append(f"shelf: it has {before}")
    n = q.mark(); q.click(100, 300); q.run("run edit letter.txt", r"started edit as pid \d+"); require(r'wm: open app window "letter\.txt"', n, 30)
    items = shelf_items(q)
    if items != before[:-1] + ["app/edit", "Public folder"]: failures.append(f"shelf: with the Text Editor open it has {items}")
    at = on_shelf(q, "app/edit", items)
    q.move(*at)
    if not dot("shelf-open", at): failures.append("shelf: no dot under a program that is open")
    # Its menu: the window, another one, Keep on the Shelf, Close Window.
    menu(at, 4); q.shot("shelf-menu"); k = q.mark(); keys("k", "ret"); require(r"shelf: keeps files terminal find settings notes app/edit\n", k, 15)
    if shelf_items(q).index("app/edit") != 5: failures.append("shelf: what is kept does not stand after what was kept before")
    at = on_shelf(q, "app/edit"); menu(at, 6); k = q.mark(); keys("m", "ret"); require(r"shelf: keeps files terminal find settings app/edit notes\n", k, 15)
    items = shelf_items(q); at = on_shelf(q, "app/edit", items); menu(at, 6); k = q.mark(); keys("c", "ret"); require(r"wm: closed app window", k, 15)
    if shelf_items(q) != items: failures.append("shelf: a program that is kept there went with its window")
    q.move(100, 300)
    if dot("shelf-kept", at): failures.append("shelf: a dot under a program that is closed")
    # Its icon is dragged to another place and back again; Escape leaves it where it was.
    to = on_shelf(q, "Terminal", items); k = q.mark(); q.drag(*at, *to); require(r"shelf: keeps files app/edit terminal find settings notes\n", k, 15)
    k = q.mark(); q.drag(*on_shelf(q, "app/edit"), *at); require(r"shelf: keeps files terminal find settings app/edit notes\n", k, 15)
    k = q.mark(); q.move(*at); time.sleep(0.5); q.mon("mouse_button 1", 0.4); q.move(at[0], 500); time.sleep(0.3); q.move(400, 400); require(r"drag: app/edit on the shelf", k, 15)
    time.sleep(0.8); q.mon("screendump target/shots/shelf-off.ppm", 1.0); print("shot shelf-off")
    keys("esc"); require(r"drag: given up", k, 15); q.mon("mouse_button 0", 0.3)
    if "shelf: keeps" in log()[k:] or shelf_items(q) != items: failures.append("shelf: Escape did not leave the icon where it was")
    # A file let go on it is opened with it.
    q.click(100, 300); q.run("nest ~/ShelfTest"); q.run("put ~/ShelfTest/one.txt one", r"out: "); q.run("shut files"); k = q.mark(); q.run("open ~/ShelfTest"); require(r"wm: open Files", k, 15); time.sleep(1.0); files_aside(q)
    k = q.mark(); q.drag(470 + 300, 150 + 130, *at, steps=10); require(r"drag: one\.txt from Files", k, 15); require(r"drop: 1 file\(s\) on app/edit on the shelf", k, 15)
    require(r'wm: open app window "one\.txt" 640x440', k, 30); require(r"proc: edit: opened \(4 bytes\)", k, 30); time.sleep(1.0); q.shot("shelf-file")
    k = q.mark(); keys("alt-f4"); require(r"wm: closed app window", k, 15); q.click(100, 300); q.run("drop ~/ShelfTest all")
    # It is this person's: the other has the usual ones, and it is there again with them.
    k = q.mark(); q.click(100, 300); q.run("become bob 2222", r"session: user bob"); require(r"a11y: \d+ saved preference\(s\) for bob", k, 60)
    if "app/edit" in shelf_items(q): failures.append("shelf: another person has what alice keeps there")
    k = q.mark(); q.click(100, 300); q.run("become alice 1111", r"session: user alice"); require(r"a11y: \d+ saved preference\(s\) for alice", k, 60)
    items = shelf_items(q)
    if items[:6] != ["Files", "Terminal", "Find", "Settings", "app/edit", "Notes"]: failures.append(f"shelf: after coming back it has {items}")
    at = on_shelf(q, "app/edit", items); k = q.mark(); q.click(*at); require(r"shelf: app/edit\n", k, 15); require(r'wm: open app window "[^"\n]*" 640x440', k, 30)
    k = q.mark(); keys("alt-f4"); require(r"wm: closed app window", k, 15)
    # Dragged off the shelf it is not kept there any more.
    k = q.mark(); q.drag(*at, 400, 400); require(r"shelf: keeps files terminal find settings notes\n", k, 15)
    if "app/edit" in shelf_items(q): failures.append("shelf: a closed program that is no longer kept is still there")
    q.click(100, 300)


def text_editor(q, require):
    """The Text Editor, sealed with the system: a file made, changed, undone, saved, searched and resized; text that was not
    saved comes back after the program is killed; another program's change is asked about; Notes follows what is saved."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.25)
    def edit(name, line):
        n = q.mark(); q.click(100, 300); q.run(line, r"started edit as pid \d+")
        pid = re.search(r"started edit as pid (\d+)", log()[n:]).group(1)
        m = require(rf'wm: open app window "{re.escape(name)}" 640x440 at (-?\d+),(-?\d+)', n, 30)
        return (int(m.group(1)), int(m.group(2)), pid, n)
    q.click(100, 300); q.run("permit edit all", r"out: [^\n]*edit may now use: files\.read,files\.write")
    q.run("apps", r"out: [^\n]*edit +\d+\.\d+\.\d+ +part of the system")
    q.run("uninstall edit", r"out: [^\n]*edit is part of the system")
    x0, y0, pid, n = edit("letter.txt", "run edit letter.txt")
    require(r"proc: edit: opened \(0 bytes\)", n, 30); time.sleep(0.8)
    keys(*"hello", "tab", *"world", "ret")
    require(r"proc: edit: edited", n, 15)
    require(r"proc: edit: draft kept \(12 bytes\)", n, 15)
    k = q.mark(); keys("ctrl-s"); require(r"proc: edit: saved \(12 bytes\)", k, 15); require(r"proc: edit: draft gone", k, 15)
    k = q.mark(); keys("ctrl-z"); require(r"proc: edit: edited", k, 15); keys("ctrl-y"); require(r"proc: edit: as saved", k, 15)
    # The other button opens the menu of the text, and so does the Menu key; it does what the keys do.
    k = q.mark(); q.right(x0 + 106, y0 + 24); time.sleep(0.8); q.shot("text-editor-menu"); keys("up", "ret")
    keys("shift-f10", "down", "down", "ret"); require(r"clipboard: 12 character\(s\) from", k, 15)
    # Its menus are on the bar at the top of the screen, by the keyboard and by the pointer; the program does what is chosen.
    k = q.mark(); keys("meta_l-f10"); require(r"menu: of the program \(7 item", k, 15); keys("right"); require(r"menu: of the program \(9 item", k, 15)
    time.sleep(0.4); q.shot("text-editor-bar"); keys("s", "ret"); require(r"menu: chose \(an item of the program\)", k, 15); keys("ctrl-c"); require(r"clipboard: 12 character\(s\) from", k, 15)
    keys("end"); k = q.mark(); q.click(130, 16); require(r"menu: of the program \(7 item", k, 15); keys("o", "ret"); require(r"proc: edit: open dialog", k, 15); time.sleep(0.8)
    # While it asks for a file nothing in them can be chosen.
    k = q.mark(); keys("meta_l-f10"); require(r"menu: of the program \(7 item", k, 15); time.sleep(0.3); q.shot("text-editor-bar-off"); keys("ret", "esc", "esc")
    if "menu: chose" in log()[k:]: failures.append("text editor: something was chosen behind the file dialog")
    # A second press takes the word, a third the line with its tab.
    for n_presses, chars in ((2, 5), (3, 11)):
        q.move(x0 + 106, y0 + 24); time.sleep(0.8); k = q.mark()
        for _ in range(n_presses): q.mon("mouse_button 1", 0.04); q.mon("mouse_button 0", 0.04)
        time.sleep(0.5); keys("ctrl-c"); require(rf"clipboard: {chars} character\(s\) from", k, 15)
    # Its corner is dragged; the program draws at the new size. Then it fills what it can of the desktop, and goes back.
    k = q.mark(); q.drag(x0 + 638, y0 + 438, x0 + 698, y0 + 478)
    require(r"proc: edit: window 700x480", k, 15); require(r"wm: resized App to 700x526", k, 15)
    time.sleep(0.8); q.shot("text-editor")
    # Found without regard to capitals, round the end of the text, and not found.
    k = q.mark(); keys("ctrl-f", "shift-w", "o", "r", "ret"); require(r"proc: edit: found", k, 15)
    keys("q", "ret"); require(r"proc: edit: not found", k, 15); time.sleep(0.5); q.shot("text-editor-find"); keys("esc")
    # Replaced one by one and all at once; each is one step to undo.
    k = q.mark(); keys("ctrl-h"); require(r"proc: edit: find and replace", k, 15)
    keys("o", "tab", "0", "ret"); require(r"proc: edit: found", k, 15)
    keys("ret"); require(r"proc: edit: replaced, more", k, 15); time.sleep(0.5); q.shot("text-editor-replace")
    keys("ret"); require(r"proc: edit: replaced, no more", k, 15); keys("esc", "ctrl-z", "ctrl-z"); require(r"proc: edit: as saved", k, 15)
    k = q.mark(); keys("ctrl-h", "l", "tab", "tab", "tab", "ret"); require(r"proc: edit: replaced all 3", k, 15)
    keys("esc", "ctrl-z"); require(r"proc: edit: as saved", k, 15)
    # Killed with something not saved: it is there again, and Undo shows the saved text.
    k = q.mark(); keys("end", "x"); require(r"proc: edit: draft kept \(13 bytes\)", k, 15)
    k = q.mark(); q.click(100, 300); q.run(f"end {pid}", r"out: "); require(r'wm: app window "letter\.txt \(edited\)" gone', k, 15)
    x0, y0, pid, n = edit("letter.txt", "run edit letter.txt")
    require(r"proc: edit: opened \(12 bytes\)", n, 30); require(r"proc: edit: draft back \(13 bytes\)", n, 30); time.sleep(0.5)
    k = q.mark(); keys("ctrl-z"); require(r"proc: edit: as saved", k, 15); require(r"proc: edit: draft gone", k, 15)
    # Another program changes the file. With nothing unsaved the window takes its text, as a change to undo; else it asks, without
    # taking the keys. After No, saving asks again; Yes saves over it.
    def terminal(line, expect=None): q.click(100, 300); q.run(line, expect)
    k = q.mark(); terminal("put letter.txt other", r"out: "); require(r"proc: edit: taken from the file \((\d+) bytes\)", k, 15); time.sleep(0.5); q.shot("text-editor-taken")
    k = q.mark(); q.click(x0 + 560, y0 + 300); keys("ctrl-z"); require(r"proc: edit: edited", k, 15); keys("ctrl-y"); require(r"proc: edit: as saved", k, 15)
    k = q.mark(); keys("y"); require(r"proc: edit: draft kept", k, 15)
    k = q.mark(); terminal("put letter.txt again", r"out: "); require(r"proc: edit: asked by itself", k, 15); time.sleep(0.5); q.shot("text-editor-ask")
    k = q.mark(); q.click(x0 + 560, y0 + 300); keys("z"); time.sleep(0.5)
    if "answer" in log()[k:]: failures.append("text editor: a key that was typed answered the question")
    keys("esc"); require(r"proc: edit: answer no", k, 15)
    k = q.mark(); keys("ctrl-s"); require(r"proc: edit: asked(?! by)", k, 15); keys("ret"); require(r"proc: edit: answer no", k, 15)
    k = q.mark(); keys("ctrl-s"); require(r"proc: edit: asked(?! by)", k, 15); keys("tab", "ret"); require(r"proc: edit: answer yes", k, 15); require(r"proc: edit: saved \(\d+ bytes\)", k, 15)
    q.click(100, 300); q.run("read letter.txt", r"out: other")
    # Taken after all: Undo brings back what was typed.
    k = q.mark(); q.click(x0 + 560, y0 + 300); keys("w"); require(r"proc: edit: draft kept", k, 15)
    k = q.mark(); terminal("put letter.txt third", r"out: "); require(r"proc: edit: asked by itself", k, 15); q.click(x0 + 504, y0 + 394); require(r"proc: edit: answer yes", k, 15); require(r"proc: edit: taken from the file", k, 15); require(r"proc: edit: draft gone", k, 15)
    k = q.mark(); keys("ctrl-z"); require(r"proc: edit: edited", k, 15); keys("ctrl-y"); require(r"proc: edit: as saved", k, 15)
    # It gets another name: the window goes along. It is deleted: that is said, and saving makes it again.
    k = q.mark(); terminal("move letter.txt brief.txt"); require(r"proc: edit: follows the file", k, 15)
    k = q.mark(); terminal("drop brief.txt"); require(r"proc: edit: the file is gone", k, 15); time.sleep(0.5); q.shot("text-editor-gone")
    k = q.mark(); q.click(x0 + 560, y0 + 300); keys("ctrl-s"); require(r"proc: edit: saved \(\d+ bytes\)", k, 15)
    k = q.mark(); keys("ctrl-w"); require(r'wm: app window "brief\.txt" gone', k, 15)
    q.click(100, 300); q.run("read brief.txt", r"out: third")
    # Notes: its document in the editor, and what is saved shows.
    k = q.mark(); q.mon("sendkey ctrl-spc", 0.6); require(r"find: open", k, 15)
    q.type("notes.md"); require(r"event: open /home/alice/notes\.md", k, 15); time.sleep(0.8)
    k = q.mark(); keys("ctrl-e"); require(r"event: start edit: ok", k, 15); require(r"proc: edit: opened \(\d+ bytes\)", k, 30); time.sleep(0.8)
    k = q.mark(); keys("shift-n", "ctrl-s"); require(r"proc: edit: saved \(\d+ bytes\)", k, 15); require(r"notes: read again", k, 15)
    time.sleep(0.8); q.shot("text-editor-notes")
    k = q.mark(); keys("ctrl-w"); require(r'wm: app window "notes\.md" gone', k, 15)
    keys("esc"); require(r"wm: close Notes", k, 15)
    # Nothing of what was typed is in the log.
    if re.search(r"proc: edit: [^\n]*(?:hello|world)", log()): failures.append("text editor: the log has some of the text")
    q.click(100, 300)


def text_drag(q, require):
    """What is selected is dragged: to another place in the same text, onto the Terminal's line, and out of the Terminal into the
    Text Editor. A file dragged out of Files puts its path on the Terminal's line."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.25)
    def hold(x, y, *way):
        """The button goes down at a point and the pointer along `way`; it stays down."""
        q.move(x, y); time.sleep(0.8); q.mon("mouse_button 1", 0.4)
        for a in way: q.move(*a); time.sleep(0.3)
    def let_go(): q.mon("mouse_button 0", 0.3)
    q.click(100, 300); q.run("wipe"); q.run("put zebra.txt zebra", r"out: "); q.run("read zebra.txt", r"out: zebra")
    k = q.mark(); q.run("run edit drag.txt", r"started edit as pid \d+")
    m = require(r'wm: open app window "drag\.txt" 640x440 at (-?\d+),(-?\d+)', k, 30); x0, y0 = int(m.group(1)), int(m.group(2))
    require(r"proc: edit: opened \(0 bytes\)", k, 30); time.sleep(0.8)
    # Beside the Terminal, so that neither covers the other.
    k = q.mark(); q.drag(x0 + 200, y0 - 23, x0 + 200 + (636 - x0), y0 - 23); m = require(r"wm: moved App to (-?\d+),(-?\d+)", k, 15)
    x0, y0 = int(m.group(1)), int(m.group(2)) + 46; time.sleep(0.5)
    k = q.mark(); q.type("drag.txt there", enter=False); keys("ctrl-s"); require(r"proc: edit: saved \(14 bytes\)", k, 15)
    # The file's name goes behind the other word. The text starts 16 pixels from the window's edge.
    row = y0 + 24
    keys("home", *["shift-right"] * 8); k = q.mark(); hold(x0 + 40, row, (x0 + 60, row + 4), (x0 + 220, row + 2))
    require(r"drag: 8 character\(s\) from surface \d+", k, 15); let_go()
    require(r'drop: 8 character\(s\) on app window "drag\.txt" \(token \d+\)', k, 15); require(r"proc: edit: edited", k, 15)
    k = q.mark(); keys("ctrl-s"); require(r"proc: edit: saved \(14 bytes\)", k, 15); q.shot("text-dropped")
    # It is selected where it is now, and goes from there onto the Terminal's line; nothing is run until Enter. " there" is 45 pixels wide.
    q.click(100, 300); q.type("read ", enter=False); k = q.mark(); hold(x0 + 90, row, (x0 + 60, row + 60), (100, 300))
    require(r"drag: 8 character\(s\) from surface \d+", k, 15); time.sleep(0.5)
    q.mon("screendump target/shots/text-dragged.ppm", 1.0); print("shot text-dragged")
    if re.search(r"cmd: ", log()[k:]): failures.append("text drag: something was run")
    let_go(); require(r"drop: 8 character\(s\) on Terminal", k, 15); keys("ret"); require(r"out: +theredrag\.txt", k, 15)
    # Escape gives a drag up, and the text stays as it was.
    k = q.mark(); hold(x0 + 90, row, (x0 + 60, row + 60)); require(r"drag: 8 character", k, 15); keys("esc"); require(r"drag: given up", k, 15); let_go()
    # Out of the Terminal: a word of the second answer, whose row is known when the screen is empty.
    q.click(100, 300); q.run("wipe"); q.run("read zebra.txt", r"out: zebra"); time.sleep(0.8)
    at = (58 + 18, 130 + 18); q.move(*at); time.sleep(0.8); k = q.mark()
    for _ in range(2): q.mon("mouse_button 1", 0.04); q.mon("mouse_button 0", 0.04)
    require(r"term: 5 character\(s\) selected", k, 15); time.sleep(1.0)
    k = q.mark(); hold(*at, (120, 200), (x0 + 200, y0 + 300)); let_go()
    require(r"drag: 5 character\(s\) from Terminal", k, 15); require(r'drop: 5 character\(s\) on app window "drag\.txt"', k, 15); require(r"proc: edit: edited", k, 15)
    k = q.mark(); keys("ctrl-s"); require(r"proc: edit: saved \(19 bytes\)", k, 15); keys("ctrl-w"); require(r'wm: app window "drag\.txt" gone', k, 15)
    # A folder out of Files.
    k = q.mark(); q.click(*on_shelf(q, "Files")); require(r"focus=Files", k, 15); q.click(510, 278); require(r"files: /home/alice \(", k, 15); time.sleep(0.5)
    k = q.mark(); hold(748, 306, (700, 320), (100, 300)); m = require(r"drag: (\S+) from Files", k, 15); let_go()
    require(rf"drop: {re.escape(m.group(1))} on Terminal \(1 path\(s\)\)", k, 15); keys("ret"); require(rf"cmd: [^\n]*/home/alice/{re.escape(m.group(1))}", k, 15)
    # Nothing of what was dragged is in the desktop's lines.
    if re.search(r"(?:drag|drop): [^\n]*(?:zebra|there)", log()): failures.append("text drag: the log has some of the text")
    q.run("drop zebra.txt"); q.run("drop drag.txt")


def menu_bar(q, require):
    """The menus on the bar: opened, changed and closed by the pointer and by the keyboard, and what they do."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    k = q.mark(); q.click(*on_shelf(q, "Files")); require(r"focus=Files", k, 15); time.sleep(0.5)
    # Next to "Files" the menus start at the same places on every screen that is wide enough.
    k = q.mark(); q.click(232, 16); require(r"menu: Go \(\d+ item", k, 15)
    k = q.mark(); q.move(105, 16); require(r"menu: File \(\d+ item", k, 15)
    k = q.mark(); q.move(232, 16); require(r"menu: Go \(\d+ item", k, 15); q.move(280, 90); time.sleep(0.6); q.shot("menu-go")
    k = q.mark(); q.click(280, 90); require(r"menu: chose Home", k, 15); require(r"files: /home/alice \(", k, 15)
    # Pressed, moved and let go over an item.
    k = q.mark(); q.drag(232, 16, 280, 116); require(r"menu: chose Documents", k, 15); require(r"files: /home/alice/Documents \(", k, 15)
    k = q.mark(); q.click(232, 16); require(r"menu: Go", k, 15); q.click(900, 600); require(r"menu: closed", k, 15)
    # The keyboard: the last menu is one to the left of the first.
    k = q.mark(); keys("meta_l-f10"); require(r"menu: File", k, 15); keys("left"); require(r"menu: Help", k, 15)
    keys("ret"); require(r"menu: chose Keyboard Shortcuts", k, 15); time.sleep(0.6); q.shot("menu-keys"); keys("esc")
    k = q.mark(); keys("meta_l-f10", "left", "left"); require(r"menu: Window", k, 15); keys("ret")
    require(r"menu: chose Minimise", k, 15); require(r"wm: minimise Files", k, 15)
    q.click(100, 300)


def files_work(q, require):
    """Files by keyboard: a folder is made, given another name, copied, moved, put into the trash and back, and with another
    one deleted for good, that only after a question."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    k = q.mark(); q.click(*on_shelf(q, "Files")); require(r"focus=Files", k, 15); time.sleep(0.5)
    k = q.mark(); q.click(232, 16); require(r"menu: Go", k, 15); q.click(280, 90); require(r"files: /home/alice \(", k, 15)
    k = q.mark(); keys("ctrl-n"); require(r"files: asks \(Folder\)", k, 15); q.type("Trip"); require(r"files: new folder Trip: done", k, 15)
    k = q.mark(); keys("f2"); require(r"files: asks \(Rename\)", k, 15); q.shot("files-rename"); q.type("Reise"); require(r"files: rename Trip: done", k, 15)
    k = q.mark(); keys("ctrl-c", "ctrl-v"); require(r"clipboard: a folder from Files \(copied\)", k, 15); require(r"files: copy Reise: done", k, 15)
    # The copy is chosen now: into the first one with it.
    k = q.mark(); keys("ctrl-x", "r"); require(r"files: select Reise(?=\s)", k, 15); keys("ret"); require(r"files: /home/alice/Reise \(0 item", k, 15)
    keys("ctrl-v"); require(r"files: move Reise copy: done", k, 15); keys("backspace"); require(r"files: /home/alice \(", k, 15)
    # Delete puts it into the trash can without a question; from there it comes back.
    k = q.mark(); keys("r", "delete"); require(r"files: trash Reise: done", k, 15)
    q.click(510, 410); require(r"files: /home/alice/Library/Trash \(1 item", k, 15); q.shot("files-trash")
    k = q.mark(); keys("r", "meta_l-f10", "p", "ret"); require(r"files: put back Reise: done", k, 15); keys("backspace")
    q.click(510, 278); require(r"files: /home/alice \(", k, 15)
    # Several: with Shift from the keyboard, and with Ctrl held while the pointer presses (on what is first there).
    k = q.mark(); keys("ctrl-n"); require(r"files: asks \(Folder\)", k, 15); q.type("Rom"); require(r"files: new folder Rom: done", k, 15)
    k = q.mark(); keys("shift-left"); require(r"files: 2 chosen", k, 15)
    for n in (3, 2):
        q.move(748, 306); time.sleep(0.5); k = q.mark(); q.mon("sendkey ctrl 1500", 0.4); q.mon("mouse_button 1", 0.1); q.mon("mouse_button 0", 1.6); require(rf"files: {n} chosen", k, 15)
        q.shot(f"files-chosen-{n}")
    k = q.mark(); keys("delete"); require(r"files: trash Reise: done", k, 15); require(r"files: trash Rom: done", k, 15)
    if re.search(r"files: asks", log()[k:]): failures.append("files: the trash can asks")
    # For good only after a question, and Enter alone does not do it.
    q.click(510, 410); require(r"files: /home/alice/Library/Trash \(2 item", k, 15)
    k = q.mark(); keys("r", "delete"); require(r"files: asks \(Delete\)", k, 15); q.shot("files-delete"); keys("ret")
    keys("meta_l-f10", "up", "ret"); require(r"files: asks \(Empty\)", k, 15); q.shot("files-empty"); keys("tab", "ret")
    require(r"files: delete Reise: done", k, 15); require(r"files: delete Rom: done", k, 15)
    if len(re.findall(r"files: deleting", log()[k:])) != 2: failures.append("files: deleted without the question")
    q.click(510, 278); require(r"files: /home/alice \(", k, 15)
    # Everything as a list, and sorted the other way by a press on the heading; it is kept, and back again from the menu.
    k = q.mark(); q.click(191, 16); require(r"menu: View", k, 15); keys("e", "ret"); require(r"files: view name rows(?=\s)", k, 15)
    k = q.mark(); q.click(732, 212); require(r"files: view name down rows(?=\s)", k, 15); q.shot("files-list")
    k = q.mark(); q.click(740, 250); require(r"files: select \w+", k, 15)
    q.click(100, 300); q.run("read ~/.aura-prefs", r"out: files name down rows")
    k = q.mark(); q.click(*on_shelf(q, "Files")); require(r"focus=Files", k, 15); q.click(191, 16); require(r"menu: View", k, 15); keys("t", "ret"); require(r"files: view name rows(?=\s)", k, 15)
    k = q.mark(); q.click(191, 16); require(r"menu: View", k, 15); keys("f", "ret"); require(r"files: view name(?=\s)", k, 15)
    n = q.mark(); q.click(100, 300); q.run("look ~"); q.run("look ~/Library/Trash"); time.sleep(1)
    if re.search(r"Reise|Rom\b", re.sub(r"files: [^\n]*", "", log()[n:])): failures.append("files: the folders are still there")


def context_menus(q, require):
    """The other button's menus: for the folder, for what is in it (which it chooses), for the desktop; with Shift+F10 and
    the Menu key too. And a box drawn around items chooses them. The screen is 1024x768 here."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    k = q.mark(); q.click(*on_shelf(q, "Files")); require(r"focus=Files", k, 15); q.click(510, 278); require(r"files: /home/alice \(", k, 15); time.sleep(0.5)
    free = (900, 536)  # beside the heading "Files"
    k = q.mark(); q.right(*free); require(r"menu: of the folder \([3-8] item", k, 15); q.shot("menu-folder")
    k = q.mark(); q.right(748, 306); require(r"menu: closed", k, 15); require(r"files: select \w+", k, 15); require(r"menu: of what is chosen \([5-9] item", k, 15); time.sleep(0.4); q.shot("menu-item")
    k = q.mark(); keys("compose"); require(r"menu: closed", k, 15)
    k = q.mark(); keys("shift-f10"); require(r"menu: of what is chosen", k, 15); keys("c", "c", "ret")
    require(r"menu: chose Copy(?=\s)", k, 15); require(r"clipboard: a folder from Files \(copied\)", k, 15)
    k = q.mark(); q.click(*free); keys("compose"); require(r"menu: of the folder", k, 15); keys("esc"); require(r"menu: closed", k, 15)
    # What was made is taken back, into the trash can, and made again.
    k = q.mark(); keys("ctrl-n"); require(r"files: asks \(Folder\)", k, 15); q.type("Oslo"); require(r"files: new folder Oslo: done", k, 15)
    k = q.mark(); keys("ctrl-z"); require(r"files: undo 1 item", k, 15); require(r"files: trash Oslo: done", k, 15)
    k = q.mark(); keys("ctrl-y"); require(r"files: redo 1 item", k, 15); require(r"files: put back Oslo: done", k, 15); keys("ctrl-z"); require(r"files: trash Oslo: done", k, 15)
    # From the edge beside the first folder over the row.
    k = q.mark(); q.move(673, 262); time.sleep(0.4); q.mon("mouse_button 1", 0.4)
    for x in (720, 860, 1000): q.move(x, 330); time.sleep(0.2)
    q.shot("files-box"); q.mon("mouse_button 0", 0.4); require(r"files: \d+ chosen", k, 15)
    k = q.mark(); q.right(1000, 690); require(r"menu: of the desktop \(6 item", k, 15); q.shot("menu-desktop"); q.click(500, 667); require(r"menu: closed", k, 15)
    k = q.mark(); q.right(700, 162); require(r"menu: of the window \(8 item", k, 15); keys("esc")
    q.click(100, 300)


def screenshots(q, require):
    """Print takes a picture of the screen, with Alt of the window in front, with Shift of an area that is chosen then. They
    go to Pictures. Returns what `same_picture` compares once the machine is off."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    saved = r"screenshot: saved, (\d+) byte\(s\), (Screenshot \d[^\n]*?\.png)"
    q.click(100, 300); q.run("wipe"); time.sleep(1.0); q.shot("taken-screen")
    k = q.mark(); keys("print"); require(r"screenshot: 1024x768(?=\s)", k, 15); whole = require(saved, k, 90).group(2)
    q.shot("taken-toast")
    k = q.mark(); keys("alt-print"); require(r"screenshot: 600x430(?=\s)", k, 15); require(saved, k, 60)
    k = q.mark(); keys("shift-print"); require(r"screenshot: choosing an area", k, 15); time.sleep(0.5); q.drag(60, 80, 360, 280)
    require(r"screenshot: 301x201(?=\s)", k, 15); require(saved, k, 60)
    k = q.mark(); keys("meta_l-shift-4"); require(r"screenshot: choosing an area", k, 15); keys("right", "shift-down"); q.mon("screendump target/shots/taken-area.ppm", 1.0)
    keys("ret"); require(r"screenshot: 512x392(?=\s)", k, 15); require(saved, k, 60)
    k = q.mark(); keys("shift-print"); require(r"screenshot: choosing an area", k, 15); keys("esc"); require(r"screenshot: given up", k, 15)
    q.run(f'dup "/home/alice/Pictures/{whole}" /public/taken.png'); q.run("info /public/taken.png", r"out: [^\n]*KiB"); q.run("sync", r"cmd: ")
    return "/public/taken.png", "taken-screen"


def pictures_volume(path):
    """A freshly created NVMe disk with pictures on it: a large PNG whose colours say where they are, JPEGs as they come and turned,
    one that breaks off, and a text that says it is a PNG."""
    import struct, zlib
    make_nvme_fixture(path)
    def chunk(name, data): return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
    w, h = 4000, 3000
    z = zlib.compressobj(1)
    # Red goes across, green down, in steps of 8 pixels.
    red = [bytes([x * 255 // w & 255, 0, 96]) * 8 for x in range(0, w, 8)]
    data = b""
    for y in range(0, h, 8):
        row = bytearray(b"".join(red)); row[1::3] = bytes([y * 255 // h]) * w
        data += z.compress((b"\0" + row) * 8)
    data += z.flush()
    files = {"BIG.PNG": b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", data) + chunk(b"IEND", b"")}
    for name, src in (("C.JPG", "progressive"), ("D.JPG", "turned")): files[name] = open(f"pictures/tests/data/{src}.jpg", "rb").read()
    files["E.JPG"] = files["C.JPG"][:len(files["C.JPG"]) * 2 // 3]
    files["F.PNG"] = b"this is no picture\n"
    sys.path.insert(0, "scripts"); import testpdf
    for name, body in testpdf.files().items(): files["DOCS/" + name.upper()] = body
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    for folder in ("SHOW", "DOCS"): subprocess.run(["mmd", "-i", path + "@@1M", "::/" + folder], check=True, env=env)
    for name, data in files.items():
        with open("target/picture.part", "wb") as f: f.write(data)
        subprocess.run(["mcopy", "-i", path + "@@1M", "target/picture.part", "::/" + ("" if "/" in name else "SHOW/") + name], check=True, env=env)


def pictures(q, require):
    """Pictures, sealed with the system: opens what Files gives it, goes through the folder, larger, smaller, moved and turned. What it
    shows is compared with what was on the screen; a picture larger than the memory a program may have is shown, too."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    def screen(name):
        with open(f"target/shots/{name}.ppm", "rb") as f:
            f.readline(); w, h = map(int, f.readline().split()); f.readline(); return w, h, f.read()
    # The disk with the pictures is the administrator's until it is opened to everyone.
    q.click(100, 300); k = q.mark(); q.run("become admin " + ADMIN_PIN, r"session: user admin"); time.sleep(1.5)
    q.run("grant aurora-data everyone", r"out: [^\n]*now open to everyone"); q.run("become alice 1111", r"session: user alice"); time.sleep(1.5)
    q.click(100, 300); q.run("permit pictures files.read", r"out: [^\n]*pictures may now use: files\.read")
    q.run("look ~/Pictures", r"out: [^\n]*Screenshot"); time.sleep(0.5)
    names = re.findall(r"Screenshot \d[^\n]*?\.png", log()[log().rindex("look ~/Pictures"):])
    k = q.mark(); q.run(f'open "/home/alice/Pictures/{names[0]}"')
    m = require(r'wm: open app window "Screenshot[^"]*" 760x520 at (-?\d+),(-?\d+)', k, 60); x0, y0 = int(m.group(1)), int(m.group(2))
    require(r"proc: pictures: PNG 1024x768", k, 30); require(r"proc: pictures: read 640x480 in \d+ ms(?=\s)", k, 60)
    time.sleep(1.0); q.shot("pictures-fit")
    # The system's print sheet for it, and away again; the picture has the keys afterwards.
    k = q.mark(); keys("ctrl-p"); require(r"proc: pictures: print sheet", k, 15); require(r"print sheet: open for ", k, 15); time.sleep(0.4); q.shot("pictures-print"); keys("esc"); require(r"print sheet: closed", k, 15)
    k = q.mark(); keys("right"); require(r"proc: pictures: PNG 600x430", k, 30); require(r"proc: pictures: read 600x430 in", k, 60)
    # The area that was chosen on the screen, pixel for pixel: the row in the middle is found in the window.
    k = q.mark(); keys("right"); require(r"proc: pictures: PNG 301x201", k, 30); require(r"proc: pictures: read 301x201 in", k, 60)
    time.sleep(1.0); q.shot("pictures-area")
    w, h, was = screen("taken-screen"); _, _, now = screen("pictures-area")
    rows = [was[((80 + y) * w + 60) * 3:((80 + y) * w + 361) * 3] for y in range(201)]
    first = next(((x, y) for y in range(y0, y0 + 300) for x in [now.find(rows[100], y * w * 3, (y + 1) * w * 3)] if x >= 0), None)
    if first is None: failures.append("pictures: the area that was taken is not shown as it was")
    else:
        at, y = first
        off = sum(now[at + (r - 100) * w * 3:at + (r - 100) * w * 3 + 903] != rows[r] for r in range(201))
        # Rows of one colour are alike, so the one that was found may be another one.
        if off and len(set(rows)) > 1: 
            tops = [t for t in range(y0, y0 + 320) if now[(t * w + at // 3 % w) * 3:][:903] == rows[0]]
            off = min([sum(now[((t + r) * w + at // 3 % w) * 3:][:903] != rows[r] for r in range(201)) for t in tops] or [201])
        print(f"  pictures: {off} of 201 rows differ from the screen that was taken")
        if off: failures.append(f"pictures: {off} rows are not as they were on the screen")
    k = q.mark(); keys("equal"); require(r"proc: pictures: 200%, turned 0", k, 15); keys("r"); require(r"proc: pictures: 200%, turned 1", k, 15); require(r"proc: pictures: read ", k, 30)
    keys("down", "right"); q.drag(x0 + 380, y0 + 300, x0 + 300, y0 + 220); time.sleep(0.8); q.shot("pictures-large")
    k = q.mark(); keys("0"); require(r"proc: pictures: 100%, turned 1", k, 15); keys("left"); require(r"proc: pictures: PNG 600x430", k, 30)
    # Larger window, more of it.
    k = q.mark(); keys("home", "right", "right"); require(r"proc: pictures: PNG 512x392", k, 30)
    k = q.mark(); keys("ctrl-w"); require(r'wm: app window "Screenshot[^"]*" gone', k, 15)
    # From Files, by the way a person opens it; the first of the folder is larger than what a program may map.
    k = q.mark(); q.click(100, 300); q.run("open /media/aurora-data/SHOW/BIG.PNG")
    m = require(r'wm: open app window "BIG\.PNG" 760x520 at (-?\d+),(-?\d+)', k, 60); x0, y0 = int(m.group(1)), int(m.group(2))
    require(r"proc: pictures: PNG 4000x3000", k, 30); m = require(r"proc: pictures: read 640x480 in (\d+) ms(?=\s)", k, 200)
    print(f"  pictures: 4000x3000 PNG in {m.group(1)} ms"); time.sleep(1.0); q.shot("pictures-big")
    w, h, now = screen("pictures-big")
    left, top = x0 + (760 - 640) // 2, y0
    for px, py in ((60, 60), (300, 200), (500, 440)):
        r, g, b = now[((top + py) * w + left + px) * 3:][:3]
        if abs(r - px * 255 // 640) > 4 or abs(g - py * 255 // 480) > 4 or abs(b - 96) > 2: failures.append(f"pictures: {px},{py} of the large one is {r},{g},{b}")
    k = q.mark(); keys("1"); require(r"proc: pictures: 100%, turned 0", k, 15); require(r"proc: pictures: read \d{3,4}x\d{3,4} in", k, 120)
    # As large as the window gets (what was read around the smaller one is enough), and turned there, where it needs the most memory.
    k = q.mark(); keys("meta_l-up"); require(r"proc: pictures: window (?:8|9|10)\d\dx\d+", k, 15)
    k = q.mark(); keys("r"); require(r"proc: pictures: 100%, turned 1", k, 15); require(r"proc: pictures: read \d{3,4}x\d{3,4} in", k, 120); time.sleep(0.8); q.shot("pictures-full")
    k = q.mark(); keys("pgdn"); require(r"proc: pictures: JPEG 61x43", k, 30); require(r"proc: pictures: read 61x43 in \d+ ms(?=\s)", k, 30)
    k = q.mark(); keys("right"); require(r"proc: pictures: JPEG \d+x\d+", k, 30); require(r"proc: pictures: read ", k, 30)
    k = q.mark(); keys("right"); require(r"proc: pictures: JPEG 61x43", k, 30); require(r"proc: pictures: read 61x43 in \d+ ms, damaged", k, 30); time.sleep(0.6); q.shot("pictures-damaged")
    k = q.mark(); keys("right"); require(r"proc: pictures: no picture: ", k, 30); time.sleep(0.6); q.shot("pictures-none")
    # The folder changes meanwhile: one more, that one under another name, and it is deleted; then the next one is shown.
    show = "/media/aurora-data/SHOW"
    k = q.mark(); keys("meta_l-down"); require(r"proc: pictures: window 760x520", k, 15)
    k = q.mark(); q.click(100, 300); q.run(f"dup {show}/C.JPG {show}/X.JPG"); require(r"proc: pictures: folder changed, 5 of 6", k, 30)
    k = q.mark(); q.click(x0 + 30, y0 + 470); keys("right"); require(r"proc: pictures: read 61x43 in \d+ ms(?=\s)", k, 30)
    k = q.mark(); q.click(100, 300); q.run(f"move {show}/X.JPG {show}/B.JPG"); require(r"proc: pictures: folder changed, 1 of 6, another name", k, 30)
    k = q.mark(); q.run(f"drop {show}/B.JPG"); require(r"proc: pictures: folder changed, 1 of 5, the next one", k, 30); require(r"proc: pictures: PNG 4000x3000", k, 30)
    # Closed while it reads.
    q.click(x0 + 30, y0 + 470)
    k = q.mark(); keys("ctrl-w"); require(r'wm: app window "BIG\.PNG" gone', k, 15); q.click(100, 300)


def pdf_viewer(q, require):
    """PDF Viewer, sealed with the system: pages, sizes, links, the table of contents, finding and copying text, a document with a
    password, one that is no document, and one that changes meanwhile. scripts/testpdf.py says what is on the pages."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    def seen(name, *want):
        """What stands at these places of the window: (x, y, colour)."""
        time.sleep(0.8); q.shot(name)
        with open(f"target/shots/{name}.ppm", "rb") as f:
            f.readline(); w, h = map(int, f.readline().split()); f.readline(); px = f.read()
        for x, y, colour in want:
            got = px[((y0 + y) * w + x0 + x) * 3:][:3]
            if any(abs(a - b) > 3 for a, b in zip(got, bytes.fromhex(colour))): failures.append(f"pdfview: {name}: at {x},{y} is {got.hex()}, not {colour}")
    show = "/media/aurora-data/DOCS"
    q.click(100, 300); q.run("permit pdfview files.read", r"out: [^\n]*pdfview may now use: files\.read")
    # As a person opens it from Files. The window is 760 x 640, and the widest page fits: 724 pixels, 12 from the edge.
    k = q.mark(); q.run(f"open {show}/TEST.PDF")
    m = require(r'wm: open app window "TEST\.PDF" 760x640 at (-?\d+),(-?\d+)', k, 60); x0, y0 = int(m.group(1)), int(m.group(2))
    require(r"\[ ok \] pdf: a document of pid \d+ is read in pdfd \(pid \d+, uid 913, console/memory/messages only, \d+ MiB heap\)", k, 30)
    m = require(r"pdfd: opened a document of \d+ bytes, 12 page\(s\), in (\d+) ms", k, 60); print(f"  pdfview: opened in {m.group(1)} ms")
    require(r"proc: pdfview: opened, 12 page\(s\)", k, 30); require(r"proc: pdfview: page 1 of 12, 91%", k, 30); require(r"proc: pdfview: 4 line\(s\) of contents", k, 30)
    m = require(r"pdfd: drew a page of 724 by 1025 pixels in (\d+) ms", k, 60); print(f"  pdfview: a page in {m.group(1)} ms")
    seen("pdf-page", (255, 316, "ff0000"), (140, 262, "ff0000"), (500, 316, "ffffff"), (14, 14, "ffffff"))
    k = q.mark(); keys("right"); require(r"proc: pdfview: page 2 of 12", k, 30); seen("pdf-lying", (100, 200, "0000ff"), (600, 200, "008000"))
    # Links: to a page, back again, and to the web (it is only shown, and can be copied).
    k = q.mark(); keys("home"); require(r"proc: pdfview: page 1 of 12", k, 15); time.sleep(0.8)
    k = q.mark(); q.click(x0 + 255, y0 + 517); require(r"proc: pdfview: link to page 3", k, 15); require(r"proc: pdfview: page 3 of 12", k, 15)
    k = q.mark(); keys("backspace"); require(r"proc: pdfview: page 1 of 12", k, 15); time.sleep(0.8)
    k = q.mark(); q.click(x0 + 255, y0 + 578); require(r"proc: pdfview: web link", k, 15); time.sleep(0.4); q.shot("pdf-web"); keys("ctrl-c"); require(r"proc: pdfview: copied 26 letter\(s\)", k, 15)
    # Finding, large and small letters alike, from the page that is seen and round the end.
    k = q.mark(); keys("ctrl-f"); time.sleep(0.4); q.type("needle"); require(r"proc: pdfview: found 3 time\(s\) on 12 page\(s\)", k, 60); require(r"proc: pdfview: page 3 of 12", k, 15)
    seen("pdf-found"); k = q.mark(); keys("ret", "ret"); require(r"proc: pdfview: page 9 of 12", k, 15); k = q.mark(); keys("ret"); require(r"proc: pdfview: page 3 of 12", k, 15)
    k = q.mark(); keys("esc"); time.sleep(0.4)
    # Selecting: a word with two clicks, lines by dragging; copied into the Terminal's line by hand of the person.
    keys("home", "right", "right"); time.sleep(1.0); seen("pdf-table")
    k = q.mark(); q.drag(x0 + 90, y0 + 135, x0 + 300, y0 + 224); require(r"proc: pdfview: selected \d+ letter\(s\)", k, 15); seen("pdf-chosen")
    n = int(re.search(r"proc: pdfview: selected (\d+) letter", log()[k:]).group(1)); keys("ctrl-c"); m = require(r"proc: pdfview: copied (\d+) letter\(s\)", k, 15)
    if not 40 <= n <= 80: failures.append(f"pdfview: {n} letters were selected")
    k = q.mark(); keys("ctrl-a"); require(r"proc: pdfview: selected \d{3} letter\(s\)", k, 15); keys("esc")
    # Sizes, by the keys and the buttons: 100 percent, whole page, the width again.
    k = q.mark(); keys("equal"); require(r"proc: pdfview: page 3 of 12, 100%", k, 15); keys("equal"); require(r"proc: pdfview: page 3 of 12, 125%", k, 15); require(r"pdfd: drew a page of 992 by 1404 pixels", k, 60); seen("pdf-large")
    k = q.mark(); keys("2"); require(r"proc: pdfview: page 3 of 12, \d\d%", k, 15); seen("pdf-whole"); k = q.mark(); keys("0"); require(r"proc: pdfview: page 3 of 12, 91%", k, 15)
    # The table of contents, at the left; and the page as text.
    k = q.mark(); keys("home", "c"); time.sleep(0.8); keys("down", "down"); require(r"proc: pdfview: page 3 of 12", k, 15); seen("pdf-contents"); k = q.mark(); keys("end"); require(r"proc: pdfview: page 12 of 12", k, 15)
    k = q.mark(); keys("esc", "c"); time.sleep(0.4); keys("t"); require(r"proc: pdfview: as text", k, 15); seen("pdf-text"); keys("esc"); require(r"proc: pdfview: as pages", k, 15)
    # Larger window; and the document is another one meanwhile: it is read again and stays where it was.
    k = q.mark(); keys("home", "right", "right", "right"); require(r"proc: pdfview: page 4 of 12", k, 15); k = q.mark(); keys("meta_l-up"); require(r"proc: pdfview: window (?:8|9|10)\d\dx\d+", k, 15); seen("pdf-window")
    k = q.mark(); keys("meta_l-down"); require(r"proc: pdfview: window 760x640", k, 15)
    k = q.mark(); q.click(100, 300); q.run(f"dup {show}/TEST.PDF {show}/NEW.PDF"); q.run(f"drop {show}/TEST.PDF"); q.run(f"dup {show}/NEW.PDF {show}/TEST.PDF")
    require(r"proc: pdfview: the file changed", k, 30); require(r"proc: pdfview: opened, 12 page\(s\)", k, 30); require(r"proc: pdfview: page 4 of 12, 91%", k, 15)
    k = q.mark(); q.click(x0 + 700, y0 + 300); keys("ctrl-w"); require(r'wm: app window "TEST\.PDF" gone', k, 15)
    k = q.mark(); q.click(100, 300); q.run(f"open {show}/LOCKED.PDF"); m = require(r'wm: open app window "LOCKED\.PDF" 760x640 at (-?\d+),(-?\d+)', k, 60); x0, y0 = int(m.group(1)), int(m.group(2))
    require(r"proc: pdfview: locked(?=\s)", k, 60); time.sleep(0.6); q.type("wrong"); require(r"proc: pdfview: locked, another password", k, 30); q.type("sesame", enter=False); seen("pdf-locked"); keys("ret")
    require(r"proc: pdfview: opened, 12 page\(s\)", k, 60); seen("pdf-opened", (255, 316, "ff0000"))
    if re.search(r"sesame", "\n".join(l for l in log()[k:].splitlines() if not l.startswith("cmd:"))): failures.append("pdfview: the password is in the log")
    k = q.mark(); keys("ctrl-w"); require(r'wm: app window "LOCKED\.PDF" gone', k, 15)
    k = q.mark(); q.click(100, 300); q.run(f"open {show}/TORN.PDF"); require(r"proc: pdfview: no document: it is not a PDF document, or it is damaged", k, 60); time.sleep(0.6); q.shot("pdf-none")
    k = q.mark(); keys("ctrl-w"); require(r'wm: app window "TORN\.PDF" gone', k, 15); q.click(100, 300)
    if re.search(r"pdfd \(pid \d+\) went on without its program", log()): failures.append("pdfview: a pdfd did not end with its program")


def own_look(q, require):
    """How the desktop looks is each person's own: what they chose is there when they come back, and nobody else has it. A picture
    of their own becomes the wallpaper by its menu in Files; the sign-in screen does not show it."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    def seen(name, own):
        """Whether the shot shows BIG.PNG behind the windows: its colours say where they are."""
        with open(f"target/shots/{name}.ppm", "rb") as f:
            f.readline(); w, h = map(int, f.readline().split()); f.readline(); px = f.read()
        for x, y in ((12, 640), (100, 700), (250, 740)):
            r, g, b = px[(y * w + x) * 3:][:3]
            if (abs(r - x * 255 // w) <= 4 and abs(g - y * 255 // h) <= 4 and abs(b - 96) <= 2) != own:
                failures.append(f"own look: {name}: {x},{y} is {r},{g},{b}, {'not' if own else 'still'} the person's picture")
    def looked(name, w, h):
        """Whether the shot shows all of BIG.PNG, `w` x `h` large, in the middle of the screen's width."""
        with open(f"target/shots/{name}.ppm", "rb") as f:
            f.readline(); sw, sh = map(int, f.readline().split()); f.readline(); px = f.read()
        at = lambda x, y: tuple(px[(y * sw + x) * 3:][:3])
        near = lambda p, r, g: abs(p[0] - r) <= 4 and abs(p[1] - g) <= 4 and abs(p[2] - 96) <= 2
        # Its left upper corner is the only place without red and green.
        x0 = (sw - w) // 2
        y0 = next((y for y in range(sh - h) if near(at(x0 + 2, y), 0, 0) and near(at(x0 + w - 3, y), 253, 0)), None)
        if y0 is None: failures.append(f"quick look: {name}: the picture's upper edge is not there"); return
        for u, v in ((0.02, 0.98), (0.98, 0.98), (0.1, 0.5), (0.9, 0.3)):
            p = at(x0 + int(u * w), y0 + int(v * h))
            if not near(p, u * 255, v * 255): failures.append(f"quick look: {name}: at {u},{v} it is {p}")
    show = "/media/aurora-data/SHOW"
    read = r"wallpaper: a picture of \d+ KiB is read in mediad \(pid \d+, uid 902, console/memory/messages only\) for 1024x768"
    q.click(100, 300); q.run("theme dark", r"theme: dark"); q.run("theme accent teal", r"look: Borealis wallpaper, accent Teal")
    # What is no picture is said so, and the wallpaper stays.
    k = q.mark(); q.run(f"theme wallpaper {show}/F.PNG"); require(read, k, 30); require(r"toast: The wallpaper cannot be shown: F\.PNG: not a picture that can be shown", k, 60)
    k = q.mark(); q.run(f"open {show}"); require(r"focus=Files", k, 15); keys("b"); require(r"files: select BIG\.PNG", k, 15)
    # A quick look at it, decoded elsewhere too: all of it in its own shape. The next file is no picture. Escape takes the look away.
    glance = r"quick look: a picture of \d+ KiB is read in mediad \(pid \d+, uid 902, console/memory/messages only\) for \d+x\d+"
    t0 = time.time(); k = q.mark(); keys("spc"); require(r"files: a quick look at a picture", k, 15); require(glance, k, 30); require(r"quick look: read by mediad", k, 200)
    there = r"files: the picture is there, (\d+)x(\d+)"; require(there, k, 30); m = re.search(there, log()[k:]); print(f"  quick look: a 4000x3000 PNG after {time.time() - t0:.1f} s")
    if m:
        w, h = int(m.group(1)), int(m.group(2))
        if abs(w * 3 - h * 4) > 4 or w < 400: failures.append(f"quick look: a picture of 4000x3000 became {w}x{h}")
        time.sleep(0.5); q.shot("glance-picture"); looked("glance-picture", w, h)
    k = q.mark(); keys("f"); require(r"files: the quick look is closed", k, 15); require(r"files: select F\.PNG", k, 15)
    k = q.mark(); keys("spc"); require(r"quick look: not shown: not a picture that can be shown", k, 60); time.sleep(0.5); q.shot("glance-none")
    k = q.mark(); keys("up"); require(glance, k, 30); keys("esc"); require(r"files: the quick look is closed", k, 15)
    # The folder as cards: a small picture of each that is one, one after the other, and of the first with all its colours.
    t0 = time.time(); k = q.mark(); q.click(191, 16); require(r"menu: View", k, 15); keys("e", "e", "ret"); require(r"files: view name cards(?=\s)", k, 15)
    require(r"files: small pictures: 4 of 5 there", k, 200); print(f"  small pictures: five files, one of 4000x3000, after {time.time() - t0:.1f} s"); time.sleep(1.0); q.shot("small-pictures")
    with open("target/shots/small-pictures.ppm", "rb") as f: f.readline(); f.readline(); f.readline(); px = f.read()
    n = sum(1 for i in range(2, len(px), 3) if abs(px[i] - 96) <= 1 and px[i - 2] + px[i - 1] > 8)
    # (100x75 of its own, and a part of two others.)
    if not 7000 < n < 14000: failures.append(f"small pictures: {n} pixels have the large picture's blue, not some 10000")
    # Gone and back again they are there at once: nothing is read twice.
    k = q.mark(); q.click(191, 16); require(r"menu: View", k, 15); keys("f", "ret"); require(r"files: view name(?=\s)", k, 15)
    keys("b"); time.sleep(0.5)
    if re.search(r"(quick look|small picture)[^\n]*(PNG|SHOW)", log()): failures.append("quick look: the log names a file")
    k = q.mark(); keys("compose"); require(r"menu: of what is chosen", k, 15); q.shot("menu-picture"); keys("u", "ret"); require(r"menu: chose Use as Wallpaper", k, 15)
    t0 = time.time(); require(read, k, 30); require(r"wallpaper: read by mediad", k, 200); require(r"look: own wallpaper, accent Teal", k, 30)
    print(f"  own look: a 4000x3000 PNG is the wallpaper after {time.time() - t0:.1f} s"); time.sleep(1.0); q.shot("wall-own"); seen("wall-own", True)
    # Another person has what the system starts with, and the first finds it all again.
    q.click(100, 300); k = q.mark(); q.run("become bob 2222", r"session: user bob"); require(r"look: Borealis wallpaper, accent auto", k, 15); require(r"theme: light", k, 15)
    time.sleep(1.0); q.shot("wall-bob"); seen("wall-bob", False)
    k = q.mark(); q.run("become alice 1111", r"session: user alice"); require(r"theme: dark", k, 15); require(r"wallpaper: read by mediad", k, 200); require(r"look: own wallpaper, accent Teal", k, 30)
    k = q.mark(); q.run("open settings"); require(r"focus=Settings", k, 15)
    # It is on the page where it was left.
    for _ in range(9):
        keys("ctrl-tab"); time.sleep(0.5)
        if "settings: page Appearance" in log()[k:]: break
    require(r"settings: page Appearance", k, 15); time.sleep(0.8); q.shot("wall-settings"); keys("esc")
    k = q.mark(); q.run("away"); require(r"lock: screen locked", k, 15); time.sleep(1.0); q.shot("wall-locked"); seen("wall-locked", False)
    k = q.mark(); q.type("1111"); require(r"lock: signed in as alice", k, 60); time.sleep(1.0); q.shot("wall-back"); seen("wall-back", True)
    q.click(100, 300); q.run("read ~/.aura-prefs", r"out: [^\n]*picture /media/aurora-data/SHOW/BIG\.PNG")
    q.run("theme light", r"theme: light"); q.run("theme accent auto", r"look: own wallpaper, accent auto"); q.run("theme wallpaper borealis", r"look: Borealis wallpaper, accent auto")


def desktops(q, require):
    """Four desktops: by the keyboard, by the boxes on the bar, with the window in front, and by what brings a window to the front."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.3)
    k = q.mark(); keys("meta_l-ctrl-right"); require(r"wm: desktop 2 \(0 window", k, 15); q.shot("desktop-two")
    k = q.mark(); q.click(*on_shelf(q, "Files")); require(r"wm: desktop 1 \([1-9]", k, 15); require(r"focus=Files", k, 15)
    k = q.mark(); keys("meta_l-ctrl-shift-right"); require(r"wm: desktop 2 \(1 window\(s\)\), with Files", k, 15); time.sleep(1.2); q.shot("desktop-files")
    k = q.mark(); q.click(721, 16); require(r"wm: desktop 1 \([1-9]", k, 15); q.click(100, 300); q.run("echo on the first", r"out: on the first")
    k = q.mark(); keys("meta_l-2"); require(r"wm: desktop 2 \(1 window", k, 15)
    k = q.mark(); keys("meta_l-ctrl-shift-left"); require(r"wm: desktop 1 \([2-9]\d* window\(s\)\), with Files", k, 15)
    q.click(100, 300)


def own_keys(q, require):
    """Keys of one's own: from the list under Help and by the shell; whose they are, and what a key does that is nobody's. Then the
    number pad, and a dead key with Space."""
    def keys(*ks):
        for k in ks: q.mon(f"sendkey {k}", 0.25)
    q.click(100, 300); q.run("wipe")
    k = q.mark(); keys("meta_l-f10", "left"); require(r"menu: Help", k, 15); keys("ret"); require(r"menu: chose Keyboard Shortcuts", k, 15)
    # The first of the apps that come with the system: where the list has it (a page is 22 lines on this screen).
    ids = re.findall(r'\b(?:a|app)\("([a-z-]+)", |\bid: "([a-z-]+)", about: "[A-Z]', open("gfx/src/keys.rs").read().split("pub const ACTIONS", 1)[1])
    keys("pgdn", *["down"] * ([a or b for a, b in ids].index("files") - 22), "ret"); time.sleep(0.6); q.shot("keys-waiting")
    k = q.mark(); keys("meta_l-l"); require(r"keys: taken by lock", k, 15)
    k = q.mark(); keys("meta_l-e"); require(r"keys: others for files", k, 15); time.sleep(0.6); q.shot("keys-chosen"); keys("esc")
    q.run("read ~/.aura-prefs", r"out: [^\n]*keys Super\+E files")
    k = q.mark(); keys("meta_l-e"); require(r"focus=Files", k, 15)
    if "locked=true" in log()[k:]: failures.append("own keys: the screen was locked")
    # Something to open, by its path; and another key for what has one.
    q.click(100, 300); q.run("keys \"/System/Applications/Text Editor.app\" super+shift+t", r"Text Editor\.app: Super\+Shift\+T")
    q.run("keys lock Super+E", r"Super\+E is for files already"); q.run("keys lock Super+Shift+Q", r"lock: Super\+Shift\+Q")
    k = q.mark(); keys("meta_l-shift-t"); require(r"keys: opens what a person chose", k, 15); require(r'wm: open app window "', k, 60); keys("alt-f4")
    # Another person has none of them, and the first finds them again.
    q.click(100, 300); q.run("become bob 2222", r"session: user bob"); q.run("keys", r"lock +Super\+L\b")
    k = q.mark(); keys("meta_l-e"); time.sleep(1.0)
    if "focus=Files" in log()[k:]: failures.append("own keys: alice's key works for bob")
    k = q.mark(); q.run("become alice 1111", r"session: user alice"); q.click(100, 300); q.run("keys", r"lock +Super\+Shift\+Q  \(your own\)")
    k = q.mark(); keys("meta_l-shift-q"); require(r"lock: screen locked", k, 15)
    signin(q); q.click(100, 300); q.run("keys default", r"the standard keys again")
    # A letter with Super that nothing is for types nothing; the number pad types.
    k = q.mark(); keys("e", "c", "h", "o", "spc", "meta_l-k", "alt-k", "kp_4", "kp_2", "kp_add", "kp_7", "kp_enter"); require(r"out: 42\+7", k, 15)
    q.run("keyboard de", r"keyboard: layout de")
    k = q.mark(); keys("e", "c", "h", "o", "spc", "grave_accent", "spc", "grave_accent", "o", "ret"); require(r"out: \^\u00f4", k, 15)
    k = q.mark(); keys("k", "e", "z", "b", "o", "a", "r", "d", "spc", "u", "s", "ret"); require(r"keyboard: layout us", k, 15)


def same_picture(disk, path, shot):
    """The picture in the file on `disk` is what QEMU's own picture `shot` of the screen shows, but for the pointer and the clock."""
    import struct, zlib
    out = "target/taken.png"
    if os.path.exists(out): os.remove(out)
    subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "get", disk, path, out], check=True)
    b, at, z = open(out, "rb").read(), 8, b""
    w, h, depth, kind = struct.unpack(">IIBB", b[16:26])
    while at < len(b):
        n, name = struct.unpack(">I4s", b[at:at + 8]); data = b[at + 8:at + 8 + n]
        if struct.unpack(">I", b[at + 8 + n:at + 12 + n])[0] != zlib.crc32(name + data): failures.append(f"screenshot: the sum of {name} is wrong")
        if name == b"IDAT": z += data
        at += 12 + n
    raw, rows, above = zlib.decompress(z), [], bytearray(w * 3)
    for y in range(h):
        kind_of, row = raw[y * (w * 3 + 1)], bytearray(raw[y * (w * 3 + 1) + 1:(y + 1) * (w * 3 + 1)])
        if kind_of == 1:
            for i in range(3, len(row)): row[i] = (row[i] + row[i - 3]) & 255
        elif kind_of == 2: row = bytearray((a + b) & 255 for a, b in zip(row, above))
        rows.append(row); above = row
    with open(f"target/shots/{shot}.ppm", "rb") as f:
        f.readline(); size = tuple(map(int, f.readline().split())); f.readline(); screen = f.read()
    if (w, h, depth, kind) != (*size, 8, 2): failures.append(f"screenshot: {w}x{h}, depth {depth}, kind {kind}, of a screen {size}"); return
    # The bar has the clock, and the pointer is beside the shelf.
    off = [(x, y) for y in range(32, h) for x in range(w) if not (980 <= x and 680 <= y) and rows[y][x * 3:x * 3 + 3] != screen[(y * w + x) * 3:(y * w + x) * 3 + 3]]
    print(f"  screenshot: {len(b)} bytes, {len(off)} pixel(s) differ from the screen")
    if off: failures.append(f"screenshot: {len(off)} pixel(s) are not as on the screen, the first at {off[0]}")


def terminal_select(q, require):
    """Text in the Terminal is selected by presses, dragging and the keyboard, and Ctrl+Shift+C copies it."""
    # The Terminal is at 40,64; its rows are 18 px high and its characters 7.5 px wide.
    def at(row, col): return (58 + int(col * 7.5 + 3), 130 + 18 * row)
    def presses(n, row, col):
        q.move(*at(row, col)); time.sleep(0.8); k = q.mark()
        for _ in range(n): q.mon("mouse_button 1", 0.04); q.mon("mouse_button 0", 0.04)
        time.sleep(0.6); return k
    q.click(100, 300); q.run("wipe"); q.run("echo alpha-beta gamma"); time.sleep(1.0)
    k = presses(2, 1, 3); require(r"term: 10 character\(s\) selected", k, 10); q.shot("terminal-word")
    k = q.mark(); q.mon("sendkey ctrl-shift-c", 0.3); require(r"clipboard: 10 character\(s\) from Terminal", k, 10)
    # What was copied is pasted and run; nothing was interrupted.
    q.type("echo ", enter=False); q.mon("sendkey ctrl-v", 0.3); q.mon("sendkey ret", 0.3); require(r"cmd: [^\n]*\$ echo alpha-beta(?=\s)", k, 15)
    if re.search(r"term: ctrl-c", log()[k:]): failures.append("terminal: Ctrl+Shift+C interrupted")
    k = presses(3, 1, 3); require(r"term: 16 character\(s\) selected", k, 10)
    q.mon("sendkey esc", 0.3); time.sleep(1.0); k = q.mark(); q.drag(*at(1, 0), *at(1, 5)); require(r"term: 5 character\(s\) selected", k, 10)
    # The menu has it too, and Escape lets go of it before it clears the command line.
    k = q.mark(); q.mon("sendkey meta_l-f10", 0.4); q.mon("sendkey right", 0.4); require(r"menu: Edit \(3 item", k, 15); q.shot("terminal-menu")
    q.mon("sendkey c", 0.3); q.mon("sendkey ret", 0.3); require(r"clipboard: 5 character\(s\) from Terminal", k, 10)
    k = q.mark(); q.mon("sendkey shift-up", 0.3); q.mon("sendkey shift-up", 0.3); q.shot("terminal-lines")
    q.mon("sendkey ctrl-shift-c", 0.3); require(r"clipboard: \d+ character\(s\) from Terminal", k, 10); q.mon("sendkey esc", 0.3)
    if re.search(r"(?:clipboard|term): [^\n]*alpha", log()[k:]): failures.append("terminal: what was copied is in the log")


def first_disk(disks):
    """Where the first of so many disks is in the sidebar of Files, whose window is where it opens: the nine places above it
    are nearer to each other when there are more disks (`rail_rows` in gfx/src/apps.rs)."""
    return round(150 + 178 + 9 * min(28, max(24, (300 - 24 * disks) / 9)) + 11)


def wheel_files(q, require, what, turn=None, disks=4):
    """The wheel over Files, whose list of the disk's top folder is longer than the window: the same spot shows other
    folders at the end of the list than at its start. `turn(x, y, steps)` moves there and turns another device's wheel,
    which then has the clicks as well."""
    def by_hand(x, y, n): q.move(x, y); time.sleep(0.4); q.wheel(n)
    y = first_disk(disks)
    if turn: turn(560, y, 0); q.pos = (560, y)
    n = q.mark(); q.click(560, y)
    require(r"files: / \(", n, 15)
    seen = []
    for steps in (-15, 15, -15):
        (turn or by_hand)(748, 290, steps); q.pos = (748, 290)
        k = q.mark(); q.click(748, 290)
        seen.append(require(r"files: select ([^\n]+)", k, 15).group(1))
    if seen[0] != seen[2] or seen[0] == seen[1]: failures.append(f"wheel: {what}: Files showed {seen} at the start, the end and the start")
    else: print(f"  wheel: {what}: {seen[0]!r} at the start of the list, {seen[1]!r} at its end")


def wheel_desktop(q, require):
    """The mouse wheel in the Terminal, which scrolls though Files is in front of it."""
    q.click(100, 300)
    q.run("calls"); time.sleep(0.5)
    q.run("shut files"); n = q.mark(); q.run("open ~"); require(r"wm: open Files", n, 15); time.sleep(1.0); files_aside(q)
    wheel_files(q, require, "PS/2 mouse", disks=2)
    at = (60, 125, 380, 200)
    before = q.region("wheel-terminal-end", *at)
    q.move(200, 300); q.wheel(-4); up = q.region("wheel-terminal-up", *at)
    q.move(200, 300); q.wheel(4); after = q.region("wheel-terminal-back", *at)
    if up == before: failures.append("wheel: the Terminal did not scroll back")
    if after != before: failures.append("wheel: the Terminal did not come back to its end")
    q.click(100, 300)


def desktop_fundamentals(q, require):
    """Roadmap 11.3: the clipboard policy and the Terminal's paste, the notification centre (history, Do Not
    Disturb, a crash notice with a working Reopen), a file dragged from Files onto an SDK app (one read,
    one token), Settings > Status, the switcher, and background-session limits in the display line."""
    W = 1024
    n = q.mark(); q.click(100, 300)
    q.run("clipboard", r'desk: clipboard: 4 character\(s\) from "SDK demo"')
    k = q.mark(); q.mon("sendkey ctrl-v", 0.3)
    require(r"clipboard: pasted into Terminal \(4 character\(s\)\)", k, 10)
    q.mon("sendkey ctrl-c", 0.3)
    q.run("notifications", r"desk: notifications: [1-9]\d* kept, do not disturb off")
    if not re.search(r"desk:\s+\d+\. \S+\s+SDK demo", log()[n:]): failures.append("centre: the SDK demo's notifications are not in the history")
    # The panel opens from the clock; Do Not Disturb from its header.
    k = q.mark(); q.click(W // 2, 16)
    require(r"centre: open \(\d+ notification\(s\), do not disturb off\)", k, 10)
    q.click(W - 380 - 12 + 380 - 72 - 142 + 67, 40 + 16 + 13)
    require(r"centre: do not disturb on", k, 10)
    time.sleep(0.6); q.shot("centre-open")
    q.click(100, 300)
    require(r"centre: closed", k, 10)
    # With Do Not Disturb on, the app's greeting is kept, not shown.
    k = q.mark(); q.run("run sdkdemo", r"started sdkdemo as pid")
    m = require(r'wm: open app window "SDK demo" 360x300 at (\d+),(\d+)', k, 30)
    x0, y0 = map(int, m.groups())
    require(r"proc: sdkdemo: focus true", k, 30)
    require(r"toast: kept quiet \(do not disturb\): SDK demo", k, 30)
    # Drag and drop: a file from Files onto the app, which may then read it once.
    q.click(100, 300)
    q.run("nest ~/DropTest"); q.run("put ~/DropTest/drop.txt hello-drop")
    q.run("shut files"); q.run("open ~/DropTest")
    time.sleep(1.0); files_aside(q)
    tx, ty = x0 + 40, y0 + 46 + 150
    if tx >= 470: failures.append(f"dnd: the app window at {x0},{y0} is under Files; no place to drop")
    # The app's window above the Terminal (Alt+Tab until it is in front), so the drop point shows the app.
    k = q.mark()
    for _ in range(8):
        q.mon("sendkey alt-tab", 0.5); time.sleep(0.5)
        if re.search(r"switcher: \d+ window\(s\), App in front", log()[k:]): break
    time.sleep(1.5)
    k = q.mark(); q.drag(470 + 300, 150 + 130, tx, ty, steps=10)
    require(r"drag: drop\.txt from Files", k, 10)
    require(r'drop: drop\.txt on app window "SDK demo" \(token \d+\)', k, 10)
    require(r"surface: pid \d+ may read /home/\w+/DropTest/drop\.txt once", k, 15)
    require(r"proc: sdkdemo: dropped at \d+,\d+: /home/\w+/DropTest/drop\.txt \(read Ok\(1[01]\), read again Err\(\w+\), token again Err\(NoEnt\)\)", k, 15)
    time.sleep(0.5); q.shot("dnd-dropped")
    # A crash: the app stops itself (Ctrl+K); a warning shows even with Do Not Disturb on, and Reopen works.
    k = q.mark(); q.mon("sendkey ctrl-k", 0.3)
    require(r"crash: sdkdemo \(the program panicked\); reopen offered", k, 20)
    require(r"toast: SDK demo quit unexpectedly", k, 10)
    require(r'wm: app window "SDK demo" gone', k, 10)
    time.sleep(1.0)
    k = q.mark(); q.click(W // 2, 16)
    require(r"centre: open", k, 10)
    time.sleep(0.6); q.shot("centre-crash")
    q.click(W - 380 - 12 + 12 + 356 - 84 + 37, 40 + 58 + 60 - 30 + 12)
    require(r"centre: reopen sdkdemo", k, 10)
    m = require(r'surface: (\d+) for pid (\d+) \(360x300 "SDK demo"\)', k, 30)
    pid = m.group(2)
    require(r"proc: sdkdemo: lifecycle Running", k, 30)
    # Settings > Status: network, storage, updates and backups, each with what to do.
    q.click(100, 300)
    q.run("shut settings"); q.run("open settings")
    time.sleep(1.0)
    k = q.mark(); q.click(*settings_tab("Status", 156))
    require(r"settings: page Status", k, 10)
    for area in ["Network", "Storage", "Updates", "Backup"]:
        require(r"status: " + area + r" (ok|look|problem): ", k, 10)
    time.sleep(0.6); q.shot("settings-status")
    # A row leads to where something can be done about it.
    k = q.mark(); q.click(*settings_at(300, 380, 156)); require(r"settings: page Backups", k, 10)
    # The switcher: Alt+Tab shows every window with the one coming forward.
    k = q.mark(); q.mon("sendkey alt-tab", 0.3)
    require(r"switcher: \d+ window\(s\), \S[^\n]* in front", k, 10)
    time.sleep(0.3); q.shot("switcher")
    time.sleep(1.5)
    q.click(100, 300)
    q.run("notifications dnd off", r"desk: do not disturb off")
    q.run(f"end {pid}")
    time.sleep(1.0)
    q.run("display", r"out: [^\n]*app services: [^\n]*[1-9]\d* drop\(s\) taken, [1-9]\d* drop read\(s\), [1-9]\d* crash notice\(s\)")


def advanced_output(q, require):
    """Graphics stage 6: effects that can each be turned off, frame pacing, and desktopd woken only when it
    asked to be (an animation frame, a toast going, the idle lock, a Task Manager sample)."""
    n = q.mark(); q.click(100, 300)
    q.run("theme effects shadows off", r"effects: shadows off, blur on, animations on")
    require(r"frame: [^\n]*fx=shadows:off,blur:on,animations:on", n, 15)
    q.run("theme effects blur off", r"effects: shadows off, blur off, animations on")
    q.run("theme effects bogus off", r"usage: theme effects")
    q.run("theme effects all on", r"effects: shadows on, blur on, animations on")
    time.sleep(3)
    n = q.mark(); q.run("display", r"out: [^\n]*scheduling: desktopd ticked \d+")
    t = log()[n:]
    m = re.search(r"pacing: at most one frame every (\d+) ms; (\d+) frame\(s\), (\d+) request\(s\) waited for the next refresh, (\d+) waited longer than two, slowest frame (\d+) ms", t)
    k = re.search(r"scheduling: desktopd ticked (\d+) time\(s\), (\d+) tick\(s\) not needed", t)
    if not m or not k:
        failures.append("display: no pacing or scheduling line"); return
    period, frames, held, late, slowest = map(int, m.groups())
    sent, skipped = map(int, k.groups())
    print(f"  pacing: {frames} frames at most every {period} ms, {held} held, {late} late, slowest {slowest} ms; ticks: {sent} sent, {skipped} not needed")
    if period != 17 or frames == 0:
        failures.append(f"pacing: period {period} ms, {frames} frames")
    # Idle seconds above (and most of the run): most 20 ms slots need no tick.
    if skipped <= sent:
        failures.append(f"scheduling: {sent} ticks sent, only {skipped} not needed")
    # Windows that move while they open, go to the shelf, come up and close. A test image moves them only when told to. How many
    # steps there are follows from how fast this machine draws, not how long it takes.
    q.run("theme effects windows on", r"effects: shadows on, blur on, animations on, windows on")
    n = q.mark(); q.run("open /home", r"wm: (?:open|focus) Files")
    if "wm: open Files" not in log()[n:]:
        n = q.mark(); q.mon("sendkey alt-f4"); require(r"wm: Files closed in \d+ step\(s\)", n, 15)
        n = q.mark(); q.click(100, 300); q.run("open /home", r"wm: open Files")
    require(r"wm: Files opened in \d+ step\(s\)", n, 15)
    n = q.mark(); q.mon("sendkey meta_l-down"); require(r"wm: Files went down in \d+ step\(s\)", n, 15)
    n = q.mark(); q.click(100, 300); q.run("open /home"); require(r"wm: Files came up in \d+ step\(s\)", n, 15)
    n = q.mark(); q.mon("sendkey alt-f4"); require(r"wm: Files closed in \d+ step\(s\)", n, 15)
    # Menus and panels fade; what is in them can be used at once.
    n = q.mark(); q.mon("sendkey meta_l-f10"); require(r"desk: a menu appeared in \d+ step\(s\)", n, 15)
    n = q.mark(); q.mon("sendkey esc"); require(r"desk: a menu went in \d+ step\(s\)", n, 15)
    q.click(100, 300); q.run("theme effects all on", r"effects: shadows on, blur on, animations on\n")


ADMIN_PIN, WRONG_ADMIN_PIN = "0000", "9999"

def aurafs_data_smoke():
    """An unencrypted AuraFS data disk is served by fsd in ring 3, like the foreign formats; only the root and
    encrypted volumes, whose keys stay in the kernel, are parsed by the kernel."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"aurafs-data workflow did not reach {pat!r}")
        return m
    disk, data = "target/aurafs-data-root.img", "target/aurafs-data.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    # The volume sits in a GPT partition, as on a real data disk (a whole-disk AuraFS would be taken for the root).
    vol = "target/aurafs-data-vol.img"
    for f in (data, vol):
        if os.path.exists(f): os.remove(f)
    subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "mkfs", vol, "32"], check=True)
    with open(data, "wb") as f: f.truncate(40 * 1024 * 1024)
    subprocess.run(["sfdisk", "-q", data], input='label: gpt\nstart=2048, size=65536, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="Aurora Data"\n', text=True, check=True)
    subprocess.run(["dd", f"if={vol}", f"of={data}", "bs=1M", "seek=1", "conv=notrunc", "status=none"], check=True)
    q = Qemu("aurafs-data", DISK=disk, DISK_OPTS=",discard=unmap", NVME=data)
    try:
        m = require(r"vfs: AuraFS volume served by fsd \(pid (\d+)", 0, 240)
        require(r'vfs: mounted AuraFS "Aurora Disk" \S+ at /media/aurora-disk')
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"signed in as admin")
        q.run("read /media/aurora-disk/public/welcome.txt", r"out: Welcome to the Public folder")
        q.run("put /media/aurora-disk/from-ring3.txt written through fsd", r"out: wrote")
        q.run("read /media/aurora-disk/from-ring3.txt", r"out: written through fsd")
        q.run("look /media/aurora-disk", r"out: [^\n]*from-ring3\.txt")
        q.run("check", r"out: [^\n]*/media/aurora-disk[^\n]*")
        n = q.mark(); q.run("disk trim", r"out: /: \d+ free block")
        require(r"out: /media/aurora-disk[^\n]*\d+ free block", n, 20)
        q.run("sync")
        n = q.mark(); q.run("end " + m.group(1), r"ended pid " + m.group(1) + r" \(fsd\)")
        q.run("read /media/aurora-disk/from-ring3.txt", r"out: written through fsd")
        require(r'vfs: fsd for AuraFS "Aurora Disk" ended; started again \(pid \d+, restart 1 of 3\)', n, 20)
        q.run("sync")
        # The desktop runs in desktopd: ending it starts another with the screen locked, and the session goes on.
        d = require(r"desktop: window manager and apps in desktopd \(pid (\d+), uid 906", 0, 5)
        n = q.mark(); q.run("end " + d.group(1), r"ended pid " + d.group(1) + r" \(desktopd\)", timeout=30)  # the answer waits for the new desktop
        require(r"desktop: desktopd ended or stopped answering; starting another \(screen locked\)", n, 30)
        require(r"desktop: window manager and apps in desktopd \(pid (?!" + d.group(1) + r"\b)\d+", n, 30)
        require(r"lock: screen locked \(desktop restarted\)", n, 60)
        q.home()
        signin(q, "0000", "admin")
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("read /media/aurora-disk/from-ring3.txt", r"out: written through fsd")
    finally:
        q.quit()
    subprocess.run(["dd", f"if={data}", f"of={vol}", "bs=1M", "skip=1", "count=32", "status=none"], check=True)
    out = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "cat", vol, "/from-ring3.txt"], capture_output=True, text=True).stdout
    print("host aurafs cat:", out.strip())
    if "written through fsd" not in out: failures.append("the file written through fsd is not on the AuraFS disk")
    chk = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "check", vol], capture_output=True, text=True)
    print("host aurafs check:", (chk.stdout + chk.stderr).strip()[:200])
    if chk.returncode != 0: failures.append("the AuraFS data disk does not check clean on the host")

def mend_smoke():
    """A system disk and a data disk with damaged records: the machine starts, puts its own disk right before anybody signs
    in, tells the administrator and nobody else, and `check repair` puts the data disk right."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"mend workflow did not reach {pat!r}")
        return m
    def tool(*a, ok=True): return subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", *a], capture_output=True, text=True, check=ok).stdout
    def harm(img, path, at=(5, 18, 26), first=0):
        """Whose it is and when it was written: more than the checksum puts right."""
        where = first + int(tool("record", img if not first else vol, path))
        with open(img, "r+b") as f:
            for i in at:
                f.seek(where + i); b = f.read(1)[0]
                f.seek(where + i); f.write(bytes([b ^ 0x55]))
    disk, data, vol = "target/mend-root.img", "target/mend-data.img", "target/mend-vol.img"
    for f in (disk, data, vol):
        if os.path.exists(f): os.remove(f)
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    tool("mkfs", vol, "32")
    with open(data, "wb") as f: f.truncate(40 * 1024 * 1024)
    subprocess.run(["sfdisk", "-q", data], input='label: gpt\nstart=2048, size=65536, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name="Aurora Data"\n', text=True, check=True)
    subprocess.run(["dd", f"if={vol}", f"of={data}", "bs=1M", "seek=1", "conv=notrunc", "status=none"], check=True)
    q = Qemu("mend-1", DISK=disk, NVME=data)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        if re.search(r"\[warn\] aurafs:", log()): failures.append("mend: a new disk was found damaged")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("put /public/shared-letter.txt for everyone", r"out: wrote")
        q.run("sync")
    finally:
        q.quit()
    for p in ("/etc/aura/users", "/etc/aura", "/home/alice", "/public/shared-letter.txt", "/bin/hello"): harm(disk, p)
    harm(data, "/public/welcome.txt", first=1024 * 1024)
    q = Qemu("mend-2", DISK=disk, NVME=data)
    try:
        require(r"\[warn\] aurafs: 5 file\(s\) or folder\(s\) are damaged", 0, 240)
        m = require(r"\[warn\] aurafs: repaired: (\d+) line\(s\) in /var/log/repair\.log", 0, 30)
        if int(m.group(1)) < 5: failures.append(f"mend: only {m.group(1)} line(s) of repairs for five damaged records")
        require(r"vfs: [^\n]*AuraFS: 1 file\(s\) or folder\(s\) are damaged", 0, 60)
        require(r"frame: [^\n]*locked=true", 0, 240)
        if "shared-letter" in log(): failures.append("mend: the kernel's log names a file")
        q.home()
        # Alice has her account and her home back. She is not told, and cannot read what names other people's files.
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("read ~/todo.txt", r"out: [^\n]*review")
        q.run("read /public/shared-letter.txt", r"out: [^\n]*(not permitted|permission|denied)")
        q.run("read /var/log/repair.log", r"out: [^\n]*(not permitted|permission|denied)")
        q.run("hello", r"[Hh]ello")
        if "the administrator was told of damage" in log(): failures.append("mend: somebody else was told of the damage")
        n = q.mark(); q.run("become admin 0000", r"signed in as admin")
        require(r"aurafs: the administrator was told of damage on the system disk", n, 20)
        time.sleep(1.5); q.shot("mend-notice")
        q.run("read /var/log/repair.log", r"out: [^\n]*/public/shared-letter\.txt: its record is damaged")
        q.run("owner /public/shared-letter.txt alice", r"out: [^\n]*belongs to alice now")
        n = q.mark(); q.run("check", r"out: [^\n]*clean: no errors")
        require(r"out: [^\n]*/public/welcome\.txt: its record is damaged", n, 20)
        n = q.mark(); q.run("check repair", r"out: [^\n]*/: nothing to repair", 60)
        require(r"out: [^\n]*/media/aurora-disk[^\n]*: \d+ repair\(s\)", n, 60)
        q.run("read /media/aurora-disk/public/welcome.txt", r"out: Welcome to the Public folder")
        n = q.mark(); q.run("check repair", r"out: [^\n]*/media/aurora-disk[^\n]*: nothing to repair", 60)
        q.run("sync")
    finally:
        q.quit()
    # The list of accounts itself is lost: its copy serves. The administrator is told of that too.
    harm(disk, "/etc/aura/users", at=(40, 41, 5))
    q = Qemu("mend-3", DISK=disk, NVME=data)
    try:
        require(r"\[warn\] aurafs: the list of accounts was damaged; its copy is in use", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("read ~/todo.txt", r"out: [^\n]*review")
        n = q.mark(); q.run("become admin 0000", r"signed in as admin")
        require(r"aurafs: the administrator was told of damage on the system disk", n, 20)
        q.run("sync")
    finally:
        q.quit()
    # Nothing is left to do, and nobody is told again.
    q = Qemu("mend-4", DISK=disk, NVME=data)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        if re.search(r"\[warn\] aurafs:|AuraFS: \d+ file", log()): failures.append("mend: the disks are still damaged at the next start")
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"signed in as admin")
        q.run("read /public/shared-letter.txt", r"out: for everyone")
        time.sleep(1)
        if "the administrator was told of damage" in log(): failures.append("mend: the administrator was told twice")
        q.run("dup /bin/sdkdemo /public/long.bin"); q.run("sum /public/long.bin", r"out: [0-9a-f]{64}")
        q.run("sync")
    finally:
        q.quit()
    # What is in files has checksums: a block of a file is damaged, and one bit of another.
    def body(img, path, block):
        with open(img, "rb") as f: f.seek(int(tool("record", img, path)) + 40); first = int.from_bytes(f.read(4), "little")
        return (first + block) * 4096
    at = body(disk, "/public/long.bin", 1)
    with open(disk, "r+b") as f:
        f.seek(at + 1000); f.write(b"\0" * 700)
        at = body(disk, "/public/welcome.txt", 0)
        f.seek(at); b = f.read(1)[0]; f.seek(at); f.write(bytes([b ^ 16]))
    q = Qemu("mend-5", DISK=disk, NVME=data)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("check files /public", r"out: check: \d+ file\(s\) read", 60)
        if not re.search(r"out: check: /public/long\.bin: damaged", log()[n:]): failures.append("mend: check files does not name the damaged file")
        q.run("dup /public/long.bin ~/long.bin", r"out: dup: damaged")
        q.run("become admin 0000", r"signed in as admin")
        n = q.mark(); q.run("check files", r"out: check: \d+ file\(s\) read", 120)
        if not re.search(r"out: check: /public/long\.bin: damaged", log()[n:]): failures.append("mend: check files does not name the damaged file to the administrator")
        if "1 block(s) with one wrong bit put right" not in log(): failures.append("mend: one wrong bit was not put right")
        q.run("read /public/welcome.txt", r"out: Welcome to the Public folder")
        q.run("check salvage /public/long.bin", r"out: it can be read again; 4088 of \d+ bytes were lost", 60)
        n = q.mark(); q.run("check files", r"out: [^\n]*file\(s\) read[^\n]*; nothing is damaged", 120)
        print("  read:", re.search(r"out: ([^\n]*file\(s\) read[^\n]*)", log()[n:]).group(1))
        q.run("sync")
    finally:
        q.quit()
    # A disk from before files had checksums gets them when the administrator says so.
    old = "target/mend-old.img"
    if os.path.exists(old): os.remove(old)
    subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--features", "test-accounts", "--", "mkfs", old, "32", "none", "v3", "accounts"], check=True, capture_output=True)
    q = Qemu("mend-6", DISK=old, NVME=data)
    try:
        require(r'aurafs: mounted "Aurora Disk" v3', 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("put ~/note.txt from before", r"out: wrote")
        q.run("disk upgrade", r"out: [^\n]*only the admin can upgrade")
        q.run("become admin 0000", r"signed in as admin")
        q.run("disk", r"out: [^\n]*no checksums")
        n = q.mark(); q.run("disk upgrade", r"out: [^\n]*upgraded; \d+ file\(s\) have checksums now", 120)
        if not re.search(r"out: [^\n]*older systems cannot open this disk", log()[n:]): failures.append("mend: the upgrade does not say what it costs")
        q.run("disk", r"out: [^\n]*every file has checksums")
        q.run("check files", r"out: [^\n]*file\(s\) read[^\n]*; nothing is damaged", 120)
        q.run("become alice 1111", r"signed in as alice")
        q.run("read ~/note.txt", r"out: from before")
        q.run("sync")
    finally:
        q.quit()
    if "(AuraFS v5" not in log(): failures.append("mend: the upgraded disk does not say its version")
    # A month later all files are read by themselves while nobody is at the machine: what became damaged is told to an administrator.
    at = body(old, "/public/welcome.txt", 0)
    with open(old, "r+b") as f: f.seek(at + 4); f.write(b"\0" * 9)
    q = Qemu("mend-7", DISK=old, NVME=data)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("disk", r"out:   reading  every 30 days while the machine is idle; not yet")
        # A PIN is dots while it is typed, and in the line that is given up.
        q.type("unlock 9753", enter=False); time.sleep(1); q.shot("terminal-pin")
        q.mon("sendkey ctrl-c", 0.5)
        q.run("config", r"out:   file-check\s+monthly"); q.run("config", r"out:   auto-update\s+off")
        q.run("become admin 0000", r"signed in as admin")
        q.run("config set file-check yearly", r"out: [^\n]*file-check not changed: that is not a value the system can use")
        q.run("config set auto-update yes", r"out: [^\n]*auto-update not changed: that is not a value the system can use")
        n = q.mark(); q.run("config set file-check weekly", r"out: [^\n]*asked configd"); require(r"config: file-check weekly \(from configd\)", n)
        n = q.mark(); q.run("clock set 2027-02-20 09:00", r"out: [^\n]*2027")
        m = require(r"aurafs: all (\d+) files were read, \d+ MiB: (\d+) damaged, named in /var/log/repair\.log", n, 240)
        print("  read by itself:", m.group(0))
        if m.group(2) != "1": failures.append(f"mend: {m.group(2)} files were found damaged instead of 1")
        require(r"the administrator was told of damage", n, 30)
        q.shot("mend-damaged")
        q.run("read /var/log/repair.log", r"out:   /public/welcome\.txt: damaged")
        q.run("disk", r"out:   reading  every 7 days while the machine is idle; last on 2027-02-20 [\d:]+, 1 damaged")
        n = q.mark(); time.sleep(8)
        if "files were read" in log()[n:]: failures.append("mend: all files were read again at once")
        q.run("sync")
    finally:
        q.quit()
    subprocess.run(["dd", f"if={data}", f"of={vol}", "bs=1M", "skip=1", "count=32", "status=none"], check=True)
    for img in (disk, vol, old):
        chk = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "check", img], capture_output=True, text=True)
        print("host aurafs check:", (chk.stdout + chk.stderr).strip()[:200])
        if chk.returncode != 0: failures.append(f"mend: {img} does not check clean on the host")

def faults_smoke():
    """Fault injection (test images): frame allocation, channel creation and process creation fail on
    purpose while programs run. The kernel must stay up, programs must fail cleanly, and the system must work
    normally once the faults are off, without losing memory."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"faults workflow did not reach {pat!r}")
        return m
    def frames():
        n = q.mark(); q.type("kselftest fault status")
        return int(require(r"kselftest: fault: frames (\d+) KiB used", n, 20).group(1))
    def run_ending(prog, t=120):
        n = q.mark(); q.run("run " + prog)
        m = wait_for(rf"{prog} \(pid \d+\) (?:exited|was)[^\n]*|out: run: [^\n]*", n, t)
        print(f"  {prog}: " + (m.group(0)[:150] if m else "no end seen"))
        if not m: failures.append(f"faults: {prog} did not end")
        return m
    disk = "target/faults-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("faults", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        for p in ["hello", "memtest", "chantest"]: run_ending(p)
        before = frames()
        # Frame allocation: every 60th fallible allocation fails, 30 times (some programs fail to load, some
        # fail later, in mmap or shared memory).
        n = q.mark(); q.type("kselftest fault frame 60 30"); require(r"kselftest: fault: frame fails every 60", n, 20)
        for p in ["memtest", "shmtest", "hugetest", "hello", "chantest", "threadmem"]: run_ending(p)
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        # Channel and pipe creation: every other one fails, 40 times.
        n = q.mark(); q.type("kselftest fault chan 2 40"); require(r"kselftest: fault: chan fails every 2", n, 20)
        for p in ["chantest", "socktest", "hello"]: run_ending(p)
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        # Page faults: every third one of memtest finds no frame. The fault is retried, so memtest still passes.
        n = q.mark(); q.type("kselftest fault pagein 3 300 memtest"); require(r"kselftest: fault: pagein fails every 3 call\(s\), 300 time\(s\), for memtest only", n, 20)
        n = q.mark(); q.run("run memtest")
        if not wait_for(r"memtest: done", n, 120): failures.append("faults: memtest did not get through retried page faults")
        for l in re.findall(r"memtest: [^\n]*\bBAD\b", log()[n:]): failures.append(f"faults: with retried page faults: {l}")
        # Every page fault of memtest finds no frame: after two seconds it is ended as out of memory, alone.
        n = q.mark(); q.type("kselftest fault pagein 1 1000000 memtest"); require(r"kselftest: fault: pagein fails every 1", n, 20)
        m = run_ending("memtest", 60)
        if m: print("  " + m.group(0))
        if re.search(r"memtest: done", log()[n:]): failures.append("faults: memtest finished although none of its page faults could be served")
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        q.run("run hello", r"proc: hello from user mode", 15)
        # Process creation: the next one fails. For memtest only: initd's `tick` unit starts `hello` every 4 s.
        n = q.mark(); q.type("kselftest fault spawn 1 1 memtest"); require(r"kselftest: fault: spawn fails every 1", n, 20)
        n = q.mark(); q.run("run memtest")
        if not wait_for(r"process creation failed \(injected fault\)", n, 20): failures.append("faults: an injected spawn failure was not reported")
        n = q.mark(); q.type("kselftest fault status")
        m = require(r"kselftest: fault: frame (\d+) failed of (\d+) calls[^\n]*chan (\d+) failed[^\n]*spawn (\d+) failed[^\n]*pagein (\d+) failed", n, 20)
        print("  " + m.group(0))
        if int(m.group(1)) == 0: failures.append("faults: no frame allocation was made to fail")
        if int(m.group(3)) == 0: failures.append("faults: no channel creation was made to fail")
        if int(m.group(4)) != 1: failures.append("faults: spawn failure count is not 1")
        if int(m.group(5)) == 0: failures.append("faults: no page fault was made to fail")
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        # Normal again: the same programs pass, and memory is back.
        q.run("run hello", r"proc: hello from user mode", 15)
        n = q.mark(); q.run("run memtest"); require(r"memtest: done", n, 120)
        n = q.mark(); q.run("run chantest"); require(r"chantest: done", n, 120)
        q.run("put ~/faults.txt still writing", r"out: wrote", 15)
        q.run("read ~/faults.txt", r"out: still writing", 15)
        time.sleep(3)
        after = frames()
        print(f"  frames used: {before} KiB before the faults, {after} KiB after")
        if after > before + 4096: failures.append(f"faults: {after - before} KiB of frames not returned after the injected failures")
        # A hung driver: the root disk's AHCI driver is stopped. The next disk request times out, the kernel ends
        # the driver, starts a new one and sends the request again: the write still lands.
        m = re.search(r"drivers: started ahci for \S+ AHCI SATA controller as pid (\d+)", log())
        if not m: failures.append("faults: no AHCI driver found")
        else:
            pid = m.group(1)
            # And nothing confirms at first that the disk controller stopped writing to the old driver's memory.
            n = q.mark(); q.type("kselftest fault dmastop 1 3"); require(r"kselftest: fault: dmastop fails every 1", n, 20)
            n = q.mark(); q.type(f"kselftest freeze {pid}"); require(rf"kselftest: freeze pid {pid}: done", n, 20)
            # The first write meets the hung disk and the kernel's loop waits for it; what is typed meanwhile (more
            # than 64 key reports) is not lost.
            q.type("put ~/stall.txt x"); time.sleep(1.5)
            q.run("put ~/hung.txt written past a hung driver", r"out: wrote", 15)
            q.run("sync")
            require(rf"\[warn\] storage: driver pid {pid} did not answer a request to [^\n]* in 10 s; ending it", n, 60)
            m2 = require(r"drivers: ahci \(pid " + pid + r"\) ended; restarted as pid (\d+)", n, 60)
            print("  hung driver ended and restarted as pid " + m2.group(1))
            if not wait_for(r"drivers: the memory of 1 ended driver\(s\) is free again: their devices are confirmed stopped", n, 20):
                failures.append("faults: the hung disk driver's memory did not wait for its device")
            time.sleep(2)
            q.run("read ~/hung.txt", r"out: written past a hung driver", 20)
            q.run("check", r"out: [^\n]*clean: no errors", 60)
            if re.search(r"usb: \d+ input report\(s\) overwritten", log()[n:]): failures.append("faults: keys typed while the disk hung were lost")
            if re.search(r"storage: no working driver|still busy with a request that timed out", log()[n:]): failures.append("faults: the disk did not recover from a hung driver")
        # A device that cannot be confirmed stopped: its driver's memory is kept and no other driver starts for it, until it is.
        net = lambda: re.findall(r"drivers: started e1000\S* for \S+ [^\n]* as pid (\d+)|drivers: e1000\S* \(pid \d+\) ended; restarted as pid (\d+)", log())[-1]
        m = "".join(net())
        n = q.mark(); q.type("kselftest fault dmastop 1 1000000"); require(r"kselftest: fault: dmastop fails every 1", n, 20)
        q.run("become admin " + ADMIN_PIN, r"signed in as admin")
        n = q.mark(); q.run(f"end {m}", rf"ended pid {m}")
        require(rf"\(pid {m}\) ended, but it is not confirmed that its device stopped writing to memory: that memory is held", n, 30)
        time.sleep(4)
        if re.search(r"restarted as pid|is free again|devd decides", log()[n:]): failures.append("faults: a driver started, or memory was freed, while the network card was not confirmed stopped")
        n = q.mark(); q.type("kselftest fault off"); require(r"kselftest: fault: all points off", n, 20)
        require(r"drivers: the memory of 1 ended driver\(s\) is free again", n, 30)
        require(rf"drivers: e1000\S* \(pid {m}\) ended; restarted as pid \d+", n, 60)
        # netd went on with the address it had.
        require(r"drivers: pid \d+ registered its network mailbox", n, 60)
        q.run("net ping 10.0.2.2", r"out:   reply from 10\.0\.2\.2: seq 3", 30)
        text = log()
        for bad in ["KERNEL PANIC", "kernel fault", "[fail] exception in kernel", "double fault"]:
            if bad in text: failures.append(f"faults: kernel reported {bad!r}")
        for l in re.findall(r"(?:memtest|chantest): [^\n]*\bBAD\b", text[n:]): failures.append(f"faults: after the faults: {l}")
    finally:
        q.quit()


def power_cut_smoke():
    """Forced shutdown (roadmap Sprint 2): QEMU is stopped mid-write, like a power cut, three times on one root disk.
    Each following boot must mount the disk, check it clean, keep everything synced before, and hold every file
    written around the cut either whole or not at all."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"power-cut workflow did not reach {pat!r}")
        return m
    disk = "target/power-cut-root.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    def content(r, i): return f"round {r} file {i} " + "x" * (24 + 7 * i)
    written = []          # (path, content) typed before a cut
    replays = 0
    # (round, files typed before the cut, extra seconds before the cut)
    cuts = [(1, 2, 0.05), (2, 4, 0.4), (3, 5, 0.0)]
    for r in range(1, len(cuts) + 2):
        q = Qemu(f"power-cut-{r}", DISK=disk)
        try:
            require(r"frame: [^\n]*locked=true", 0, 240)
            q.home()
            signin(q)
            n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
            if r == 1:
                q.run("put ~/kept.txt synced before any cut", r"out: wrote")
                q.run("sync")
            else:
                if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append(f"power cut {r - 1}: [fail] in the next boot's log")
                n = q.mark(); q.run("check", r"out: [^\n]*clean: no errors", 20)
                m = re.search(r"out:\s+journal\s+\d+ blocks, sequence \d+, (\d+) replays on mount", log()[n:])
                if m: replays += int(m.group(1))
                q.run("read ~/kept.txt", r"out: synced before any cut")
                whole = gone = 0
                for path, want in written:
                    n = q.mark(); q.run("read " + path)
                    time.sleep(0.5)
                    L = log()[n:]
                    if re.search(r"out: " + re.escape(want) + r"\s*\n", L): whole += 1
                    elif re.search(r"out: [^\n]*(no such|not found)", L): gone += 1
                    else: failures.append(f"power cut {r - 1}: {path} is neither whole nor absent")
                print(f"  power cut {r - 1}: {whole} file(s) whole, {gone} absent")
                written = []
            if r == len(cuts) + 1:
                # Driver lifecycle: the disk driver ends in the middle of a burst of writes. Its restart must
                # finish them; nothing may be lost or torn.
                m = re.search(r"drivers: started ahci for \S+ AHCI SATA controller as pid (\d+) \(ring 3", log())
                if not m: failures.append("power cut: no ahci driver to end")
                else:
                    pid = m.group(1)
                    q.run("become admin " + ADMIN_PIN, r"signed in as admin")
                    n = q.mark()
                    burst = [(f"~/during-restart-{i}.txt", content(9, i)) for i in range(1, 5)]
                    for i, (path, want) in enumerate(burst):
                        q.type(f"put {path} {want}")
                        if i == 1: q.type("end " + pid)
                    require(r"drivers: ahci \(pid " + pid + r"\) ended; restarted as pid \d+", n, 60)
                    time.sleep(2)
                    q.run("sync")
                    q.run("check", r"out: [^\n]*clean: no errors", 20)
                    for path, want in burst: q.run("read " + path, r"out: " + re.escape(want))
            if r <= len(cuts):
                _, files, extra = cuts[r - 1]
                for i in range(1, files + 1):
                    path = f"~/cut{r}-{i}.txt"
                    written.append((path, content(r, i)))
                    q.type(f"put {path} {content(r, i)}")
                    time.sleep(0.3 if i < files else extra)
        finally:
            q.quit()   # the monitor's quit stops the machine at once: a power cut, no shutdown, no flush
    if replays == 0: print("  power cut: no journal replay was needed (every cut fell between transactions)")
    else: print(f"  power cut: {replays} journal replay(s) on mount")

if os.environ.get("ONLY") == "mend":
    mend_smoke()
    print("MEND SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "aurafs-data":
    aurafs_data_smoke()
    print("AURAFS DATA SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "faults":
    faults_smoke()
    print("FAULTS SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "power-cut":
    power_cut_smoke()
    print("POWER CUT SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "nic-vendors":
    nic_vendor_smoke("rtl8139", legacy=True)
    nic_vendor_smoke("virtio-net-pci", r"virtio-net-10(?:00|41)")
    print("NIC VENDORS SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
GPUTEST = ["a shader leaves what the interpreter makes of it", "it draws what the interpreter draws", "two pictures come of one pass", "light brighter than white is kept", "a texture is seen in the size that fits", "what a shader counted is drawn, and copied into a texture", "a picture as large as a screen comes at once", "large buffers go there and come back", "what is not there or does not fit is refused", "broken shaders are refused",
           "nobody gets more than the limits", "two workers do not see each other", "work without an end is given up"]

def gpu_worker_checks(q, n, where, limit):
    """What `run gputest`, begun at `n` in the log, has to say; `where` its work must be done."""
    if not wait_for(r"gputest: (done|no worker)", n, limit): failures.append("gputest: it did not come to its end")
    text = log()[n:]
    if not re.search(rf"gputest: computes on {where}, \d+ MiB for buffers", text): failures.append(f"gputest: it did not compute on {where}")
    for what in GPUTEST:
        if not re.search("gputest: " + re.escape(what) + " ok", text): failures.append(f"gputest: {what}")
    for m in re.finditer(r"gputest: (8 runs[^\n]*|endless[^\n]*)", text): print("host: gputest: " + m.group(1).strip())
    if re.search(r"gpud \(pid \d+\) went on without its program", text): failures.append("gputest: a gpud did not end with its program")

def fractals_app(q):
    """The Fractals app on the GPU: whole pictures, looked into with keys, wheel and hand, and a Julia set."""
    q.run("pkg install fractals", r"out: [^\n]*installed[^\n]*fractals", 30)
    n = q.mark(); q.run("run fractals", r"started fractals as pid \d+")
    m = wait_for(r'wm: open app window "Fractals" 640x460 at (\d+),(\d+)', n, 40)
    if not m or not wait_for(r"proc: fractals: on the graphics card", n, 30): failures.append("fractals: it did not start on the graphics card"); return
    x, y = int(m.group(1)), int(m.group(2))
    whole = r"proc: fractals: a picture of 640x\d+ in (\d+) ms, (\d+) steps"
    first = wait_for(whole, n, 60)
    if not first: failures.append("fractals: no picture"); return
    time.sleep(1.0); q.shot("fractals")
    n = q.mark()
    for _ in range(3): q.mon("sendkey equal", 0.3)
    deeper = wait_for(whole.replace(r"(\d+) steps", r"(?!120 )(\d+) steps"), n, 60)
    if not deeper: failures.append("fractals: it did not go deeper"); return
    # Dragged to the right: the picture is computed again; then the Julia set of the place in the middle.
    n = q.mark(); q.drag(x + 200, y + 150, x + 330, y + 190); time.sleep(0.5)
    if not wait_for(whole, n, 60): failures.append("fractals: it does not follow the hand")
    q.shot("fractals-deeper")
    n = q.mark(); q.type("j", enter=False)
    if not wait_for(r"proc: fractals: a Julia set", n, 20) or not wait_for(whole, n, 60): failures.append("fractals: no Julia set")
    time.sleep(1.0); q.shot("fractals-julia")
    print(f"host: fractals: the whole set in {first.group(1)} ms, deeper in {deeper.group(1)} ms")
    n = q.mark(); q.mon("sendkey ctrl-w", 0.3); wait_for(r'wm: app window "Fractals" gone', n, 20)

def models_fixtures(stl, obj):
    """A torus knot as STL in bytes (21600 triangles), and a gear wheel as OBJ (640 of them, given as quads)."""
    import math, struct
    def unit(a): n = math.sqrt(sum(v * v for v in a)); return [v / n for v in a]
    def cross(a, b): return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    def middle(t): r = 2 + math.cos(3 * t); return [r * math.cos(2 * t), r * math.sin(2 * t), -math.sin(3 * t)]
    rings = []
    for i in range(600):
        t = 2 * math.pi * i / 600; a, b = middle(t), middle(t + 0.001)
        along = unit([y - x for x, y in zip(a, b)]); up = unit(cross(along, [x + y for x, y in zip(a, b)])); out = cross(up, along)
        rings.append([[10 * (a[d] + 0.42 * (math.cos(2 * math.pi * j / 18) * out[d] + math.sin(2 * math.pi * j / 18) * up[d])) for d in range(3)] for j in range(18)])
    sides = []
    for i in range(600):
        for j in range(18):
            a, b, c, d = rings[i][j], rings[(i + 1) % 600][j], rings[(i + 1) % 600][(j + 1) % 18], rings[i][(j + 1) % 18]
            sides += [a + b + c, a + c + d]
    with open(stl, "wb") as f: f.write(b"knot".ljust(80) + struct.pack("<I", len(sides)) + b"".join(struct.pack("<12fH", 0, 0, 0, *s, 0) for s in sides))
    edge = [(r * math.cos(t), r * math.sin(t), 0.45 * math.cos(t), 0.45 * math.sin(t)) for i in range(16) for a, r in ((0, 1.0), (.22, 1.0), (.32, 1.28), (.68, 1.28), (.78, 1.0)) for t in (2 * math.pi * (i + a) / 16,)]
    n = len(edge); lines = ["# a gear wheel"]
    for h in (-.22, .22):
        for x, z, a, b in edge: lines += [f"v {x:f} {h} {z:f}", f"v {a:f} {h} {b:f}"]
    for i in range(n):
        o, p = 2 * i + 1, 2 * ((i + 1) % n) + 1; q, r = o + 2 * n, p + 2 * n
        lines += [f"f {q} {r} {r + 1} {q + 1}", f"f {o} {o + 1} {p + 1} {p}", f"f {o} {p} {r} {q}", f"f {o + 1} {q + 1} {r + 1} {p + 1}"]
    open(obj, "w").write("\n".join(lines) + "\n")

def models_app(q):
    """The Models app on the GPU: a model of 21600 triangles, turned by hand and looked at from the sides."""
    q.run("pkg install models", r"out: [^\n]*installed[^\n]*models", 30)
    q.run("become admin 0000", r"admin"); q.run("grant aurora-data everyone", r"out: [^\n]*"); q.run("become alice 1111", r"alice")
    q.run("permit models all", r"out: [^\n]*models may now use"); q.run("dup /media/aurora-data/knot.stl ~/knot.stl")
    n = q.mark(); q.run("open ~/knot.stl")
    m = wait_for(r'wm: open app window "[^"]*" 700x500 at (\d+),(\d+)', n, 40)
    if not m or not wait_for(r"proc: models: on the graphics card", n, 30): failures.append("models: it did not start on the graphics card"); return
    x, y = int(m.group(1)), int(m.group(2))
    read = wait_for(r"proc: models: a model of 21600 triangles read in (\d+) ms", n, 40)
    whole = wait_for(r"proc: models: a picture of 700x\d+ in (\d+) ms(?!, smooth)", n, 60)
    smooth = wait_for(r"proc: models: a picture of 700x\d+ in (\d+) ms, smooth", n, 60)
    if not read or not whole or not smooth: failures.append("models: no picture"); return
    time.sleep(1.0); q.shot("models"); before = open("target/shots/models.ppm", "rb").read()
    q.drag(x + 200, y + 150, x + 330, y + 190); time.sleep(1.5); q.shot("models-turned")
    if open("target/shots/models-turned.ppm", "rb").read() == before: failures.append("models: it does not follow the hand")
    for _ in range(3): q.mon("sendkey equal", 0.3)
    time.sleep(1.5); q.shot("models-larger"); before = open("target/shots/models-larger.ppm", "rb").read()
    q.mon("sendkey g", 0.3); time.sleep(1.5); q.shot("models-no-grid")
    if open("target/shots/models-no-grid.ppm", "rb").read() == before: failures.append("models: the grid stays")
    print(f"host: models: read in {read.group(1)} ms, all pixels in {whole.group(1)} ms, smooth in {smooth.group(1)} ms")
    if re.search(r"proc: models: (?:refused|the graphics card is gone|cannot)", log()[n:]): failures.append("models: it lost its worker")
    if re.search(r"proc: models: [^\n]*(?:knot|gear)", log()): failures.append("models: a file's name is in the log")
    n = q.mark(); q.mon("sendkey ctrl-w", 0.3); wait_for(r'wm: app window "[^"]*" gone', n, 20)

def gpu_vulkan_smoke():
    """Vulkan for programs: a virtio-gpu whose host takes Vulkan calls (Venus; Mesa's software driver without a GPU). Programs
    compute on it through workers of their own; a shader without an end, a driver that ends and a device that is reset
    take the GPU away from the programs that use it, and from nobody else."""
    root, nvme = "target/gpu-root.img", "target/gpu-nvme.img"
    if os.path.exists(root): os.remove(root)
    make_nvme_fixture(nvme); models_fixtures("target/gpu-knot.stl", "target/gpu-gear.obj")
    for f in ("knot.stl", "gear.obj"): subprocess.run(["mcopy", "-i", nvme + "@@1M", f"target/gpu-{f}", f"::/{f}"], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    q = Qemu("vulkan", BOOT="media", VGA="virtio-venus", DISK=root, NVME=nvme)
    m = wait_for(r"drivers: started virtio-gpu for (\S+) Virtio GPU[^\n]* as pid (\d+) \(ring 3")
    pid = m.group(2) if m else "0"
    if not wait_for(r"virtio-gpu: Venus: the GPU takes Vulkan calls of programs"): failures.append("vulkan: the driver does not pass on Vulkan calls")
    wait_for(r"\[ ok \] drivers: pid \d+ offers the GPU for Vulkan: 4 places, 256 KiB for messages and 64 MiB of device memory each")
    wait_for(r"virtio-gpu: scanout 0 shows resource 2 \(1280x800 B8G8R8X8\), composed by the GPU from resource 1")
    wait_for("First frame presented")
    q.home(); time.sleep(1.0)
    signin(q, "1111")
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    n = q.mark(); q.run("run gputest"); gpu_worker_checks(q, n, "the GPU", 240)
    text = log()[n:]
    if not re.search(r"\[ ok \] gpu: the work of pid \d+ is done in gpud \(pid \d+, uid 914, console/memory/messages only, \d+ MiB heap, with a place on the GPU\)", text): failures.append("vulkan: no worker with a place on the GPU")
    m = re.search(r"gpud: computes on ([^\n]*?) \(Vulkan 1\.\d+\), there in (\d+) ms", text)
    if m: print(f"host: vulkan: {m.group(1)}, there in {m.group(2)} ms")
    else: failures.append("vulkan: gpud found no Vulkan device")
    if "gputest: the next worker computes on the GPU" not in text: failures.append("vulkan: after a shader without an end the GPU was not to be had again")
    wait_for(r"gpu: slot \d is given back", n, 10)
    # The desktop went on meanwhile, and still does.
    q.run("wipe"); time.sleep(1.0); q.shot("vulkan-before"); check_lit("vulkan-before")
    for i in range(6): q.run(f"echo vulkan-line-{i}", rf"vulkan-line-{i}")
    time.sleep(1.0); q.shot("vulkan-after"); check_lit("vulkan-after")
    if open("target/shots/vulkan-before.ppm", "rb").read() == open("target/shots/vulkan-after.ppm", "rb").read(): failures.append("vulkan: nothing typed after the test reached the screen")
    fractals_app(q)
    models_app(q)
    # A driver that ends takes its workers' work with it. The one that is started in its place takes new workers.
    q.run("become admin 0000", r"admin")
    n = q.mark(); q.run("run gputest hold"); wait_for(r"gputest hold: computes on the GPU", n, 30); time.sleep(3)
    q.run(f"end {pid}", r"ended pid " + pid)
    if not wait_for(r"gputest hold: lost after [1-9]\d* runs, heard of in \d+ ms ok", n, 30): failures.append("vulkan: a program did not hear that the driver ended")
    if not wait_for(r"gputest hold: goes on with the GPU ok", n, 60): failures.append("vulkan: the new driver gave no worker a place")
    wait_for(r"gputest: done", n, 30)
    # A device that is reset does, too. This one goes on without 3D, so without Vulkan: the next worker uses the processor.
    n = q.mark(); q.run("run gputest hold"); wait_for(r"gputest hold: computes on the GPU", n, 30); time.sleep(3)
    q.run("kselftest gpu-stall", r"kselftest: gpu-stall: told the display driver")
    if not wait_for(r"gputest hold: lost after [1-9]\d* runs, heard of in \d+ ms ok", n, 40): failures.append("vulkan: a program did not hear that the device was reset")
    if not wait_for(r"gputest hold: goes on with the processor ok", n, 60): failures.append("vulkan: no worker without a GPU after the reset")
    text = re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log())
    for bad in ["[fail]", "[deny]", " BAD"]:
        if bad in text: failures.append(f"{bad.strip()} in the vulkan serial log")
    q.quit()

def gpu_compose_smoke():
    """GPU composition: virtio-gpu with 3D (virgl, the host's OpenGL; Mesa's software renderer without a GPU). The
    driver composes the screen on the GPU, checks it with a self-test read back pixel for pixel, and the scanouts
    show the composed screen, through updates, a driver restart and sleep."""
    root = "target/gpu-root.img"
    if os.path.exists(root): os.remove(root)
    q = Qemu("gpu", BOOT="media", VGA="virtio-gl", VGA_OUTPUTS="2", DISK=root)
    m = wait_for(r"drivers: started virtio-gpu for (\S+) Virtio GPU[^\n]* as pid (\d+) \(ring 3")
    if not wait_for(r"\[ ok \] virtio-gpu: GPU composition \(virgl context 1\): self-test of two layers passed, read back pixel for pixel"):
        failures.append("gpu: the driver did not compose on the GPU")
    # Blending on the GPU (shaders, premultiplied alpha): its self-test against the software blend.
    if not re.search(r"GPU blending \(shaders, premultiplied alpha\) passed its self-test against the software blend", log()):
        failures.append("gpu: GPU blending did not pass its self-test")
    if not wait_for(r"virtio-gpu: validated [1-9][0-9]* GPU completion fences"):
        failures.append("gpu: no verified completion fences")
    wait_for(r"virtio-gpu: scanout 0 shows resource 2 \(1280x800 B8G8R8X8\), composed by the GPU from resource 1")
    wait_for(r"\[ ok \] virtio-gpu: 2 scanouts; the desktop is mirrored on scanout 1")
    wait_for("First frame presented")
    pid = m.group(2) if m else "0"
    q.home(); time.sleep(1.0)
    # Screendumps of a GL scanout are what QEMU's headless GL display read back from the GPU's composed screen.
    q.mon("sendkey shift", 0.5); q.shot("gpu-signin"); check_lit("gpu-signin")
    signin(q, "1111")
    n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
    q.run("wipe")
    time.sleep(1.0); q.shot("gpu-before"); check_lit("gpu-before")
    # What is typed reaches the screen through the GPU: the Terminal area of the composed screen changes.
    for i in range(6): q.run(f"echo gpu-composed-line-{i}", rf"gpu-composed-line-{i}")
    time.sleep(1.0); q.shot("gpu-after"); check_lit("gpu-after")
    try:
        from PIL import Image, ImageChops
        a = Image.open("target/shots/gpu-before.ppm").convert("L"); b = Image.open("target/shots/gpu-after.ppm").convert("L")
        changed = sum(1 for v in ImageChops.difference(a, b).point(lambda v: 255 if v > 24 else 0).resize((160, 100)).getdata() if v) / 16000
        print(f"host: gpu: {changed:.1%} of the composed screen changed after typing")
        if changed < 0.005: failures.append(f"gpu: the composed screen did not show what was typed ({changed:.1%} changed)")
    except Exception as e: failures.append(f"gpu: screendumps unreadable ({e})")
    # GPU layers (stage 3): while the Terminal is dragged it is lifted off the desktop onto a layer the driver
    # blends over the screen, so its moves copy nothing of the desktop. With the button still held, the screen
    # (read back from the GPU) must look like the window composed in on the CPU after it is let go.
    if not re.search(r"layer: the display driver composes GPU layers", log()):
        failures.append("gpu: the kernel never offered GPU layers to desktopd")
    n = q.mark()
    q.move(300, 78); time.sleep(0.4); q.mon("mouse_button 1", 0.4)
    for i in range(1, 9):
        q.move(300 + 25 * i, 78 + 15 * i); time.sleep(0.2)
    time.sleep(1.0)
    q.mon("screendump target/shots/gpu-layer-held.ppm", 1.5)
    q.mon("mouse_button 0", 0.4)
    m = wait_for(r"layer: down after (\d+) move\(s\) and (\d+) paint\(s\) composed by the GPU; (\d+) KiB of the desktop copied from desktopd meanwhile", n, 10)
    time.sleep(1.0)
    q.mon("screendump target/shots/gpu-layer-dropped.ppm", 1.5)
    if not re.search(r"wm: lifted Terminal onto a GPU layer", log()[n:]): failures.append("gpu: the dragged Terminal was not lifted onto a GPU layer")
    if not re.search(r"virtio-gpu: first GPU layer blended: \d+x\d+ at -?\d+,-?\d+ over the composed screen", log()): failures.append("gpu: the driver never blended the layer")
    if not m: failures.append("gpu: the layer did not come down after the drag")
    else:
        moves, kib = int(m.group(1)), int(m.group(3))
        print(f"host: gpu layer: {moves} move(s), {m.group(2)} paint(s), {kib} KiB of the desktop copied while it was up")
        if moves < 4: failures.append(f"gpu: only {moves} layer move(s) during the drag")
        if kib > 256: failures.append(f"gpu: {kib} KiB of the desktop were copied while only the layer moved")
    try:
        from PIL import Image, ImageChops
        held = Image.open("target/shots/gpu-layer-held.ppm").convert("RGB"); dropped = Image.open("target/shots/gpu-layer-dropped.ppm").convert("RGB")
        before = Image.open("target/shots/gpu-after.ppm").convert("RGB")
        def share(a, b): return sum(1 for v in ImageChops.difference(a, b).convert("L").point(lambda v: 255 if v > 24 else 0).getdata() if v) / (a.width * a.height)
        same, moved = share(held, dropped), share(before, dropped)
        print(f"host: gpu layer: held vs let go {same:.2%} of pixels differ; the drag changed {moved:.1%}")
        if moved < 0.05: failures.append(f"gpu: the drag hardly changed the screen ({moved:.1%})")
        if same > 0.005: failures.append(f"gpu: the screen with the window on a GPU layer differs from the composed one in {same:.2%} of pixels")
    except Exception as e: failures.append(f"gpu: layer screendumps unreadable ({e})")
    # A window that opens, goes to the shelf, comes back and closes is on such a layer meanwhile, smaller and fainter than it is.
    # Each step is one more place and size: of the desktop nothing is copied for it, and the window's picture once.
    q.run("theme effects windows on", r"effects: shadows on, blur on, animations on, windows on")
    # (Files is open since the sign-in, behind the Terminal.)
    n = q.mark(); q.run("open /home"); wait_for(r"wm: focus Files", n, 15); time.sleep(0.5)
    for what, do in (("closed", lambda: q.mon("sendkey esc")), ("opened", lambda: q.run("open /home")), ("went down", lambda: q.mon("sendkey meta_l-down")), ("came up", lambda: q.run("open /home"))):
        n = q.mark(); do()
        m = wait_for(rf"wm: Files {what} in (\d+) step\(s\) on a GPU layer", n, 15)
        if not m: failures.append(f"gpu: Files {what}, but not on a GPU layer"); continue
        d = wait_for(r"layer: down after (\d+) move\(s\) and (\d+) paint\(s\) composed by the GPU; (\d+) KiB of the desktop copied from desktopd meanwhile", n, 10)
        if not d: failures.append(f"gpu: the layer stayed after Files {what}"); continue
        moves, paints, kib = map(int, d.groups())
        print(f"host: gpu layer: Files {what} in {m.group(1)} step(s): {moves} move(s), {paints} paint(s), {kib} KiB of the desktop copied")
        # How many steps fit into its 120 to 200 ms depends on the computer (here QEMU reads the whole screen back for each);
        # `gfx/tests/motion.rs` counts them. Here it must be seen on its way at all.
        if moves < 1: failures.append(f"gpu: Files {what} without a step on its way on the GPU layer")
        if paints > 2: failures.append(f"gpu: the picture of Files was sent {paints} times while it {what}")
    time.sleep(1.0); q.shot("gpu-layer-back"); check_lit("gpu-layer-back")
    q.mon("sendkey esc"); time.sleep(1.0)
    q.run("theme effects windows off", r"effects: shadows on, blur on, animations on, windows off")
    for i in range(30):
        if re.search(r"virtio-gpu: \d+ screen updates sent", log()): break
        q.run(f"echo more-{i}", rf"more-{i}")
    m = re.search(r"virtio-gpu: \d+ screen updates sent \(\d+ kpixels\); [1-9]\d* composed by the GPU; (\d+) frame\(s\), (\d+) us each, longest (\d+) us; (\d+) wait\(s\) for the GPU, (\d+) us each", log())
    if not m: failures.append("gpu: updates were not composed by the GPU")
    else:
        print(f"host: gpu: {m.group(1)} frame(s) of {m.group(2)} us, longest {m.group(3)} us; {m.group(4)} wait(s) of {m.group(5)} us")
        # One wait for a frame, and one more when a layer got new pixels.
        if int(m.group(4)) > 2 * int(m.group(1)): failures.append(f"gpu: {m.group(4)} waits for {m.group(1)} frames")
    # A driver that ends is started again and composes on the GPU again.
    n = q.mark(); q.run("become admin 0000", r"admin"); q.run(f"end {pid}", r"ended pid " + pid)
    wait_for(r"drivers: virtio-gpu \(pid " + pid + r"\) ended; restarted as pid \d+", n, 30)
    if not wait_for(r"virtio-gpu: GPU composition \(virgl context 1\): self-test", n, 30):
        failures.append("gpu: the restarted driver did not compose on the GPU")
    time.sleep(1.0); q.mon("sendkey shift", 0.5); q.shot("gpu-restarted"); check_lit("gpu-restarted")
    # Sleep and wake: the device is reset, so the GPU context, the composed screen and the self-test are made again.
    n = q.mark(); q.type("power sleep 6")
    if s3_resumed(q, n, 90):
        wait_for(r"virtio-gpu: set up again after wake: scanout 0 shows resource 2", n, 30)
        time.sleep(2.0); q.mon("sendkey shift", 0.5); q.shot("gpu-after-sleep"); check_lit("gpu-after-sleep")
        signin(q, "0000", "admin"); q.click(300, 300)
    # A device whose 3D side stops answering: the driver resets it and goes on without, in the same process. The layer
    # of a window being dragged comes back onto the desktop, and what is typed afterwards is on the screen.
    n = q.mark(); q.run("kselftest gpu-stall", r"kselftest: gpu-stall: told the display driver")
    if not wait_for(r"virtio-gpu: the device did not answer in time \(command 0x", n, 30): failures.append("gpu: a device that does not answer was not noticed")
    if not wait_for(r"virtio-gpu: the device is reset and goes on without its 3D side", n, 10): failures.append("gpu: no way on without the 3D side")
    if not wait_for(r"virtio-gpu: set up again: scanout 0 shows resource 1", n, 20): failures.append("gpu: the screen buffer was not shown after the 3D side failed")
    if not wait_for(r"layer: the display driver no longer composes GPU layers", n, 10): failures.append("gpu: the kernel still offers GPU layers without the 3D side")
    if re.search(r"drivers: virtio-gpu \(pid \d+\) ended", log()[n:]): failures.append("gpu: the driver ended instead of going on")
    q.run("wipe"); time.sleep(1.0); q.shot("gpu-flat-before")
    for i in range(6): q.run(f"echo flat-line-{i}", rf"flat-line-{i}")
    time.sleep(1.0); q.shot("gpu-flat-after"); check_lit("gpu-flat-after")
    if open("target/shots/gpu-flat-before.ppm", "rb").read() == open("target/shots/gpu-flat-after.ppm", "rb").read(): failures.append("gpu: nothing typed after the 3D side failed reached the screen")
    if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in the gpu serial log")
    q.quit()

if os.environ.get("ONLY") == "gpu-vulkan":
    gpu_vulkan_smoke()
    print("GPU VULKAN SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "gpu-compose":
    gpu_compose_smoke()
    print("GPU COMPOSE SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "display":
    display_smoke()
    print("DISPLAY SMOKE " + ("FAILED: " + str(failures) if failures else "PASSED"))
    sys.exit(1 if failures else 0)
def vpn_smoke():
    """WireGuard: netd's tunnel (wgproto) against boringtun on the host (tools/wgpeer): pings both ways, a program's
    connections and name look-ups inside it, connections from inside it, the firewall's say in all of that, a new netd,
    a restart of the machine, and a peer named by its host name."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"vpn workflow did not reach {pat!r}")
        return m
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "aurora-wgpeer"], check=True)
    # Test keys only (all 0x11 bytes for the guest, all 0x22 for the peer): never use them anywhere else.
    guest_private = "ERERERERERERERERERERERERERERERERERERERERERE="
    peer_public = "D6poTtKIZ7l/Smot7l34zpdOdrcBjj8iocTPJnhXDyA="
    peer_log = open("target/wgpeer.log", "w")
    peer = Started(["target/release/aurora-wgpeer", "127.0.0.1:51820", "1500"], stdout=peer_log, stderr=subprocess.STDOUT, text=True)
    names = Started([sys.executable, "scripts/testdata/dns-fixture.py"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    def peer_said(pat, t=30):
        end = time.time() + t
        while time.time() < end:
            if re.search(pat, open("target/wgpeer.log").read()): return True
            time.sleep(0.5)
        return False
    disk = "target/vpn-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    up = r"vpn: handshake with [^\n]*:51820 complete \(WireGuard, wgproto in netd\)"
    q = Qemu("vpn", DISK=disk)
    try:
        require(r"dhcp: lease 10\.0\.2\.15", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net vpn up", r"only the admin can start or stop the VPN")
        q.run("look /Library/VPN", r"out: [^\n]*(access denied|permission)")  # the admin's private folder
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("net vpn auto on", r"the VPN is down: bring it up first")
        C = "/Library/VPN/wg0.conf"
        def configure(endpoint, *more):
            q.run(f"put {C} [Interface]", r"wrote")
            for l in [f"PrivateKey = {guest_private}", "Address = 10.9.0.2/24, fd09::2/64", *more, "[Peer]", f"PublicKey = {peer_public}",
                      f"Endpoint = {endpoint}:51820", "AllowedIPs = 10.9.0.0/24, 198.51.100.0/24, fd09::/64"]:
                q.run(f"add {C} {l}", r"wrote|\[arguments hidden\]")
        configure("10.0.2.2", "DNS = 10.9.0.1", "MTU = 1400")
        n = q.mark(); q.run("net vpn up", r"out:   vpn: up, address 10\.9\.0\.2/24, fd09::2/64, peer 10\.0\.2\.2:51820, 3 allowed network")
        require(up, n, 30)
        if not peer_said(r"wgpeer: handshake response sent"): failures.append("vpn: the host peer saw no handshake")
        # Our ping through the tunnel, answered by the peer. The peer's pings are uninvited: the firewall drops them until
        # a rule lets them in, and then netd's stack answers.
        q.run("net vpn ping 10.9.0.1", r"out:   reply from 10\.9\.0\.1 through the tunnel in \d+ ms", 15)
        if not peer_said(r"wgpeer: echo request from 10\.9\.0\.2 inside the tunnel, answered"): failures.append("vpn: the peer did not see our ping")
        require(r"\[deny\] firewall: dropped icmp from 10\.9\.0\.1", 0, 20)
        if peer_said(r"wgpeer: echo reply from", 3): failures.append("vpn: the peer's ping passed the firewall without a rule")
        q.run("net firewall allow icmp from 10.9.0.0/24", r"out: firewall: allow in icmp")
        if not peer_said(r"wgpeer: echo reply from 10\.9\.0\.2 inside the tunnel", 30): failures.append("vpn: the guest did not answer the peer's ping")
        # A datagram in fragments, whose sizes must be multiples of 8 whatever the MTU.
        q.run("net udp 10.9.0.1 7777 fill:4000", r"out:   reply 4000 bytes in \d+ ms", 15)
        n = q.mark(); q.run("net vpn", r"out:   vpn: up, [^\n]*session \d+ s old")
        require(r"out:   vpn: [1-9]\d* packet\(s\) sent, [1-9]\d* received", n, 10)
        require(r"out:   vpn: carries 10\.9\.0\.0/24, 198\.51\.100\.0/24, fd09::/64", n, 10)
        require(r"out:   vpn: names are looked up at 10\.9\.0\.1", n, 10)
        q.run("net vpn ping 10.9.1.1", r"no reply through the tunnel", 15)   # outside AllowedIPs: never sent
        # A program: web pages, names, datagrams and a download inside the tunnel, and connections from inside it to
        # the program and to the HTTP server.
        q.run("net serve 80", r"out: [^\n]*http server listening")
        q.run("pkg install nettest", r"out: [^\n]*installed[^\n]*nettest")
        q.run("permit nettest all", r"out: [^\n]*nettest may now use")
        n = q.mark(); q.run("run nettest vpn", r"started nettest as pid"); require(r"nettest: vpn done", n, 90)
        for l in re.findall(r"nettest: ([^\n]*) BAD", log()[n:]): failures.append(f"vpn: nettest: {l}")
        want = 0
        for i in range(1 << 20): want = (want * 31 + ((i * 7 + i // 251) & 255)) & 0xffffffff
        m = require(r"nettest: the tunnel brought (\d+) bytes, sum (\d+), at (\d+) KB/s", n, 5)
        print(f"  vpn: 1 MiB through the tunnel at {m.group(3)} KB/s")
        if int(m.group(2)) != want or int(m.group(1)) < 1 << 20: failures.append(f"vpn: the download through the tunnel is damaged ({m.group(1)} bytes, sum {m.group(2)}, not {want})")
        for pat in (r'web request "GET /small HTTP/1\.0" to 198\.51\.100\.7', r"web request \S+ /small [^\n]* to fd09::1", r"asked for the name inside\.vpn\.invalid",
                    r"asked for the name both\.aurora\.invalid", r'TCP port 8090 answered "come in"', r'UDP port 8091 answered "come in"', r'TCP port 80 answered "HTTP/1\.0 200 OK"'):
            if not peer_said("wgpeer: [^\n]*" + pat, 10): failures.append(f"vpn: the peer did not say {pat!r}")
        # The firewall judges what is inside the tunnel, not only the datagrams that carry it.
        q.run("net ping 198.51.100.7", r"out:   reply from 198\.51\.100\.7: seq 3")
        n = q.mark(); q.run("net firewall deny out icmp to 198.51.100.0/24", r"out: firewall: deny out icmp to 198\.51\.100\.0/24")
        q.run("net ping 198.51.100.7", r"out:   no reply from 198\.51\.100\.7 \(seq 3\)", 20)
        q.run("net firewall reset", r"every rule removed")
        # The peer may start a handshake too.
        q.run("net ping 198.51.100.99", r"out:   reply from 198\.51\.100\.99: seq 3")
        if not peer_said(r"wgpeer: starts a handshake"): failures.append("vpn: the peer started no handshake")
        n = q.mark(); q.run("net vpn", r"out:   vpn: [^\n]*handshake\(s\) started, [1-9]\d* answered")
        q.run("net ping 10.9.0.1", r"out:   reply from 10\.9\.0\.1: seq 3")
        # A new netd has the tunnel from its start; so has the machine after a restart, once the admin says so.
        n = q.mark(); q.run("services restart netd", r"net: netd \(pid \d+\) started by initd took over the adapter")
        require(up, n, 40); q.run("net ping 198.51.100.7", r"out:   reply from 198\.51\.100\.7: seq 3")
        q.run("net vpn auto on", r"\[ ok \] net: the VPN comes up at every start")
        if "[fail]" in log(): failures.append("vpn: [fail] in the serial log")
        if guest_private in log(): failures.append("vpn: the private key appears in the serial log")
        q.run("sync", r"cmd: "); time.sleep(1.0); q.quit()
        q = Qemu("vpn-2", DISK=disk)
        require(r"net: the VPN from /etc/aura/vpn comes up with netd", 0, 240)
        require(up, 0, 60)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net ping 198.51.100.7", r"out:   reply from 198\.51\.100\.7: seq 3")
        q.run("net vpn", r"out:   vpn: comes up at every start")
        q.run("net vpn auto off", r"only the admin can start or stop the VPN")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("net vpn down", r"out:   vpn: down until the next start")
        q.run("net vpn auto off", r"\[ ok \] net: the VPN no longer comes up at every start")
        q.run("net vpn", r"out:   vpn: down")
        q.run("net vpn ping 10.9.0.1", r"the VPN is down")
        # What belongs to the tunnel does not go anywhere else once it is down, and names are the network's again.
        q.run("net ping 10.9.0.1", r"out:   no reply from 10\.9\.0\.1 \(seq 3\)", 20)
        # A peer given by name: looked up at the network's resolver.
        q.run("net dns server 10.0.2.2:5353", r"out: [^\n]*admin's resolver 10\.0\.2\.2:5353")
        configure("peer.aurora.invalid")
        n = q.mark(); q.run("net vpn up", r"out:   vpn: up, [^\n]*peer peer\.aurora\.invalid:51820")
        require(r"vpn: peer\.aurora\.invalid is 10\.0\.2\.2", n, 20); require(up, n, 30)
        q.run("net ping 10.9.0.1", r"out:   reply from 10\.9\.0\.1: seq 3")
        q.run("net vpn down", r"out:   vpn: down")
        # A broken configuration is refused, naming the line but not the key.
        q.run(f"add {C} DNS = 1.1.1.1", r"wrote")
        q.run("net vpn up", r"line 8: DNS is not supported in this section")
        # The private key never reaches the log (the lines that carry it are traced as "[arguments hidden]").
        if guest_private in log(): failures.append("vpn: the private key appears in the serial log")
    finally:
        q.quit()
        peer.terminate(); names.terminate()
        peer_log.close()
    print("".join(open("target/wgpeer.log").readlines()[:12]))

def wifi_smoke():
    """Wi-Fi: netd's station (wifiproto) against an access point written apart from it (scripts/wifiap.py, Python's
    hashlib/hmac and the cryptography package), over a simulated radio carried by a QEMU dgram netdev."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"wifi workflow did not reach {pat!r}")
        return m
    try:
        import cryptography  # noqa: F401 (the access point needs it)
    except ImportError:
        msg = "Wi-Fi: python3-cryptography is not installed, so the access point cannot run; the suite is skipped"
        limits.append(msg); print("[limit]", msg)
        return
    import hashlib
    # Test passphrase only: never use it anywhere else.
    passphrase = "correct-horse-battery"
    ap_log = open("target/wifiap.log", "w")
    ap = subprocess.Popen([sys.executable, "-I", "scripts/wifiap.py", "47102", "47101", "900", passphrase], stdout=ap_log, stderr=subprocess.STDOUT, text=True)
    def ap_said(pat, t=30):
        end = time.time() + t
        while time.time() < end:
            if re.search(pat, open("target/wifiap.log").read()): return True
            time.sleep(0.5)
        return False
    disk = "target/wifi-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    netdev = "dgram,id=n0,local.type=inet,local.host=127.0.0.1,local.port=47101,remote.type=inet,remote.host=127.0.0.1,remote.port=47102"
    q = Qemu("wifi", DISK=disk, NETDEV=netdev)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net wifi", r"out:   wifi: radio off")
        # The three networks are heard, the strongest first.
        n = q.mark(); q.run("net wifi scan", r"out:   3 network\(s\):", 15)
        require(r"out:   AuroraNet\s+02:a0:ce:00:00:01\s+6\s+-42\s+WPA2-Personal", n, 10)
        require(r"out:   AuroraNet6\s+02:a0:ce:00:00:03\s+1\s+-48\s+WPA3-Personal", n, 10)
        require(r"out:   AuroraCafe\s+02:a0:ce:00:00:02\s+11\s+-67\s+open", n, 10)
        if not ap_said(r"probe request from [0-9a-f:]{17} \(any network\)"): failures.append("wifi: the access point saw no probe request")
        # A wrong passphrase: the access point finds message 2's MIC wrong and sends no message 3; the guest gives up.
        n = q.mark(); q.run("net wifi join AuroraNet wrong-passphrase", r"net wifi: the 4-way handshake did not finish \(wrong passphrase\?\)", 20)
        require(r"wifi: could not join 'AuroraNet': the 4-way handshake did not finish", n, 10)
        if not ap_said(r"message 2 failed its MIC check"): failures.append("wifi: the access point did not refuse the wrong passphrase")
        # The right one: handshake, keys, then a DHCP lease over the radio (broadcast, so under the group key).
        n = q.mark(); q.run(f"net wifi join AuroraNet {passphrase}", r"out:   wifi: connected to 'AuroraNet' \(WPA2-Personal, CCMP\), bssid 02:a0:ce:00:00:01, channel 6", 20)
        require(r"wifi: joined 'AuroraNet' \(WPA2-Personal: 4-way handshake done, CCMP keys installed; wifiproto in netd\), channel 6, -42 dBm, association id 1", n, 10)
        require(r"\[ ok \] wifi: 1 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        # The bar's signal icon follows (the kernel asks netd every 3 s): -42 dBm is 3 bars.
        require(r"bar: wifi connected, 3 bar\(s\)", n, 15)
        q.run("read /etc/aura/wifi", r"out: [^\n]*(denied|refused|permission|not allowed|no such)")
        if not ap_said(r"handshake complete with [0-9a-f:]{17} on AuroraNet: pairwise and group keys installed"): failures.append("wifi: the access point did not finish the handshake")
        require(r"dhcp: lease 10\.42\.0\.23/24 from 10\.42\.0\.1, router 10\.42\.0\.1", n, 30)
        if not ap_said(r"dhcp: ack of 10\.42\.0\.23 to [0-9a-f:]{17} \(broadcast, group key\)"): failures.append("wifi: the access point gave no lease")
        q.run("net ping 10.42.0.1", r"out:   reply from 10\.42\.0\.1: seq 3", 15)
        # IPv6 over the radio: the question for routers goes to this network, not out of the wired port.
        if not ap_said(r"ipv6: router solicitation answered"): failures.append("wifi: the access point saw no router solicitation")
        require(r"ipv6: address 2001:db8:42:0:[0-9a-f:]+/64 from the router's prefix", n, 30)
        if not ap_said(r"icmp: echo request from 10\.42\.0\.23 answered"): failures.append("wifi: the access point saw no ping")
        q.run("net udp 10.42.0.1 7 over-the-air", r"out:   reply 12 bytes in \d+ ms[^\n]*: over-the-air", 15)
        # The largest packets of a wire do not fit the radio's frames: netd's stack makes smaller ones there.
        q.run("net udp 10.42.0.1 7 fill:4000", r"out:   reply 4000 bytes in \d+ ms", 15)
        # The firewall still judges what comes over the radio (netd hands it back decrypted).
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        n = q.mark(); q.run("net firewall deny icmp", r"out: firewall: deny in icmp")
        q.run("net ping 10.42.0.1", r"out:   no reply from 10\.42\.0\.1 \(seq 3\)", 15)
        require(r"\[deny\] firewall: dropped icmp from 10\.42\.0\.1", n, 20)
        q.run("net firewall reset", r"every rule removed")
        q.run("net ping 10.42.0.1", r"out:   reply from 10\.42\.0\.1: seq 3", 15)
        n = q.mark(); q.run("net wifi", r"out:   wifi: connected to 'AuroraNet'")
        m = require(r"out:   wifi: (\d+) data frame\(s\) sent, (\d+) received, (\d+) dropped", n, 10)
        sent, got, dropped = int(m.group(1)), int(m.group(2)), int(m.group(3))
        print(f"wifi: {sent} data frame(s) sent, {got} received, {dropped} dropped")
        if sent < 8 or got < 6: failures.append(f"wifi: too little data over the radio ({sent} sent, {got} received)")
        if dropped: failures.append(f"wifi: {dropped} frame(s) dropped by the station (CCMP or replay check)")
        n = q.mark(); q.run("net wifi leave", r"out:   wifi: left the network")
        require(r"wifi: left 'AuroraNet' \(left, reason 3\)", n, 10)
        require(r"bar: wifi not connected", n, 15)
        if not ap_said(r"deauthentication from [0-9a-f:]{17}, reason 3"): failures.append("wifi: the access point saw no deauthentication")
        q.run("net wifi", r"out:   wifi: not connected")
        q.run("net wifi join Nowhere", r"no network of that name in range", 15)
        # Remembered, but not rejoined by itself after a leave; no one but the kernel reads the file.
        q.run("net wifi known", r"out:   AuroraNet\s+WPA2-Personal")
        q.run("net wifi", r"1 remembered \(not joined by itself until the next join\)")
        # The desktop's Wi-Fi menu (signal icon on the bar): a remembered network joins with a click, no passphrase.
        # Rows: AuroraNet, AuroraNet6, AuroraCafe, then Disconnect while connected.
        WIFI_ICON, ROW0, ROW_DISCONNECT = (1141, 16), (1100, 107), (1100, 221)
        n = q.mark(); q.click(*WIFI_ICON); require(r"wifi menu: open, 3 network\(s\)", n, 15)
        n = q.mark(); q.click(*ROW0); require(r"wifi menu: joined 'AuroraNet'", n, 20)
        require(r"wifi: joined 'AuroraNet' \(WPA2-Personal: 4-way handshake done", n, 10)
        time.sleep(1); q.shot("wifi-menu-connected")
        n = q.mark(); q.click(*ROW_DISCONNECT); require(r"wifi menu: disconnect \(left the network\)", n, 10)
        require(r"wifi: left 'AuroraNet'", n, 10)
        n = q.mark(); q.click(600, 500); require(r"wifi menu: closed", n, 10)   # a click outside closes it; the Terminal keeps the keys
        # By keyboard, with the screen reader: rows are said with their state, Down moves, Escape closes.
        q.run("a11y reader on", r"reader: Screen reader on")
        n = q.mark(); q.click(*WIFI_ICON); require(r"reader: AuroraNet, [^\n]*secure, saved[^\n]*1 of 3", n, 15)
        n = q.mark(); q.mon("sendkey down", 0.3); require(r"reader: AuroraNet6, [^\n]*secure[^\n]*2 of 3", n, 10)
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"wifi menu: closed", n, 10)
        q.run("a11y reader off", r"reader: Screen reader off")
        # WPA3-Personal: SAE (the passphrase never crosses the air), then protected management frames. A wrong
        # passphrase: the access point's check of our confirm fails and it stays silent; the guest gives up.
        n = q.mark(); q.run("net wifi join AuroraNet6 wrong-passphrase", r"net wifi: the SAE exchange did not finish \(wrong passphrase\?\)", 20)
        if not ap_said(r"sae: confirm from [0-9a-f:]{17} did not check \(wrong password\)"): failures.append("wifi: the access point did not refuse the wrong WPA3 passphrase")
        n = q.mark(); q.run(f"net wifi join AuroraNet6 {passphrase}", r"out:   wifi: connected to 'AuroraNet6' \(WPA3-Personal, CCMP, protected management frames\), bssid 02:a0:ce:00:00:03, channel 1", 20)
        require(r"wifi: joined 'AuroraNet6' \(WPA3-Personal: SAE and 4-way handshake done, CCMP keys installed, management frames protected", n, 10)
        require(r"\[ ok \] wifi: 2 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        if not ap_said(r"sae: authenticated [0-9a-f:]{17} \(WPA3-Personal; fresh PMK\)"): failures.append("wifi: the access point did not authenticate the station with SAE")
        if not ap_said(r"handshake complete with [0-9a-f:]{17} on AuroraNet6: [^\n]*protected management frames"): failures.append("wifi: the WPA3 handshake did not finish at the access point")
        require(r"dhcp: lease 10\.42\.0\.23/24 from 10\.42\.0\.1", n, 30)
        # The access point forges an unprotected deauthentication before its first answer: the station ignores it.
        q.run("net ping 10.42.0.1", r"out:   reply from 10\.42\.0\.1: seq 3", 15)
        if not ap_said(r"sent a forged \(unprotected\) deauthentication"): failures.append("wifi: the access point sent no forged deauthentication")
        n = q.mark(); q.run("net wifi", r"out:   wifi: connected to 'AuroraNet6'")
        m = require(r"out:   wifi: (\d+) data frame\(s\) sent, (\d+) received, (\d+) dropped", n, 10)
        if int(m.group(3)) < 1: failures.append("wifi: the forged deauthentication was not counted as dropped")
        if re.search(r"wifi: left 'AuroraNet6'|wifi: [^\n]*AuroraNet6[^\n]*ended the connection", log()[n:]): failures.append("wifi: a forged deauthentication ended the WPA3 connection")
        q.run("net wifi known", r"out:   AuroraNet6\s+WPA3-Personal")
        n = q.mark(); q.run("net wifi leave", r"out:   wifi: left the network")
        if not ap_said(r"deauthentication \(protected\) from [0-9a-f:]{17}, reason 3"): failures.append("wifi: the station's deauthentication on WPA3 was not protected")
        # Settings > Wi-Fi: the state, Disconnect, and the remembered networks with their security (most recent
        # first: AuroraNet6, then AuroraNet). With the reader on, Down and Delete forget the chosen one.
        q.run("net wifi join AuroraNet", r"out:   wifi: connected to 'AuroraNet'", 20)
        time.sleep(3.5)   # the kernel's state check (every 3 s) has shown it on the bar
        q.run("a11y reader on", r"reader: Screen reader on")
        n = q.mark(); q.run("open settings"); require(r"wm: (open|focus) Settings", n, 15); time.sleep(0.5)
        n = q.mark(); q.click(*settings_tab("Wi-Fi")); require(r"settings: page Wi-Fi", n, 10)
        require(r"wifi page: connected; 2 remembered", n, 10)
        require(r"reader: AuroraNet6, list item, WPA3-Personal, selected, 1 of 2", n, 10)
        time.sleep(0.5); q.shot("wifi-settings")
        n = q.mark(); q.click(*settings_at(116, 179)); require(r"wifi page: disconnect \(left the network\)", n, 10)
        require(r"wifi: left 'AuroraNet'", n, 10)
        require(r"wifi page: not connected; 2 remembered", n, 10)
        require(r"bar: wifi not connected", n, 10)
        n = q.mark(); q.mon("sendkey down", 0.3); require(r"reader: AuroraNet, list item, WPA2-Personal, selected, 2 of 2", n, 10)
        n = q.mark(); q.mon("sendkey delete", 0.3); require(r"wifi page: forget 'AuroraNet': done", n, 10)
        require(r"\[ ok \] wifi: 1 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        require(r"wifi page: not connected; 1 remembered", n, 10)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n, 10)
        q.run("a11y reader off", r"reader: Screen reader off")
        q.run("shut settings")
        q.run("net wifi known", r"out:   AuroraNet6\s+WPA3-Personal")
        # Joined again, so the restart below finds both remembered, as before.
        n = q.mark(); q.run(f"net wifi join AuroraNet {passphrase}", r"out:   wifi: connected to 'AuroraNet'", 20)
        require(r"\[ ok \] wifi: 2 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        q.run("net wifi leave", r"out:   wifi: left the network")
        # The passphrase never reaches the log (the join lines are traced as "[arguments hidden]").
        if passphrase in log() or "wrong-passphrase" in log(): failures.append("wifi: a passphrase appears in the serial log")
        pmk = hashlib.pbkdf2_hmac("sha1", passphrase.encode(), b"AuroraNet", 4096, 32).hex()
        if pmk in log(): failures.append("wifi: the PMK appears in the serial log")
        if passphrase.encode().hex() in log(): failures.append("wifi: the stored WPA3 passphrase (hex) appears in the serial log")
        # A restart: the remembered network is joined by netd on its own, and DHCP follows.
        q.quit()
        q = Qemu("wifi-2", DISK=disk, NETDEV=netdev)
        require(r"\[ ok \] wifi: 2 remembered network\(s\) loaded from /etc/aura/wifi", 0, 240)
        n = require(r"wifi: joined 'AuroraNet' \(WPA2-Personal: [^\n]*by itself \(a remembered network\)", 0, 120).start()
        require(r"dhcp: lease 10\.42\.0\.23/24 from 10\.42\.0\.1", n, 30)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("net ping 10.42.0.1", r"out:   reply from 10\.42\.0\.1: seq 3", 15)
        # Forgetting the network in use leaves it, and the file is rewritten. netd then joins the other remembered
        # network by itself: WPA3, with its stored passphrase (SAE makes a fresh PMK each time).
        n = q.mark(); q.run("net wifi forget AuroraNet", r"out:   wifi: forgot 'AuroraNet'")
        require(r"wifi: left 'AuroraNet'", n, 10)
        require(r"\[ ok \] wifi: 1 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        require(r"wifi: joined 'AuroraNet6' \(WPA3-Personal: [^\n]*by itself \(a remembered network\)", n, 60)
        n = q.mark(); q.run("net wifi forget AuroraNet6", r"out:   wifi: forgot 'AuroraNet6'")
        require(r"wifi: left 'AuroraNet6'", n, 10)
        require(r"\[ ok \] wifi: 0 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        q.run("net wifi known", r"out:   no remembered networks")
        q.run("net wifi forget AuroraNet", r"is not remembered")
        # A network not remembered: the menu asks for its passphrase (dots on screen), Enter joins.
        n = q.mark(); q.click(*WIFI_ICON); require(r"wifi menu: open, 3 network\(s\)", n, 15)
        n = q.mark(); q.click(*ROW0); require(r"wifi menu: asking for the passphrase of 'AuroraNet'", n, 10)
        q.type("wrong-passphrase")
        require(r"wifi menu: could not join 'AuroraNet': the 4-way handshake did not finish", n, 20)
        n = q.mark(); q.click(*ROW0); require(r"wifi menu: asking for the passphrase of 'AuroraNet'", n, 10)
        q.type(passphrase, enter=False); time.sleep(0.5); q.shot("wifi-menu-passphrase")
        require(r"wifi menu: asking", n, 1)
        q.mon("sendkey ret", 0.1)
        require(r"wifi menu: joined 'AuroraNet'", n, 20)
        require(r"\[ ok \] wifi: 1 remembered network\(s\) saved to /etc/aura/wifi", n, 10)
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"wifi menu: closed", n, 10)
        if passphrase in log() or "wrong-passphrase" in log(): failures.append("wifi: a passphrase typed in the menu appears in the serial log")
        if pmk in log(): failures.append("wifi: the PMK appears in the serial log after the restart")
    finally:
        q.quit()
        ap.terminate()
        ap_log.close()
    print("".join(open("target/wifiap.log").readlines()[:30]))

UACCESS = ["page made read-only", "read", "msg_recv", "getrandom", "args", "wait", "power status", "chan_create", "pipe_create", "thread stack",
           "call reply", "chan_read", "the refused message was not lost", "sock_accept", "lock on a read-only page refused",
           "unlock on a read-only page refused", "wait on a read-only page allowed", "lock on the program's constants refused",
           "lock on the kernel's clock page refused", "lock through the read-only side refused", "lock through the writable side",
           "unlock through the read-only side refused", "unlock through the writable side", "lock on a copy-on-write page stays private",
           "lock on an untouched page"]


def check_uaccess(q):
    """The kernel writes to user memory only where the program may (KERNEL-INVARIANTS.md U-1)."""
    n = q.mark(); q.run("run uaccess")
    if not wait_for(r"uaccess: done|uaccess: [^\n]*BAD: ", n, 60): failures.append("uaccess: did not finish")
    text = log()[n:]
    for w in UACCESS:
        if not re.search(rf"uaccess: {re.escape(w)} ok", text): failures.append(f"uaccess: {w}")
    # A thread's crash: its stack is in memory its process owns, read through the scheduler's table (S-1).
    n = q.mark(); q.run("run uaccess thread")
    if not wait_for(r"crash: uaccess \(pid \d+\) stopped by a fault", n, 60): failures.append("uaccess: no crash report for a thread")
    wait_for(r"crash\| core      ", n, 20); time.sleep(1); text = log()[n:]
    for pat in [r"crash\| touching  0x100000", r"crash\| stack \(from rsp\)\ncrash\|   0x[0-9a-f]+: 0x7472656164212121",
                r"crash\| core      /var/log/crash/\d{4}-uaccess-\d+\.core \(\d+ KiB, ELF"]:
        if not re.search(pat, text): failures.append(f"uaccess: thread crash report: {pat}")
    if "BAD" in text: failures.append("uaccess: the process outlived its thread's crash")
    n = q.mark(); q.run("run filemap")
    if not wait_for(r"filemap: done", n, 90): failures.append("filemap: did not finish")
    text = log()[n:]
    if "filemap: a read-only shared mapping cannot be made writable ok" not in text: failures.append("filemap: a read-only shared mapping was made writable")
    for mode in ["private", "shared"]:
        if f"filemap: stale {mode} msync cannot replace a new file ok" not in text:
            failures.append(f"filemap: stale {mode} writeback was not rejected")
    for bad in re.findall(r"filemap: [^\n]*\bBAD\b", text): failures.append(bad)


def uaccess_smoke():
    disk = "target/uaccess-root.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    q = Qemu("uaccess", DISK=disk)
    try:
        if not wait_for(r"frame: [^\n]*locked=true", 0, 240): raise RuntimeError("uaccess: no lock screen")
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
        check_uaccess(q)
        n = q.mark(); q.run("run pitest", r"pitest: done|pitest: thread failed")
        if not re.search(r"pitest: count 3000 of 3000", log()[n:]): failures.append("pitest: count")
        q.run("cpu", r"out:   scheduler lock taken under a leaf lock 0\b")
    finally:
        q.quit()


def updates_smoke():
    """New versions from a server (scripts/updateserver.py): the signed list, a delta, a program somebody asks for, transfers
    that break, servers and lists that are wrong, HTTPS, a revocation list, and what a restart keeps."""
    sys.path.insert(0, "scripts"); import updateserver
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"updates workflow did not reach {pat!r}")
        return m
    folder, made = "target/updates-www", "target/updates-made"
    for d in (folder, made): shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
    tool = lambda name, *a: subprocess.run(["cargo", "run", "-q", "--release", "-p", "aurora-sign", "--bin", name, "--", *a], check=True, capture_output=True, text=True).stdout
    U = "userland/target/x86_64-unknown-none/release/"
    def package(name, version, elf="hello", to=folder, **more):
        """Builds and signs a package and puts it into the folder."""
        about = {"title": name.capitalize(), "summary": f"The {name} program", "permissions": "files.read", **more}
        text = f"name={name}\nversion={version}\nabi=1\n" + "".join(f"{k}={v}\n" for k, v in about.items())
        open(f"{made}/{name}.manifest", "w").write(text)
        tool("aurora-sign", "target/keys", made, f"app:{made}/{name}.manifest:{U}{elf}:{name}-{version}")
        shutil.move(f"{made}/{name}-{version}.aap", f"{to}/{name}-{version}.aap")
    def index(*more): return tool("aurora-index", "target/keys", folder, *more)
    shutil.copy("target/signed/appdemo.aap", folder + "/appdemo-1.0.0.aap")
    package("appdemo", "1.2.0", "appdemo", title="App Demo", summary="Sample app that reads and writes files, to show permission prompts", permissions="files.read,files.write")
    package("paint", "1.0.0", "edit", requires="colours"); package("colours", "2.0.0")
    print(index("--deltas").strip())
    if not os.path.exists(folder + "/appdemo-1.0.0-1.2.0.aad"): raise RuntimeError("no delta was made")
    disk = "target/updates-root.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    server = updateserver.Server(folder); secure = updateserver.Server(folder, TLS + "server"); liar = updateserver.Server(folder, TLS + "untrusted")
    forged, web = updateserver.Server(folder, TLS + "forged"), updateserver.Server(folder, TLS + "web")
    at = f"10.0.2.2:{server.port}"
    paths = lambda s=server: [p for p, _ in s.asked]
    q = Qemu("updates", DISK=disk)
    def setting(v, n=None):
        n = q.mark(); q.run(f"config set update-server {v}", r"out: [^\n]*asked configd to set update-server"); require(r"config: update-server " + re.escape(v), n, 20)
        return n
    def check(said, t=60):
        """Has the server asked, and waits for what comes of it."""
        time.sleep(6); n = q.mark(); q.run("pkg check", r"out: [^\n]*the server is asked"); return require(said, n, t)
    try:
        require(r"\[ ok \] updates: updaterd \(pid \d+, uid 911, console/memory/messages/network only\) started by initd", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("pkg check", r"out: [^\n]*no server for updates is set")
        q.run(f"config set update-server http://{at}/list", r"out: [^\n]*needs an admin")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        n = q.mark(); q.run("config set update-server ftp://10.0.2.2/list", r"out: [^\n]*update-server not changed: that is not a value the system can use")
        q.run("pkg install appdemo --system", r"out: [^\n]*installed appdemo 1\.0\.0")
        if server.asked: failures.append("updates: a server was asked before one was set")
        # The list and what is new for this computer: here the delta. The person is told, nothing is installed.
        n = setting(f"http://{at}/list")
        require(rf"\[ ok \] updates: list 1 from http://{re.escape(at)}/list, 4 packages", n, 60)
        require(r"\[ ok \] updates: appdemo 1\.2\.0 is here", n, 60)
        require(r"\[ ok \] updates: 1 can be installed", n, 20)
        if paths() != ["/list", "/appdemo-1.0.0-1.2.0.aad"]: failures.append(f"updates: asked for {paths()}")
        told = {"Host": at, "User-Agent": "AuroraOS-updaterd/1", "Accept": "*/*", "Accept-Encoding": "identity", "Connection": "close"}
        if any(h != told for _, h in server.asked): failures.append(f"updates: a question tells more than it must: {server.asked}")
        q.shot("updates-ready")
        q.run("pkg list", r"out:   appdemo +1\.2\.0 +app +[^\n]*installed 1\.0\.0 for everyone, update available")
        q.run("pkg list", r"out:   paint +1\.0\.0 +app +[^\n]*\[on the server, [\d.]+ [KM]iB\]")
        q.run("pkg info paint", rf"out:   from:       {re.escape(at)}, [\d.]+ [KM]iB to fetch")
        q.run("pkg update", r"out: [^\n]*updated appdemo 1\.0\.0 -> 1\.2\.0 from a delta")
        q.run("pkg check", r"out:   state    asked just now|out:   state    asked \d+ min ago")
        # A program only the server has, and what it needs. The transfer breaks: it goes on where it was.
        server.mode = "cut"; server.asked.clear()
        n = q.mark(); q.run("pkg install paint", r"out: [^\n]*paint 1\.0\.0 is being fetched \([\d.]+ [KM]iB\)")
        require(r"\[ ok \] updates: paint 1\.0\.0 is here", n, 60); require(r"toast: Installed: installed colours 2\.0\.0, paint 1\.0\.0", n, 60)
        q.run("pkg list", r"out:   paint +1\.0\.0 +app +[^\n]*installed 1\.0\.0 for you", 30)
        half = os.path.getsize(folder + "/paint-1.0.0.aap") // 2
        if [h.get("Range") for p, h in server.asked if p == "/paint-1.0.0.aap"] != [None, f"bytes={half}-"]: failures.append(f"updates: a broken transfer went on like this: {server.asked}")
        q.run("pkg history 5", r"out: [^\n]*admin +install +paint 1\.0\.0 +ok")
        # A server that cannot go on in the middle starts at the front, and one that sends the asker on.
        server.mode = "front"; server.cut.clear(); server.asked.clear()
        package("brush", "1.0.0"); index()
        check(r"\[ ok \] updates: list 2 ")
        n = q.mark(); q.run("pkg install brush", r"out: [^\n]*brush 1\.0\.0 is being fetched"); require(r"\[ ok \] updates: brush 1\.0\.0 is here", n, 60)
        if paths().count("/brush-1.0.0.aap") != 2: failures.append(f"updates: asked for {paths()}")
        server.mode = "moved"; server.asked.clear(); package("ruler", "1.0.0"); index()
        check(r"\[ ok \] updates: list 3 ")
        n = q.mark(); q.run("pkg install ruler", r"out: [^\n]*ruler 1\.0\.0 is being fetched"); require(r"\[ ok \] updates: ruler 1\.0\.0 is here", n, 60)
        if paths()[:2] != ["/list", "/moved/list"]: failures.append(f"updates: asked for {paths()}")
        # What is altered on the way is not kept, nor what is not there; the person who asked is told.
        for name, mode, why in [("chisel", "bent", "the file there is not the one the list names"), ("hammer", "gone", "it does not have the file")]:
            server.mode = "good"; package(name, "1.0.0"); index(); check(r"\[ ok \] updates: list \d+ ")
            server.mode = mode
            n = q.mark(); q.run(f"pkg install {name}", rf"out: [^\n]*{name} 1\.0\.0 is being fetched")
            require(rf"\[warn\] updates: {name} 1\.0\.0: {why}", n, 60)
            q.run(f"pkg list", rf"out:   {name} +1\.0\.0 +app +[^\n]*\[on the server")
        q.shot("updates-not-installed")
        # Servers that are wrong: what is wrong is said, and nothing here changes.
        server.mode = "busy"; check(r"\[warn\] updates: it answers with error 503")
        server.mode = "loop"; server.asked.clear(); check(r"\[warn\] updates: [^\n]*it sends from one place to the next")
        if len(server.asked) > 6: failures.append(f"updates: {len(server.asked)} questions to a server that sends one on for ever")
        server.mode = "good"
        good = open(folder + "/list", "rb").read()
        def lists(body, said):
            open(folder + "/list", "wb").write(body); check(r"\[warn\] updates: [^\n]*" + said)
        lists(good[:-1] + bytes([good[-1] ^ 1]), "signature is wrong"); lists(b"<html>Sign in to the hotel's network</html>", "not signed|damaged")
        lists(good.replace(b"generation ", b"generation 9"), "signature is wrong")
        os.remove(folder + "/list"); index(); old = open(folder + "/list", "rb").read()
        lists(old, r"its list is number 1, and number \d+ was there before")
        open(folder + "/list", "wb").write(good)
        # A list that is over: this computer's clock goes on a month.
        then = time.gmtime(time.time() + 40 * 86400)
        q.run("clock set " + time.strftime("%Y-%m-%d %H:%M", then), r"out: [^\n]*clock: set to")
        check(r"\[warn\] updates: its list counted until \d{4}-\d\d-\d\d; there may be updates that it does not name")
        q.run("clock set " + time.strftime("%Y-%m-%d %H:%M", time.gmtime(time.time() + 7200)), r"out: [^\n]*clock: set to")
        # HTTPS: the certificate has to be right, and the name.
        q.run("net dns server 10.0.2.2:5353", r"out: ")
        n = setting(f"https://aurora-test.invalid:{liar.port}/list"); require(r"\[warn\] updates: [^\n]*certificate", n, 60)
        n = setting(f"https://10.0.2.2:{secure.port}/list"); require(r"\[warn\] updates: [^\n]*its certificate is for another name", n, 60)
        # One that the server of another name made with its own key.
        n = setting(f"https://bank.invalid:{forged.port}/list"); require(r"\[warn\] updates: [^\n]*somebody who is no certificate authority", n, 60)
        if paths(liar) or paths(secure) or paths(forged): failures.append("updates: something was asked for without a good certificate")
        # A certificate for an address, from a P-384 authority under an RSA one.
        n = setting(f"https://10.0.2.2:{web.port}/list"); require(rf"\[ ok \] updates: list \d+ from https://10\.0\.2\.2:{web.port}/list, ", n, 60)
        # Another server has a count of its own; a list signed by a key the build key vouches for; a revocation list.
        tool("aurora-dev", "keygen", made + "/lists"); os.rename(made + "/lists/developer.key", made + "/lists/signing.key") if os.path.exists(made + "/lists/developer.key") else None
        tool("aurora-index", "certify", "target/keys", made + "/lists/developer.pub", time.strftime("%Y-%m-%d", time.gmtime(time.time() + 90 * 86400)), made + "/lists/cert")
        tool("aurora-revoke", "target/keys", folder + "/revoked", "1", "package:brush:1.0.0")
        os.remove(folder + "/list"); print(tool("aurora-index", "target/keys", folder, "--with", made + "/lists", made + "/lists/cert").strip())
        n = setting(f"https://aurora-test.invalid:{secure.port}/list")
        require(rf"\[ ok \] updates: list 1 from https://aurora-test\.invalid:{secure.port}/list, ", n, 60)
        require(r"\[ ok \] updates: revocation list generation 1 installed", n, 60)
        q.run("trust revocations", r"out: [^\n]*package  brush up to 1\.0\.0")
        # The daemon ends and starts again; the server was asked today and is not asked anew.
        secure.asked.clear(); n = q.mark(); q.run("services restart updaterd", r"out: ")
        require(r"\[ ok \] updates: updaterd \(pid \d+, uid 911", n, 60); time.sleep(5)
        q.run("pkg check", r"out: [^\n]*the server is asked"); time.sleep(3)
        n = q.mark(); q.run("open Software", r"frame:"); time.sleep(1.5); q.shot("updates-software")
        # Installed says when the server was asked; Check now asks it again.
        n = q.mark(); q.click(330 + 170, 90 + 62); time.sleep(5); q.click(330 + 70, 90 + 490)
        require(r"software: the update server is asked", n, 10); require(r"\[ ok \] updates: list 1 from https", n, 30)
        time.sleep(1.5); q.shot("updates-installed")
        # What is newer installs itself once an administrator says so and nobody is at the machine, but not what runs. A
        # version somebody goes back from stays away; what is not installed here stays where it is.
        q.click(330 + 200, 90 + 490); n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n)
        q.run("config", r"out:   auto-update\s+programs"); q.run("pkg check", r"out:   install  programs by themselves, while nobody uses them")
        n = q.mark(); q.type("run paint"); paint = require(r"started paint as pid (\d+)", n, 20).group(1); require(r"wm: open app window", n)
        n = q.mark(); q.click(100, 700)
        for name, elf, more in (("ruler", "hello", {}), ("chisel", "hello", {}), ("paint", "edit", {"requires": "colours"})): package(name, "1.1.0", elf, **more)
        tool("aurora-index", "target/keys", folder, "--with", made + "/lists", made + "/lists/cert")
        n = q.mark(); q.click(100, 300); check(r"\[ ok \] updates: list 2 from https")
        require(r"\[ ok \] updates: ruler 1\.0\.0 -> 1\.1\.0 by itself", n, 90); require(r"\[info\] updates: paint runs now; it is renewed when it does not", n, 60)
        require(r"toast: Updated: Ruler 1\.1\.0", n, 30); q.shot("updates-by-itself")
        n = q.mark(); q.run(f"end {paint}", r"out: "); require(r"\[ ok \] updates: paint 1\.0\.0 -> 1\.1\.0 by itself", n, 60)
        q.run("pkg history 5", r"out: [^\n]*by itself +update +ruler 1\.1\.0 +ok")
        q.run("pkg list", r"out:   chisel +1\.1\.0 +app +[^\n]*\[on the server")
        n = q.mark(); q.run("pkg rollback ruler", r"out: [^\n]*1\.0\.0"); check(r"\[ ok \] updates: list 2 from https"); time.sleep(8)
        q.run("pkg list", r"out:   ruler +1\.1\.0 +app +[^\n]*installed 1\.0\.0 for you, update available")
        if re.search(r"ruler 1\.0\.0 -> 1\.1\.0", log()[n:]): failures.append("updates: a version somebody went back from came again by itself")
        # A restart keeps the setting, the list and what was fetched; the server hears nothing until tomorrow.
        q.click(100, 300)
        secure.asked.clear(); n = q.mark(); q.type("restart"); require(r"\[ ok \] restart requested", n, 60)
        n = q.mark(); require(r"frame: [^\n]*locked=true", n, 240)
        q.home(); signin(q); n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        time.sleep(10)
        if secure.asked: failures.append(f"updates: asked again after a restart: {paths(secure)}")
        q.run("pkg list", r"out:   chisel +1\.1\.0 +app +[^\n]*\[on the server")
    finally:
        q.quit()
        for s in (server, secure, liar): s.close()


def system_update_smoke():
    """A new version of the system itself from the server: into the slot that is not in use, started once on trial, kept when
    it ran well and not when it did not. With Secure Boot (the public test keys of OVMF), the boot selector and a TPM."""
    sys.path.insert(0, "scripts"); import updateserver, abtpm
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"system update did not reach {pat!r}\nselector:\n" + selector())
        return m
    folder, made = "target/system-www", "target/system-made"
    for d in (folder, made): shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
    run = lambda *a, **k: subprocess.run(a, check=True, capture_output=True, text=True, **k).stdout
    tool = lambda name, *a: run("cargo", "run", "-q", "--release", "-p", "aurora-sign", "--bin", name, "--", *a)
    cert, key, seed, pub = "/usr/share/ovmf/PkKek-1-snakeoil.pem", made + "/uefi.key", made + "/update.seed", made + "/update.pub"
    run("openssl", "pkey", "-in", cert.replace(".pem", ".key"), "-passin", "pass:snakeoil", "-out", key)
    os.close(os.open(seed, os.O_CREAT | os.O_WRONLY, 0o600)); open(seed, "wb").write(bytes(32))
    tool("aurora-update", "pub", seed, pub)
    sbsign = lambda src, dst: run("sbsign", "--key", key, "--cert", cert, "--output", dst, src)
    kernel = open("target/esp-test-serial/EFI/BOOT/BOOTX64.EFI", "rb").read()
    def system(version, generation, to=folder):
        """The kernel of this tree as another version: its name says so."""
        old = b'AuroraOS 0.9.0 "'
        if old not in kernel: raise RuntimeError("the kernel does not say its version as this test expects")
        name = f"{to}/auroraos-{version}"
        open(made + "/plain.efi", "wb").write(kernel.replace(old, f'AuroraOS {version} "'.encode()))
        sbsign(made + "/plain.efi", name + ".efi"); tool("aurora-update", "sign", seed, str(generation), name + ".efi", name + ".man")
        return name
    env = dict(os.environ, AURORA_UPDATE_PUB_HEX=open(pub, "rb").read().hex(), AURORA_AB_QEMU_LOG="1")
    run("cargo", "build", "--locked", "-p", "aurora-boot-selector", "--release", "--target", "kernel/x86_64-aurora-uefi.json",
        "-Zbuild-std=core,alloc", "-Zbuild-std-features=compiler-builtins-mem", "-Zjson-target-spec", env=env)
    sbsign("target/x86_64-aurora-uefi/release/aurora-boot-selector.efi", made + "/selector.efi")
    media, disk, nv, debug = "target/system-update.img", "target/system-update-root.img", made + "/vars.fd", "target/system-selector.log"
    if os.path.exists(media): os.remove(media)
    first = system("0.9.0", 1, made)
    run("bash", "scripts/make-ab-media.sh", "target/aurora-install-test-serial.img", media, made + "/selector.efi", pub, first + ".efi", first + ".man")
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    shutil.copy("/usr/share/OVMF/OVMF_VARS_4M.snakeoil.fd", nv)
    os.makedirs(made + "/tpm")
    if abtpm.counter(made + "/tpm", made, 1, make=True) != 1: raise RuntimeError("the TPM's counter does not start at 1")
    server = updateserver.Server(folder); at = f"10.0.2.2:{server.port}"
    selector = lambda: open(debug, errors="replace").read() if os.path.exists(debug) else ""
    seen = [0]
    def chose(want, t=120):
        """Waits for what the boot selector says, after what it said before."""
        end = time.time() + t
        while time.time() < end:
            i = selector().find(want, seen[0])
            if i >= 0: seen[0] = i + len(want); return
            time.sleep(0.3)
        raise RuntimeError(f"the boot selector did not say {want!r}:\n{selector()[seen[0]:]}")
    def start(tag):
        if os.path.exists(debug): os.remove(debug)
        seen[0] = 0
        return Qemu(tag, args=("-global", "driver=cfi.pflash01,property=secure,value=on", "-debugcon", "file:" + debug, "-global", "isa-debugcon.iobase=0x402", *abtpm.qemu(made)),
                    BOOT="media", BOOTIMG=media, DISK=disk, QEMU_MACHINE="q35,smm=on", OVMF_CODE="/usr/share/OVMF/OVMF_CODE_4M.snakeoil.fd", OVMF_VARS=nv)
    def ready(q, n, slot, note=None):
        """The system is up: from which slot, what it tells people of it, and an administrator at the Terminal."""
        require(rf"\[ ok \] update: started by the boot selector from slot {slot}", n, 240)
        require(r"frame: [^\n]*locked=true", n, 240)
        if note: require(r"\[info\] updates: " + note, n, 60)
        # It is shown once somebody has signed in.
        q.home(); m = q.mark(); signin(q)
        if note: require(r"toast: " + note, m, 20)
        m = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", m)
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
    def restart(q):
        n = q.mark(); q.type("restart"); require(r"\[ ok \] restart requested", n, 60); return n
    def check(said, t=120):
        time.sleep(6); n = q.mark(); q.run("pkg check", r"out: [^\n]*the server is asked"); return require(said, n, t)
    def well(n): require(r"update: trial boot healthy", n, 180); require(r"health proof written to /media/", n, 60)
    index = lambda: tool("aurora-index", "target/keys", folder)
    asked = lambda: [(p, h.get("Range")) for p, h in server.asked if p.endswith(".efi")]
    try:
        with abtpm.emulator(made + "/tpm", made):
            q = start("system-update")
            try:
                chose("booting confirmed A generation 1"); ready(q, 0, "A")
                q.run("pkg check", r"out: [^\n]*AuroraOS 0\.9\.0 +The system itself\.")
                q.run("pkg update system", r"out: [^\n]*there is no newer system here")
                # Two generations on. What was altered on the way is not kept; a transfer that breaks goes on where it was.
                system("0.9.1", 3); said = index()
                if "1 system(s)" not in said: failures.append("system update: the list was made as " + said)
                server.mode = "bent"; n = q.mark()
                q.run(f"config set update-server http://{at}/list", r"out: [^\n]*asked configd to set update-server")
                require(r"\[warn\] updates: AuroraOS 0\.9\.1: the file there is not the one the list names", n, 120)
                q.run("pkg update system", r"out: [^\n]*there is no newer system here")
                server.mode = "cut"; server.asked.clear(); n = q.mark()
                q.run("pkg list", r"out: [^\n]*system +0\.9\.0 ")
                check(r"\[ ok \] updates: AuroraOS 0\.9\.1 \(generation 3\) is here, in slot B"); require(r"\[ ok \] updates: 1 can be installed", n, 20)
                half = os.path.getsize(folder + "/auroraos-0.9.1.efi") // 2
                if asked() != [("/auroraos-0.9.1.efi", None), ("/auroraos-0.9.1.efi", f"bytes={half}-")]: failures.append(f"system update: asked for {asked()}")
                server.mode = "good"
                # In Software: Update, then Restart or Keep.
                def sheet():
                    q.click(330 + 60, 90 + 62); time.sleep(1); q.click(330 + 170, 90 + 62); time.sleep(1.5); q.click(330 + 250, 90 + 117)
                    m = q.mark(); time.sleep(1.5); return m
                n = q.mark(); q.run("open Software", r"frame:"); time.sleep(1.5)
                sheet(); require(r"software: details system", n, 10); q.shot("system-update-ready")
                n = q.mark(); q.click(894, 576); require(r"software: AuroraOS 0\.9\.1 starts at the next restart, on trial first", n, 30); time.sleep(1); q.shot("system-update-list")
                sheet(); q.shot("system-update-waits")
                n = q.mark(); q.click(536, 576); require(r"software: AuroraOS 0\.9\.0 stays", n, 30)
                n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n)
                q.run("pkg update system", r"out: [^\n]*AuroraOS 0\.9\.1 starts at the next restart, on trial first: if it does not run well, the computer goes back to 0\.9\.0")
                q.run("pkg list", r"out: [^\n]*system +0\.9\.1 ")
                n = q.mark(); q.run("open Software", r"frame:"); time.sleep(1); sheet()
                n = q.mark(); q.click(894, 576)
                chose("trial B generation 3"); ready(q, n, "B", r"AuroraOS 0\.9\.1 runs for the first time"); q.shot("system-update-trial")
                q.run("pkg check", r"out: [^\n]*AuroraOS 0\.9\.1 +This version is on trial")
                well(n); n = restart(q)
                chose("trial B generation 3 proved healthy; confirming"); chose("confirmed B generation 3"); ready(q, n, "B")
                q.run("pkg check", r"out: [^\n]*AuroraOS 0\.9\.1 +The system itself\.")
                # The next one is cut off in the middle of its trial.
                system("0.9.2", 4); index(); check(r"\[ ok \] updates: AuroraOS 0\.9\.2 \(generation 4\) is here, in slot A")
                q.run("pkg update", r"out: [^\n]*AuroraOS 0\.9\.2 starts at the next restart"); n = restart(q)
                chose("trial A generation 4"); require(r"started by the boot selector from slot A", n, 240); require(r"First frame presented", n, 240)
                if re.search(r"health proof written", log()[n:]): raise RuntimeError("system update: the trial proved itself before it could be cut off")
            finally:
                q.quit(); shutil.copy("target/OVMF_VARS.fd", nv)
        with abtpm.emulator(made + "/tpm", made):
            q = start("system-update-2")
            try:
                chose("booting confirmed B generation 3"); ready(q, 0, "B", r"AuroraOS was not renewed: Version 0\.9\.2 did not run well, so 0\.9\.1 was kept"); q.shot("system-update-kept")
                # It is not fetched again. A later one is, also with a generation left out.
                server.asked.clear(); check(r"\[ ok \] updates: list \d+ from [^\n]*, 0 packages, 2 systems"); time.sleep(5)
                q.run("pkg check", r"out: [^\n]*Version 0\.9\.2 did not run well here, so 0\.9\.1 was kept")
                if asked(): failures.append(f"system update: a version that did not run well is fetched again: {asked()}")
                # It is put in place by itself, since an administrator wants that; when it starts is up to people.
                q.run("config set auto-update all", r"out: [^\n]*asked configd")
                system("0.9.3", 6); index(); n = q.mark(); check(r"\[ ok \] updates: AuroraOS 0\.9\.3 \(generation 6\) is here, in slot A")
                require(r"toast: Installed: AuroraOS 0\.9\.3 starts at the next restart, on trial first", n, 90); q.shot("system-update-by-itself")
                n = restart(q)
                chose("trial A generation 6"); ready(q, n, "A", r"AuroraOS 0\.9\.3 runs for the first time"); well(n); n = restart(q)
                chose("confirmed A generation 6"); ready(q, n, "A"); q.run("pkg check", r"out: [^\n]*AuroraOS 0\.9\.3 +The system itself\.")
                q.run("audit 20", r"out: [^\n]*system 0\.9\.3 \(generation 6\) installed in slot A")
            finally: q.quit()
    finally: server.close()


def loudness(pcm):
    """What a constant tone sounds like in the recording: [how loud, how long in s], one after the other."""
    part, out = 2400 * 2, []    # 50 ms, two channels
    for at in range(0, len(pcm) - part, part):
        top = max(pcm[at:at + part:2])
        if out and abs(top - out[-1][0]) <= max(60, out[-1][0] * 0.02): out[-1][1] += 0.05
        else: out.append([top, 0.05])
    return [(round(a), round(s, 2)) for a, s in out if s >= 0.4]


def volume_smoke():
    """How loud it is: by command, by the keyboard's keys, on the bar and on the sign-in screen, kept for each person and over a
    restart; and what the sound card played at each. Also the battery on the bar."""
    def require(pat, after=0, t=30):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"volume workflow did not reach {pat!r}")
        return m
    disk, img, wav, tone = "target/volume-root.img", "target/volume-tone.img", "target/volume-out.wav", "target/volume-tone.wav"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    for f in (img, wav):
        if os.path.exists(f): os.remove(f)
    r = sh(f"ffmpeg -v error -y -f lavfi -i \"aevalsrc='0.5*sin(2*PI*400*t)|0.5*sin(2*PI*400*t)':s=48000:d=300\" -c:a pcm_s16le {tone} && truncate -s 80M {img} && mkfs.fat -F 32 -n TONE {img} && mcopy -i {img} {tone} ::/tone.wav")
    if r.returncode: raise RuntimeError("cannot make the tone: " + r.stderr)
    q = Qemu("volume", args=["-drive", f"if=ide,index=3,format=raw,file={img}"], DISK=disk,
             AUDIODEV=f"wav,id=snd0,path={wav},out.frequency=48000,out.channels=2,out.format=s16", HDA_OPTS=hda_untimed(),
             USBSET="ps2")    # QEMU's USB keyboard has no play key; the usb suite has volume keys on USB
    heard = []    # percent, or 0: in this order
    def stays(percent): heard.append(percent); time.sleep(1.6)
    def key(name, *say, times=1):
        n = q.mark()
        for _ in range(times): q.mon("sendkey " + name, 0.15)
        for pat in say: require(pat, n)
    def play():
        n = q.mark(); q.run("open /media/tone/tone.wav"); require(r"player: open /media/tone/tone\.wav ", n, 60); time.sleep(0.5)
        n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n)
    def switch(steps, pin, who):
        n = q.mark(); q.mon("sendkey meta_l-l", 0.4); require(r"lock: screen locked", n)
        for k in steps: q.mon("sendkey " + k, 0.3)
        n = q.mark(); q.type(pin); require(r"lock: signed in as " + who, n, 90); require(r"frame: [^\n]*locked=false", n)
        return n
    try:
        require(r"volume: 7[45] steps at node \d+", 0, 240); require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("volume", r"out: [^\n]*volume: 100%")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        q.run("grant tone everyone", r"out: ")
        # The battery comes, is charged, and shows; what stands left of it moves.
        n = q.mark(); q.run("power inject battery 0 41", r"out: [^\n]*injected Battery"); require(r"bar: battery 41%\n", n)
        n = q.mark(); q.run("power inject battery 0 42 charging", r"out: [^\n]*injected Battery"); require(r"bar: battery 42%, charging", n); q.shot("bar-battery")
        q.run("become alice " + ALICE_PIN, r"alice"); time.sleep(1.5)
        play(); stays(100)
        # By command, then by key: held down it goes on, off it is silent, and louder is heard again.
        n = q.mark(); q.run("volume 60", r"out: [^\n]*volume: 60%"); require(r"volume: 60\n", n); stays(60)
        key("volumedown", r"volume: 20\n", times=8); q.shot("volume-note"); stays(20)
        key("audiomute", r"volume: 20 muted"); stays(0)
        key("volumeup", r"volume: 25\n"); key("volumedown", r"volume: 20\n"); stays(20)
        n = q.mark(); q.mon("sendkey volumeup 1500", 2.2); m = re.findall(r"volume: (\d+)\n", log()[n:])
        if len(m) < 4: failures.append(f"volume: a key held for 1.5 s gave {len(m)} steps")
        # On the bar: the speaker opens a panel, whose slider is dragged to the end; its button is off and on.
        bar = 1211 - 36
        n = q.mark(); q.click(bar, 16); require(r"volume panel: open", n); time.sleep(0.3); q.shot("volume-panel")
        n = q.mark(); q.drag(1100, 100, 1275, 104); require(r"volume: 100\n", n); stays(100)
        n = q.mark(); q.click(1022, 100); require(r"volume: 100 muted", n); stays(0)
        n = q.mark(); q.click(1022, 100); require(r"volume: 100\n", n)
        q.mon("sendkey pgdn", 0.3); q.mon("sendkey pgdn", 0.3); require(r"volume: 60\n", n); stays(60)
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"volume panel: closed", n)
        # The play key works though the Terminal has the keyboard.
        key("audioplay", r"player: toggle"); time.sleep(1); key("audioplay", r"player: toggle"); time.sleep(1)
        n = q.mark(); q.run("read ~/.aura-prefs", r"out: volume 60")
        # Another person has their own; one who chose on the sign-in screen has that.
        n = switch(["right"], "2222", "bob"); require(r"volume: 100\n", n)
        key("volumedown", r"volume: 95\n"); time.sleep(1.5)
        n = q.mark(); q.mon("sendkey meta_l-l", 0.4); require(r"lock: screen locked", n); time.sleep(0.5)
        key("audiomute", r"volume: 95 muted"); q.shot("volume-locked")
        n = q.mark(); q.type("2222"); require(r"lock: signed in as bob", n, 90); require(r"frame: [^\n]*locked=false", n); time.sleep(1.5)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal|frame:", n)
        q.run("volume", r"out: [^\n]*volume: 95%, muted"); q.run("read ~/.aura-prefs", r"out: volume 95 muted")
        n = switch(["left"], ALICE_PIN, "alice"); require(r"volume: 60\n", n)
        # And after a restart, when the sound card starts anew.
        q.click(300, 300); n = q.mark(); q.type("restart"); require(r"\[ ok \] restart requested", n, 60)
        n = q.mark(); require(r"volume: 7[45] steps at node \d+", n, 240); require(r"frame: [^\n]*locked=true", n, 240)
        q.home(); n = q.mark(); signin(q); require(r"volume: 60\n", n); n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("volume", r"out: [^\n]*volume: 60%")
        play(); stays(60)
        n = q.mark(); q.run("volume 101", r"out: [^\n]*usage: volume"); q.run("volume 0", r"out: [^\n]*volume: 0%"); stays(0)
        if "[fail]" in re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", log()): failures.append("[fail] in the serial log")
    finally: q.quit()
    # What QEMU's codec makes of a step: that part of 74, of what comes in.
    level = lambda p: 0 if p == 0 else 0.5 * 32767 * ((74 - round((100 - p) * 0.5)) * 255 // 74) / 255
    _, pcm = wav_samples(wav, 2, allow_open_size=True)
    got = loudness(pcm); print("  volume: heard", got)
    at = 0
    for i, p in enumerate(heard):
        while at < len(got) and abs(got[at][0] - level(p)) > max(80, level(p) * 0.03): at += 1
        if at == len(got): failures.append(f"volume: step {i + 1}, {p}% (about {level(p):.0f}), was not heard in its place: {heard}"); break
        at += 1


def clock_smoke():
    """The clock: the machine starts with a wrong one, an administrator sets it by hand, then a server on the network does
    (scripts/ntpserver.py), and servers that are wrong do not. The clock chip and the files follow."""
    import calendar, json
    sys.path.insert(0, "scripts"); import ntpserver
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"clock workflow did not reach {pat!r}")
        return m
    disk = "target/clock-root.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    server = ntpserver.Server()
    at = f"10.0.2.2:{server.port}"
    q = Qemu("clock", DISK=disk, RTC="2026-03-01T10:00:00")
    def shown():
        """The clock in the shell, in seconds since 1970, less the host's. The settings' zone is UTC+2."""
        n = q.mark(); q.type("clock")
        m = require(r"out:   now      (\d+)-(\d+)-(\d+) (\d+):(\d+):(\d+) \(UTC\+2\)", n, 20)
        return calendar.timegm(tuple(map(int, m.groups()))) - 7200 - time.time()
    def chip():
        m = re.search(r"\{[^}]*tm_year[^}]*\}", q.mon("qom-get /machine rtc-time", 0.5))
        t = json.loads(m.group(0))
        return calendar.timegm((t["tm_year"] + 1900, t["tm_mon"] + 1, t["tm_mday"], t["tm_hour"], t["tm_min"], t["tm_sec"]))
    def right(what):
        off, c = shown(), chip()
        if abs(off) > 3: failures.append(f"clock: {what}: the clock is {off:.1f} s off")
        if abs(c - time.time()) > 3: failures.append(f"clock: {what}: the chip is {c - time.time():.1f} s off")
    try:
        require(r"\[ ok \] clock: timed \(pid \d+, uid 910, console/memory/messages/network only\) started by initd", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.run("clock", r"out:   now      2026-03-01 12:\d\d:\d\d \(UTC\+2\)")
        for pat in [r"out:   set      by the computer's own clock", r"out:   network  does not set the clock"]: require(pat, n, 5)
        q.run("clock set 2028-02-29 23:59:30", r"out: [^\n]*setting it needs an admin")
        q.run("clock sync", r"out: [^\n]*setting it needs an admin")
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5)
        # By hand, to a leap day: the clock, the chip (which keeps UTC), files and the audit log.
        q.run("clock set 2001-01-01 00:00", r"out: [^\n]*the clock goes from 2026 to 2099")
        n = q.mark(); q.run("clock set 2028-02-29 23:58:30", r"out: [^\n]*clock: set to 2028-02-29 23:58:30")
        require(r"\[ ok \] clock: set 730 days forward by admin, to within 1 s", n, 20)
        late = chip() - calendar.timegm((2028, 2, 29, 21, 58, 30))
        if not 0 <= late <= 20: failures.append(f"clock: the chip is {late} s from 2028-02-29 21:58:30 UTC")
        q.run("time", r"out: 2028-02-29 23:5\d|out: 2028-03-01 00:0\d")
        q.run("put ~/dated.txt then", r"out: wrote"); q.run("info ~/dated.txt", r"out: [^\n]*2028-0[23]-")
        q.run("audit 5", r"out: [^\n]*admin +clock set 730 days forward by admin")
        # The same from Settings > Region: a part is clicked, the rest is typed, and Enter sets it.
        n = q.mark(); q.run("open Settings"); require(r"wm: open Settings", n); time.sleep(0.5)
        n = q.mark(); q.click(*settings_tab("Region")); require(r"settings: page Region", n, 10); time.sleep(0.5)
        n = q.mark(); q.click(*settings_at(45, 508)); q.type("2029-7-4 9:15", enter=False); time.sleep(0.5); q.shot("settings-clock-hand"); q.mon("sendkey ret")
        require(r"region: clock: asked", n, 10); require(r"\[ ok \] clock: set 49\d days forward by admin, to within 1 s", n, 20)
        late = chip() - calendar.timegm((2029, 7, 4, 7, 15, 0))
        if not 0 <= late <= 20: failures.append(f"clock: the chip is {late} s from 2029-07-04 07:15 UTC")
        time.sleep(0.6); q.shot("settings-clock-hand-done")
        n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n); q.run("time", r"out: 2029-07-04 09:1\d"); q.run("shut settings")
        # Nobody was asked for the time so far. Now the server is.
        if server.asked: failures.append("clock: a server was asked before anybody allowed it")
        q.run(f"config set time-server {at}", r"out: [^\n]*asked configd to set time-server"); require(r"config: time-server " + re.escape(at), n, 20)
        n = q.mark(); q.run("config set network-time on", r"out: [^\n]*asked configd to set network-time to on")
        m = require(r"\[ ok \] clock: set \d+ days back by " + re.escape(at) + r", to within (\d+) ms", n, 30)
        print("  " + m.group(0))
        right("set by the network")
        if len(server.asked) != 2: failures.append(f"clock: {len(server.asked)} questions for one round, not 2")
        nonces = {p[40:] for _, p in server.asked}
        for _, p in server.asked:
            if len(p) != 48 or p[0] != 0x23 or any(p[1:40]): failures.append(f"clock: a question tells more than it must: {p.hex()}")
        if len(nonces) != len(server.asked): failures.append("clock: two questions are the same")
        n = q.mark(); q.run("clock", r"out:   set      by " + re.escape(at) + r", [^\n]* ago, to within \d+ ms")
        require(r"out:   network  " + re.escape(at) + r", asked again in [5-7]\d min", n, 5)   # an hour, give or take an eighth
        q.run("clock set 2028-02-29 23:59:30", r"out: [^\n]*the network sets the clock; `config set network-time off` comes first")
        q.run("audit 5", r"out: [^\n]*time +clock set \d+ days back by " + re.escape(at))
        # Asked for by hand it goes out again, though not at once after the last round.
        time.sleep(15); n = q.mark(); before = len(server.asked); q.run("clock sync", r"out: [^\n]*the server is asked")
        end = time.time() + 20
        while len(server.asked) < before + 2 and time.time() < end: time.sleep(0.2)
        if len(server.asked) != before + 2: failures.append("clock: `clock sync` did not ask the server")
        # Servers that are wrong: what is wrong is said once, and the clock stays.
        for mode, said in [("silent", "it does not answer"), ("forged", "it does not answer"), ("busy", "it wants to be asked less often"), ("unset", "it does not know the time"), ("torn", "its answers do not agree")]:
            q.run("config set network-time off", r"config: network-time off"); time.sleep(0.5)
            server.mode = mode; before = len(server.asked)
            n = q.mark(); q.run("config set network-time on", r"config: network-time on")
            require(r"\[warn\] clock: " + re.escape(at) + ": " + said + "; the clock stays as it is", n, 40)
            q.run("clock", r"out:   network  " + re.escape(at) + ": " + said + "; asked again in ")
            if mode == "busy" and len(server.asked) != before + 1: failures.append(f"clock: a server that wants fewer questions was asked {len(server.asked) - before} times")
        q.run("config set network-time off", r"config: network-time off"); time.sleep(0.5)
        server.mode = "old"; n = q.mark(); q.run("config set network-time on", r"config: network-time on")
        require(r"\[warn\] clock: " + re.escape(at) + r" says it is 1999-\d\d-\d\d, which it cannot be; the clock stays as it is", n, 40)
        right("after the wrong servers")
        # Settings > Region shows it. Then the machine starts again: the setting is kept, and the chip was right.
        server.mode = "good"
        q.run("config set network-time off", r"config: network-time off"); time.sleep(0.5)
        n = q.mark(); q.run("config set network-time on", r"config: network-time on"); time.sleep(6)
        q.run("open Settings", r"frame:"); time.sleep(1)
        q.click(*settings_tab("Region")); time.sleep(1.5); q.shot("settings-clock")
        n = q.mark(); q.click(100, 300); require(r"wm: focus Terminal", n)
        n = q.mark(); q.type("restart"); require(r"\[ ok \] restart requested", n, 60)
        n = q.mark(); require(r"frame: [^\n]*locked=true", n, 240)
        m = require(r"\[ ok \] clock: set ([^\n]*) (?:forward|back) by " + re.escape(at) + r", to within \d+ ms", n, 60)
        if not re.fullmatch(r"\d+ ms|a moment|[123] s", m.group(1)): failures.append("clock: after a restart the clock was off by " + m.group(1))
        q.home(); signin(q); n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        right("after a restart")
    finally:
        q.quit(); server.close()


def print_smoke():
    """Network printing: printd (IPP over HTTP, the printproto crate) against a printer written apart from it
    (scripts/ippprinter.py), over QEMU user networking (the host is 10.0.2.2)."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"print workflow did not reach {pat!r}")
        return m
    import shutil
    jobs = "target/ipp-jobs"
    shutil.rmtree(jobs, ignore_errors=True)
    plog = open("target/ippprinter.log", "w")
    printer = subprocess.Popen([sys.executable, "-I", "scripts/ippprinter.py", "47631", jobs, "900"], stdout=plog, stderr=subprocess.STDOUT, text=True)
    mlog = open("target/mdnsprinters.log", "w")
    announcer = subprocess.Popen([sys.executable, "-I", "scripts/mdnsprinters.py", "47631", "47632", "900"], stdout=mlog, stderr=subprocess.STDOUT, text=True)
    def tls_printer(cert, *old):
        """An ipps:// printer on port 47632 with that certificate (scripts/testdata/tls); "old": one that knows no TLS newer than 1.2."""
        d = "scripts/testdata/tls/"
        log = open("target/ippsprinter.log", "a")
        p = subprocess.Popen([sys.executable, "-I", "scripts/ippprinter.py", "47632", jobs + "-tls", "900", d + cert + ".pem", d + cert + ".key", *old], stdout=log, stderr=subprocess.STDOUT, text=True)
        log.close()
        return p
    open("target/ippsprinter.log", "w").close()
    shutil.rmtree(jobs + "-tls", ignore_errors=True)
    secure = tls_printer("untrusted")
    def printer_said(pat, t=30, by="ippprinter"):
        end = time.time() + t
        while time.time() < end:
            m = re.search(pat, open(f"target/{by}.log").read())
            if m: return m
            time.sleep(0.5)
        return None
    disk = "target/print-root.img"
    with open(disk, "wb") as image:
        image.truncate(64 * 1024 * 1024)
    # A text of six pages on the data disk.
    nvme = "target/print-nvme.img"
    make_nvme_fixture(nvme)
    with open("target/print-long.txt", "w") as f: f.write("".join(f"Line {k} of a long text, which has {'a few more words ' * (k % 7)}in it.\n" for k in range(1, 301)))
    # A picture, red on the left and blue on the right, and one that ends in the middle.
    import struct, zlib
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    def halves(w, h, packed):
        return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress((b"\0" + b"\xff\0\0" * (w // 2) + b"\0\0\xff" * (w // 2)) * h, packed)) + part(b"IEND", b"")
    png = halves(640, 400, 6)
    for name, body in (("halves.png", png), ("torn.png", png[:len(png) * 2 // 3]), ("large.png", halves(2400, 1500, 0))):
        with open("target/print-" + name, "wb") as f: f.write(body)
    # And PDF documents (scripts/testpdf.py says what is on their pages).
    sys.path.insert(0, "scripts"); import testpdf
    papers = {**testpdf.files(), "scan.pdf": testpdf.document(ballast=9_000_000)}
    for name, body in papers.items():
        with open("target/print-" + name, "wb") as f: f.write(body)
    for name in ("long.txt", "halves.png", "torn.png", "large.png", *papers):
        subprocess.run(["mcopy", "-i", nvme + "@@1M", "target/print-" + name, "::/" + name], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    q = Qemu("print", DISK=disk, NVME=nvme)
    P = "ipp://10.0.2.2:47631"
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        require(r"\[ ok \] print: printd \(pid \d+, uid 909, console/memory/messages/network only\) started by initd", 0, 60)
        q.run("print printers", r"out:   none yet; `print <file>` uses the parallel port")
        # Only an admin changes the printer list.
        q.run(f"print add office {P}/ipp/print", r"out: [^\n]*only an admin adds printers")
        q.run("become admin 0000", r"admin"); time.sleep(1)
        n = q.mark(); q.run(f"print add office {P}/ipp/print", rf"out: [^\n]*printer 'office' added: {re.escape(P)}/ipp/print \(the default\)")
        require(rf"\[ ok \] print: {re.escape(P)}/ipp/print is Aurora Test Printer, idle, accepting jobs, takes text/plain, application/pdf, application/octet-stream", n, 30)
        if not printer_said(r"ipp: Get-Printer-Attributes /ipp/print uri=ipp://10.0.2.2:47631/ipp/print asked=printer-name,printer-state,"):
            failures.append("print: the printer was not asked for its attributes")
        require(rf"\[ ok \] print: {re.escape(P)}/ipp/print can: copies=99 sides=one-sided grey pages papers=iso_a4_210x297mm,na_letter_8.5x11in", n, 10)
        q.run(f"print add busy {P}/ipp/busy", r"out: [^\n]*printer 'busy' added")
        q.run(f"print add picky {P}/ipp/picky", r"out: [^\n]*printer 'picky' added")
        n = q.mark(); q.run("print add nobody ipp://10.0.2.2:47639/ipp/print", r"out: [^\n]*printer 'nobody' added")
        require(r"\[warn\] print: ipp://10.0.2.2:47639/ipp/print did not answer the check", n, 40)
        q.run("print add bad http://10.0.2.2/", r"out: [^\n]*not a printer address")
        n = q.mark(); q.run("print printers", r"out:   office\s+ipp://10.0.2.2:47631/ipp/print\s+\(default\)")
        require(r"out:   nobody\s+ipp://10.0.2.2:47639/ipp/print", n, 5)
        # A page to the default printer: the printer gets the same bytes, with its name, user and format.
        text = "Printed through printd over IPP"
        q.run(f"put ~/page.txt {text}", r"out: [^\n]*wrote")
        n = q.mark(); q.run("print ~/page.txt", r"out: [^\n]*job \d+ for 'office' \(\d+ bytes, text/plain\)")
        m = require(rf"\[ ok \] print: job (\d+) \((\d+) bytes\) sent to {re.escape(P)}/ipp/print: printer job (\d+), pending", n, 30)
        pj = printer_said(r"ipp: Print-Job /ipp/print uri=ipp://10.0.2.2:47631/ipp/print user=admin job-name=page.txt format=text/plain version=1.1: job (\d+), (\d+) bytes")
        if not pj: failures.append("print: the printer did not log the job with its name, user and format")
        else:
            body = open(f"{jobs}/job-{pj.group(1)}.bin", "rb").read()
            if body.rstrip(b"\n") != text.encode(): failures.append(f"print: the printer got {body[:60]!r}, not the page")
            if pj.group(1) != m.group(3): failures.append("print: the printer's job number was not reported")
        # What is chosen for a job goes with it; what the printer cannot do is refused here, or left out by the printer, which says so.
        n = q.mark(); q.run("print ~/page.txt copies 2 pages 1-3,5 two-sided grey paper letter", r"out: [^\n]*job \d+ for 'office'")
        require(rf"\[ ok \] print: job \d+ \(\d+ bytes, text/plain\) queued for {re.escape(P)}/ipp/print: copies=2 sides=two-sided-long-edge grey paper=na_letter_8.5x11in pages=1-3,5", n, 30)
        if not printer_said(r"chosen copies=2 sides=two-sided-long-edge print-color-mode=monochrome media=na_letter_8.5x11in page-ranges=1-3,5-5\n"):
            failures.append("print: what was chosen did not come to the printer")
        n = q.mark(); q.run("print ~/page.txt two-sided-short", r"out: [^\n]*job \d+ for 'office'")
        require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(P)}/ipp/print: printer job \d+, pending, without: the sides", n, 30)
        q.run("print ~/page.txt on picky copies 2", r"out: [^\n]*'picky' cannot do that: it prints one copy at a time")
        q.run("print ~/page.txt paper a3", r"out: [^\n]*'office' cannot do that: it has no A3")
        # A busy printer: printd tries again until it takes the job.
        n = q.mark(); q.run("print ~/page.txt on busy", r"out: [^\n]*job \d+ for 'busy'")
        require(rf"\[warn\] print: job \d+ to {re.escape(P)}/ipp/busy: the printer is busy; trying again in 3 s \(try 2 of 4\)", n, 30)
        require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(P)}/ipp/busy: printer job \d+, pending", n, 60)
        # A format the printer does not take: failed at once, not tried again.
        n = q.mark(); q.run("print ~/page.txt on picky", r"out: [^\n]*job \d+ for 'picky'")
        require(rf"\[fail\] print: job \d+ to {re.escape(P)}/ipp/picky: the printer does not take that document format", n, 30)
        # A printer that never answers: four tries, then failed.
        n = q.mark(); q.run("print ~/page.txt on nobody", r"out: [^\n]*job \d+ for 'nobody'")
        require(r"\[fail\] print: job \d+ to ipp://10.0.2.2:47639/ipp/print: [^\n]*\(after 4 tries\)", n, 120)
        # A job waiting for its next try can be canceled.
        n = q.mark(); q.run("print ~/page.txt on nobody", r"out: [^\n]*job (\d+) for 'nobody'")
        jm = require(r"\[warn\] print: job (\d+) to ipp://10.0.2.2:47639/ipp/print: [^\n]*trying again", n, 40)
        q.run(f"print cancel {jm.group(1)}", r"out: [^\n]*asked the print service to cancel job")
        require(rf"\[ ok \] print: job {jm.group(1)} canceled before it was sent", n, 15)
        n = q.mark(); q.run("print status", r"out: Print service \(printd\)")
        require(r"out:   job \d+  page.txt  admin  -> ipp://10.0.2.2:47631/ipp/print  printed \(printer job \d+, pending\)", n, 5)
        require(r"out:   job \d+  page.txt  admin  -> ipp://10.0.2.2:47631/ipp/picky  failed: the printer does not take that document format", n, 5)
        require(rf"out:   job {jm.group(1)}  page.txt  admin  -> ipp://10.0.2.2:47639/ipp/print  canceled", n, 5)
        require(r"out:   printer ipp://10.0.2.2:47631/ipp/print: Aurora Test Printer, idle", n, 5)
        # A printer that takes no text gets pages that are drawn here, and those that were chosen, as often as was asked.
        def drawn(n, uri, by="ippprinter", timeout=60):
            """The job's printed pages, as the printer read them."""
            m = require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(uri)}: printer job (\d+), pending", n, timeout)
            return re.findall(rf"ipp: job {m.group(1)} page \d+: ([^\n]*)", open(f"target/{by}.log").read())
        n = q.mark(); q.run(f"print add drawn {P}/ipp/pages", r"out: [^\n]*printer 'drawn' added")
        require(rf"\[ ok \] print: {re.escape(P)}/ipp/pages can: copies=1 sides=one-sided papers=iso_a4_210x297mm,na_letter_8.5x11in pdf jpeg raster=300/rotated/both", n, 30)
        n = q.mark(); q.run("print ~/page.txt on drawn", r"out: [^\n]*job \d+ for 'drawn'")
        require(r"\[ ok \] print: job \d+ goes as pages that are drawn here: 1 of 1 on iso_a4_210x297mm, 300 dots per inch", n, 30)
        got = drawn(n, f"{P}/ipp/pages")
        if len(got) != 1 or not re.fullmatch(r"2480x3507 at 300 on iso_a4_210x297mm, 1 line\(s\), first at (1[89]\d|20\d)", got[0]): failures.append(f"print: the page that was drawn is {got}")
        t0 = time.time(); n = q.mark(); q.run("print /media/aurora-data/long.txt on drawn copies 2 pages 2-3,5 two-sided paper letter", r"out: [^\n]*job \d+ for 'drawn'")
        m = require(r"\[ ok \] print: job \d+ goes as pages that are drawn here: 6 of (\d+) on na_letter_8.5x11in", n, 30)
        got = drawn(n, f"{P}/ipp/pages", timeout=120)
        print(f"  print: 7 pages drawn, sent and read in {time.time() - t0:.1f} s")
        if len(got) != 7 or [("turned" in g, " 0 line" in g) for g in got] != [(False, False), (True, False), (False, False), (True, True), (False, False), (True, False), (False, False)] \
                or any(not g.startswith("2550x3300 at 300 on na_letter_8.5x11in, both sides") for g in got): failures.append(f"print: the pages that were chosen are {got}")
        q.run("print ~/page.txt on drawn pages 2", r"out: [^\n]*job \d+ for 'drawn'"); require(r"\[fail\] print: job \d+ to [^\n]*: it has one page only", n, 30)
        # So does a picture of a kind it does not take: in the middle, turned to be larger, in colour if that is wanted.
        for how, want in (("", r"2480x3507 at 300 on iso_a4_210x297mm, 1 line\(s\), first at 420, colours ff0000 0000ff"), (" grey copies 2", r"2480x3507 at 300 on iso_a4_210x297mm, 1 line\(s\), first at 420")):
            n = q.mark(); q.run("print /media/aurora-data/halves.png on drawn" + how, r"out: [^\n]*job \d+ for 'drawn'")
            require(rf"\[ ok \] print: job \d+ goes as pages that are drawn here: {2 if how else 1} of 1 on iso_a4_210x297mm, 300 dots per inch", n, 60)
            got = drawn(n, f"{P}/ipp/pages")
            if len(got) != (2 if how else 1) or not all(re.fullmatch(want, g) for g in got): failures.append(f"print: the picture{how} became {got}")
        n = q.mark(); q.run("print /media/aurora-data/torn.png on drawn", r"out: [^\n]*job \d+ for 'drawn'")
        require(rf"\[fail\] print: job \d+ to {re.escape(P)}/ipp/pages: the file is damaged", n, 60)
        # A PDF document for a printer that cannot read one: each page as it is on the screen, a lying one turned, both sides used.
        n = q.mark(); q.run(f"print add plain {P}/ipp/plain", r"out: [^\n]*printer 'plain' added")
        require(rf"\[ ok \] print: {re.escape(P)}/ipp/plain can: copies=1 sides=one-sided papers=iso_a4_210x297mm,na_letter_8.5x11in raster=300/rotated/both", n, 30)
        t0 = time.time(); n = q.mark(); q.run("print /media/aurora-data/test.pdf on plain pages 1-3 two-sided", r"out: [^\n]*job \d+ for 'plain'")
        require(r"\[ ok \] print: job \d+ goes as pages that are drawn here: 3 of 12 on iso_a4_210x297mm, 300 dots per inch", n, 60)
        got = drawn(n, f"{P}/ipp/plain", timeout=120)
        print(f"  print: 3 pages of a PDF drawn, sent and read in {time.time() - t0:.1f} s")
        page = r"2480x3507 at 300 on iso_a4_210x297mm, both sides"
        want = [page + r", \d+ line\(s\), first at (?:3[89]\d|4[0-3]\d), colours ff0000 ffffff", page + r", turned, 1 line\(s\), first at 175\d, colours 0000ff 008000", page + r", 30 line\(s\), first at (?:3[789]\d|4[0-3]\d), colours ffffff ffffff"]
        if len(got) != 3 or not all(re.fullmatch(w, g) for w, g in zip(want, got)): failures.append(f"print: the pages of the PDF document became {got}")
        for name, why in (("locked", "it is locked with a password"), ("torn", "it is not a PDF document, or it is damaged")):
            n = q.mark(); q.run(f"print /media/aurora-data/{name}.pdf on plain", r"out: [^\n]*job \d+ for 'plain'"); require(rf"\[fail\] print: job \d+ to {re.escape(P)}/ipp/plain: {why}", n, 60)
        # Long ones are read in parts, as they go out or are drawn.
        import hashlib
        scan = hashlib.sha256(papers["scan.pdf"]).hexdigest()
        def same(n, uri, by="ippprinter"):
            m = require(rf"\[ ok \] print: job \d+ \((\d+) bytes\) sent to {re.escape(uri)}: printer job (\d+), pending", n, 120)
            if m.group(1) != str(len(papers["scan.pdf"])) or not printer_said(rf"job {m.group(2)}, {m.group(1)} bytes, sha256 {scan},", by=by): failures.append(f"print: the long document came to {uri} with other bytes")
        q.run("print /media/aurora-data/scan.pdf on lpt", r"out: [^\n]*larger than 4\.0 MiB")
        n = q.mark(); q.run("print /media/aurora-data/scan.pdf on office", r"out: [^\n]*job \d+ for 'office' \(9\d{6} bytes, application/pdf\)"); same(n, f"{P}/ipp/print")
        # As it was when it was printed: here the file is replaced while the printer is busy.
        q.run("dup /media/aurora-data/scan.pdf ~/scan.bin"); time.sleep(2)
        n = q.mark(); q.run("print ~/scan.bin on busy", r"out: [^\n]*job \d+ for 'busy'"); require(r"busy: the printer is busy; trying again in 3 s \(try 2 of 4\)", n, 30)
        q.run("put ~/scan.bin another", r"out: wrote [^\n]*scan\.bin"); same(n, f"{P}/ipp/busy")
        n = q.mark(); q.run("print /media/aurora-data/scan.pdf on plain pages 1", r"out: [^\n]*job \d+ for 'plain'"); got = drawn(n, f"{P}/ipp/plain", timeout=120)
        if len(got) != 1 or not got[0].endswith("colours ff0000 ffffff"): failures.append(f"print: the page of the long PDF document became {got}")
        n = q.mark(); q.run("print /media/aurora-data/large.png on drawn", r"out: [^\n]*job \d+ for 'drawn'"); got = drawn(n, f"{P}/ipp/pages", timeout=180)
        if len(got) != 1 or not got[0].endswith("colours ff0000 0000ff"): failures.append(f"print: the large picture became {got}")
        if (k := len(re.findall(r"print: the files of 1 long document\(s\) are not held any longer", log()))) != 4: failures.append(f"print: {k} of 4 files of long documents were given back")
        q.run("print remove plain", r"out: [^\n]*printer 'plain' removed")
        # One that takes only Apple raster, as many that were made for phones: the same pages, written another way.
        n = q.mark(); q.run(f"print add air {P}/ipp/air", r"out: [^\n]*printer 'air' added"); require(rf"\[ ok \] print: {re.escape(P)}/ipp/air can: [^\n]* urf=300/normal/both", n, 30)
        n = q.mark(); q.run("print /media/aurora-data/long.txt on air pages 1-2 two-sided", r"out: [^\n]*job \d+ for 'air'")
        got = drawn(n, f"{P}/ipp/air", timeout=120)
        if len(got) != 2 or any(not g.startswith("2480x3507 at 300 on Apple raster, both sides, ") or " 0 line" in g for g in got): failures.append(f"print: the pages as Apple raster are {got}")
        n = q.mark(); q.run("print /media/aurora-data/halves.png on air", r"out: [^\n]*job \d+ for 'air'")
        got = drawn(n, f"{P}/ipp/air", timeout=120)
        if len(got) != 1 or "colours ff0000 0000ff" not in got[0] or not printer_said(r"ipp: Print-Job /ipp/air [^\n]*job-name=halves.png format=image/urf "): failures.append(f"print: the picture as Apple raster is {got}")
        q.run("print remove air", r"out: [^\n]*printer 'air' removed")
        # And from Pictures, by the system's sheet.
        q.run("print default drawn", r"out: [^\n]*drawn"); q.run("permit pictures files.read", r"out: [^\n]*pictures may now use")
        q.click(100, 300); n = q.mark(); q.run("run pictures /media/aurora-data/halves.png", r"started pictures as pid \d+"); require(r"proc: pictures: read \d+x\d+ in", n, 60); time.sleep(0.5)
        n = q.mark(); q.mon("sendkey ctrl-p", 0.3); require(r"print sheet: open for halves\.png", n, 15); time.sleep(0.4); q.shot("print-picture")
        n = q.mark(); q.mon("sendkey ret", 0.3); require(r"print sheet: halves\.png sent to 'drawn'", n, 15)
        got = drawn(n, f"{P}/ipp/pages")
        if len(got) != 1 or "colours ff0000 0000ff" not in got[0]: failures.append(f"print: the picture from Pictures became {got}")
        n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "halves\.png" gone', n, 15); q.click(100, 300)
        q.run("print default office", r"out: [^\n]*office")
        q.run("print remove drawn", r"out: [^\n]*printer 'drawn' removed")
        q.run("print remove nobody", r"out: [^\n]*printer 'nobody' removed")
        q.run("print ~/page.txt on nobody", r"out: [^\n]*no printer of that name")
        # printd runs under initd: restarted, it comes back and prints again.
        n = q.mark(); q.run("services restart printd", r"asked initd to restart printd")
        require(r"\[ ok \] print: printd \(pid \d+, uid 909, console/memory/messages/network only\) started by initd", n, 40)
        n = q.mark(); q.run("print ~/page.txt", r"out: [^\n]*job \d+ for 'office'")
        require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(P)}/ipp/print", n, 30)
        # Finding printers (DNS-SD over multicast DNS): one answers whole, one must be asked for the rest; a
        # forged answer and a name that loops show nowhere.
        n = q.mark(); q.run("print found", r"out:   none on USB; `print find` looks for printers on the network")
        n = q.mark(); q.run("print find", r"out: [^\n]*looking for printers on the network")
        require(r"\[ ok \] print: the search found 3 printer\(s\)", n, 20)
        n = q.mark(); q.run("print found", r"out: [^\n]*Printers found")
        require(r"out:   found 1: Attic \(2. floor\)  ipp://attic.local:47631/ipp/busy", n, 5)
        require(r"out:   found 2: Aurora Test Printer  \(AuroraOS test printer\)  ipp://aurora-printer.local:47631/ipp/print", n, 5)
        require(r"out:   found 3: Strongroom  \(AuroraOS test printer\)  ipps://strongroom.local:47632/ipp/print", n, 5)
        if re.search(r"[Ff]orged", log()): failures.append("print: an answer to another question was believed")
        if not printer_said(r"mdns: asked _ipp._tcp.local PTR, _ipps._tcp.local PTR, Attic \(2. floor\)._ipp._tcp.local SRV, [^\n]*TXT", by="mdnsprinters"):
            failures.append("print: what the answer left out was not asked for")
        # Added by its number; its name is kept, and found on the network when it is printed to.
        q.run("print add nine 9", r"out: [^\n]*no printer of that number was found")
        q.run("print add lobby 2", r"out: [^\n]*printer 'lobby' added: ipp://aurora-printer.local:47631/ipp/print")
        n = q.mark(); q.run("print ~/page.txt on lobby", r"out: [^\n]*job \d+ for 'lobby'")
        require(r"\[ ok \] print: job \d+ \(\d+ bytes\) sent to ipp://aurora-printer.local:47631/ipp/print: printer job \d+", n, 30)
        # A name whose first answer is lost, and one nobody has.
        n = q.mark(); q.run("print add late ipp://late.local:47631/ipp/print", r"out: [^\n]*printer 'late' added")
        require(r"\[ ok \] print: late.local is at 10.0.2.2", n, 15)
        require(r"\[ ok \] print: ipp://late.local:47631/ipp/print is Aurora Test Printer, idle", n, 15)
        n = q.mark(); q.run("print add ghost ipp://ghost.local/ipp/print", r"out: [^\n]*printer 'ghost' added")
        require(r"\[warn\] print: ipp://ghost.local/ipp/print did not answer the check: no machine on the network answers to ghost.local", n, 15)
        # The print sheet: Ctrl+P in Notes, a printer picked with the keys; its end comes as a notice.
        n = q.mark(); q.run("open ~/page.txt"); require(r"frame: [^\n]*focus=Notes", n, 15)
        n = q.mark(); q.mon("sendkey ctrl-p", 0.3); require(r"print sheet: open for page.txt, [67] printer\(s\)", n, 10)
        q.shot("print-sheet")
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"print sheet: closed", n, 10)
        n = q.mark(); q.mon("sendkey ctrl-p", 0.3); require(r"print sheet: open for page.txt", n, 10)
        n = q.mark(); q.mon("sendkey ret", 0.3); require(r"print sheet: page.txt sent to 'office'", n, 10)
        require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(P)}/ipp/print", n, 30)
        require(r"toast: Printed: page.txt", n, 15)
        n = q.mark(); q.mon("sendkey ctrl-p", 0.3); require(r"print sheet: open for page.txt", n, 10)
        for _ in range(2): q.mon("sendkey down", 0.2)
        n = q.mark(); q.mon("sendkey ret", 0.3); require(r"print sheet: page.txt sent to 'picky'", n, 10)
        require(r"toast: Not printed: page.txt: the printer does not take that document format", n, 30)
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"frame: [^\n]*focus=(?!Notes)", n, 10)
        # What the printer can do is there to choose in the sheet, with the keys: copies, paper, sides, colour and pages.
        q.click(300, 300); n = q.mark(); q.run("open ~/page.txt"); require(r"frame: [^\n]*focus=Notes", n, 15)
        n = q.mark(); q.mon("sendkey ctrl-p", 0.3); require(r"print sheet: open for page.txt", n, 10)
        for k in ("tab", "up", "up", "tab", "right", "tab", "right", "tab", "spc", "tab", "2", "minus", "4"): q.mon(f"sendkey {k}", 0.2)
        q.shot("print-options")
        n = q.mark(); q.mon("sendkey ret", 0.3)
        require(r"print sheet: page.txt sent to 'office': copies=3 sides=two-sided-long-edge grey paper=iso_a4_210x297mm pages=2-4", n, 10)
        if not printer_said(r"chosen copies=3 sides=two-sided-long-edge print-color-mode=monochrome media=iso_a4_210x297mm page-ranges=2-4\n"):
            failures.append("print: what was chosen in the sheet did not come to the printer")
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"frame: [^\n]*focus=(?!Notes)", n, 10)
        # From programs: the Text Editor prints its file, after a change was saved.
        q.click(100, 300); q.run("permit edit all", r"out: [^\n]*edit may now use"); q.run("permit pictures files.read", r"out: [^\n]*pictures may now use")
        n = q.mark(); q.run("run edit page.txt", r"started edit as pid \d+"); require(r"proc: edit: opened \(\d{2,} bytes\)", n, 30); time.sleep(0.8)
        n = q.mark(); q.mon("sendkey x", 0.3); q.mon("sendkey ctrl-p", 0.3); require(r"proc: edit: asked", n, 15); q.shot("print-edit-asks")
        q.mon("sendkey tab", 0.3); q.mon("sendkey ret", 0.3); require(r"proc: edit: saved \(\d+ bytes\)", n, 15); require(r"print sheet: open for page.txt", n, 15); q.shot("print-edit")
        n = q.mark(); q.mon("sendkey ret", 0.3); require(r"print sheet: page.txt sent to 'office'", n, 15)
        # The page is another one from now on: an x stands before it. (The file ends with a new line.)
        text = "x" + text
        require(rf"\[ ok \] print: job \d+ \({len(text) + 1} bytes\) sent to {re.escape(P)}/ipp/print", n, 30)
        n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "page\.txt" gone', n, 15)
        q.click(100, 300)
        # Printers in Settings: found, added, made the default, trusted by the certificate that is shown, and removed.
        n = q.mark(); q.click(300, 300); q.run("open settings"); require(r"focus=Settings", n, 15)
        for _ in range(6): q.mon("sendkey ctrl-tab", 0.3)
        require(r"settings: page Printers", n, 10); require(r"printers: 6 known, 3 found", n, 5)
        def on_page(x, y): q.click(*settings_at(x, y))
        n = q.mark(); on_page(596, 102); require(r"printers: find: done", n, 10); require(r"printers: the search found 3", n, 20)
        n = q.mark(); on_page(493, 143); require(r"printers: add Attic-2-floor: done", n, 10)
        require(r"\[ ok \] print: ipp://attic.local:47631/ipp/busy is Busy Printer, idle", n, 20)
        n = q.mark(); on_page(73, 523); require(r"printers: default Attic-2-floor: done", n, 10); time.sleep(1); q.shot("settings-printers")
        n = q.mark(); on_page(269, 523); require(r"printers: remove Attic-2-floor: done", n, 10)
        n = q.mark(); on_page(493, 235); require(r"printers: add Strongroom: done", n, 10)
        require(r"\[ ok \] print: ipps://strongroom.local:47632/ipp/print: TLS 1.3, certificate [0-9a-f]{64}, not trusted yet", n, 30)
        time.sleep(2); q.shot("settings-printer-trust")
        n = q.mark(); on_page(171, 523); require(r"printers: trust Strongroom: done", n, 10)
        require(r"\[ ok \] print: ipps://strongroom.local:47632/ipp/print: TLS 1.3, certificate [0-9a-f]{64} \(the trusted one\)", n, 30)
        n = q.mark(); on_page(269, 523); require(r"printers: remove Strongroom: done", n, 10)
        n = q.mark(); on_page(438, 529); q.type("10.0.2.2:47631/ipp/picky"); require(r"printers: that address is known", n, 15)
        n = q.mark(); q.type("aurora-printer.local:47631/ipp/picky"); require(r"printers: add aurora-printer: done", n, 15)
        n = q.mark(); on_page(269, 523); require(r"printers: remove aurora-printer: done", n, 10)
        n = q.mark(); q.mon("sendkey esc", 0.3); require(r"frame: [^\n]*focus=(?!Settings)", n, 10)
        q.click(300, 300); n = q.mark(); q.run("print printers", r"out:   office\s+ipp://10.0.2.2:47631/ipp/print\s+\(default\)")
        require(r"out: +both sides, colour, A4, Letter", n, 5)
        # An encrypted printer (ipps://) with a certificate it signed itself: nothing is printed on it before an
        # admin confirms the certificate, and nothing once another certificate answers in its place.
        import base64, hashlib
        def fingerprint(name):
            pem = open(f"scripts/testdata/tls/{name}.pem").read()
            return hashlib.sha256(base64.b64decode("".join(pem.split("-----BEGIN CERTIFICATE-----")[1].split("-----END")[0].split()))).hexdigest()
        cert = fingerprint("untrusted")
        S = "ipps://10.0.2.2:47632/ipp/print"
        q.click(300, 300)
        n = q.mark(); q.run(f"print add vault {S}", r"out: [^\n]*printer 'vault' added")
        require(rf"\[ ok \] print: {re.escape(S)}: TLS 1.3, certificate {cert}, not trusted yet", n, 30)
        require(rf"\[ ok \] print: {re.escape(S)} is Aurora Test Printer, idle", n, 10)
        q.run("print ~/page.txt on vault", r"out: [^\n]*'vault' is not trusted yet")
        n = q.mark(); q.run("print trust vault", r"out:   SHA-256 " + " ".join(cert[i:i + 4] for i in range(0, 64, 4)))
        require(r"out:   not trusted yet", n, 5)
        q.run("print trust vault 0000000000000000", r"out: [^\n]*not the start of the certificate it shows")
        n = q.mark(); q.run(f"print trust vault {cert[:16]}", r"out: [^\n]*printer 'vault' is trusted by its certificate")
        require(rf"\[ ok \] print: {re.escape(S)}: TLS 1.3, certificate {cert} \(the trusted one\)", n, 30)
        n = q.mark(); q.run("print ~/page.txt on vault", r"out: [^\n]*job \d+ for 'vault'")
        m = require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(S)}: printer job (\d+)", n, 30)
        if open(f"{jobs}-tls/job-{m.group(1)}.bin", "rb").read().rstrip(b"\n") != text.encode(): failures.append("print: the ipps printer got something else than the page")
        secure.terminate(); secure.wait(10)
        before = open("target/ippsprinter.log").read().count("Print-Job")
        secure = tls_printer("server"); time.sleep(1)
        n = q.mark(); q.run("print ~/page.txt on vault", r"out: [^\n]*job \d+ for 'vault'")
        require(rf"\[fail\] print: job \d+ to {re.escape(S)}: its certificate is not the one trusted for it", n, 30)
        n = q.mark(); q.run("print trust vault", r"out:   NOT the one trusted before")
        if open("target/ippsprinter.log").read().count("Print-Job") != before: failures.append("print: a document went to a printer with another certificate")
        # The printer the search found on _ipps: an older one, with TLS 1.2 and an RSA certificate.
        secure.terminate(); secure.wait(10)
        secure = tls_printer("printer-rsa", "old"); time.sleep(1)
        cert = fingerprint("printer-rsa")
        L = "ipps://strongroom.local:47632/ipp/print"
        n = q.mark(); q.run("print add strong 3", rf"out: [^\n]*printer 'strong' added: {re.escape(L)}")
        require(rf"\[ ok \] print: {re.escape(L)}: TLS 1.2, certificate {cert}, not trusted yet", n, 30)
        q.run(f"print trust strong {cert[:16]}", r"out: [^\n]*printer 'strong' is trusted by its certificate")
        n = q.mark(); q.run("print ~/page.txt on strong", r"out: [^\n]*job \d+ for 'strong'")
        m = require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(L)}: printer job (\d+)", n, 30)
        if open(f"{jobs}-tls/job-{m.group(1)}.bin", "rb").read().rstrip(b"\n") != text.encode(): failures.append("print: the printer with an RSA certificate got something else than the page")
        # More than fits into one record.
        long = open("target/print-long.txt", "rb").read()
        n = q.mark(); q.run("print /media/aurora-data/long.txt on strong", r"out: [^\n]*job \d+ for 'strong'")
        m = require(rf"\[ ok \] print: job \d+ \({len(long)} bytes\) sent to {re.escape(L)}: printer job (\d+)", n, 30)
        if open(f"{jobs}-tls/job-{m.group(1)}.bin", "rb").read() != long: failures.append("print: a longer document came over TLS as something else")
        # Pages that are drawn while they are sent, over TLS.
        T = "ipps://strongroom.local:47632/ipp/pages"
        n = q.mark(); q.run(f"print add sealed {T}", r"out: [^\n]*printer 'sealed' added"); require(rf"\[ ok \] print: {re.escape(T)} can: [^\n]*raster=300/rotated", n, 30)
        q.run(f"print trust sealed {cert[:16]}", r"out: [^\n]*printer 'sealed' is trusted by its certificate")
        n = q.mark(); q.run("print /media/aurora-data/long.txt on sealed pages 1-3", r"out: [^\n]*job \d+ for 'sealed'")
        got = drawn(n, T, "ippsprinter", 180)
        if len(got) != 3 or any(" 0 line" in g for g in got): failures.append(f"print: the pages over TLS are {got}")
        n = q.mark(); q.run("print /media/aurora-data/scan.pdf on sealed", r"out: [^\n]*job \d+ for 'sealed'"); same(n, T, "ippsprinter")
        T = T.replace("/ipp/pages", "/ipp/plain")
        n = q.mark(); q.run(f"print add bare {T}", r"out: [^\n]*printer 'bare' added"); require(rf"\[ ok \] print: {re.escape(T)} can: [^\n]*in raster=300/rotated", n, 30)
        q.run(f"print trust bare {cert[:16]}", r"out: [^\n]*printer 'bare' is trusted by its certificate")
        n = q.mark(); q.run("print /media/aurora-data/test.pdf on bare pages 1", r"out: [^\n]*job \d+ for 'bare'")
        got = drawn(n, T, "ippsprinter", 120)
        if len(got) != 1 or "colours ff0000 ffffff" not in got[0]: failures.append(f"print: the page of the PDF document over TLS is {got}")
        # Plain HTTP where TLS is expected: refused, no document sent.
        q.run("print add plain ipps://10.0.2.2:47631/ipp/print", r"out: [^\n]*printer 'plain' added")
        require(r"\[warn\] print: ipps://10.0.2.2:47631/ipp/print did not answer the check: ", n, 30)
        # The page is never logged by the print service.
        if re.search(r"print[^\n]*" + re.escape(text), "\n".join(l for l in log().splitlines() if not l.startswith("cmd:"))):
            failures.append("print: the page's text appears in a print log line")
        # While a job's pages are drawn it is not over.
        if "drawing its page" in "".join(re.findall(r"toast: [^\n]*", log())): failures.append("print: a job whose page was being drawn was told as one that failed")
        q.shot("print")
    finally:
        q.quit()
        printer.terminate()
        secure.terminate()
        announcer.terminate()
        plog.close()
        mlog.close()
    print("".join(open("target/ippprinter.log").readlines()[:20]))

def usb_printers():
    """Printers on USB (scripts/qemu-patches/0006, scripts/usbprinter.py): one that speaks IPP, and two that print what they are
    sent, in PCL and in PDF, one on each kind of controller. Without paper, unplugged in the middle, a job taken back."""
    import hashlib, shutil, struct, zlib
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m: raise RuntimeError(f"usb-print workflow did not reach {pat!r}")
        return m
    folder, disk, nvme = "target/usb-print", "target/usb-print-root.img", "target/usb-print-nvme.img"
    shutil.rmtree(folder, ignore_errors=True); os.makedirs(folder)
    with open(disk, "wb") as image: image.truncate(64 * 1024 * 1024)
    make_nvme_fixture(nvme)
    sys.path.insert(0, "scripts"); import testpdf
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    png = b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", 640, 400, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress((b"\0" + b"\xff\0\0" * 320 + b"\0\0\xff" * 320) * 400)) + part(b"IEND", b"")
    files = {"long.txt": "".join(f"Line {k} of a long text, which has {'a few more words ' * (k % 7)}in it.\n" for k in range(1, 301)).encode(),
             "halves.png": png, "test.pdf": testpdf.files()["test.pdf"], "scan.pdf": testpdf.document(ballast=9_000_000), "data.bin": bytes(range(256)) * 40}
    for name, body in files.items():
        with open(f"{folder}/{name}", "wb") as f: f.write(body)
        subprocess.run(["mcopy", "-i", nvme + "@@1M", f"{folder}/{name}", "::/" + name], check=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1"))
    # What each is called, how it is spoken to, where it is.
    kinds = {"laser": ("plain", "xhci.0,port=7", "PJL,PCL,PCLXL"), "desk": ("ipp", "ehci.0,port=5", "PCL,PDF"), "old": ("plain", "uhci.0,port=2", "PJL,PDF")}
    args, printers = [], []
    def device(name):
        kind, port, reads = kinds[name]
        # (A comma in a value is written twice.)
        return f"aurora-usb-printer,bus={port},chardev=c{name},id={name}" + (",ipp-usb=on" if kind == "ipp" else f",device-id=MFG:Aurora;MDL:{name.title()} 9;CMD:{reads.replace(',', ',,')};CLS:PRINTER;")
    for name, (kind, _, _) in kinds.items():
        sock = f"{folder}/{name}.sock"
        args += ["-chardev", f"socket,id=c{name},path={sock},server=on,wait=off", "-device", device(name)]
        out = open(f"{folder}/{name}.log", "w")
        printers.append(subprocess.Popen([sys.executable, "-I", "scripts/usbprinter.py", sock, f"{folder}/{name}", kind], stdout=out, stderr=subprocess.STDOUT))
    said = lambda name: open(f"{folder}/{name}.log").read()
    def printer_said(name, pat, t=60):
        end = time.time() + t
        while time.time() < end:
            m = re.search(pat, said(name))
            if m: return m
            time.sleep(0.3)
        raise RuntimeError(f"usb-print: the printer {name} did not say {pat!r}, but {said(name)[-600:]!r}")
    q = Qemu("usb-print", args=args, DISK=disk, NVME=nvme)
    done = {name: 0 for name in kinds}
    def job(name, file, more="", t=120):
        """Prints a file; the printer's lines about it."""
        n = q.mark(); q.run(f"print {file} on {name}{' ' if more else ''}{more}", rf"out: [^\n]*job \d+ for '{name}'", timeout=20)
        require(rf"\[ ok \] print: job \d+ \(\d+ bytes\) sent to {re.escape(at[name])}", n, t)
        done[name] += 1
        if kinds[name][0] == "ipp": return printer_said(name, rf"(?s)(?:ipp: Print-Job.*?){{{done[name]}}}").group(0).split("ipp: Print-Job")[-1] + said(name).split("ipp: Print-Job")[-1]
        printer_said(name, rf"usb: job {done[name]} (?:is read|in PDF|: the pages)")
        return [l.split(": ", 2)[-1] if " page " in l else l for l in said(name).splitlines() if re.match(rf"usb: job {done[name]}\b", l) and "is read" not in l]
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        for name in ("Aurora Test Printer", "Aurora Laser 9", "Aurora Old 9"): require(rf"\[ ok \] print: {name} is on USB: ", 0, 60)
        q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"admin"); time.sleep(1)
        q.run("grant aurora-data everyone", r"out: ")
        # They are there without a search, and are added like those on the network.
        n = q.mark(); q.run("print found", r"out: [^\n]*Printers found"); time.sleep(1)
        rows = {m.group(2): (m.group(1), m.group(3)) for m in re.finditer(r"out:   found (\d+): ([^\n]*?)  ((?:ipp)?usb://\S+)", log()[n:])}
        at = {}
        for name, called in (("laser", "Aurora Laser 9"), ("desk", "Aurora Test Printer"), ("old", "Aurora Old 9")):
            if called not in rows: raise RuntimeError(f"usb-print: {called} is not among those found: {rows}")
            no, at[name] = rows[called]
            n = q.mark(); q.run(f"print add {name} {no}", rf"out: [^\n]*printer '{name}' added: {re.escape(at[name])}")
            if name == "desk": require(rf"\[ ok \] print: {re.escape(at[name])} is Aurora Test Printer, idle, accepting jobs", n, 30)
        if not (at["desk"].startswith("ippusb://0627-0a03-") and at["laser"].startswith("usb://0627-0a02-") and at["laser"] != at["old"]): failures.append(f"usb-print: the addresses are {at}")
        n = q.mark(); q.run("print status", r"out: Print service"); require(rf"out:   printer {re.escape(at['laser'])}: Aurora Laser 9, ready, reads PJL,PCL,PCLXL", n, 10)
        # IPP over USB: as over the network, one request after the other over the same line; also a document that is read in parts.
        M = "/media/aurora-data"
        for file in ("test.pdf", "scan.pdf"):
            got = job("desk", f"{M}/{file}")
            if hashlib.sha256(files[file]).hexdigest() not in got or "uri=ipp://localhost/ipp/print user=admin" not in got: failures.append(f"usb-print: {file} over IPP became {got[-400:]!r}")
        q.run("put ~/page.txt Printed over USB", r"out: [^\n]*wrote")
        got = job("desk", "~/page.txt", "copies 2 grey")
        if "chosen copies=2 print-color-mode=monochrome" not in got or "a head that is wrong" in said("desk"): failures.append(f"usb-print: a text over IPP became {got[-400:]!r}")
        # Pages that are drawn here, in PCL: a line of text; some pages of a long one on both sides; a picture; a PDF document.
        got = job("laser", "~/page.txt")
        if len(got) != 2 or not re.fullmatch(r"A4 at 300, 1 line\(s\), first at (1[89]\d|20\d), from 1\d\d to \d+, dark \d+ \d+", got[1]) or "RESOLUTION=300" not in got[0]: failures.append(f"usb-print: a line of text in PCL is {got}")
        got = job("laser", f"{M}/long.txt", "copies 2 pages 2-3,5 two-sided paper letter")
        ink = [" 0 line(s)" not in g for g in got[1:]]
        if ink != [True, True, True, False, True, True, True] or not all(g.startswith("Letter at 300, both sides, ") for g in got[1:]): failures.append(f"usb-print: six pages on both sides are {got}")
        got = job("laser", f"{M}/halves.png")
        m = re.fullmatch(r"A4 at 300, 1 line\(s\), first at \d+, from \d+ to \d+, dark (\d+) (\d+)", got[-1])
        # (Red is a fifth as light as white, and blue a fourteenth.)
        if not m or abs(int(m.group(1)) - 79) > 3 or abs(int(m.group(2)) - 93) > 3: failures.append(f"usb-print: the picture in PCL is {got}")
        got = job("laser", f"{M}/test.pdf", "pages 1-2")
        if len(got) != 3 or any(" 0 line" in g for g in got[1:]): failures.append(f"usb-print: two pages of a PDF document in PCL are {got}")
        # What it does not read is not printed as pages of signs.
        n = q.mark(); q.run(f"print {M}/data.bin on laser", r"out: [^\n]*job \d+ for 'laser'"); require(r"\[fail\] print: job \d+ to usb://\S+: the printer does not read that \(application/octet-stream\), only PJL,PCL,PCLXL", n, 30)
        # One that reads PDF gets it as it is, with the choices in PJL.
        got = job("old", f"{M}/scan.pdf", "copies 3 two-sided")
        if hashlib.sha256(files["scan.pdf"]).hexdigest() not in got[0] or "COPIES=3 DUPLEX=ON BINDING=LONGEDGE" not in got[0]: failures.append(f"usb-print: a document in PDF became {got}")
        q.run("print ~/page.txt on old", r"out: [^\n]*job \d+ for 'old'"); require(r"\[fail\] print: job \d+ to usb://\S+: the printer does not read that \(text/plain\), only PJL,PDF", n, 30)
        # Without paper: who printed is told, and it goes on where it was.
        paper = lambda name, there: q.mon(f"qom-set /machine/peripheral/{name} aurora-busy {'false' if there else 'true'}", 0.3)
        paper("laser", False); n = q.mark(); q.run(f"print {M}/long.txt on laser", r"out: [^\n]*job \d+ for 'laser'")
        require(r"\[warn\] print: job \d+ waits: the printer is out of paper", n, 30); require(r"toast: Printing waits: long\.txt: the printer is out of paper", n, 10)
        q.run("print status", r"out:   job \d+  long\.txt  admin  -> usb://\S+  sending \([^\n]*\): the printer is out of paper")
        time.sleep(3); paper("laser", True); require(r"\[ ok \] print: job \d+ \(\d+ bytes\) sent to usb://", n, 60)
        done["laser"] += 1; printer_said("laser", rf"usb: job {done['laser']} is read")
        if len(re.findall(rf"usb: job {done['laser']} page \d+: ", said("laser"))) < 6 or "was cut" in said("laser") or "outside a job" in said("laser"): failures.append("usb-print: a job that waited for paper did not come out whole")
        # A job that is taken back while it is sent; the printer forgets its beginning, and the next one is whole.
        paper("old", False); n = q.mark(); q.run(f"print {M}/scan.pdf on old", r"out: [^\n]*job \d+ for 'old'")
        no = re.search(r"job (\d+) for 'old'", log()[n:]).group(1); require(rf"print: job {no} waits", n, 30)
        q.run(f"print cancel {no}", r"out: [^\n]*cancel"); require(rf"\[ ok \] print: job {no} canceled while it was sent", n, 20); time.sleep(2); paper("old", True)
        got = job("old", f"{M}/test.pdf")
        if hashlib.sha256(files["test.pdf"]).hexdigest() not in got[-1]: failures.append(f"usb-print: the job after one that was canceled became {got}")
        def plug(name, more=""):
            # (In the monitor a word ends at a space, so it stands in quotes.)
            said = q.mon(f'device_add "{device(name)}{more}"', 0.5)
            if "Error" in said: raise RuntimeError(f"usb-print: {said!r}")
        # Unplugged in the middle: the job fails once, as pages may be out; plugged in again it prints.
        paper("laser", False); n = q.mark(); q.run(f"print {M}/long.txt on laser", r"out: [^\n]*job \d+ for 'laser'"); require(r"print: job \d+ waits: ", n, 30)
        q.mon("device_del laser", 0.5); require(r"\[fail\] print: job \d+ to usb://\S+: the printer was unplugged or switched off", n, 30); require(rf"\[ ok \] print: {re.escape(at['laser'])} is gone from USB", n, 30)
        # (Whoever prints meanwhile hears why it does not work; the job waits a little for the printer to come back.)
        n = q.mark(); q.run("print ~/page.txt on laser", r"out: [^\n]*job \d+ for 'laser'"); require(r"\[warn\] print: job \d+ to usb://\S+: it is not plugged in, or switched off; trying again", n, 30)
        plug("laser"); require(r"\[ ok \] print: Aurora Laser 9 is on USB", n, 30); require(r"\[ ok \] print: job \d+ \(\d+ bytes\) sent to usb://", n, 60)
        # While a job's pages are drawn it is not over.
        if "drawing its page" in "".join(re.findall(r"toast: [^\n]*", log())): failures.append("usb-print: a job whose page was being drawn was told as one that failed")
        if "Printer plugged in" in log(): failures.append("usb-print: a printer that is known was announced")
        # A new one is announced, with a button that leads to where it is added.
        q.run("print remove laser", r"out: [^\n]*printer 'laser' removed")
        q.mon("device_del laser", 0.5); require(r"is gone from USB", n, 30); plug("laser", ",serial=other")
        require(r"toast: Aurora Laser 9: Printer plugged in\. Add it in Settings to print on it", n, 30); require(r"toast: 1 button\(s\)", n, 5)
        k = q.mark(); q.run("notifications press 1"); require(r"printers: 2 known, 3 found", k, 15); time.sleep(1); q.shot("usb-printers")
    finally:
        q.quit()
        for p in printers: p.terminate()
    for name in kinds: print(f"  usb-print: {name}: " + said(name).replace("\n", "\n    ")[:1500])


def apps_smoke():
    """The apps built with the SDK alone (apps/): installed from the catalog, then used. What Archive unpacks and packs is compared
    with what Python's zipfile makes of it."""
    import hashlib, random, zipfile
    failures_before = len(failures)
    def require(pat, n, timeout=20):
        m = wait_for(pat, n, timeout)
        if not m: raise RuntimeError(f"apps workflow did not reach {pat!r}")
        return m
    disk, nvme = "target/apps-root.img", "target/apps-nvme.img"
    with open(disk, "wb") as image: image.truncate(48 * 1024 * 1024)
    make_nvme_fixture(nvme)
    fat = nvme + "@@1M"
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    # An archive with a folder, one file that packs well and one that does not, one whose name leads out, and a damaged one.
    noise = random.Random(5)
    files = {"Letters/long.txt": b"Dear all, dear all, dear all.\n" * 20_000, "Letters/deep/er/noise.bin": bytes(noise.getrandbits(8) for _ in range(200_001)), "Letters/M\u00fcller.txt": b"Umlaut"}
    path = "target/apps-letters.zip"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, body in files.items(): z.writestr(name, body)
        z.writestr("../outside.txt", b"This must not get out.")
        z.writestr("Letters/broken.txt", b"0123456789" * 50, zipfile.ZIP_STORED)
    raw = bytearray(open(path, "rb").read()); raw[raw.index(b"0123456789" * 50) + 77] ^= 1; open(path, "wb").write(raw)
    subprocess.run(["mcopy", "-i", fat, path, "::/letters.zip"], check=True, env=env)
    # Two models, and one that breaks off in the middle.
    models_fixtures("target/apps-knot.stl", "target/apps-gear.obj")
    raw = open("target/apps-knot.stl", "rb").read(); open("target/apps-half.stl", "wb").write(raw[:200_000])
    for f in ("knot.stl", "gear.obj", "half.stl"): subprocess.run(["mcopy", "-i", fat, f"target/apps-{f}", f"::/{f}"], check=True, env=env)
    wav = "target/apps-out.wav"
    if os.path.exists(wav): os.remove(wav)
    q = Qemu("apps", DISK=disk, NVME=nvme, AUDIODEV=f"wav,id=snd0,path={wav},out.frequency=48000,out.channels=2,out.format=s16", HDA_OPTS=hda_untimed())
    try:
        require(r"frame: [^\n]*locked=true", 0, 240); q.home(); signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"admin"); q.run("grant aurora-data everyone", r"out: [^\n]*"); q.run("become alice 1111", r"alice")
        for app in ("calculator", "archive", "clocks", "fractals", "models"): q.run(f"pkg install {app}", rf"out: [^\n]*installed[^\n]*{app}", 30)
        for app in ("archive", "models"): q.run(f"permit {app} all", rf"out: [^\n]*{app} may now use")
        terminal = lambda: (q.click(100, 80), time.sleep(0.4))
        def window(title, w, h, n):
            return tuple(int(v) for v in require(rf'wm: open app window "{title}" {w}x{h} at (\d+),(\d+)', n, 40).groups())
        def pasted(want):
            """What is on the clipboard, by way of the Terminal."""
            terminal(); n = q.mark()
            q.type("echo ", enter=False); q.mon("sendkey ctrl-v", 0.4); q.mon("sendkey ret", 0.2)
            require(rf"out: {re.escape(want)}\n", n, 10)

        def calculator():
            # Calculator: typed, going on with the last result, with the mouse, and what has no result.
            n = q.mark(); q.run("run calculator", r"started calculator as pid \d+")
            x, y = window("Calculator", 320, 440, n); require(r"proc: calculator: ready", n, 30); time.sleep(0.8)
            n = q.mark(); q.type("0.1+0.2"); require(r"proc: calculator: a result", n)
            n = q.mark(); q.type("*2"); require(r"proc: calculator: a result", n)
            n = q.mark(); q.mon("sendkey ctrl-c", 0.3); require(r"proc: calculator: copied", n)
            pasted("0.6")
            pad = "789/D456*C123-(0.%+)r^pa="
            def press(keys):
                for k in keys: i = pad.index(k); q.click(x + 12 + i % 5 * 60 + 27, y + 440 - 206 + i // 5 * 40 + 17)
            q.click(x + 200, y - 20); n = q.mark(); press("7*(8+1)="); require(r"proc: calculator: a result", n)
            n = q.mark(); q.mon("sendkey ctrl-c", 0.3); require(r"proc: calculator: copied", n)
            n = q.mark(); press("1/0="); require(r"proc: calculator: no result", n); q.shot("app-calculator")
            pasted("63")
            q.click(x + 200, y - 20); n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "Calculator" gone', n)
        def archive():
            # Archive: Files and `open` know that it opens .zip. What is damaged or leads out stays out, and the rest is right.
            terminal(); q.run("dup /media/aurora-data/letters.zip ~/letters.zip")
            n = q.mark(); q.run("open ~/letters.zip"); require(r"event: start archive: ok", n, 20)
            x, y = window("[^\"]*", 560, 420, n); require(r"proc: archive: opened, 5 entries", n, 30); time.sleep(0.8); q.shot("app-archive")
            n = q.mark(); q.mon("sendkey ctrl-e", 0.3); require(rf"proc: archive: unpacked 3 files of {sum(map(len, files.values())) + 500} bytes, 2 failed(?=\s)", n, 60)
            require(r"files: read again \(\d+ items\)", n, 20)   # Files shows the new folder by itself
            time.sleep(0.5); q.shot("app-archive-unpacked"); terminal()
            for name in list(files)[:2]: q.run(f"sum ~/{name}", r"out: [^\n]*" + hashlib.sha256(files[name]).hexdigest(), 30)
            q.run("look ~/Letters", r"out: [^\n]*long\.txt"); n = q.mark(); q.run("info ~/outside.txt", r"out: [^\n]*(?:not found|no such)[^\n]*")
            q.run("look ~/Letters/broken.txt", r"out: [^\n]*(?:not found|no such)[^\n]*")
            # A new one, of a folder and a file; another program reads it.
            q.run("put ~/page.txt one more page"); q.click(x + 280, y - 20)
            n = q.mark(); q.mon("sendkey ctrl-n", 0.6)
            for what, said in (("letters/", "folder added"), ("page.t", "file added")):
                n = q.mark(); q.click(x + 12 + 2 * 136 + 64, y + 420 - 27); time.sleep(1.0); q.type(what, enter=False)
                for _ in range(2): q.mon("sendkey tab", 0.2)
                q.mon("sendkey ret", 0.3); require(rf"proc: archive: {said}", n, 20); time.sleep(0.5)
            n = q.mark(); q.mon("sendkey ctrl-s", 1.0); q.type("made"); require(r"proc: archive: saved 4 files in \d+ bytes", n, 60); require(r"proc: archive: opened, 7 entries", n, 20); time.sleep(0.5); q.shot("app-archive-made")
            n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "[^"]*" gone', n)
            terminal(); n = q.mark(); q.run("dup ~/made.zip /media/aurora-data/made.zip"); q.run("sum /media/aurora-data/made.zip", r"out: [^\n]*[0-9a-f]{64}", 20); q.run("sync"); time.sleep(1)
        def clocks():
            # Clock: a timer that tells when it is over, rounds on the stopwatch, and a place that is still there the next time.
            n = q.mark(); q.run("run clocks", r"started clocks as pid \d+"); x, y = window("Clock", 340, 420, n); require(r"proc: clocks: ready, 3 places", n, 30); time.sleep(0.8)
            n = q.mark(); q.type("auckland"); require(r"proc: clocks: 4 places", n); time.sleep(0.5); q.shot("app-clocks")
            q.mon("sendkey ctrl-2", 0.5); n = q.mark(); q.type("4 s"); require(r"proc: clocks: timer set to 4 s", n); time.sleep(1); q.shot("app-clocks-timer")
            require(r"proc: clocks: timer over, told", n, 20)
            # It drew itself some thirty times meanwhile, mostly as it was: that is not to send the whole screen each time.
            whole = len(re.findall(r"frame: [^\n]* 1024 kpx", log()[n:]))
            if whole > 4: raise RuntimeError(f"the whole screen was sent {whole} times while a timer ran")
            require(r"toast: Clock .{1,3} Timer: 0:04 is over", n, 10)
            require(r"toast: 2 button\(s\)", n, 10); require(r"proc: clocks: rings", n, 10); require(r"sound: start\n", n, 10); time.sleep(4.6); q.shot("app-clocks-over")
            # From its notification: once more, then stopped, with the keyboard in the notification centre. (It rings by itself until then.)
            n = q.mark(); q.click(1205, 126); require(r"notification: button 2", n); require(r"proc: clocks: 1 more minute", n)
            # (Between two rings there is a second of silence, in which the card may have stopped before the click.)
            time.sleep(1); require(r"sound: stop after \d+ frames", log().rfind("sound: start\n"), 30)
            n = q.mark(); q.click(x + 250, y + 197); q.click(x + 100, y + 170); q.mon("sendkey ctrl-a", 0.3); q.type("2 s"); require(r"proc: clocks: timer set to 2 s", n); require(r"proc: clocks: rings", n, 20)
            n = q.mark(); q.mon("sendkey meta_l-n", 0.6); require(r"centre: open", n); q.shot("app-clocks-centre"); q.mon("sendkey ret", 0.3); require(r"proc: clocks: stopped from the notification", n)
            q.mon("sendkey esc", 0.4); time.sleep(0.5); q.click(x + 100, y - 20)
            q.mon("sendkey ctrl-3", 0.5); n = q.mark(); q.click(x + 90, y + 197); require(r"proc: clocks: stopwatch runs", n); time.sleep(1.2)
            for _ in range(2): q.click(x + 250, y + 197); time.sleep(0.5)
            n = q.mark(); q.click(x + 90, y + 197); require(r"proc: clocks: stopwatch stopped", n); q.shot("app-clocks-stopwatch")
            n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "Clock" gone', n)
            terminal(); n = q.mark(); q.run("run clocks", r"started clocks as pid \d+"); require(r"proc: clocks: ready, 4 places", n, 30)
        def fractals():
            # Fractals, without a graphics card for it: the interpreter does the same, only later. The first round will do.
            terminal(); n = q.mark(); q.run("run fractals", r"started fractals as pid \d+"); window("Fractals", 640, 460, n)
            require(r"proc: fractals: on the processor", n, 30); require(r"proc: fractals: squares in \d+ ms", n, 120); time.sleep(0.8); q.shot("app-fractals")
            # What is being computed does not hold up the hand: a key changes the picture before the last one is whole.
            n = q.mark(); q.type("j", enter=False); require(r"proc: fractals: a Julia set", n); require(r"proc: fractals: squares in \d+ ms", n, 120); time.sleep(0.8); q.shot("app-fractals-julia")
            if "refused" in log()[n:] or re.search(r"fractals: the graphics card is gone", log()[n:]): raise RuntimeError("Fractals lost its worker")
            n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "Fractals" gone', n)
        def models():
            # Models, drawn by the interpreter here: something is there soon, all pixels later. It opens what Files and `open` give it, says
            # what it cannot open, and writes no names into the log.
            terminal()
            for f in ("gear.obj", "half.stl"): q.run(f"dup /media/aurora-data/{f} ~/{f}")
            n = q.mark(); q.run("open ~/gear.obj"); require(r"event: start models: ok", n, 20)
            x, y = window("[^\"]*", 700, 500, n); require(r"proc: models: a model of 640 triangles read in \d+ ms", n, 30); require(r"proc: models: on the processor", n, 30)
            coarse = require(r"proc: models: a picture, one for \d pixels each way, in (\d+) ms", n, 60); whole = require(r"proc: models: a picture of 700x\d+ in (\d+) ms", n, 120)
            print(f"host: models: on the processor coarsely in {coarse.group(1)} ms, all pixels in {whole.group(1)} ms"); time.sleep(0.8); q.shot("app-models")
            n = q.mark(); q.drag(x + 200, y + 150, x + 330, y + 190); require(r"proc: models: a picture, one for \d pixels each way", n, 60); time.sleep(4); q.shot("app-models-turned")
            if "refused" in log()[n:] or re.search(r"models: the graphics card is gone", log()[n:]): raise RuntimeError("Models lost its worker")
            # What breaks off in the middle is not shown as if it were whole. (Each file has a window of its own.)
            terminal(); n = q.mark(); q.run("open ~/half.stl"); require(r"proc: models: cannot open it", n, 60); time.sleep(1.0); q.shot("app-models-cut")
            if re.search(r"proc: models: [^\n]*(?:gear|half|knot)", log()): raise RuntimeError("Models wrote a file's name into the log")
            n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "[^"]*" gone', n)
            q.click(x + 480, y - 20); n = q.mark(); q.mon("sendkey ctrl-w", 0.3); require(r'wm: app window "[^"]*" gone', n)
        def notices():
            # A notification of the system: its sound, unless the person wants none, and its button that shows what it is about.
            terminal(); time.sleep(5); n = q.mark(); q.mon("sendkey print", 0.3); require(r"toast: Screenshot: ", n, 60); require(r"notifications: sounds", n); require(r"sound: stop after \d+ frames", n, 30)
            q.run("notifications sound off", r"desk: a sound with notifications: off"); q.run("read ~/.aura-prefs", r"out: bell off")
            n = q.mark(); q.mon("sendkey print", 0.3); require(r"toast: Screenshot: ", n, 60); time.sleep(1.0); q.shot("notice-buttons")
            if "notifications: sounds" in log()[n:]: failures.append("notices: a sound though there is to be none")
            n = q.mark(); q.click(1200, 126); require(r"notification: button 2", n); require(r"files: /home/alice/Pictures \(2 items", n); time.sleep(0.5); q.shot("notice-shown")
        def languages():
            # Programs in the person's language: their names (an editor has that of its text), their texts (looked at in the pictures), and how numbers are written.
            for tag, names, sums in (("de-DE", ("Rechner", "Uhr", "Ohne Titel"), "0,3"), ("fr-FR", ("Calculatrice", "Horloge", "Sans titre"), "0,3"),
                                     ("ar-EG", ("الآلة الحاسبة", "الساعة", "بلا عنوان"), None), ("he-IL", ("מחשבון", "שעון", "ללא שם"), "0.3")):
                terminal(); q.run(f"locale {tag}", rf"locale: {tag}")
                for app, name in zip(("calculator", "clocks", "edit"), names):
                    terminal(); n = q.mark(); q.run(f"run {app}", rf"started {app} as pid \d+"); require(rf'surface: "{name}[^"]*" first commit', n, 40); time.sleep(0.8)
                    if app == "calculator":
                        q.type("0.1+0.2"); require(r"proc: calculator: a result", n); q.mon("sendkey ctrl-c", 0.3); require(r"proc: calculator: copied", n)
                    if app == "edit": q.mon("sendkey ctrl-f", 0.6)
                    q.shot(f"app-{app}-{tag}")
                    n = q.mark()
                    for key in ("esc", "ctrl-w"): q.mon(f"sendkey {key}", 0.3)
                    require(rf'wm: app window "{name}[^"]*" gone', n)
                    if app == "calculator" and sums: pasted(sums)
            terminal(); q.run("locale en-GB", r"locale: en-GB")
        def windows():
            # A person who wants it finds their windows again after the machine was off: here Clock, an archive that was moved, a
            # text and the Terminal. What is kept is the same before and after.
            nonlocal q, first
            terminal(); q.run("wins reopen on"); q.run("put ~/plan.txt milk", r"out: wrote [^\n]*plan\.txt")
            n = q.mark(); q.run("open ~/letters.zip"); x, y = window("[^\"]*", 560, 420, n); require(r"proc: archive: opened, 5 entries", n, 30)
            q.drag(x + 200, y - 20, x + 380, y + 60); terminal()
            q.run("open ~/plan.txt"); require(r"wm: open Notes", n); terminal()
            def kept():
                n = q.mark(); q.run("read ~/.aura-windows", r"out: desk 0"); time.sleep(0.5)
                return re.findall(r"out: (\d [-+] [^\n]*?)\r?\n", log()[n:])
            require(r"windows: 5 kept for the next sign-in", n, 10); time.sleep(2.5); before = kept(); q.shot("windows-before")
            if len(before) != 5 or "own Terminal" not in before[-1]: raise RuntimeError(f"what is kept: {before}")
            # Locked and turned off, as people do it.
            n = q.mark(); q.run("away"); require(r"lock: screen locked \(away\)", n); time.sleep(1.0); n = q.mark()
            try: q.click(750, 708)
            except (BrokenPipeError, ConnectionResetError): pass  # QEMU may be gone before it answers.
            require(r"power off requested", n); q.p.wait(120)
            q.quit(); first = log()
            q = Qemu("apps-2", DISK=disk, NVME=nvme)
            require(r"frame: [^\n]*locked=true", 0, 240); q.home(); signin(q)
            require(r"windows: 3 back, 2 program\(s\) to start", 0); require(r"proc: archive: opened, 5 entries", 0, 60); require(r"proc: clocks: ready, 4 places", 0, 60)
            for app in ("archive", "clocks"): require(rf"windows: {app} is back at ", 0, 30)
            time.sleep(1.5); q.shot("windows-after")
            # The keyboard is in the Terminal, which was in front, and stayed there while the programs came.
            after = kept()
            if after != before: failures.append(f"windows: they are not as they were: {before} and then {after}")
            if (t := log()).count("event: start archive: ok") != 1 or t.count("event: start clocks: ok") != 1: failures.append("windows: a program was started more than once")
        # Each on its own, so that all that is wrong shows in one run. (The last one turns the machine off and on.)
        first = ""
        for app in (calculator, archive, clocks, fractals, models, notices, languages, windows):
            try: app()
            except RuntimeError as e:
                failures.append(f"{app.__name__}: {e}"); q.shot(f"app-{app.__name__}-stuck"); print("FAILED", failures[-1])
                # (What the guest said last, but for the frames: enough to see why without its whole log.)
                said = [l for l in log().splitlines() if not re.match(r"frame: |damage: |compose: |desktopd: |\[ ok \] desktop: ", l)]
                print("\n".join("  guest: " + l[:200] for l in said[-25:]))
        if re.search(r"(?:auckland|Letters/|outside)", "\n".join(l for l in (first + log()).splitlines() if l.startswith("proc: "))): failures.append("apps: a name or what was typed is in an app's log lines")
    finally:
        q.quit()
    # What Clock rang, bit for bit in what the card played.
    notes = [f"{i // 2 * 1200 + i % 2 * 180}:{(1047, 1568)[i % 2]}" for i in range(6)]
    from array import array
    ring = array("h", subprocess.run(["cargo", "run", "-q", "--release", "-p", "appkit", "--example", "bells", "--", *notes], check=True, capture_output=True).stdout)
    heard = array("h", wav_samples(wav, 2, allow_open_size=True)[1])
    top = max(range(0, 48000, 2), key=lambda i: abs(ring[i])) + 2000
    at = heard.tobytes().find(ring[top:top + 128].tobytes())
    if at < 0 or at % 4: failures.append("apps: Clock's ring is not in what the card played")
    else:
        plain, gap = sound_errors(ring, heard, at // 2 - top, 0, len(ring))
        print(f"host: Clock's ring is in the recording at {at / 192000:.2f} s, {len(ring) / 96000:.2f} s long, " + ("bit for bit" if plain == 0 else f"off by {plain}, {gap} with one lost codec buffer of the emulator allowed for"))
        if gap: failures.append("apps: Clock's ring was not played as it was made")
    bell = array("h", subprocess.run(["cargo", "run", "-q", "--release", "-p", "appkit", "--example", "bells", "--", "0:784", "110:1175"], check=True, capture_output=True).stdout)
    bell = array("h", [int(v / 2) for v in bell])
    top = max(range(0, 48000, 2), key=lambda i: abs(bell[i])) + 2000
    at = heard.tobytes().find(bell[top:top + 128].tobytes())
    if at < 0 or at % 4: failures.append("apps: the sound of a notification is not in what the card played")
    else:
        plain, gap = sound_errors(bell, heard, at // 2 - top, 0, len(bell))
        print(f"host: the sound of a notification is in the recording at {at / 192000:.2f} s, " + ("bit for bit" if plain == 0 else f"off by {plain}, {gap} with one lost codec buffer of the emulator allowed for"))
        if gap: failures.append("apps: the sound of a notification was not played as it was made")
    if len(failures) == failures_before:
        subprocess.run(["mcopy", "-o", "-i", fat, "::/made.zip", "target/apps-made.zip"], check=True, env=env)
        with zipfile.ZipFile("target/apps-made.zip") as z:
            got = {i.filename: z.read(i) for i in z.infolist() if not i.is_dir()}
        if got != {**files, "page.txt": b"one more page\n"}: failures.append(f"apps: the archive that was made has {[(k, len(v)) for k, v in got.items()]}")

if os.environ.get("ONLY") == "uaccess":
    uaccess_smoke()
    print("FAILURES:", failures) if failures else print("UACCESS SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "system-update":
    system_update_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SYSTEM UPDATE SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "updates":
    updates_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("UPDATES SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "volume":
    volume_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("VOLUME SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "clock":
    clock_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("CLOCK SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "apps":
    apps_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("APPS SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "print":
    print_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("PRINT SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "wifi":
    wifi_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("WIFI SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "vpn":
    vpn_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("VPN SMOKE PASSED")
    sys.exit(1 if failures else 0)
if os.environ.get("ONLY") == "firewall":
    firewall_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("FIREWALL SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "iommu":
    iommu_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("IOMMU SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "acpi":
    acpi_events_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("ACPI SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "ipv6":
    ipv6_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("IPV6 SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "usb":
    usb_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("USB SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "usb-print":
    usb_printers()
    print_limits(); print("FAILURES:", failures) if failures else print("USB PRINT SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "ec":
    ec_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("EC SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "elevation":
    elevation_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("ELEVATION SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "hardening":
    hardening_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("HARDENING SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "sysfuzz":
    sysfuzz_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SYSFUZZ SMOKE PASSED")
    sys.exit(1 if failures else 0)

def sessions_smoke():
    """Fast user switching: alice's programs and desktop keep running while bob uses the machine, and come back."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"session workflow did not reach {pat!r}")
        return m
    def switch(steps, pin, who):
        n = q.mark()
        q.mon("sendkey meta_l-l", 0.4)
        require(r"lock: screen locked", n)
        for k in steps: q.mon("sendkey " + k, 0.3)
        q.type(pin)
        require(r"lock: signed in as " + who, n, 90)
        require(r"frame: [^\n]*locked=false", n, 30)
        return n
    disk = "target/sessions-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("sessions", DISK=disk)
    try:
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        small_memory(q)
        q.run("put /home/alice/switch.txt written before the switch", r"out: wrote")
        n = q.mark(); q.run("run spin", r"proc: spin\[(\d+)\]: running until ended")
        spin = re.search(r"proc: spin\[(\d+)\]", log()[n:]).group(1)
        q.mon("sendkey meta_l-equal", 0.4)   # the magnifier setting goes with the screen, not the session
        q.mon("sendkey meta_l-0", 0.4)
        n = q.mark(); q.run("run blockhog", r"started blockhog as pid")
        hog = require(r"blockhog\[(\d+)\]: holding 3000 pages", n).group(1)
        q.run("go /System/Library/Packages"); q.type("sum" + " archive.aap" * 5)   # her Terminal still works on this while bob signs in
        # What she entered before she locked the screen starts all the same, also what still waited for the line before.
        n = q.mark(); q.type("say begun behind the lock"); q.mon("sendkey meta_l-l", 0.4); locked = require(r"lock: screen locked", n)
        said = require(r"out: begun behind the lock", n, 40)
        print("  [info] the line ran", "after" if said.start() > locked.start() else "before", "the screen was locked")
        n = q.mark(); q.type(ALICE_PIN); require(r"frame: [^\n]*locked=false", n, 60); q.click(300, 300)
        q.type("sum" + " archive.aap" * 5)
        # alice -> bob: alice's session is parked, bob gets a new one.
        n = switch(["right"], "2222", "bob")
        require(r"lock: switching to bob", n)
        require(r"session: started bob", n)
        require(r"session: 1 session\(s\) in the background run at 1/4 of their CPU share", n)
        require(r"session: bob at the screen, 1 session\(s\) in the background", n)
        # What her Terminal asks for is asked as her, and leaves bob's desktop his.
        q.click(900, 173); time.sleep(0.3)
        k = q.mark(); q.click(540, 281)
        if "denied" in require(r"files: /home/bob \([^)]*\)", k, 10).group(0): raise RuntimeError("bob's desktop asks as alice")
        # (What a Terminal in the background says is logged as a program's.)
        done = require(r"proc: [0-9a-f]{64}  archive", n, 120).start()
        if done < log()[n:].index("lock: signed in as bob"): raise RuntimeError("alice's Terminal was done before bob was there")
        q.click(300, 300); time.sleep(0.6)
        q.run("whoami", r"out: [^\n]*bob")
        q.run("sessions", r"out: [^\n]*alice\s+in the background, 4 process\(es\), 1[2-9]\.\d MiB mapped, \d+ s of CPU, 1/4 CPU share, files unlocked")
        q.run("read /home/alice/switch.txt", r"out: [^\n]*(denied|locked|no such)")
        q.run("sessions end alice", r"out: [^\n]*only the admin")
        q.shot("sessions-bob")
        # Bob needs more memory than there is: alice's idle program gives way first, and is not ended for it.
        n = q.mark(); q.run("run oomtest"); require(r"oomtest: hog: [^\n]* finished", n, 120)
        n = q.mark(); q.run("sessions", r"alice\s+in the background")
        left = require(r"alice\s+in the background, 4 process\(es\), ([\d.]+) (KiB|MiB) mapped", n)
        if left.group(2) == "MiB" and float(left.group(1)) > 4:
            raise RuntimeError(f"alice's idle session kept {left.group(0)} while the one at the screen ran out")
        require(r"oomtest: done", 0, 240)
        # bob -> alice: her desktop, shell and spin are where she left them.
        n = switch(["left"], ALICE_PIN, "alice")
        require(r"session: resumed alice", n)
        require(r"session: alice at the screen, 1 session\(s\) in the background", n)
        q.click(300, 300); time.sleep(0.6)
        q.run("whoami", r"out: [^\n]*alice"); q.run("go /home/alice")
        q.run("read /home/alice/switch.txt", r"out: written before the switch")
        q.run("tasks", r"out: [^\n]*\b" + spin + r"\b[^\n]*spin")
        q.run("sessions", r"out: [^\n]*bob\s+in the background, 2 process\(es\), [^,]+ mapped, \d+ s of CPU, 1/4 CPU share")
        q.shot("sessions-alice-back")
        # alice -> admin: a third session; the admin ends bob's.
        n = switch(["left"], "0000", "admin")
        require(r"session: admin at the screen, 2 session\(s\) in the background", n)
        q.click(300, 300); time.sleep(0.6)
        q.run("sessions end bob", r"out: [^\n]*ended bob's session: 2 process\(es\) stopped, file key erased")
        q.run("sessions", r"out: [^\n]*2 session\(s\) signed in")
        q.run("sessions", r"out: [^\n]*alice\s+in the background")
        q.run("audit 5", r"out: [^\n]*ended bob's session")
        # bob signs in again: a fresh session (the ended one is gone).
        n = switch(["left"], "2222", "bob")
        require(r"session: started bob", n)
        # App windows must survive a fast switch without receiving another user's input.
        q.click(300, 300); time.sleep(0.6)
        n = q.mark()
        q.run("run surfdemo", r"started surfdemo as pid")
        app = require(r'wm: open app window "Surface demo" 320x200 at (\d+),(\d+) \(surface (\d+)\)', n, 30)
        x, y, sid = map(int, app.groups())
        require(r"proc: surfdemo: shown as surface", n, 30)
        switch(["left"], ALICE_PIN, "alice")
        q.mon("sendkey a", 0.3)
        switch(["right"], "2222", "bob")
        if re.search(rf"surface: {sid} of pid \d+ gone", log()[n:]):
            raise RuntimeError("a parked desktop lost its app surface")
        if re.search(r"proc: surfdemo: key a,", log()[n:]):
            raise RuntimeError("a parked desktop received the foreground user's input")
        k = q.mark(); q.click(x + 100, y + 120); q.mon("sendkey a", 0.3)
        require(r"proc: surfdemo: key a, commit \d+", k, 15)
        q.mon("sendkey q", 0.3)
        require(r"proc: surfdemo: quit after", k, 15)
        # Signing out: what she has open is closed, what does not end by itself is ended, her files are locked, nobody is there.
        def choose(who):
            for _ in range(8):
                n = q.mark(); q.mon("sendkey right", 0.3)
                if require(r"lock: user (\w+)", n, 15).group(1) == who: return
            raise RuntimeError(f"{who} is not on the sign-in screen")
        def enter(who, pin):
            n = q.mark(); q.type(pin)
            require(r"lock: signed in as " + who, n, 90)
            require(r"frame: [^\n]*locked=false", n, 30)
            q.click(300, 300); time.sleep(0.6)
            q.run("whoami", r"out: [^\n]*" + who)
            return n
        def out(who, left):
            n = q.mark(); q.type("leave")
            require(r"lock: screen locked", n)
            require(rf"session: {who} signed out, their files are locked", n, 20)
            require(rf"session: nobody at the screen, {left} session\(s\) in the background", n)
            require(r"frame: [^\n]*locked=true", n, 30)
            return n
        def demo():
            n = q.mark(); q.run("run surfdemo", r"started surfdemo as pid")
            return require(r'wm: open app window "Surface demo" 320x200 at \d+,\d+ \(surface (\d+)\)', n, 30).group(1)
        def windows():
            k = q.mark(); q.run("a11y tree", r'a11y: \s*toolbar "Shelf"'); time.sleep(0.5)
            return len(re.findall(r"a11y: +window ", log()[k:]))
        def nothing_left(n):
            """The desktop at the screen has no window of whoever was there before, and the processes are the new person's."""
            if windows() != 2: raise RuntimeError("a window of the previous person is on the next one's desktop")
            if re.search(r"proc: surfdemo: key ", log()[n:]): raise RuntimeError("a program of the previous person got a key")
        switch(["left"], ALICE_PIN, "alice")
        q.click(300, 300); time.sleep(0.6)
        q.mon("sendkey backspace", 0.3)   # the key that was typed here above
        sid = demo()
        q.click(300, 300); time.sleep(0.6)
        if windows() != 3: raise RuntimeError("the program's window is not counted")
        n = out("alice", 2)
        require(rf"surface: {sid} of pid \d+ gone", n)
        q.shot("sessions-nobody")
        choose("alice")
        n = enter("alice", ALICE_PIN)
        require(r"proc: spawned aush pid \d+ uid 1000", n)
        if re.search(r"session: resumed", log()[n:]): raise RuntimeError("a session was resumed after its end")
        q.run("read /home/alice/switch.txt", r"out: written before the switch")
        k = q.mark(); q.run("tasks", r"out: [^\n]*desktopd"); time.sleep(0.5)
        if re.search(r"out: [^\n]*(\bspin\b|blockhog)", log()[k:]): raise RuntimeError("a program went on after its owner signed out")
        nothing_left(n)
        # Four people at a time: a fifth is told whose session ends for it, and signs in with the next try.
        n = q.mark(); q.mon("sendkey meta_l-l", 0.4); require(r"lock: screen locked", n)
        choose("admin"); enter("admin", "0000")
        for who, pin in (("carol", "3333"), ("dave", "4444")): q.run(f"enrol {who} {pin}", rf"out: [^\n]*created {who}", 30)
        def full(who, pin, whose):
            n = q.mark(); q.mon("sendkey meta_l-l", 0.4); require(r"lock: screen locked", n)
            choose(who)
            n = q.mark(); q.type(pin)
            require(r"session: \d+ KiB of heap free or cached, \d+ session\(s\) in the background; a sign-in now ends one", n)
            require(r"frame: ", n, 10); q.shot("sessions-full-" + who)
            if re.search(r"lock: signed in|session: ended", log()[n:]): raise RuntimeError("somebody's session ended without a word")
            enter(who, pin)
            require(rf"session: ended uid {whose} \(\d+ process\(es\)\)", n)
            nothing_left(n)
        n = q.mark(); q.mon("sendkey meta_l-l", 0.4); require(r"lock: screen locked", n)
        choose("carol"); n = enter("carol", "3333")
        require(r"session: carol at the screen, 3 session\(s\) in the background", n)
        full("dave", "4444", 1001)
        k = q.mark(); q.run("sessions", r"out: [^\n]*4 session\(s\) signed in")
        # With nobody in the background it is the session at the screen that ends, and a recording with it.
        out("dave", 3)
        choose("admin"); enter("admin", "0000")
        for who in ("alice", "carol"): q.run(f"sessions end {who}", rf"out: [^\n]*ended {who}'s session")
        demo()
        q.click(300, 300); time.sleep(0.6)
        q.run("kselftest fault sessionroom 1 2", r"fault: ")
        q.run("record /public/heard.wav 60", r"out: [^\n]*recording 60 s from the ", 20)
        n = q.mark()
        full("alice", ALICE_PIN, 0)
        require(r"audio: recorded \d+ ms \(\d+ bytes, peak \d+\) into /public/heard\.wav", n)
        require(r"session: alice at the screen, 0 session\(s\) in the background", n)
        q.run("tasks", r"out: [^\n]*desktopd")
        q.shot("sessions-alice-alone")
        # `become`: the program windows of the person before are set aside, and are back with them.
        sid = demo()
        q.click(300, 300); time.sleep(0.6)
        q.run("run spin", r"proc: spin\[(\d+)\]: running until ended")
        def become(who, pin, wm, count):
            n = q.mark(); q.type(f"become {who} {pin}")
            require(rf"wm: 1 program window\(s\) of alice {wm}", n, 30)
            q.run("whoami", r"out: [^\n]*" + who)
            if windows() != count: raise RuntimeError(f"{windows()} windows after becoming {who}, not {count}")
        become("bob", "2222", "set aside", 2)
        q.shot("sessions-become-bob")
        become("alice", ALICE_PIN, "back", 3)
        become("bob", "2222", "set aside", 2)
        # Signing out ends all that was started here, by whomever.
        n = out("bob", 0)
        require(rf"surface: {sid} of pid \d+ gone", n)
        require(r"session: ended uid 1000 there too \(\d+ process\(es\)\)", n)
    finally:
        q.quit()


if os.environ.get("ONLY") == "sessions":
    sessions_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("FAST USER SWITCHING SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "attest":
    attest_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("ATTEST SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "audit":
    audit_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("AUDIT SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "sandbox":
    sandbox_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SANDBOX SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "backup":
    backup_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("BACKUP SMOKE PASSED")
    sys.exit(1 if failures else 0)

def sasbay_smoke():
    """Drive bays on a SAS controller (QEMU's LSI MegaRAID SAS 2108, megasas-gen2): a disk present at boot is
    served by the ring-3 megasas driver; disks plugged into the controller while running (device_add scsi-hd) are
    found by the driver's disk-list scan, offered to devd, mounted, then ejected and pulled (device_del), or
    pulled while still mounted."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"SAS bay workflow did not reach {pat!r}")
        return m
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    imgs = {}
    for name, label in (("boot", "SASBOOT"), ("hot", "SASHOT"), ("card", "SASCARD")):
        img = f"target/sasbay-{name}.img"
        if os.path.exists(img): os.remove(img)
        subprocess.run(f"truncate -s 32M {img} && mkfs.fat -F 16 -n {label} {img} >/dev/null", shell=True, check=True)
        with open("target/sasbay-note.txt", "w") as f: f.write(f"on the {name} SAS disk\n")
        subprocess.run(["mcopy", "-i", img, "target/sasbay-note.txt", "::/note.txt"], check=True, env=env)
        imgs[name] = img
    root = "target/sasbay-root.img"
    with open(root, "wb") as image: image.truncate(48 * 1024 * 1024)
    q = Qemu("sasbay", DISK=root, args=["-device", "megasas-gen2,id=sas0",
        "-device", "pcie-root-port,id=rp1,chassis=1,slot=1", "-global", "ICH9-LPC.acpi-pci-hotplug-with-bridge-support=off",
        "-drive", f"if=none,id=sasboot,format=raw,file={imgs['boot']}",
        "-device", "scsi-hd,bus=sas0.0,scsi-id=1,drive=sasboot,id=sasdisk1"])
    try:
        require(r"drivers: started megasas for \S+ LSI MegaRAID SAS controller as pid \d+", 0, 240)
        require(r"  sas1: QEMU\s+QEMU HARDDISK\s+32 MiB \(512 B sectors, SAS target 1\), served by the ring-3 megasas driver", 0, 60)
        require(r"storage: sas bay \S+ watched for disks arriving and leaving \(1 now\)", 0, 60)
        require(r'vfs: mounted FAT16 "SASBOOT" sas1 at /media/sasboot', 0, 60)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("become admin 0000", r"signed in as admin")
        q.run("read /media/sasboot/note.txt", r"out: on the boot SAS disk")
        q.run("put /media/sasboot/from-aurora.txt written over SAS", r"out: wrote")
        # A disk plugged in while running: found by the driver's scan, chosen by devd, mounted, used, ejected, pulled.
        for round in (1, 2):
            n = q.mark()
            q.mon(f"drive_add 0 if=none,file={imgs['hot']},format=raw,id=sashot{round}", 0.3)
            reply = q.mon(f"device_add scsi-hd,bus=sas0.0,scsi-id=3,drive=sashot{round},id=sasdisk3", 1.0)
            if re.search(r"(?i)error|duplicate|failed", reply): failures.append(f"round {round}: device_add refused: {reply.strip()[-200:]}")
            require(r"storage: sas3 arrived in its bay: QEMU\s+QEMU HARDDISK\s+\(32 MiB\)", n, 30)
            require(r"devd: sas3 \(QEMU_+QEMU_HARDDISK[^)]*, 32 MiB\) arrived in a drive bay: a SAS disk; binding sas-disk", n, 10)
            require(r"storage: sas3 gets sas-disk \(chosen by devd\)", n, 10)
            require(r'vfs: mounted FAT16 "SASHOT" sas3 at /media/sashot', n, 30)
            q.run("read /media/sashot/note.txt", r"out: on the hot SAS disk")
            q.run(f"put /media/sashot/round{round}.txt written in round {round}", r"out: wrote")
            n = q.mark()
            if round == 1:
                # Ejected first: synced, then pulled.
                q.run("eject sashot", r"out: [^\n]*synced and detached from /media/sashot")
                q.mon("device_del sasdisk3", 1.0)
                require(r"storage: sas3 left its bay; nothing was mounted from it", n, 30)
            else:
                # Pulled while mounted: its volume is dropped.
                q.run("sync")
                q.mon("device_del sasdisk3", 1.0)
                require(r"storage: sas3 left its bay, /media/sashot removed", n, 30)
            time.sleep(1)
            q.run("read /media/sashot/note.txt", r"out: [^\n]*(no such|not found|denied)")
        q.run("read /media/sasboot/from-aurora.txt", r"out: written over SAS")
        # Whole controller cards in a PCIe hot-plug slot (stage 3): devd chooses the card's driver, its disks
        # become a drive bay of their own (named sasb<target>, as sas<target> is taken), and the slot's eject
        # button syncs and unmounts every disk on the card before the slot's power goes off.
        require(r"hotplug: PCIe slot \S+ \(bus \w+\) watched for drives", 0, 10)
        n = q.mark()
        reply = q.mon("device_add megasas-gen2,bus=rp1,id=hpcard", 1.0)
        if re.search(r"(?i)error|failed", reply): failures.append(f"card: device_add refused: {reply.strip()[-200:]}")
        require(r"devd: 1000:0079 in hot-plug slot \S+ is a MegaRAID SAS controller card; binding megasas", n, 30)
        require(r"hotplug: slot \S+: device 1000:0079 gets megasas \(chosen by devd\)", n, 10)
        require(r"hotplug: SAS controller in slot \S+ is drive bay sas \(disks named sasb<target>\)", n, 30)
        n = q.mark()
        q.mon(f"drive_add 0 if=none,file={imgs['card']},format=raw,id=sascard", 0.3)
        q.mon("device_add scsi-hd,bus=hpcard.0,scsi-id=4,drive=sascard,id=carddisk", 1.0)
        require(r"devd: sasb4 \([^)]*\) arrived in a drive bay: a SAS disk; binding sas-disk", n, 30)
        require(r'vfs: mounted FAT16 "SASCARD" sasb4 at /media/sascard', n, 30)
        q.run("read /media/sascard/note.txt", r"out: on the card SAS disk")
        q.run("put /media/sascard/card.txt written to a hot-plugged card", r"out: wrote")
        n = q.mark()
        q.mon("device_del hpcard", 1.0)
        require(r"hotplug: megasas card ejected from slot \S+: 1 disk\(s\), 1 volume\(s\) synced and unmounted \(/media/sascard\)", n, 30)
        time.sleep(2)
        q.run("read /media/sascard/note.txt", r"out: [^\n]*(no such|not found|denied)")
        # A SATA controller card with no disks on it, in the same slot.
        n = q.mark()
        q.mon("device_add ich9-ahci,bus=rp1,id=hpahci", 1.0)
        require(r"devd: 8086:2922 in hot-plug slot \S+ is a SATA \(AHCI\) controller card; binding ahci", n, 30)
        require(r"hotplug: SATA controller in slot \S+ is drive bay sata \(disks named satab<target>\)", n, 30)
        n = q.mark()
        q.mon("device_del hpahci", 1.0)
        require(r"hotplug: ahci card ejected from slot \S+: 0 disk\(s\), 0 volume\(s\) synced and unmounted", n, 30)
        if re.search(r"(?i)panic|page fault in kernel|double fault|\[fail\]", log()): failures.append("a kernel fault or [fail] line during the SAS bay test")
    finally:
        q.quit()
    for img, want in ((imgs["boot"], "from-aurora.txt"), (imgs["hot"], "round1.txt"), (imgs["card"], "card.txt")):
        ls = subprocess.run(["mdir", "-i", img, "::/"], capture_output=True, text=True, env=env).stdout
        if want.split(".")[0].upper() not in ls.upper() and want not in ls: failures.append(f"host: {want} missing from {img}")
    r = subprocess.run(["fsck.fat", "-n", imgs["hot"]], capture_output=True, text=True)
    print("host fsck.fat -n (hot SAS disk):", (r.stdout + r.stderr).strip().splitlines()[-1] if (r.stdout + r.stderr).strip() else r.returncode)

class VncHead:
    """A minimal VNC client on one head of the display (QEMU -vnc ...,display=ID,head=N): connecting to and disconnecting a
    monitor from that output is a desktop-size request (RFB SetDesktopSize), WxH for a monitor, 0x0 for none,
    which QEMU passes to virtio-gpu as its display event, as HDMI/DisplayPort hot-plug detect would."""
    def __init__(self, path):
        import socket, struct
        self.struct = struct
        for _ in range(50):
            try:
                self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); self.s.connect(path); break
            except OSError: time.sleep(0.2)
        self.s.settimeout(5)
        ver = self.read(12)
        if not ver.startswith(b"RFB "): raise RuntimeError(f"VNC: not an RFB server: {ver!r}")
        self.s.sendall(b"RFB 003.008\n")
        n = self.read(1)[0]; types = self.read(n)
        if 1 not in types: raise RuntimeError(f"VNC: no 'None' security type offered: {list(types)}")
        self.s.sendall(bytes([1]))
        if struct.unpack(">I", self.read(4))[0] != 0: raise RuntimeError("VNC: security handshake refused")
        self.s.sendall(bytes([1]))  # shared
        w, h = struct.unpack(">HH", self.read(4)); self.read(16); nl = struct.unpack(">I", self.read(4))[0]; self.read(nl)
        self.size = (w, h)
        # Ask for ExtendedDesktopSize (-308) so the server answers resize requests.
        self.s.sendall(struct.pack(">BxHi", 2, 1, -308))
    def read(self, n):
        b = b""
        while len(b) < n:
            c = self.s.recv(n - len(b))
            if not c: raise RuntimeError("VNC: connection closed")
            b += c
        return b
    def monitor(self, w, h):
        st = self.struct
        self.s.sendall(st.pack(">BxHHBx", 251, w, h, 1) + st.pack(">IHHHHI", 0, 0, 0, w, h, 0))
    def close(self):
        try: self.s.close()
        except OSError: pass

def monitors_smoke():
    """Display hot plug on virtio-gpu's second output: a monitor connected (devd chooses what it shows; by
    default the desktop extends onto it, right of the primary output), a window dragged across the edge onto
    it, the role switched to mirror with `display 1 mirror`, the monitor disconnected (the output is turned
    off and the desktop shrinks back), connected again in another mode (devd keeps the choice), switched
    back with `display 1 extend`, one too small to use, then the monitor placed left of the primary output
    (`display 1 left`) with the Terminal dragged across the left edge, then above it (`display 1 above`) with
    the Terminal dragged down across the top edge, and last a restart with the monitor connected (devd decides
    it at start-up too, restoring the placement above from /etc/aura/displays). Before the restart, a third
    output: a monitor on output 2 extends the desktop right of the primary output, is moved right of output 1
    (`display 2 right of 1`) with the Terminal dragged onto it, takes output 1's place when that monitor is
    disconnected (shown again from its new column of the screen buffer), and stays when it comes back."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"monitor hot plug did not reach {pat!r}")
        return m
    def differs(a, b, box):
        """Share of pixels in `box` (x0, y0, x1, y1) that differ clearly between two screendumps."""
        from PIL import Image, ImageChops
        ia, ib = Image.open(f"target/shots/{a}.ppm").convert("L").crop(box), Image.open(f"target/shots/{b}.ppm").convert("L").crop(box)
        d = ImageChops.difference(ia, ib)
        px = d.get_flattened_data() if hasattr(d, "get_flattened_data") else d.getdata()
        return sum(1 for v in px if v > 24) / max(1, (box[2] - box[0]) * (box[3] - box[1]))
    root = "target/monitors-root.img"
    if os.path.exists(root): os.remove(root)
    sock = os.path.abspath("target/vnc-head1.sock")
    sock2 = os.path.abspath("target/vnc-head2.sock")
    for f in (sock, sock2):
        if os.path.exists(f): os.remove(f)
    q = Qemu("monitors", BOOT="media", VGA="virtio", VGA_OUTPUTS="3", DISK=root,
             args=["-vnc", f"unix:{sock},display=gpu0,head=1,id=vnc1", "-vnc", f"unix:{sock2},display=gpu0,head=2,id=vnc2"])
    v = v2 = None
    try:
        require(r"\[ ok \] virtio-gpu: 3 scanouts; the desktop is mirrored on scanout 1", 0, 240)
        require(r"frame: [^\n]*locked=true", 0, 240)
        q.home()
        signin(q)
        time.sleep(1)
        v = VncHead(sock)
        v2 = VncHead(sock2)
        v2.monitor(0, 0)
        def extended(n, w, h2):
            require(rf"display: output 1 extends the desktop \({w}x{h2} right of the primary output; chosen by devd\)", n, 20)
            require(rf"virtio-gpu: scanout 1 extends the desktop \({w}x{h2} at x=1280 in the screen buffer\)", n, 10)
            require(rf"wm: desktop extended to {1280 + w}x800 \(second output {w}x{h2} at x=1280\)", n, 10)
        for rnd, (w, h) in enumerate(((1024, 768), (800, 600)), 1):
            h2 = min(h, 800)
            n = q.mark()
            v.monitor(w, h)
            require(rf"virtio-gpu: a display was connected to scanout 1 \({w}x{h}\); asking what it shows", n, 20)
            require(rf"display: a monitor was connected to output 1 \({w}x{h}\)", n, 10)
            if rnd == 1:
                require(rf"devd: display1 \({w}x{h}\) connected: a monitor; binding extend", n, 10)
                extended(n, w, h2)
            else:
                # devd kept the user's choice from round 1.
                require(rf"devd: display1 \({w}x{h}\) connected: a monitor; binding mirror \(as chosen before\)", n, 10)
                require(r"display: output 1 mirrors the desktop \(chosen by devd\)", n, 10)
                require(rf"virtio-gpu: scanout 1 mirrors the desktop \({w}x{h}\)", n, 10)
                n = q.mark()
                q.run("display 1 extend", r"out: [^\n]*display: output 1: extend asked of devd")
                require(r"devd: display1 set to extend by the user", n, 10)
                extended(n, w, h2)
            time.sleep(1.5)
            q.mon(f"screendump target/shots/monitors-{rnd}.ppm gpu0 1", 1.0)  # output 1 itself
            check_lit(f"monitors-{rnd}")
            if rnd == 1:
                # The Terminal's title bar dragged 1100 px right: the window now spans the edge, most of it on
                # output 1, where the wallpaper was.
                n = q.mark()
                q.drag(300, 78, 1400, 78, steps=12)
                m = require(r"wm: moved Terminal to (\d+),(\d+)", n, 10)
                if int(m.group(1)) < 1100: failures.append(f"monitors: Terminal moved only to x={m.group(1)}; the pointer did not cross onto output 1")
                time.sleep(1.5)
                q.mon("screendump target/shots/monitors-1-window.ppm gpu0 1", 1.0)
                check_lit("monitors-1-window")
                time.sleep(0.5)
                share = differs("monitors-1", "monitors-1-window", (0, 120, 400, 420))
                print(f"host: output 1 changed in {share:.0%} of the area the Terminal moved onto")
                # The dark Terminal over the night wallpaper: about a quarter of the pixels change clearly; none would
                # if output 1 had not followed.
                if share < 0.1: failures.append(f"monitors: output 1 did not show the window dragged onto it ({share:.0%} changed)")
                # The outputs and their roles, then output 1 switched to mirror.
                q.run("display", rf"out: \s*output 1\s+{w}x{h}\s+extends the desktop, {w}x{h2} right of output 0")
                n = q.mark()
                q.run("display 1 mirror", r"out: [^\n]*display: output 1: mirror asked of devd")
                require(r"devd: display1 set to mirror by the user; kept for monitors connected to it", n, 10)
                require(r"display: output 1 mirrors the desktop \(chosen by devd\)", n, 10)
                require(r"display: the desktop is 1280x800 again", n, 10)
                require(rf"virtio-gpu: scanout 1 mirrors the desktop \({w}x{h}\)", n, 10)
                require(r"wm: extended display gone; desktop is 1280x800", n, 10)
                time.sleep(1.5)
                q.mon("screendump target/shots/monitors-1-mirror.ppm gpu0 1", 1.0)
                q.mon("screendump target/shots/monitors-0-mirror.ppm gpu0 0", 1.0)
                check_lit("monitors-1-mirror")
                time.sleep(0.5)
                same = differs("monitors-0-mirror", "monitors-1-mirror", (0, 30, w, h))
                print(f"host: mirrored output 1 differs from output 0 in {same:.0%} of its area")
                if same > 0.05: failures.append(f"monitors: output 1 does not mirror output 0 ({same:.0%} differs)")
            n = q.mark()
            v.monitor(0, 0)
            require(r"virtio-gpu: the display on scanout 1 was disconnected; scanout turned off", n, 20)
            require(r"display: the monitor on output 1 was disconnected; the driver turned the output off", n, 10)
            if rnd == 2:
                require(r"display: the desktop is 1280x800 again", n, 10)
                require(r"wm: extended display gone; desktop is 1280x800", n, 10)
        # A monitor too small for the desktop: devd leaves it dark.
        n = q.mark()
        v.monitor(160, 120)
        require(r"devd: display1 \(160x120\) connected, too small to show the desktop; left dark", n, 20)
        require(r"display: devd chose to leave output 1 dark", n, 10)
        require(r"virtio-gpu: scanout 1 left dark, as devd chose", n, 10)
        n = q.mark(); v.monitor(0, 0)
        require(r"display: the monitor on output 1 was disconnected", n, 20)
        # The monitor again, then placed left of the primary output: the Terminal dragged across the left edge
        # shows at the right side of output 1.
        n = q.mark()
        v.monitor(1024, 768)
        require(r"devd: display1 \(1024x768\) connected: a monitor; binding extend \(as chosen before\)", n, 20)
        require(r"wm: desktop extended to 2304x800", n, 10)
        time.sleep(1)
        # The test's idea of the pointer drifted where the guest clamped it at an edge: pin it again while the
        # desktop's leftmost x is still 0.
        q.home()
        n = q.mark()
        q.run("display 1 left", r"out: [^\n]*display: output 1: extend-left asked of devd")
        require(r"devd: display1 set to extend-left by the user", n, 10)
        require(r"devd: display choices saved in /etc/aura/displays", n, 10)
        require(r"display: output 1 now extends the desktop left of the primary output \(chosen by devd\)", n, 10)
        require(r"wm: desktop extended to 2304x800 \(second output 1024x768 left of the primary, x=-1024\.\.0\)", n, 10)
        q.run("display", r"out: \s*output 1\s+1024x768\s+extends the desktop, 1024x768 left of output 0")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-left.ppm gpu0 1", 1.0)
        n = q.mark()
        m = re.findall(r"wm: moved Terminal to (-?\d+),(\d+)", log())
        tx = int(m[-1][0]) if m else 40
        # To x = -500: across the primary output's left edge, most of it on output 1 (its x 524..1024).
        q.drag(tx + 300, 78, -200, 78, steps=12)
        m = require(r"wm: moved Terminal to (-?\d+),(\d+)", n, 10)
        if not -560 <= int(m.group(1)) <= -440: failures.append(f"monitors: Terminal moved to x={m.group(1)}, not across the left edge to -500")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-left-window.ppm gpu0 1", 1.0)
        time.sleep(0.5)
        share = differs("monitors-left", "monitors-left-window", (624, 120, 1024, 420))
        print(f"host: the left output changed in {share:.0%} of the area the Terminal moved onto")
        if share < 0.1: failures.append(f"monitors: the left output did not show the window dragged onto it ({share:.0%} changed)")
        # Above the primary output: the Terminal, on output 1, goes with it; then dragged down across the top
        # edge. The pointer is first pinned in the primary output's bottom-right corner (the path from there to
        # the Terminal stays on the outputs, so the test and the guest agree on where it is).
        for _ in range(3):
            for _ in range(15): q.mon("mouse_move 100 100", 0.02)
            time.sleep(0.5)
        q.pos = (1279, 799)
        n = q.mark()
        q.run("display 1 above", r"out: [^\n]*display: output 1: extend-above asked of devd")
        require(r"devd: display1 set to extend-above by the user", n, 10)
        require(r"devd: display choices saved in /etc/aura/displays", n, 10)
        require(r"display: output 1 now extends the desktop above the primary output \(chosen by devd\)", n, 10)
        require(r"wm: desktop extended to 1280x1568 \(second output 1024x768 above the primary, y=-768\.\.0\)", n, 10)
        m = require(r"wm: moved Terminal to (-?\d+),(-?\d+)", n, 10)
        tx, ty = int(m.group(1)), int(m.group(2))
        if not (0 <= tx < 1024 and -768 <= ty < 0): failures.append(f"monitors: the Terminal went to {tx},{ty}, not onto the output above")
        q.run("display", r"out: \s*output 1\s+1024x768\s+extends the desktop, 1024x768 above output 0")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-above.ppm gpu0 1", 1.0)
        n = q.mark()
        q.drag(tx + 200, ty + 14, tx + 200, -186, steps=10)
        m = require(r"wm: moved Terminal to (-?\d+),(-?\d+)", n, 10)
        if not -260 <= int(m.group(2)) <= -140: failures.append(f"monitors: Terminal moved to y={m.group(2)}, not across the top edge to -200")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-above-window.ppm gpu0 1", 1.0)
        time.sleep(0.5)
        box = (max(0, tx + 100), ty + 768 + 60, 1024, ty + 768 + 360)
        share = differs("monitors-above", "monitors-above-window", box)
        print(f"host: the output above changed in {share:.0%} of the area the Terminal left")
        if share < 0.1: failures.append(f"monitors: the output above did not follow the window dragged off it ({share:.0%} changed)")
        # A third output: a monitor on output 2 extends the desktop right of the primary output, from the screen
        # buffer's column after output 1's (1280 + 1024).
        n = q.mark()
        v2.monitor(800, 600)
        require(r"display: a monitor was connected to output 2 \(800x600\)", n, 20)
        require(r"devd: display2 \(800x600\) connected: a monitor; binding extend", n, 10)
        require(r"display: output 2 extends the desktop \(800x600 right of the primary output; chosen by devd\)", n, 10)
        require(r"virtio-gpu: scanout 2 extends the desktop \(800x600 at x=2304 in the screen buffer\)", n, 10)
        require(r"wm: desktop extended to 2080x1568 \(2 extended outputs: 1024x768 above the primary at 0,-768; 800x600 right of the primary at 1280,0\)", n, 10)
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-three.ppm gpu0 2", 1.0)
        check_lit("monitors-three")
        # Right of output 1 (the one above the primary output): the place is beside another extended output.
        n = q.mark()
        q.run("display 2 right of 1", r"out: [^\n]*display: output 2: extend-right-1 asked of devd")
        require(r"devd: display2 set to extend-right-1 by the user", n, 10)
        require(r"display: output 2 now extends the desktop right of output 1 \(chosen by devd\)", n, 10)
        require(r"wm: desktop extended to 1824x1568 \(2 extended outputs: 1024x768 above the primary at 0,-768; 800x600 right of output 1 at 1024,-768\)", n, 10)
        q.run("display", r"out: \s*output 2\s+800x600\s+extends the desktop, 800x600 right of output 1")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-three-right.ppm gpu0 2", 1.0)
        check_lit("monitors-three-right")
        # The Terminal, on output 1 since the last drag, dragged up and right across the edge onto output 2 (x
        # 1024..1824, y -768..-168), to 1150,-600: the path crosses where the two outputs touch.
        m = re.findall(r"wm: moved Terminal to (-?\d+),(-?\d+)", log())
        tx, ty = (int(m[-1][0]), int(m[-1][1])) if m else (0, -200)
        n = q.mark()
        q.drag(q.pos[0], q.pos[1], q.pos[0] + (1150 - tx), q.pos[1] + (-600 - ty), steps=12)
        m = require(r"wm: moved Terminal to (-?\d+),(-?\d+)", n, 10)
        if not (1050 <= int(m.group(1)) <= 1250 and -700 <= int(m.group(2)) <= -500): failures.append(f"monitors: Terminal moved to {m.group(1)},{m.group(2)}, not onto output 2 (1150,-600)")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-three-window.ppm gpu0 2", 1.0)
        time.sleep(0.5)
        wy = int(m.group(2)) + 768
        share = differs("monitors-three-right", "monitors-three-window", (140, max(0, wy + 40), 600, min(600, wy + 300)))
        print(f"host: output 2 changed in {share:.0%} of the area the Terminal moved onto")
        if share < 0.1: failures.append(f"monitors: output 2 did not show the window dragged onto it ({share:.0%} changed)")
        # Output 1 disconnected: output 2 takes its place, right of the primary output, and is shown again from
        # the first column of the screen buffer.
        n = q.mark()
        v.monitor(0, 0)
        require(r"display: the monitor on output 1 was disconnected", n, 20)
        require(r"display: output 1 no longer extends the desktop; windows on it move onto the other outputs", n, 10)
        require(r"virtio-gpu: scanout 2 extends the desktop \(800x600 at x=1280 in the screen buffer\)", n, 10)
        require(r"wm: desktop extended to 2080x800 \(second output 800x600 at x=1280\)", n, 10)
        # The Terminal went with output 2: from 1150,-600 (126,168 on it) to 1406,168.
        m = require(r"wm: moved Terminal to (-?\d+),(-?\d+)", n, 10)
        if not (1356 <= int(m.group(1)) <= 1456 and 118 <= int(m.group(2)) <= 218): failures.append(f"monitors: the Terminal went to {m.group(1)},{m.group(2)}, not with output 2 to 1406,168")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-three-moved.ppm gpu0 2", 1.0)
        check_lit("monitors-three-moved")
        # Output 1 back: above the primary output again (devd's choice), in the column after output 2's.
        n = q.mark()
        v.monitor(1024, 768)
        require(r"devd: display1 \(1024x768\) connected: a monitor; binding extend-above \(as chosen before\)", n, 20)
        require(r"display: output 1 extends the desktop \(1024x768 above the primary output; chosen by devd\)", n, 10)
        require(r"virtio-gpu: scanout 1 extends the desktop \(1024x768 at x=2080 in the screen buffer\)", n, 10)
        require(r"wm: desktop extended to 2080x1568 \(2 extended outputs: 800x600 right of the primary at 1280,0; 1024x768 above the primary at 0,-768\)", n, 10)
        # Output 2 moved along the primary output's edge: 200 pixels down, its windows with it; devd keeps that.
        n = q.mark()
        q.run("display 2 right by 200", r"out: [^\n]*display: output 2: extend-p200 asked of devd")
        require(r"devd: display2 set to extend-p200 by the user", n, 10)
        require(r"display: output 2 now extends the desktop right of the primary output and 200 down \(chosen by devd\)", n, 10)
        require(r"wm: desktop extended to 2080x1568 \(2 extended outputs: [^\n]*800x600 right of the primary at 1280,200", n, 10)
        q.run("display", r"out: \s*output 2\s+800x600\s+extends the desktop, 800x600 right of output 0 and 200 down")
        m = require(r"wm: moved Terminal to (-?\d+),(-?\d+)", n, 10)
        if not 318 <= int(m.group(2)) <= 418: failures.append(f"monitors: the Terminal went to y={m.group(2)}, not down with output 2 to 368")
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-three-along.ppm gpu0 2", 1.0)
        check_lit("monitors-three-along")
        # Output 2 unplugged before the restart (the restart checks output 1 alone).
        n = q.mark()
        v2.monitor(0, 0)
        require(r"display: the monitor on output 2 was disconnected", n, 20)
        require(r"wm: desktop extended to 1280x1568 \(second output 1024x768 above the primary", n, 10)
        # A restart with the monitor connected: the driver reports it at start-up, and the new devd restores the
        # choice from its file, so the desktop extends above the primary output again.
        n = q.mark()
        q.mon("system_reset", 1.0)
        require(r"virtio-gpu: a display was connected at start to scanout 1 \(1024x768\); asking what it shows", n, 240)
        require(r"devd: 2 display choice\(s\) from /etc/aura/displays", n, 60)
        require(r"devd: display1 \(1024x768\) connected: a monitor; binding extend-above \(as chosen before\)", n, 60)
        require(r"display: output 1 extends the desktop \(1024x768 above the primary output; chosen by devd\)", n, 20)
        require(r"wm: desktop extended to 1280x1568 \(second output 1024x768 above the primary", n, 20)
        require(r"frame: [^\n]*locked=true", n, 60)
        time.sleep(2)
        q.mon("screendump target/shots/monitors-boot.ppm gpu0 1", 1.0)
        # Locked: the extended output is dark until someone signs in.
        if lit("target/shots/monitors-boot.ppm") > 0.05: failures.append("monitors: the extended output shows something while the screen is locked")
        q.home()
        signin(q)
        time.sleep(1.5)
        q.mon("screendump target/shots/monitors-boot-in.ppm gpu0 1", 1.0)
        check_lit("monitors-boot-in")
        if re.search(r"(?i)panic|page fault in kernel|double fault|\[fail\] virtio-gpu", log()): failures.append("a fault during monitor hot plug")
    finally:
        if v: v.close()
        if v2: v2.close()
        q.quit()

if os.environ.get("ONLY") == "monitors":
    os.makedirs("target/shots", exist_ok=True)
    monitors_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("MONITOR HOT PLUG SMOKE PASSED")
    sys.exit(1 if failures else 0)

class FakeBmc:
    """A BMC for QEMU's ipmi-bmc-extern, on a Unix socket QEMU connects to (the OpenIPMI "VM" serial protocol):
    two power-supply bays and three fans whose state the test changes while the guest runs, as a technician
    pulling and inserting parts would. It answers Get Device ID, Reserve SDR, Get SDR and Get Sensor Reading."""
    MSG, CMD, ESC = 0xA0, 0xA1, 0xAA
    def __init__(self, path):
        import socket, threading
        self.lock = threading.Lock()
        # PSU: present, failed, input lost. Fan: raw reading (x50 RPM), None when absent.
        self.psu = {0x10: [True, False, False], 0x11: [False, False, False]}
        self.fan = {0x20: 96, 0x21: 100, 0x22: 104}
        self.sdr = [self.compact(0, 0x10, "PSU1", 1), self.compact(1, 0x11, "PSU2", 2),
                    self.full(2, 0x20, "FAN1", 1), self.full(3, 0x21, "FAN2", 2), self.full(4, 0x22, "FAN3", 3)]
        self.asked = 0
        if os.path.exists(path): os.remove(path)
        self.srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); self.srv.bind(path); self.srv.listen(1)
        threading.Thread(target=self.serve, daemon=True).start()
    @staticmethod
    def compact(rid, num, name, inst):
        body = [0x20, 0, num, 0x0A, inst, 0x7F, 0x40, 0x08, 0x6F] + [0] * 17 + [0xC0 | len(name)] + list(name.encode())
        return [rid & 0xFF, rid >> 8, 0x51, 0x02, len(body)] + body
    @staticmethod
    def full(rid, num, name, inst):
        body = [0x20, 0, num, 0x1D, inst, 0x7F, 0x48, 0x04, 0x01] + [0] * 6 + [0, 18, 0, 0, 50, 0, 0, 0, 0, 0x00] + [0] * 17 + [0xC0 | len(name)] + list(name.encode())
        return [rid & 0xFF, rid >> 8, 0x51, 0x01, len(body)] + body
    def serve(self):
        try:
            c, _ = self.srv.accept()
        except OSError:
            return
        buf, esc = [], False
        while True:
            try: data = c.recv(4096)
            except OSError: return
            if not data: return
            for ch in data:
                if ch == self.MSG:
                    if len(buf) >= 4 and sum(buf) & 0xFF == 0:
                        c.sendall(self.answer(buf[:-1]))
                    buf = []
                elif ch == self.CMD: buf = []
                elif ch == self.ESC: esc = True
                else:
                    buf.append(ch & ~0x10 if esc else ch); esc = False
    def answer(self, m):
        msg_id, netfn, cmd, data = m[0], m[1] >> 2, m[2], m[3:]
        cc, out = 0, []
        with self.lock:
            self.asked += 1
            if (netfn, cmd) == (0x06, 0x01): out = [0x20, 0x01, 0x02, 0x10, 0x02, 0x8F, 0x57, 0x01, 0x00, 0x01, 0x00]
            elif (netfn, cmd) == (0x0A, 0x22): out = [0x01, 0x00]
            elif (netfn, cmd) == (0x0A, 0x23) and len(data) >= 6:
                rid, off, cnt = data[2] | data[3] << 8, data[4], data[5]
                if rid >= len(self.sdr): cc = 0xCB
                else:
                    nxt = rid + 1 if rid + 1 < len(self.sdr) else 0xFFFF
                    out = [nxt & 0xFF, nxt >> 8] + self.sdr[rid][off:off + min(cnt, 16)]
            elif (netfn, cmd) == (0x04, 0x2D) and data:
                n = data[0]
                if n in self.psu:
                    pres, fail, lost = self.psu[n]
                    out = [0, 0xC0, (1 if pres else 0) | (2 if fail else 0) | (8 if lost else 0), 0x80]
                elif n in self.fan:
                    raw = self.fan[n]
                    out = [0, 0xE0, 0, 0x80] if raw is None else [raw, 0xC0, 0, 0x80]
                else: cc = 0xCB
            else: cc = 0xC1
        rsp = [msg_id, ((netfn | 1) << 2) | (m[1] & 3), cmd, cc] + out
        rsp.append(-sum(rsp) & 0xFF)
        b = bytearray()
        for x in rsp:
            if x in (self.MSG, self.CMD, self.ESC): b += bytes([self.ESC, x | 0x10])
            else: b.append(x)
        b.append(self.MSG)
        return bytes(b)
    def set_psu(self, n, present=None, failed=None, lost=None):
        with self.lock:
            s = self.psu[n]
            if present is not None: s[0] = present
            if failed is not None: s[1] = failed
            if lost is not None: s[2] = lost
    def set_fan(self, n, raw):
        with self.lock: self.fan[n] = raw
    def close(self):
        try: self.srv.close()
        except OSError: pass

def bmc_smoke():
    """Redundant power supplies and cooling fans behind a BMC (IPMI over KCS, QEMU's pci-ipmi-kcs with an
    external BMC played by the test): a power supply put into the empty bay, one losing its input and getting it
    back, one pulled; a fan stopping, pulled and replaced. devd names the role of each part that arrives."""
    def require(pat, after=0, t=60):
        m = wait_for(pat, after, t)
        if not m:
            raise RuntimeError(f"BMC workflow did not reach {pat!r}")
        return m
    root = "target/bmc-root.img"
    with open(root, "wb") as image: image.truncate(48 * 1024 * 1024)
    sock = os.path.abspath("target/bmc.sock")
    bmc = FakeBmc(sock)
    q = Qemu("bmc", DISK=root, args=["-chardev", f"socket,id=ipmi0,path={sock},reconnect-ms=1000",
                                     "-device", "ipmi-bmc-extern,id=bmc0,chardev=ipmi0", "-device", "pci-ipmi-kcs,bmc=bmc0"])
    try:
        require(r"drivers: started ipmi for \S+ IPMI KCS system interface \(BMC\) as pid \d+", 0, 240)
        require(r"ipmi: BMC device 32, firmware 2\.10, IPMI 2\.0, KCS at port", 0, 30)
        require(r"ipmi: 5 sensor\(s\) in the SDR: 2 power supply, 3 fan", 0, 30)
        require(r"bmc: \S+: 2 power supply bay\(s\), 3 fan\(s\), served by the ring-3 ipmi driver", 0, 30)
        require(r"\[warn\] power: 1 of 2 power supplies working; redundancy lost", 0, 10)
        require(r"\[ ok \] cooling: 3 of 3 fans turning \(FAN1 4800 RPM, FAN2 5000 RPM, FAN3 5200 RPM\)", 0, 10)
        require(r"frame: [^\n]*locked=true", 0, 240)
        time.sleep(2)
        # A second power supply into the empty bay.
        n = q.mark(); bmc.set_psu(0x11, present=True)
        require(r"bmc: power supply PSU2 was put in \(working\)", n, 20)
        require(r"devd: PSU2 put in \(working\): a redundant power supply; binding psu", n, 10)
        require(r"bmc: power supply PSU2 takes the psu role \(chosen by devd\)", n, 10)
        require(r"\[ ok \] power: 2 of 2 power supplies working; redundant", n, 10)
        # PSU1's cord pulled, then put back.
        n = q.mark(); bmc.set_psu(0x10, lost=True)
        require(r"\[warn\] bmc: power supply PSU1 has no input power", n, 20)
        require(r"\[warn\] power: 1 of 2 power supplies working; redundancy lost", n, 10)
        n = q.mark(); bmc.set_psu(0x10, lost=False)
        require(r"bmc: power supply PSU1 is working again", n, 20)
        require(r"\[ ok \] power: 2 of 2 power supplies working; redundant", n, 10)
        # PSU2 fails, then is pulled out.
        n = q.mark(); bmc.set_psu(0x11, failed=True)
        require(r"\[warn\] bmc: power supply PSU2 has failed", n, 20)
        n = q.mark(); bmc.set_psu(0x11, present=False, failed=False)
        require(r"\[warn\] bmc: power supply PSU2 was pulled out", n, 20)
        require(r"\[warn\] power: 1 of 2 power supplies working; redundancy lost", n, 10)
        # FAN2 stops, is pulled out, and a new one goes in.
        n = q.mark(); bmc.set_fan(0x21, 0)
        require(r"\[warn\] bmc: fan FAN2 stopped \(0 RPM\)", n, 20)
        require(r"\[warn\] cooling: 2 of 3 fans turning \(FAN1 4800 RPM, FAN3 5200 RPM\)", n, 10)
        n = q.mark(); bmc.set_fan(0x21, None)
        require(r"\[warn\] bmc: fan FAN2 was pulled out", n, 20)
        n = q.mark(); bmc.set_fan(0x21, 110)
        require(r"bmc: fan FAN2 was put in \(working\)", n, 20)
        require(r"devd: FAN2 put in \(working\): a cooling fan; binding fan", n, 10)
        require(r"bmc: fan FAN2 takes the fan role \(chosen by devd\)", n, 10)
        require(r"\[ ok \] cooling: 3 of 3 fans turning \(FAN1 4800 RPM, FAN2 5500 RPM, FAN3 5200 RPM\)", n, 10)
        print(f"  BMC answered {bmc.asked} IPMI requests")
        if re.search(r"(?i)panic|page fault in kernel|double fault|\[fail\] ipmi", log()): failures.append("a fault during the BMC test")
    finally:
        q.quit()
        bmc.close()

if os.environ.get("ONLY") == "bmc":
    bmc_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("BMC SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "sasbay":
    sasbay_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SAS BAY SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "hotswap":
    hotswap_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("HOT SWAP SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "storage":
    storage_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("STORAGE SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "fde":
    fde_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("FDE SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "acl":
    acl_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("ACL SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "entropy":
    entropy_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("ENTROPY SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "kaslr":
    kaslr_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("KASLR SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "sync-reclaim":
    sync_reclaim_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SYNC RECLAIM SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "swap-partition":
    swap_partition_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SWAP PARTITION SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "smp-memory":
    smp_memory_smoke()
    sync_reclaim_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SMP MEMORY SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "memory":
    memory_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("MEMORY MODEL SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "flush-order":
    flush_order_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("FLUSH ORDER SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "driver-recovery":
    driver_recovery_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("DRIVER RECOVERY SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "hostile-driver":
    hostile_driver_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("HOSTILE DRIVER SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "services":
    services_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SERVICES SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "process":
    process_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("PROCESS MODEL SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "task-manager":
    task_manager_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("TASK MANAGER SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "performance-live":
    import hashlib
    disk = "target/performance-live-unmounted.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    def digest():
        with open(disk, "rb") as image:
            return hashlib.file_digest(image, "sha256").digest()
    before = digest()
    q = Qemu("performance-live", DISK=disk, RUN_BUILD="0", BOOT="media", TEST_SERIAL="0",
             BOOTIMG=os.environ.get("BOOTIMG", "target/aurora-performance-live.img"))
    try:
        wait_for(r"performance-live: RAM-only diagnostic", timeout=60)
        m = wait_for(r"performance-live: cpu=Some\(([\d.]+)\) ram_used_bytes=(\d+) ram_total_bytes=(\d+) online_cpus=(\d+)", timeout=60)
        if not m or not (0 <= float(m[1]) <= 100 and 0 < int(m[2]) <= int(m[3]) and int(m[4]) == 2):
            failures.append("invalid live telemetry")
        if "[ ok ] First frame presented" not in log() or re.search(r"\[ ok \] (AHCI|nvme|usb:|dhcp:)", log()):
            failures.append("live diagnostics did not meet RAM-only presentation requirements")
        q.shot("task-manager-performance-live")
    finally:
        q.quit()
    if digest() != before:
        failures.append("RAM-only boot modified the attached blank disk")
    print_limits(); print("FAILURES:", failures) if failures else print("RAM-ONLY PERFORMANCE SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "native-probe":
    native_probe_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("NATIVE PROBE SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "security-smoke":
    security_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SECURITY SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "secure-boot":
    secure_boot_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("OVMF SECURE BOOT SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "accounts":
    account_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("AUTHENTICATED FIRST-BOOT ENROLLMENT PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "screens":
    screens_smoke()
    print_limits(); print("FAILURES:", failures) if failures else print("SCREENS SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "icons":
    disk = "target/icons-smoke-root.img"
    with open(disk, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    q = Qemu("icons", DISK=disk)
    try:
        def require(pat, after=0):
            if not wait_for(pat, after, 45):
                raise RuntimeError("icon smoke did not reach the expected screen")

        require(r"lock: screen locked \(boot\)")
        require(r"frame: [^\n]*locked=true")
        q.home()
        q.move(1000, 700)
        q.shot("icons-signin")
        signin(q)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("open ~", r"files: /home/alice")
        q.shot("icons-files-light")
        n = q.mark(); q.click(1083, 16); require(r"find: open", n)
        q.type("report", enter=False); require(r'query="report"', n)
        q.shot("icons-find")
        n = q.mark(); q.mon("sendkey esc"); require(r"find: closed", n)
        n = q.mark(); q.click(300, 300); require(r"wm: focus Terminal", n)
        q.run("theme dark", r"theme: dark")
        n = q.mark(); q.click(900, 233); require(r"wm: focus Files", n)
        q.shot("icons-files-dark")
        n = q.mark(); q.click(1188, 172); require(r"wm: maximise Files 1264x672", n)
        n = q.mark(); q.click(20, 16); require(r"wm: open Settings", n)
        n = q.mark(); q.click(1248, 16); require(r"lock: screen locked \(bar\)", n)
    finally:
        q.quit()
    print_limits(); print("FAILURES:", failures) if failures else print("ICONS SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "player":
    DISK = "target/player-smoke-root.img"
    os.environ["DISK"] = DISK
    with open(DISK, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    boot9()
    print_limits(); print("FAILURES:", failures) if failures else print("PLAYER SMOKE PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "local-dns":
    if not LOCAL_DNS:
        sys.exit("local-dns requires LOCAL_DNS=1 in an isolated test namespace")
    root = "target/local-dns-root.img"
    with open(root, "wb") as image:
        image.truncate(48 * 1024 * 1024)
    capture = "target/local-dns.pcap"
    resumed = False
    q = Qemu("local-dns", DISK=root, NETDUMP=capture)
    try:
        wait_for("First frame presented", timeout=90)
        q.home()
        signin(q)
        n = q.mark()
        q.click(300, 300)
        wait_for(r"wm: focus Terminal", n, 30)
        dns_check(q)
        n = q.mark()
        q.type("power sleep 8")
        wait_for(r"power: going to sleep \(ACPI S3\) for 8 s", n, 30)
        resumed = s3_resumed(q, n, 45)
        if resumed: wait_for(r"resume: e1000(?:-[0-9a-f]+)? back, DHCP lease 10\.0\.2\.15", n, 45)
    finally:
        q.quit()
    macs = dhcp_macs(capture)
    if resumed and (len(macs) < 4 or len(set(macs)) != 1):
        failures.append("DHCP did not retain the same e1000 address across S3")
    print_limits(); print("FAILURES:", failures) if failures else print("LOCAL DNS AND S3 MAC PASSED")
    sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "perfbase":
    # The process suite's `perfbase` numbers alone, three rounds, for comparing two builds of the disk or call path.
    root = "target/perfbase-root.img"
    with open(root, "wb") as image: image.truncate(48 * 1024 * 1024)
    q = Qemu("perfbase", DISK=root)
    got = {}
    try:
        wait_for("First frame presented", timeout=90); q.home(); signin(q)
        n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n, 30)
        q.run("become admin " + ADMIN_PIN, r"admin"); time.sleep(1.5) # for `sync drop`
        for _ in range(3):
            n = q.mark(); q.run("run perfbase")
            if not wait_for(r"perfbase: done, 0 problems ok", n, 120): failures.append("perfbase")
            q.run("run perfbase make 512", r"perfbase make: 524288 bytes written", 60)
            q.run("sync drop", r"out: [^\n]*synced; \d+ cached block\(s\) dropped", 30)
            q.run("run perfbase read 524288 file.read.cold", r"perf: file.read.cold \d+ KB/s", 60)
            q.run("sync drop", r"out: [^\n]*synced; \d+ cached block\(s\) dropped", 30)
            q.run("run perfbase part 260000 file.part.cold", r"perf: file.part.cold \d+ us", 60)
            q.run("run perfbase clean"); time.sleep(1)
            for k, v, u in re.findall(r"perf: ([a-z][\w.]*) (\d+) ([^\s]+)", log()[n:]): got.setdefault(f"{k} ({u})", []).append(int(v))
    finally: q.quit()
    for k, v in got.items(): print(f"  {k}: " + " ".join(map(str, v)))
    print_limits(); print("FAILURES:", failures) if failures else print("PERFBASE PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "netperf":
    # `nettest perf` alone, for work on the network path (the main suite runs it too, among everything else).
    root = "target/netperf-root.img"
    with open(root, "wb") as image: image.truncate(48 * 1024 * 1024)
    q = Qemu("netperf", DISK=root, NETDUMP="target/netperf.pcap")
    try:
        wait_for("First frame presented", timeout=90); q.home(); signin(q)
        n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n, 30)
        q.run("pkg install nettest", r"out: [^\n]*installed[^\n]*nettest"); q.run("permit nettest all", r"out: [^\n]*nettest may now use")
        for _ in range(2):
            q.run("cpu"); time.sleep(2); net_rate(q, "e1000")
        for c in ("net", "cpu"):
            n = q.mark(); q.run(c); time.sleep(3); print(log()[n:])
    finally: q.quit()
    print_limits(); print("FAILURES:", failures) if failures else print("NETPERF PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "radeon":
    boot_radeon(); print_limits(); print("FAILURES:", failures) if failures else print("RADEON RV100 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "pcie-links":
    boot_pcie_links(); print_limits(); print("FAILURES:", failures) if failures else print("PCIE LINKS PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot10":
    boot10(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT10 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot9":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot9(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT9 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot8":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot8(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT8 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot7":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot7(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT7 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot6":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot6(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT6 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot5":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot5(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT5 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot4":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot4(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT4 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot3":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot3(); print_limits(); print("FAILURES:", failures) if failures else print("BOOT3 PASSED"); sys.exit(1 if failures else 0)

# Every suite above ends the script; a name that got here is not one, and the main run would hide the mistake.
if os.environ.get("ONLY"):
    names = sorted(set(re.findall(r'environ\.get\("ONLY"\) == "([a-z0-9-]+)"', open(__file__).read())))
    sys.exit(f"no suite is called {os.environ['ONLY']!r}; there are: {', '.join(names)}")

for f in (DISK, NVME, USB):
    if os.path.exists(f): os.remove(f)

# ---------------- boot 1: blank disk -> format, then interact
q = Qemu("boot1")
wait_for("First frame presented")
wait_for(r"aurafs: formatted blank sata2")
wait_for(r"usb: [^\n]*HID boot keyboard")
wait_for(r"usb: [^\n]*HID boot mouse")
wait_for(r"usb: [^\n]*Mass storage")
wait_for(r"dhcp: lease 10\.0\.2\.15")
wait_for(r"NVMe [^\n]*LBAs")
wait_for(r"Installed \d+ user programs")
wait_for(r"lock: screen locked \(boot\)")
q.home()
time.sleep(1.0); q.shot("22-signin")
# A wrong PIN is refused on the sign-in screen; the right one opens the desktop.
n = q.mark(); q.type("9999"); wait_for(r"lock: sign-in failed: wrong PIN", n, 60); wait_for("frame: ", n)
time.sleep(0.5); q.shot("23-signin-wrong")
signin(q)
time.sleep(0.5); q.shot("01-desktop")

# Focus Terminal with a real mouse click.
n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
# Private files are encrypted at rest; `lock` erases the keys, the PIN unlocks them.
q.run("lock", r"out: [^\n]*locked")
q.run("read ~/notes.md", r"out: [^\n]*locked")
q.run("unlock 1111", r"out: [^\n]*unlocked")
q.run("calls", r"out: [^\n]*0x10")
q.run("look /home", r"out: [^\n]*alice/")
q.run("put ~/hello.txt persisted across reboots", r"out: wrote")
q.run("seek report", r"results for")
q.run("read /home/bob/diary.txt", r"out: read: access denied")
q.shot("02-terminal")
q.run("become bob 2222", r"session: user bob|out: [^\n]*bob")
q.run("read /home/alice/notes.md", r"out: read: access denied")
q.run("become admin 0000", r"admin")
q.run("read /home/alice/notes.md", r"out: # Notes")
q.run("become alice 1111", r"alice")
q.run("0x44", r"out: [^\n]*(KiB|MiB)")

# ---- processes: ring 3, preemption, sleeping, fault isolation, ownership
q.run("wipe")
q.run("run hello", r"proc: hello from user mode: pid \d+, ring 3")
wait_for(r"proc: hello \(pid \d+\) exited with code 0")
n = q.mark(); q.run("run primes"); q.run("run primes"); q.run("run ticker")
q.run("tasks", r"out: [^\n]*ticker")
wait_for(r"proc: primes\[\d+\]: done(.|\n)*proc: primes\[\d+\]: done", n)
wait_for(r"proc: ticker\[\d+\]: tick 3", n)
time.sleep(0.5); q.shot("08-processes")
q.run("wipe")
n = q.mark(); q.run("run crash", r"out: started crash")
wait_for(r"proc: crash \(pid \d+\) was stopped: page fault", n)
# The crash report: where in the program (an offset into its ELF addresses), the stack, and the file it went to.
wait_for(r"crash\| program   crash \(pid \d+, user alice", n, 30)
wait_for(r"crash\| at        rip 0x[0-9a-f]+ = program offset 0x[0-9a-f]+", n, 30)
wait_for(r"crash\| touching  0x100000", n, 30)
wait_for(r"crash\| likely return addresses", n, 30)
wait_for(r"crash: crash \(pid \d+\) stopped by a fault; report in /var/log/crash/\d{4}-crash-\d+\.txt", n, 30)
wait_for(r"crash\| core      /var/log/crash/\d{4}-crash-\d+\.core \(\d+ KiB, ELF", n, 30)
q.run("up", r"out: up")  # kernel still alive
n = q.mark(); q.run("run spin", r"started spin as pid"); m = re.search(r"started spin as pid (\d+)", log()[n:])
spin = m.group(1) if m else "0"
q.run("become bob 2222", r"bob"); time.sleep(1.5)   # keys typed while the session changes are lost
q.run(f"end {spin}", r"only its owner or the admin")
q.run("become alice 1111", r"alice"); time.sleep(1.5)
q.run(f"end {spin}", r"ended pid")
wait_for(r"proc: spin \(pid \d+\) ended by request", n)
q.run("tasks")
time.sleep(0.5); q.shot("09-isolation")

# ---- hardware
q.run("wipe")
q.run("devices", r"out: [^\n]*active\s+[^\n]*xhci")
n = q.mark(); q.run("devices", r"out: [^\n]*lifecycle: \d+ active")
if not re.search(r"lifecycle: [^\n]*; \d+ move\(s\), 0 not allowed", log()[n:]): failures.append("lifecycle: a device made a move the table does not allow")
if not re.search(r"lifecycle: \S+ e1000[^\n]*: assigned -> active", log()): failures.append("lifecycle: the e1000 never became active")
q.run("drives", r"out: [^\n]*nvme0n1")
time.sleep(0.5); q.shot("10-hardware")
# Hardware validation run (roadmap 9.2): every category ends with a verdict and the report is saved.
q.run("pkg install hwcheck", r"out: [^\n]*installed[^\n]*hwcheck")
q.run("permit hwcheck all", r"out: [^\n]*hwcheck may now use")
n = q.mark(); q.run("run hwcheck"); wait_for(r"hwcheck: report (saved to|could not)", n, 120)
hw = log()[n:]
for cat, want in [("boot", "PASS"), ("lifecycle", "PASS"), ("storage", "PASS"), ("usb", "PASS"), ("network", "PASS"), ("power", "PASS"), ("display", "MANUAL"), ("input", "MANUAL")]:
    if not re.search(r"hwcheck: " + cat + r"\s+" + want + r"\b", hw): failures.append(f"hwcheck: {cat} is not {want}")
if not re.search(r"hwcheck: summary\s+\d+ pass, 0 fail", hw): failures.append("hwcheck: a category failed")
if not re.search(r"hwcheck: report saved to \S+/hwcheck-report.txt", hw): failures.append("hwcheck: the report was not saved")
q.run("read ~/hwcheck-report.txt", r"out: [^\n]*AuroraOS (?:physical )?hardware validation report")
q.run("wipe")
q.run("usb", r"out: [^\n]*HID boot keyboard")
q.run("net", r"out: [^\n]*10\.0\.2\.15")
q.run("net ping 10.0.2.2", r"out: [^\n]*reply from 10\.0\.2\.2")
q.run("check", r"out: [^\n]*clean")
time.sleep(0.5); q.shot("11-usb-net")
q.run("wipe")
dns_check(q)
q.run("net udp 10.0.2.2 7777 aurora", r"out: [^\n]*echo: aurora")
# Roadmap 10.1: programs open their own connections (ABI 1.16, CALL_NET_*).
# nettest is an app package that declares the network permission.
q.run("pkg install nettest", r"out: [^\n]*installed[^\n]*nettest")
q.run("permit nettest all", r"out: [^\n]*nettest may now use")
# The host side of the listening test: once nettest listens, a TCP line in and a datagram through the forwarded ports.
listen_result = {}
def nettest_peer(after):
    import socket as so
    if not wait_for(r"nettest: listening on tcp 8090", after, 120): listen_result["tcp"] = "nettest never listened"; return
    try:
        c = so.create_connection(("127.0.0.1", 8082), timeout=10); c.sendall(b"aurora\n")
        got = b""
        while b"\n" not in got:
            d = c.recv(256)
            if not d: break
            got += d
        listen_result["tcp"] = got.decode(errors="replace").strip(); c.close()
    except Exception as e: listen_result["tcp"] = f"error {e}"
    u = so.socket(so.AF_INET, so.SOCK_DGRAM); u.settimeout(0.5)
    for _ in range(30):
        try:
            u.sendto(b"ping", ("127.0.0.1", 8083)); d, _ = u.recvfrom(256); listen_result["udp"] = d.decode(errors="replace"); break
        except Exception: pass
    u.close()
n = q.mark()
import threading; peer_thread = threading.Thread(target=nettest_peer, args=(n,), daemon=True); peer_thread.start()
q.run("run nettest"); wait_for(r"nettest: done", n, 150); peer_thread.join(10)
if listen_result.get("tcp") != "hello aurora": failures.append(f"nettest: the host got {listen_result.get('tcp')!r} from the listening socket")
if listen_result.get("udp") != "pong": failures.append(f"nettest: the host got {listen_result.get('udp')!r} from the UDP listener")
nt = log()[n:]
for pat in ["a TCP connection opens", "the request is sent", "the answer is an HTTP 200", "the body arrives", "the end of the answer shows as eof",
            "closing works", "a closed connection is gone", "a datagram is sent", "the echo comes back", "a refused connection reports closed",
            "an unknown protocol is refused", "port 0 is refused", "a bad host name is refused", "another connection id is not ours",
            "a process may hold the most connections", "one more is refused with Again", "closing makes room again", "the filter's network group is required",
            "a port below 1024 is the admin's", "a second listener on the port is refused", "a listener sends nothing", "nothing waits yet",
            "a UDP listener has no sender to answer yet", "a connection from the host is accepted", "the host's line arrives", "the answer is sent",
            "a datagram from anyone arrives with its sender", "the answer goes to the sender", "closing a listener frees the port"]:
    if not re.search(r"nettest: " + re.escape(pat) + r" ok", nt): failures.append(f"nettest: {pat}")
if not re.search(r"\[ ok \] net: pid \d+ opened tcp 10\.0\.2\.2:8080 \(connection \d+\)", nt): failures.append("nettest: no log line for an opened connection")
if not re.search(r"\[deny\] pid \d+: network call 0xfb outside its system-call filter", nt): failures.append("nettest: no deny line for the filter")
if not re.search(r"\[ ok \] net: pid \d+ listening on tcp port 8090 \(connection \d+\)", nt): failures.append("nettest: no log line for the listener")
if not re.search(r"\[ ok \] net: pid \d+ accepted a connection from 10\.0\.2\.2:\d+ \(connection \d+ on \d+\)", nt): failures.append("nettest: no log line for the accepted connection")
wait_for(r"\[ ok \] net: closed connection \d+ of ended process \d+", n, 15)
# The hosts a package may reach (`hosts` in its manifest): nettest again, as the package netlimit.
q.run("pkg install netlimit", r"out: [^\n]*installed[^\n]*netlimit")
q.run("pkg inspect /System/Library/Packages/netlimit.aap", r"out:   connects to 10\.0\.2\.2:8080, \*\.hosts\.test")
q.run("permit netlimit all", r"out: [^\n]*netlimit may now use")
n = q.mark(); q.run("run netlimit limits"); wait_for(r"escapekid: after exec the limits are", n, 90)
nl = log()[n:]
for pat in ["a listed host and port is reached", "another port of it is refused", "another address is refused", "a listed address written in another way is refused",
            "a name under a listed one passes the list", "the name itself and names like it are refused", "listening is refused", "the shell's net call is refused",
            "a thread has the same limits and the same permission", "a program it starts has the same limits"]:
    if not re.search(r"nettest: " + re.escape(pat) + r" ok", nl): failures.append(f"netlimit: {pat}")
if not re.search(r"escapekid: after exec the limits are kept ok", nl): failures.append("netlimit: the limits after exec")
if not re.search(r"\[deny\] pid \d+: 10\.0\.2\.3 port 53 is outside the hosts its package names", nl): failures.append("netlimit: no deny line")
# Network numbers (roadmap §13): kept in target/perf-main.txt and compared with their own baseline, reported
# and not enforced like the process suite's.
n = q.mark(); q.run("run nettest perf")
if not wait_for(r"nettest: perf done, 0 problems", n, 90): failures.append("nettest perf: " + "; ".join(re.findall(r"perf: net[^\n]*", log()[n:])))
net_perf = re.findall(r"perf: (net\.[\w.]+ \d+ [^\s]+)", log()[n:])
for l in net_perf: print("  perf: " + l)
if net_perf:
    with open(os.path.join("target", "perf-main.txt"), "w") as fh: fh.write("\n".join(net_perf) + "\n")
    if os.path.exists("docs/evidence/perf-baseline-main.txt"):
        cmp = subprocess.run([sys.executable, "scripts/perf-compare.py", "target/perf-main.txt", "docs/evidence/perf-baseline-main.txt"], capture_output=True, text=True)
        for l in cmp.stdout.splitlines(): print("  " + l)
q.run("net get 10.0.2.2 8080 /hello.txt", r"out: [^\n]*Hello from the host web server")
# Roadmap 10.1: TLS for programs. tlsget checks the server against the system trust store, which test builds
# seed with the test certificate authority; a wrong name and an unknown issuer are refused.
q.run("pkg install tlsget", r"out: [^\n]*installed[^\n]*tlsget")
q.run("permit tlsget all", r"out: [^\n]*tlsget may now use")
n = q.mark()
q.run("run tlsget 10.0.2.2 8443 aurora-test.invalid /hello.txt")
if not wait_for(r"tlsget: \| Hello from the host web server", n, 90): failures.append("tlsget: no page over TLS")
tl = log()[n:]
for pat, what in [(r"tlsget: 2 certificate authorities and 1 list of withdrawn certificates in the trust store", "the trust store"),
                  (r"tlsget: TLS 1\.3 with aurora-test\.invalid \(TLS_[A-Z0-9_]+\) in \d+ ms; certificate checked against aurora-test-ca\.der", "the handshake"),
                  (r"tlsget: HTTP/1\.0 200", "the status line")]:
    if not re.search(pat, tl): failures.append(f"tlsget: {what}")
n = q.mark()
q.run("run tlsget 10.0.2.2 8443 wrong-name.invalid /hello.txt")
if not wait_for(r"tlsget: TLS handshake with wrong-name\.invalid refused", n, 60): failures.append("tlsget: a wrong name was not refused")
if "Hello from the host web server" in log()[n:]: failures.append("tlsget: a page came through for a wrong name")
n = q.mark()
q.run("run tlsget 10.0.2.2 8444 aurora-test.invalid /hello.txt")
if not wait_for(r"tlsget: TLS handshake with aurora-test\.invalid refused", n, 60): failures.append("tlsget: an unknown issuer was not refused")
if not re.search(r"refused: no certificate authority in the trust store issued", log()[n:]): failures.append("tlsget: no line for the unknown issuer")
# A server with a good certificate for its own name made this one with its key: until 2026-12-25 it was taken.
n = q.mark()
q.run("run tlsget 10.0.2.2 8445 bank.invalid /hello.txt")
if not wait_for(r"tlsget: TLS handshake with bank\.invalid refused", n, 60): failures.append("tlsget: a certificate made with another server's key was not refused")
if not re.search(r"refused: its certificate was issued by somebody who is no certificate authority", log()[n:]): failures.append("tlsget: no line for the forged certificate")
# As much of the web has it: an RSA authority, a P-384 one under it, a P-256 server; an RSA server, by its address; and one that
# knows no TLS newer than 1.2.
for port, host, version in ((8446, "www.aurora-test.invalid", "1.3"), (8447, "10.0.2.2", "1.3"), (8448, "aurora-test.invalid", "1.2")):
    n = q.mark()
    q.run(f"run tlsget 10.0.2.2 {port} {host} /hello.txt")
    if not wait_for(r"tlsget: \| Hello from the host web server", n, 90): failures.append(f"tlsget: no page from port {port}")
    if not re.search(rf"tlsget: TLS {re.escape(version)} with {re.escape(host)} [^\n]*; certificate checked against aurora-test-web-ca\.der", log()[n:]): failures.append(f"tlsget: the authority of port {port}")
# A server whose certificate the authority withdrew: the list of those is in the trust store too.
n = q.mark()
q.run("run tlsget 10.0.2.2 8449 gone.aurora-test.invalid /hello.txt")
if not wait_for(r"tlsget: TLS handshake with gone\.aurora-test\.invalid refused: its certificate, or that of an authority it depends on, was withdrawn", n, 60): failures.append("tlsget: a withdrawn certificate was not refused")
# IPv6 for programs: AAAA lookups through the harness's DNS server (10.0.2.2:5353), and CALL_NET_OPEN with
# IPv6 addresses and names (`nettest v6`).
q.run("net dns server 10.0.2.2:5353", r"out: [^\n]*only the admin can name the DNS server")
q.run("become admin 0000", r"admin"); time.sleep(1.5)   # keys typed while the session changes are lost
q.run("net dns server 10.0.2.2:5353", r"out: [^\n]*admin's resolver 10\.0\.2\.2:5353")
q.run("become alice 1111", r"alice"); time.sleep(1.5)
n = q.mark()
q.run("net dns both.aurora.invalid", r"out: [^\n]*AAAA record")
if not re.search(r"address  10\.0\.2\.2", log()[n:]) or not re.search(r"address6 fec0::2", log()[n:]): failures.append("net dns: A and AAAA records of both.aurora.invalid")
q.run("net dns v6only.aurora.invalid", r"out: [^\n]*address6 fec0::2")
q.run("net dns missing.aurora.invalid", r"out: [^\n]*name not found")
# A cut UDP answer is asked again over TCP (RFC 7766); with no answer, an expired one is used (RFC 8767).
n = q.mark()
q.run("net dns big.aurora.invalid", r"out: [^\n]*40 A record")
# netd's event line reaches the log after the command's output.
if not wait_for(r"dns: the answer for big\.aurora\.invalid was cut over UDP; asked again over TCP", n, 10): failures.append("net dns: no TCP retry for a cut answer")
q.run("net dns flaky.aurora.invalid", r"out: [^\n]*address  10\.0\.2\.2")
time.sleep(3)
n = q.mark()
q.run("net dns flaky.aurora.invalid", r"out: [^\n]*address  10\.0\.2\.2", 15)   # waits out the silent server (5 s)
if not wait_for(r"dns: no answer for flaky\.aurora\.invalid; using its answer that expired \d+ s ago", n, 5): failures.append("net dns: an expired answer was not used when the server was silent")
q.run("net dns", r"out: [^\n]*v6only\.aurora\.invalid\s+AAAA fec0::2")
n = q.mark()
q.run("run nettest v6"); wait_for(r"nettest: v6 done", n, 90)
nt = log()[n:]
for pat in ["an IPv6 address opens a TCP connection", "the IPv6 connection does not stay opening", "closing the IPv6 connection works",
            "an IPv6 address in brackets opens a UDP connection", "a datagram goes out over IPv6", "the IPv6 loopback address is refused",
            "the unspecified IPv6 address is refused", "an IPv6 multicast address is refused", "the multicast DNS group is refused (it is the print service's)", "a name with only AAAA records opens over IPv6",
            "a name with both records opens over IPv4", "a missing name is refused with NoEnt"]:
    if not re.search(r"nettest: " + re.escape(pat) + r" ok", nt): failures.append(f"nettest v6: {pat}")
if not re.search(r"\[ ok \] net: pid \d+ opened tcp \[fec0::2\]:8080 \(connection \d+\)", nt): failures.append("nettest v6: no log line for the IPv6 connection")
if len(re.findall(r"\[ ok \] net: pid \d+ opened tcp \[fec0::2\]:8080", nt)) < 2: failures.append("nettest v6: the AAAA-only name did not open to fec0::2")
if not re.search(r"\[ ok \] net: pid \d+ opened udp 10\.0\.2\.2:7777", nt): failures.append("nettest v6: the name with both records did not open over IPv4")
# Waiting for connections (ABI 1.24, net_wait): time-outs, wake-ups for data, writability and the end.
n = q.mark()
q.run("run nettest wait"); wait_for(r"nettest: wait done", n, 60)
nt = log()[n:]
for pat in ["looking (0 ms) with nothing to read answers 0 at once", "a wait with nothing to read times out", "a UDP connection is writable at once",
            "a wait wakes when a datagram arrives", "the datagram is there to receive", "a closed connection shows as gone",
            "a TCP connection becomes writable once open", "the request is sent", "waits carry a TCP answer to its end",
            "more than 60 s is refused", "waiting for neither is refused", "an id never opened shows as gone"]:
    if not re.search(r"nettest: " + re.escape(pat) + r" ok", nt): failures.append(f"nettest wait: {pat}")
for m in re.finditer(r"nettest: (wait with nothing to read took \d+ ms|wait for the echo took \d+ ms|the answer took \d+ wait\(s\))", nt): print("  " + m.group(1))
# Socket options and the half-close (ABI 1.28).
n = q.mark()
q.run("run nettest options"); wait_for(r"nettest: small pieces are sent", n, 30)
q.run("tasks io", r"out: \s+\d+\s+alice\s+0 B\s+0 B\s+0 B\s+16 B\s+nettest")
wait_for(r"nettest: options done", n, 60)
nt = log()[n:]
for pat in ["no delay, keep-alive and a time-out are taken", "a time-out of 0 and one past the limit are refused", "small pieces are sent",
            "a quiet connection stays open past its time-out", "finishing is taken", "nothing can be sent after it", "the answer to the end arrives",
            "a closed connection takes no options", "a shorter time-out ends an attempt", "a UDP connection takes no options"]:
    if not re.search(r"nettest: " + re.escape(pat) + r" ok", nt): failures.append(f"nettest options: {pat}")
q.run("become admin 0000", r"admin"); time.sleep(1.5)
q.run("net dns server auto", r"out: [^\n]*back to DHCP")
q.run("become alice 1111", r"alice"); time.sleep(1.5)
time.sleep(0.5); q.shot("13-network")
q.run("wipe")
q.run("run spin"); q.run("run ticker")
time.sleep(1.0)
time.sleep(1.5); q.run("tasks", r"out: [^\n]*2 CPUs: cpu0 kernel\+desktop, cpu1 (9\d|100)% busy \(last second\)")
time.sleep(0.5); q.shot("14-smp")
q.run("cpu", r"out: [^\n]*features")
# Programs use CPU 0 too while the kernel is idle (by now the process tests have kept both CPUs busy).
if not re.search(r"out:   scheduler \d+ CPUs run programs; CPU 0 also runs them while the kernel is idle \([1-9]\d* ms so far\)", log()):
    failures.append("smp: programs never ran on CPU 0 while the kernel was idle")
# The watchdog: a normal boot never trips it.
m_wd = re.search(r"out:   watchdog (\d+) kernel stall\(s\), (\d+) long wait\(s\), (\d+) CPU stall\(s\)", log())
if not m_wd: failures.append("cpu does not report the watchdog")
elif m_wd.group(1) != "0" or m_wd.group(3) != "0": failures.append(f"watchdog tripped in a normal boot: {m_wd.group(0).strip()}")
# TLB shootdowns: every other CPU must answer each one (an unanswered one keeps its frames in limbo).
m_sd = re.search(r"out:   TLB shootdowns (\d+) \((\d+) unanswered\)", log())
if not m_sd:
    failures.append("smp: cpu does not report TLB shootdowns")
elif int(m_sd.group(2)) != 0:
    failures.append(f"smp: {m_sd.group(2)} of {m_sd.group(1)} TLB shootdowns went unanswered")
# Lock rule (test images): the kernel task never lends CPU 0 while holding a spin lock.
m_lk = re.search(r"out:   CPU 0 lent with a spin lock held (\d+)", log())
if m_lk and m_lk.group(1) != "0":
    failures.append(f"lockcheck: CPU 0 lent {m_lk.group(1)} time(s) with a spin lock held")
# Interrupt rule (test images): a tick that stopped the kernel task at work does not touch the heap.
m_ht = re.findall(r"out:   heap used in a tick that stopped the kernel (\d+)", log())
if not m_ht or m_ht[-1] != "0": failures.append(f"lockcheck: heap used in a timer tick: {m_ht[-1:] or 'not reported'}")
# Lock order (test images): SCHED is never waited for with a leaf lock held.
m_lo = re.search(r"out:   scheduler lock taken under a leaf lock (\d+)", log())
if not m_lo or m_lo.group(1) != "0":
    failures.append(f"lockcheck: SCHED taken under a leaf lock: {re.findall(r'lockcheck: SCHED taken at [^\n]*', log())[:3] or 'not reported'}")
# Damage: by now Terminal has redrawn many times. Some frames must have presented only part of the screen
# (that these reported every change is checked at the end of every boot: `Qemu.quit`).
partial_frames = [m for m in re.finditer(r"frame: [^\n]*\(\d+ ms, (\d+) rect\(s\), (\d+) kpx(?:, \d+ us)?\)", log()) if int(m.group(2)) < 1024]
if not partial_frames:
    failures.append("damage: no frame presented less than the whole screen")
# Composition limited to the damage (graphics stage 2): it must happen.
if not re.search(r"compose: clipped to \d+ rectangle\(s\), \d+ of \d+ pixels", log()):
    failures.append("compose: no composition was limited to the damage")
# Content changes damage only the changed part of the window body.
m_bd = re.search(r"compose: (\w+) body changed in (\d+)x(\d+) of (\d+)x(\d+)", log())
if not m_bd: failures.append("compose: no content change was damaged by the changed part of its window only")
else: print("  " + m_bd.group(0))

# Drag the Files window by its header.
n = q.mark(); q.drag(900, 172, 780, 232); wait_for(r"wm: moved Files", n); wait_for("frame: ", n)
q.shot("03-dragged")
# Shelf: open Public in Files.
n = q.mark(); q.click(789, 755); wait_for(r"shelf: Public", n); wait_for("frame: ", n)
# Find via keyboard, typed query.
n = q.mark(); q.mon("sendkey meta_l-spc"); wait_for(r"find: open", n)
q.type("report", enter=False); wait_for(r'query="report"', n)
time.sleep(1.5); q.shot("04-find")
n = q.mark(); q.mon("sendkey ret"); wait_for(r"wm: open Notes", n); wait_for("frame: ", n)
time.sleep(1.0); q.shot("05-notes")
# Window controls on Notes (focused, top-most) - read its position from status.
st = re.findall(r"frame: ([^\n]*)", log())[-1]; print("status:", st)
# Appearance, Super+L and switching account on the sign-in screen.
n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
q.run("wipe")
q.run("open ~", r"files: /home/alice")
n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
q.run("theme dark", r"theme: dark")
n = q.mark(); q.click(900, 233); wait_for(r"wm: focus Files", n)
time.sleep(1.0); q.shot("24-files-dark")
n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
q.run("theme light", r"theme: light")
n = q.mark(); q.click(900, 233); wait_for(r"wm: focus Files", n)
time.sleep(1.0); q.shot("26-files-light")
n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
n = q.mark(); q.mon("sendkey meta_l-l"); wait_for(r"lock: screen locked \(Super\+L\)", n)
n = q.mark(); q.mon("sendkey right"); wait_for(r"lock: user bob", n); wait_for("frame: ", n)
time.sleep(0.5); q.shot("27-signin-bob")
signin(q, "2222", "bob")
q.click(300, 300); time.sleep(0.5)   # Terminal keeps focus across the lock
q.run("me", r"out: [^\n]*bob")
q.run("read diary.txt", r"out: Dear diary")          # the shell now starts in /home/bob
q.run("read /home/alice/notes.md", r"out: read: access denied")
n = q.mark(); q.run("away"); wait_for(r"lock: screen locked \(away\)", n)
n = q.mark(); q.mon("sendkey left"); wait_for(r"lock: user alice", n)
signin(q)
q.quit()

# ---------------- boot 2: same disk -> mount, data survives
q = Qemu("boot2")
wait_for("First frame presented")
m = wait_for(r"aurafs: mounted \"Aurora Disk\" v\d+, mount #(\d+)")
if m and int(m.group(1)) < 2: failures.append("mount count did not increase")
q.home()
signin(q)
n = q.mark(); q.click(300, 300); wait_for(r"wm: focus Terminal", n)
q.run("unlock 1111", r"out: [^\n]*unlocked")
q.run("read ~/hello.txt", r"out: persisted across reboots")
q.run("read /var/log/boot.log", r"out: [^\n]*mount #2")
q.run("check", r"out: [^\n]*clean")
q.shot("06-boot2")
# Close the Files window with its close control (Files at 470,150 w=770 -> x=1224).
n = q.mark(); q.click(1224, 172); wait_for(r"wm: close Files", n); wait_for("frame: ", n)
# Resize Terminal by its bottom-right corner (window 40,65 600x430).
n = q.mark(); q.drag(634, 489, 760, 609); wait_for(r"wm: resized Terminal to \d+x\d+", n); wait_for("frame: ", n)
time.sleep(1.0); q.shot("12-resized")
n = q.mark(); q.click(686, 86); wait_for(r"wm: minimise Terminal", n); wait_for("frame: ", n)
time.sleep(1.0); q.shot("07-closed")
# Restore Terminal from the shelf, then the admin powers off through ACPI S5:
# QEMU must exit on its own.
n = q.mark(); q.click(546, 755); wait_for(r"frame: [^\n]*focus=Terminal", n)
q.run("power", r"out: [^\n]*admin")
q.run("become admin 0000", r"admin")
n = q.mark(); q.type("power")
wait_for(r"power off requested", n)
try:
    q.p.wait(60); print("qemu exited after power off")
except subprocess.TimeoutExpired:
    failures.append("power: QEMU did not exit"); q.mon("quit", 0.5); q.p.wait(30)
import shutil; shutil.copy(SER, f"target/serial-{q.tag}.log")
boot2_log = log()
boot3()
boot4()
boot5()
boot6()
boot7()
boot8()
boot9()
boot10()


# ---------------- host side: read the image with the aurafs tool
out = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "cat", DISK, "/public/welcome.txt"],
                     capture_output=True, text=True)
print("host aurafs cat:", out.stdout.strip(), out.stderr.strip())
if "Welcome to the Public folder" not in out.stdout: failures.append("host tool could not read a public file")
out = subprocess.run(["cargo", "run", "-q", "-p", "aurafs-tool", "--", "raw", DISK, "/home/alice/hello.txt"], capture_output=True, text=True).stdout
if "encrypted yes" not in out or "persisted".encode().hex() in out: failures.append("hello.txt is not ciphertext on disk")

clean = re.sub(r"\x1b\[[0-9;=?]*[a-zA-Z]", "", boot2_log)
if "[fail]" in clean: failures.append("[fail] in serial log")
print("--- boot 2 serial (filtered) ---")
print("\n".join(l for l in clean.splitlines() if l.strip() and not l.startswith("BdsDxe") and not l.startswith("frame:"))[:6000])
print_limits(); print("FAILURES:", failures) if failures else print("QEMU TEST PASSED")
sys.exit(1 if failures else 0)
