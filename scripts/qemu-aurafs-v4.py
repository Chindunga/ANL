#!/usr/bin/env python3
"""Boot a prebuilt normal installer with a throwaway AuraFS v4 root."""
import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

parser = argparse.ArgumentParser()
parser.add_argument("installer", type=Path)
args = parser.parse_args()
installer = args.installer.resolve(strict=True)
repo = Path(__file__).resolve().parent.parent
ovmf = Path("/usr/share/OVMF")
tool = ["cargo", "run", "-q", "--offline", "--locked", "-p", "aurafs-tool", "--"]

def fs(*args):
    return subprocess.check_output([*tool, *args], cwd=repo)

with tempfile.TemporaryDirectory(prefix="aurora-v4-") as tmp:
    work = Path(tmp)
    seed, captured, root = (work / x for x in ("seed.img", "snapshot.img", "root.img"))
    media, varstore, serial = (work / x for x in ("installer.img", "vars.fd", "serial.log"))
    shutil.copyfile(installer, media)
    shutil.copyfile(ovmf / "OVMF_VARS_4M.fd", varstore)
    fs("mkfs", seed, "8", "lz4", "v4")
    fs("snapshot-create", seed, captured)
    source, clone = "/public/welcome.txt", "/public/welcome-clone.txt"
    fs("reflink", captured, root, source, clone)
    before = fs("cat", root, source)
    assert before and fs("cat", root, clone) == before
    before_boot_log = fs("cat", root, "/var/log/boot.log")
    cmd = [
        "qemu-system-x86_64", "-machine", "q35", "-cpu", "max", "-m", "768M", "-smp", "2",
        "-display", "none", "-net", "none", "-monitor", "none", "-serial", f"file:{serial}",
        "-drive", f"if=pflash,format=raw,readonly=on,file={ovmf / 'OVMF_CODE_4M.fd'}",
        "-drive", f"if=pflash,format=raw,file={varstore}",
        "-drive", f"if=none,id=esp,format=raw,file={media}", "-device", "ide-hd,drive=esp,bus=ide.0,bootindex=1",
        "-drive", f"if=none,id=root,format=raw,file={root}", "-device", "ide-hd,drive=root,bus=ide.1",
    ]
    with subprocess.Popen(cmd) as proc:
        try:
            end = time.monotonic() + 90
            log = ""
            while time.monotonic() < end and proc.poll() is None:
                log = serial.read_text(errors="replace") if serial.exists() else ""
                if "[ ok ] First frame presented" in log:
                    assert '[ ok ] aurafs: mounted "Aurora Disk" v4' in log, log[-3000:]
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError(f"v4 boot did not reach the first frame:\n{log[-3000:]}")
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)
    boot_log = fs("cat", root, "/var/log/boot.log")
    assert boot_log.startswith(before_boot_log) and b"mount #" in boot_log[len(before_boot_log):]
    assert fs("cat", root, clone) == before
    assert fs("snapshots", root).strip() == b"1"
    output = work / "historical.txt"
    fs("snapshot-get", root, "1", source, output)
    assert output.read_bytes() == before
    assert b"welcome-clone" not in fs("snapshot-ls", root, "1", "/public")
    fs("check", root)
    retired, reclaimed = work / "retired.img", work / "reclaimed.img"
    fs("snapshot-delete", root, retired, "1")
    fs("snapshot-gc", retired, reclaimed, "1000")
    assert not fs("snapshots", reclaimed).strip()
    assert fs("cat", reclaimed, clone) == before
    fs("check", reclaimed)
    print("AuraFS v4 QEMU root mount, live write, snapshot and reflink preservation passed")
