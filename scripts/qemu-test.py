#!/usr/bin/env python3
"""Headless AuroraOS test: six boots against a fresh AuraFS disk image on a
q35 machine (SATA root disk, NVMe, xHCI USB keyboard/mouse/flash drive, e1000).
Drives input through the QEMU monitor (QEMU routes it to the USB HID devices),
waits on the kernel's serial trace, and captures screendumps into target/shots/."""
import os, re, socket, subprocess, sys, time, functools
print = functools.partial(print, flush=True)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(ROOT)
os.makedirs("target/shots", exist_ok=True)
SER, SOCK, DISK, NVME, USB = "target/serial.log", "target/mon.sock", "target/aurora-disk.img", "target/nvme-fat.img", "target/usb-stick.img"
KEYS = {' ': 'spc', '/': 'slash', '-': 'minus', '.': 'dot', '~': 'shift-grave_accent', '_': 'shift-minus',
        '"': 'shift-apostrophe', '>': 'shift-dot', ':': 'shift-semicolon', ',': 'comma', '=': 'equal'}
failures = []

def log():
    try: return open(SER, errors="replace").read().replace("\r", "")
    except FileNotFoundError: return ""

def wait_for(pat, after=0, timeout=240):
    t = time.time()
    while time.time() - t < timeout:
        m = re.search(pat, log()[after:])
        if m: return m
        time.sleep(0.3)
    failures.append("timeout: " + pat); print("TIMEOUT waiting for", pat); return None

