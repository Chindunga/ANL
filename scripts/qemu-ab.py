#!/usr/bin/env python3
"""Boot the A/B fixture with fresh QEMU processes sharing UEFI NVRAM."""
import argparse
import os
import re
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time

import abtpm

p = argparse.ArgumentParser()
p.add_argument("image", type=Path)
p.add_argument("--secure", action="store_true")
args = p.parse_args()
variant = "snakeoil" if args.secure else None
code = Path("/usr/share/OVMF") / ("OVMF_CODE_4M" + (f".{variant}" if variant else "") + ".fd")
vars_ = Path("/usr/share/OVMF") / ("OVMF_VARS_4M" + (f".{variant}" if variant else "") + ".fd")

with tempfile.TemporaryDirectory(prefix="aurora-ab-") as tmp:
    work = Path(tmp)
    media = work / "media.img"
    shutil.copyfile(args.image, media)
    shutil.copyfile(vars_, work / "vars.fd")
    root = work / "root.img"
    with root.open("wb") as f:
        f.truncate(48 * 1024 * 1024)

    tpm_state = work / "tpm"
    tpm_state.mkdir()
    if not args.secure:
        p.error("the TPM-backed selector requires --secure")
    assert abtpm.counter(tpm_state, work, 1, make=True) == 1

    def vm(want, prompt=False, with_tpm=True, refuses=False, serial_want=None):
        serial = work / "serial.log"
        debug = work / "selector.log"
        monitor = work / "monitor"
        for file in (serial, debug, monitor):
            file.unlink(missing_ok=True)
        cmd = [
            "qemu-system-x86_64", "-machine", "q35,smm=on", "-cpu", "max",
            "-m", "768M", "-smp", "2", "-display", "none", "-net", "none",
            "-drive", f"if=pflash,format=raw,readonly=on,file={code}",
            "-drive", f"if=pflash,format=raw,file={work / 'vars.fd'}",
            "-drive", f"if=none,id=esp,format=raw,file={media}",
            "-device", "ide-hd,drive=esp,bus=ide.0,bootindex=1",
            "-drive", f"if=none,id=root,format=raw,file={root}",
            "-device", "ide-hd,drive=root,bus=ide.1",
            "-debugcon", f"file:{debug}", "-global", "isa-debugcon.iobase=0x402",
            "-serial", f"file:{serial}", "-monitor", f"unix:{monitor},server,nowait",
        ]
        if args.secure:
            cmd += ["-global", "driver=cfi.pflash01,property=secure,value=on"]
        if with_tpm:
            cmd += abtpm.qemu(work)
        proc = subprocess.Popen(cmd)
        try:
            deadline = time.monotonic() + (150 if serial_want else 90)
            d = s = ""
            while time.monotonic() < deadline and proc.poll() is None:
                d = debug.read_text(errors="replace") if debug.exists() else ""
                s = serial.read_text(errors="replace") if serial.exists() else ""
                if prompt and "press C" in d:
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.connect(str(monitor))
                        mon.sendall(b"sendkey c\n")
                        mon.recv(8192)
                    prompt = False
                if want in d and refuses:
                    assert "booting confirmed" not in d and "trial " not in d and "First frame presented" not in s
                    print(want, flush=True)
                    return d, s
                if want in d and "First frame presented" in s and (serial_want is None or serial_want in s):
                    if args.secure:
                        assert "UEFI Secure Boot reported enabled (user mode)" in s
                    assert "[ ok ] aurafs: formatted" in s or "[ ok ] aurafs: mounted" in s, s
                    print(want, flush=True)
                    return d, s
                time.sleep(0.05)
            # AB_SERIAL_DUMP=<file> keeps the whole serial log of a failed boot (the error shows only its tail).
            if os.environ.get("AB_SERIAL_DUMP"): Path(os.environ["AB_SERIAL_DUMP"]).write_text(s)
            raise RuntimeError(f"{want!r} not observed\nselector:\n{d}\nserial tail:\n{s[-2200:]}")
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)

    def boot(want, prompt=False, state=tpm_state, refuses=False, serial_want=None):
        if state is None:
            return vm(want, prompt, False, refuses)
        with abtpm.emulator(state, work):
            return vm(want, prompt, True, refuses, serial_want)

    boot("TPM floor unavailable", state=None, refuses=True)
    empty = work / "empty-tpm"
    empty.mkdir()
    boot("TPM floor unavailable", state=empty, refuses=True)
    boot("booting confirmed A generation 1")
    stale_vars = work / "stale-vars.fd"
    shutil.copyfile(work / "vars.fd", stale_vars)
    d, _ = boot("trial B generation 2")
    assert "TPM floor 1" in d
    with root.open("r+b") as f:
        assert f.read(8) == b"AURAFS\0\1"
        assert int.from_bytes(f.read(4), "little") == 3
        f.seek(0)
        f.write(b"\x93" * 512)
        f.flush()
        os.fsync(f.fileno())
    d, serial = boot("booting confirmed A generation 1")
    assert "[ ok ] aurafs: mounted" in serial
    with root.open("rb") as f:
        assert f.read(8) == b"AURAFS\0\1"
    assert "trial B generation 2" not in d
    boot("confirmed B generation 2", prompt=True)
    d, _ = boot("booting confirmed B generation 2")
    assert "trial A" not in d and "TPM floor 2" in d

    # Replay firmware vars, then an ESP with only the lower-generation slot.
    shutil.copyfile(stale_vars, work / "vars.fd")
    d, _ = boot("booting confirmed B generation 2")
    assert "recovered confirmed B at TPM floor 2" in d
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    esp = f"{media}@@1M"
    saved = work / "slot-b.efi"
    subprocess.run(["mcopy", "-i", esp, "::/aurora/slots/b.efi", saved], check=True, env=env)
    subprocess.run(["mdel", "-i", esp, "::/aurora/slots/b.efi"], check=True, env=env)
    shutil.copyfile(stale_vars, work / "vars.fd")
    d, _ = boot("boot refused: SECURITY_VIOLATION", refuses=True)
    assert "TPM floor 2" in d
    subprocess.run(["mcopy", "-i", esp, saved, "::/aurora/slots/b.efi"], check=True, env=env)
    boot("booting confirmed B generation 2")

    a = work / "a.efi"
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    esp = f"{media}@@1M"
    subprocess.run(["mcopy", "-i", esp, "::/aurora/slots/a.efi", a], check=True, env=env)
    seed = work / "lab.seed"
    seed.touch(mode=0o600)
    seed.write_bytes(bytes(32))

    def sign(generation, image, out):
        subprocess.run(["cargo", "run", "-q", "--locked", "--offline", "-p", "aurora-sign",
                        "--bin", "aurora-update", "--", "sign", seed, str(generation), image, out], check=True)

    # Automatic confirmation: a generation-3 trial that runs healthily writes its proof, and the next start
    # confirms it without the C key (the TPM floor moves by exactly one).
    manifest = work / "gen3.man"
    sign(3, a, manifest)
    subprocess.run(["mcopy", "-o", "-i", esp, manifest, "::/aurora/slots/a.man"], check=True, env=env)
    d, serial = boot("trial A generation 3", serial_want="update: trial boot healthy")
    assert "health proof written to /media/" in serial, serial[-2000:]
    d, _ = boot("confirmed A generation 3")
    assert "trial A generation 3 proved healthy; confirming" in d and "press C" not in d, d
    d, serial = boot("booting confirmed A generation 3", serial_want="confirmed generation 3 in slot A (it proved its health)")
    assert "TPM floor 3" in d and "trial " not in d, d
    # The selector's update history: the running system reports its newest line.
    assert re.search(r"update: \d+ system update events in /media/\S+/aurora/slots/history; latest: \S+ \S+ confirmed generation 3 in slot A \(it proved its health\)", serial), serial[-2000:]

    # Compatibility (roadmap §12.2): a generation-4 image whose signed record says it cannot mount the current
    # volume formats is never tried; the refusal is noted once however often the machine starts.
    manifest = work / "gen4-old.man"
    subprocess.run(["cargo", "run", "-q", "--locked", "--offline", "-p", "aurora-sign", "--bin", "aurora-update", "--",
                    "sign-as", seed, "4", a, manifest, "1.1", "1-2"], check=True)
    subprocess.run(["mcopy", "-o", "-i", esp, manifest, "::/aurora/slots/b.man"], check=True, env=env)
    subprocess.run(["mcopy", "-o", "-i", esp, a, "::/aurora/slots/b.efi"], check=True, env=env)
    for _ in range(2):
        d, _ = boot("booting confirmed A generation 3")
        assert "inactive B generation 4 refused: it serves an older ABI" in d and "trial B" not in d, d

    # A forged proof does not confirm: a generation-4 trial stopped before it proved itself, then a proof
    # written by hand. The trial had its one boot; the confirmed slot starts and the floor stays.
    manifest = work / "gen4.man"
    sign(4, a, manifest)
    subprocess.run(["mcopy", "-o", "-i", esp, manifest, "::/aurora/slots/b.man"], check=True, env=env)
    subprocess.run(["mcopy", "-o", "-i", esp, a, "::/aurora/slots/b.efi"], check=True, env=env)
    d, serial = boot("trial B generation 4")
    assert "update: trial boot healthy" not in serial
    forged = work / "forged"
    forged.write_bytes(bytes(range(32)))
    subprocess.run(["mcopy", "-o", "-i", esp, forged, "::/aurora/slots/health"], check=True, env=env)
    d, _ = boot("booting confirmed A generation 3")
    assert "proved healthy" not in d and "TPM floor 3" in d, d
    d, _ = boot("booting confirmed A generation 3")
    assert "trial B" not in d, d
    # The history on the ESP, in order: each trial, how it ended, and the one fall-back (noted once).
    hist = subprocess.run(["mtype", "-i", esp, "::/aurora/slots/history"], check=True, env=env, capture_output=True, text=True).stdout
    events = [l.split(" ", 2)[2] for l in hist.splitlines() if l.strip()]
    want = ["trial of generation 2 in slot B (confirmed: generation 1 in slot A)",
            "generation 2 in slot B did not prove its health; kept generation 1 in slot A",
            "confirmed generation 2 in slot B (confirmed by hand)",
            "recovered generation 2 in slot B (boot state missing or stale)",
            "trial of generation 3 in slot A (confirmed: generation 2 in slot B)",
            "confirmed generation 3 in slot A (it proved its health)",
            "generation 4 in slot B refused: it serves an older ABI than the installed programs may use",
            "trial of generation 4 in slot B (confirmed: generation 3 in slot A)",
            "generation 4 in slot B did not prove its health; kept generation 3 in slot A"]
    it = iter(events)
    assert all(any(e == w for e in it) for w in want), hist  # in this order, other lines between
    assert events.count(want[-1]) == 1 and events.count(want[1]) == 1 and events.count(want[6]) == 1, hist
    print("update history: " + str(len(events)) + " events", flush=True)

    # Place a generation-5 manifest beside the wrong same-size image.
    b = work / "bad.efi"
    altered = bytearray(a.read_bytes())
    altered[-1] ^= 1
    b.write_bytes(altered)
    manifest = work / "gen5.man"
    sign(5, a, manifest)
    for src, dst in ((manifest, "b.man"), (b, "b.efi")):
        subprocess.run(["mcopy", "-o", "-i", esp, src, f"::/aurora/slots/{dst}"], check=True, env=env)
    d, _ = boot("booting confirmed A generation 3")
    assert "inactive B rejected: SECURITY_VIOLATION" in d, d

    # Power cut while an update was being copied (roadmap §12.2): the manifest is in place but only the first
    # half of the image. The selector refuses it and starts the confirmed slot; so it does with the manifest
    # and no image at all (cut before the image was begun).
    half = work / "half.efi"
    half.write_bytes(a.read_bytes()[: a.stat().st_size // 2])
    for src, dst in ((manifest, "b.man"), (half, "b.efi")):
        subprocess.run(["mcopy", "-o", "-i", esp, src, f"::/aurora/slots/{dst}"], check=True, env=env)
    d, _ = boot("booting confirmed A generation 3")
    assert "inactive B rejected: " in d and "trial B" not in d, d
    subprocess.run(["mdel", "-i", esp, "::/aurora/slots/b.efi"], check=True, env=env)
    d, _ = boot("booting confirmed A generation 3")
    assert "trial B" not in d and "inactive B rejected" not in d, d
    print("power cut while copying an update: the confirmed slot starts", flush=True)

    # Generation 4 (tried before, it did not prove itself) confirmed by hand, so a new trial can follow.
    for src, dst in ((work / "gen4.man", "b.man"), (a, "b.efi")):
        subprocess.run(["mcopy", "-o", "-i", esp, src, f"::/aurora/slots/{dst}"], check=True, env=env)
    boot("confirmed B generation 4", prompt=True)
    # A full boot partition during an update: a generation-5 trial in slot A starts and runs, but neither its
    # health proof nor the history line can be written. The kernel says so, the next start keeps generation 4,
    # and the history is still there afterwards (the selector writes it to a new file first).
    hist_before = subprocess.run(["mtype", "-i", esp, "::/aurora/slots/history"], check=True, env=env, capture_output=True, text=True).stdout
    manifest = work / "gen5a.man"
    sign(5, a, manifest)
    subprocess.run(["mcopy", "-o", "-i", esp, manifest, "::/aurora/slots/a.man"], check=True, env=env)
    free = int(re.search(r"([\d ]+) bytes free", subprocess.run(["mdir", "-i", esp, "::/"], check=True, env=env, capture_output=True, text=True).stdout).group(1).replace(" ", ""))
    filler = work / "filler"
    filler.write_bytes(bytes(free))
    subprocess.run(["mcopy", "-o", "-i", esp, filler, "::/filler"], check=True, env=env)
    left = re.search(r"([\d ]+) bytes free", subprocess.run(["mdir", "-i", esp, "::/"], check=True, env=env, capture_output=True, text=True).stdout).group(1).replace(" ", "")
    print(f"boot partition filled: {free} bytes taken, {left} left", flush=True)
    d, serial = boot("trial A generation 5", serial_want="health proof could not be written")
    assert "update history could not be written" in d, d
    d, _ = boot("booting confirmed B generation 4")
    assert "TPM floor 4" in d and "trial A" not in d, d
    hist_full = subprocess.run(["mtype", "-i", esp, "::/aurora/slots/history"], check=True, env=env, capture_output=True, text=True).stdout
    assert hist_full.strip() and hist_full.splitlines()[0] == hist_before.splitlines()[0], (hist_before, hist_full)
    subprocess.run(["mdel", "-i", esp, "::/filler"], check=True, env=env)
    # With room again the machine starts as before, and the history from before the full partition is intact.
    d, _ = boot("booting confirmed B generation 4")
    hist = subprocess.run(["mtype", "-i", esp, "::/aurora/slots/history"], check=True, env=env, capture_output=True, text=True).stdout
    assert "confirmed generation 4 in slot B (confirmed by hand)" in hist, hist
    print("full boot partition during an update: the trial ran, the history was kept, generation 4 stayed", flush=True)

    # Generations may be skipped, and a trial that failed does not stand in the way of a later one: after generation 5,
    # which could not prove itself, 9 is tried, proves itself, and the TPM's counter goes up all the steps.
    def slot(generation, name):
        manifest = work / f"gen{generation}.man"
        sign(generation, a, manifest)
        for src, dst in ((manifest, f"{name}.man"), (a, f"{name}.efi")):
            subprocess.run(["mcopy", "-o", "-i", esp, src, f"::/aurora/slots/{dst}"], check=True, env=env)
    slot(9, "a")
    d, serial = boot("trial A generation 9", serial_want="health proof written to /media/")
    assert "started by the boot selector from slot A" in serial, serial[-2000:]
    d, _ = boot("confirmed A generation 9")
    assert "trial A generation 9 proved healthy; confirming" in d and "TPM floor 4" in d, d
    d, _ = boot("booting confirmed A generation 9")
    assert "TPM floor 9" in d and "trial " not in d, d
    print("generations 5 to 8 skipped after a failed trial: 9 was tried and kept", flush=True)

    # A power cut while the counter goes up: it stands between the two generations, and what is kept in the firmware
    # still names the old one. The start after it finishes the way instead of refusing both.
    slot(12, "b")
    boot("trial B generation 12", serial_want="health proof written to /media/")
    # A separate TPM snapshot stood between generations, but the selector
    # did not authorize confirmation and the trial proof is missing. A valid
    # signed higher slot alone must not allow the selector to raise the floor.
    unauthorized = work / "unauthorized-tpm"
    shutil.copytree(tpm_state, unauthorized)
    saved_vars = work / "before-partial-vars.fd"
    shutil.copyfile(work / "vars.fd", saved_vars)
    saved_proof = work / "before-partial-proof"
    subprocess.run(["mcopy", "-i", esp, "::/aurora/slots/health", saved_proof], check=True, env=env)
    subprocess.run(["mdel", "-i", esp, "::/aurora/slots/health"], check=True, env=env)
    assert abtpm.counter(unauthorized, work, 2) == 11
    d, _ = boot("boot refused: SECURITY_VIOLATION", state=unauthorized, refuses=True)
    assert "TPM floor 11" in d
    assert abtpm.counter(unauthorized, work, 0) == 11
    shutil.copyfile(saved_vars, work / "vars.fd")
    subprocess.run(["mcopy", "-i", esp, saved_proof, "::/aurora/slots/health"], check=True, env=env)
    # The same interrupted increment, now with the exact valid trial proof,
    # remains recoverable (including an old selector without the intent bit).
    assert abtpm.counter(tpm_state, work, 2) == 11
    d, _ = boot("recovered confirmed B at TPM floor 11, raised to its generation")
    assert "booting confirmed B generation 12" in d, d
    d, _ = boot("booting confirmed B generation 12")
    assert "TPM floor 12" in d and "recovered" not in d, d
    print("power cut while the counter went up: the next start took it the rest of the way", flush=True)

    # Farther ahead than the counter could follow in good time: not tried.
    slot(12 + 65, "a")
    d, _ = boot("booting confirmed B generation 12")
    assert "inactive A generation 77 is more than 64 ahead of the TPM floor" in d and "trial " not in d, d
    print("TPM-backed A/B rollback protection and automatic trial confirmation passed in QEMU/OVMF with swtpm")
