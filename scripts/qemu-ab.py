#!/usr/bin/env python3
"""Boot the A/B fixture with fresh QEMU processes sharing UEFI NVRAM."""
import argparse
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time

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
        f.truncate(32 * 1024 * 1024)

    def boot(want, prompt=False):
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
        proc = subprocess.Popen(cmd)
        try:
            deadline = time.monotonic() + 90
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
                if want in d and "First frame presented" in s:
                    if args.secure:
                        assert "UEFI Secure Boot reported enabled (user mode)" in s
                    assert "[ ok ] aurafs: formatted" in s or "[ ok ] aurafs: mounted" in s, s
                    print(want, flush=True)
                    return d, s
                time.sleep(0.05)
            raise RuntimeError(f"{want!r} not observed\nselector:\n{d}\nserial tail:\n{s[-2200:]}")
        finally:
            proc.terminate()
            proc.wait(timeout=10)

    boot("booting confirmed A generation 1")
    boot("trial B generation 2")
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
    assert "trial A" not in d

    # Place a generation-3 manifest beside the wrong same-size image.
    a = work / "a.efi"
    b = work / "bad.efi"
    env = dict(os.environ, MTOOLS_SKIP_CHECK="1")
    esp = f"{media}@@1M"
    subprocess.run(["mcopy", "-i", esp, "::/aurora/slots/a.efi", a], check=True, env=env)
    altered = bytearray(a.read_bytes())
    altered[-1] ^= 1
    b.write_bytes(altered)
    manifest = work / "new.man"
    seed = work / "lab.seed"
    seed.touch(mode=0o600)
    seed.write_bytes(bytes(32))
    subprocess.run(["cargo", "run", "-q", "--locked", "--offline", "-p", "aurora-sign",
                    "--bin", "aurora-update", "--", "sign", seed, "3", a, manifest], check=True)
    for src, dst in ((manifest, "a.man"), (b, "a.efi")):
        subprocess.run(["mcopy", "-o", "-i", esp, src, f"::/aurora/slots/{dst}"], check=True, env=env)
    d, _ = boot("booting confirmed B generation 2")
    assert "inactive A rejected: SECURITY_VIOLATION" in d, d
    print("Persistent A/B and boot verification passed in QEMU")