class Qemu:
    def __init__(self, tag, **extra):
        self.tag = tag
        for f in (SER, SOCK):
            if os.path.exists(f): os.remove(f)
        env = dict(os.environ, HEADLESS="1", SERIAL="file:" + SER, MONITOR=f"unix:{SOCK},server,nowait", **extra)
        self.p = subprocess.Popen(["timeout", "1500", "./scripts/run.sh"], env=env,
                                  stdout=open(f"target/qemu-{tag}.out", "w"), stderr=subprocess.STDOUT)
        while not os.path.exists(SOCK): time.sleep(0.2)
        time.sleep(0.5)
        self.s = socket.socket(socket.AF_UNIX); self.s.connect(SOCK); self.s.settimeout(0.2)
        self.pos = None
    def mon(self, cmd, pause=0.05):
        self.s.send((cmd + "\n").encode()); time.sleep(pause)
        try: self.s.recv(65536)
        except socket.timeout: pass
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
    def drag(self, x0, y0, x1, y1, steps=8):
        self.move(x0, y0); time.sleep(0.4); self.mon("mouse_button 1", 0.4)
        for i in range(1, steps + 1):
            self.move(x0 + (x1 - x0) * i // steps, y0 + (y1 - y0) * i // steps); time.sleep(0.15)
        time.sleep(0.4); self.mon("mouse_button 0", 0.2)
    def type(self, text, enter=True):
        for c in text:
            k = KEYS.get(c) or (f"shift-{c.lower()}" if c.isupper() else c)
            self.mon("sendkey " + k, 0.04)
        if enter: self.mon("sendkey ret", 0.04)
    def run(self, line, expect=None):
        n = self.mark(); self.type(line)
        wait_for(r"cmd: [^\n]*" + re.escape(line), n)
        wait_for(r"frame: ", n)
        if expect:
            t = time.time()
            while not re.search(expect, log()[n:]) and time.time() - t < 5: time.sleep(0.3)
            if not re.search(expect, log()[n:]):
                failures.append(f"{line!r}: expected {expect!r}"); print("  MISSING", expect)
    def quit(self):
        self.mon("quit", 0.5); self.p.wait(30)
        import shutil; shutil.copy(SER, f"target/serial-{self.tag}.log")

ALICE_PIN = "1111"
def signin(q, pin=None, who="alice"):
    """Type a PIN at the sign-in screen and wait until the desktop is back."""
    n = q.mark(); q.type(pin or ALICE_PIN)
    wait_for(r"lock: signed in as " + who, n, 90); wait_for(r"frame: [^\n]*locked=false", n, 30)

# Host-side peers for the network test (the guest reaches the host as 10.0.2.2).
os.makedirs("target/www", exist_ok=True)
open("target/www/hello.txt", "w").write("Hello from the host web server\n")
www = subprocess.Popen([sys.executable, "-m", "http.server", "8080", "-d", "target/www"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
echo = subprocess.Popen([sys.executable, "-c", "import socket\ns=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)\ns.bind(('0.0.0.0',7777))\nwhile True:\n d,a=s.recvfrom(2048); s.sendto(b'echo: '+d,a)"])
import atexit; atexit.register(lambda: (www.kill(), echo.kill()))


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
    n = q.mark(); q.type("power sleep 8")
    wait_for(r"power: going to sleep \(ACPI S3\) for 8 s", n, 30)
    time.sleep(3)
    q.s.send(b"info status\n"); time.sleep(0.5)
    try: st = q.s.recv(65536).decode(errors="replace")
    except socket.timeout: st = ""
    print("monitor during sleep:", " ".join(l for l in st.splitlines() if "VM status" in l))
    if "suspended" not in st: failures.append("S3: VM was not suspended")
    if not wait_for(r"power: resumed from S3 after about \d+ s \(woken by RTC alarm\)", n, 40):
        q.mon("system_wakeup", 1.0)
    wait_for(r"resume: root disk restarted", n, 30)
    wait_for(r"resume: xHCI back, \d+ device", n, 30)
    wait_for(r"resume: e1000 back, DHCP lease", n, 30)
    wait_for(r"smp: cpu1 \(APIC 1\) online", n, 30)
    wait_for(r"\npower: awake after about \d+ s asleep", n, 30)
    wait_for(r"lock: screen locked \(wake\)", n, 30)
    signin(q)
    time.sleep(1)
    # After wake: keyboard, disk, user-mode shell on cpu1 and the network all still work.
    q.run("put ~/after-sleep.txt still here after S3")
    q.run("read ~/after-sleep.txt", r"out: still here after S3")
    q.run("tasks", r"out: [^\n]*cpu1")
    q.run("net dns example.com", r"out: [^\n]*address")
    q.run("power status", r"out: [^\n]*slept    1 time")
    time.sleep(0.5); q.shot("16-after-sleep")
    time.sleep(0.5)
    px = open("target/shots/16-after-sleep.ppm", "rb").read()[-1280 * 800 * 3:]
    if len(set(px[i:i + 3] for i in range(0, len(px), 3 * 997))) < 50: failures.append("S3: display is blank after wake")
    q.run("power schedule sleep 23:00 wake 07:00", r"out: [^\n]*admin")
    q.run("become admin 0000", r"admin")
    q.run("power schedule sleep 23:00 wake 07:00", r"out: [^\n]*wake   07:00")
    # The schedule itself: sleep at the next minute (guest clock is UTC, shown as UTC+2), wake a minute later.
    t = time.gmtime(time.time() + 2 * 3600 + 60)
    sl = f"{t.tm_hour:02}:{t.tm_min:02}"; t2 = time.gmtime(time.time() + 2 * 3600 + 120); wk = f"{t2.tm_hour:02}:{t2.tm_min:02}"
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
    q.run("pack ~/notes.md", r"out: [^\n]*miniz_oxide")
    q.run("unpack ~/notes.md.gz ~/notes2.md", r"out: [^\n]*CRC-32 ok")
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

if os.environ.get("ONLY") == "boot7":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot7(); print("FAILURES:", failures) if failures else print("BOOT7 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot6":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot6(); print("FAILURES:", failures) if failures else print("BOOT6 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot5":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot5(); print("FAILURES:", failures) if failures else print("BOOT5 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot4":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot4(); print("FAILURES:", failures) if failures else print("BOOT4 PASSED"); sys.exit(1 if failures else 0)

if os.environ.get("ONLY") == "boot3":
    for f in (DISK, NVME, USB):
        if os.path.exists(f): os.remove(f)
    boot3(); print("FAILURES:", failures) if failures else print("BOOT3 PASSED"); sys.exit(1 if failures else 0)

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
wait_for(r"NVMe [^\n]*AURORA01")
wait_for(r"Installed 6 user programs")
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
q.run("up", r"out: up")  # kernel still alive
n = q.mark(); q.run("run spin"); m = re.search(r"started spin as pid (\d+)", log()[n:])
spin = m.group(1) if m else "0"
q.run("become bob 2222", r"bob")
q.run(f"end {spin}", r"only its owner or the admin")
q.run("become alice 1111", r"alice")
q.run(f"end {spin}", r"ended pid")
wait_for(r"proc: spin \(pid \d+\) ended by request", n)
q.run("tasks")
time.sleep(0.5); q.shot("09-isolation")

# ---- hardware
q.run("wipe")
q.run("devices", r"out: [^\n]*xhci")
q.run("drives", r"out: [^\n]*nvme0n1")
time.sleep(0.5); q.shot("10-hardware")
q.run("wipe")
q.run("usb", r"out: [^\n]*HID boot keyboard")
q.run("net", r"out: [^\n]*10\.0\.2\.15")
q.run("net ping 10.0.2.2", r"out: [^\n]*reply from 10\.0\.2\.2")
q.run("check", r"out: [^\n]*clean")
time.sleep(0.5); q.shot("11-usb-net")
q.run("wipe")
q.run("net dns example.com", r"out: [^\n]*address  \d+\.\d+\.\d+\.\d+")
q.run("net udp 10.0.2.2 7777 aurora", r"out: [^\n]*echo: aurora")
q.run("net get 10.0.2.2 8080 /hello.txt", r"out: [^\n]*Hello from the host web server")
time.sleep(0.5); q.shot("13-network")
q.run("wipe")
q.run("run spin"); q.run("run ticker")
time.sleep(1.0)
time.sleep(1.5); q.run("tasks", r"out: [^\n]*2 CPUs: cpu0 kernel\+desktop, cpu1 (9\d|100)% busy \(last second\)")
time.sleep(0.5); q.shot("14-smp")
q.run("cpu", r"out: [^\n]*features")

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
m = wait_for(r"aurafs: mounted \"Aurora Disk\" v2 serial \w+, mount #(\d+)")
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
print("FAILURES:", failures) if failures else print("QEMU TEST PASSED")
sys.exit(1 if failures else 0)
