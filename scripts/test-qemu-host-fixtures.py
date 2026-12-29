#!/usr/bin/env python3
"""Host fixture and oracle regressions, without building or starting QEMU."""
import ast
import os
from pathlib import Path
import re
import struct
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import Mock


def load_helpers():
    # qemu-test.py is a command-line driver, not an importable module:
    # importing it starts a guest. Compile only the host-only definitions.
    path = Path(__file__).with_name("qemu-test.py")
    tree = ast.parse(path.read_text(), filename=str(path))
    names = {
        "sh", "fixture_sh", "make_boot8_disks", "check_boot8_disks",
        "exfat_listing", "wav_samples", "decoded_audio_reference", "make_nvme_fixture",
    }
    defs = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
    assert {n.name for n in defs} == names
    env = dict(os=os, re=re, subprocess=subprocess, tempfile=tempfile, failures=[],
               require_fixture_tools=lambda _: None, FILESYSTEM_HOST_TOOLS={},
               EXT4="target/linux-ext4.img", NTFS="target/windows-ntfs.img",
               EXFAT="target/usb-exfat.img", ISO="target/hotplug.iso")
    exec(compile(ast.Module(body=defs, type_ignores=[]), str(path), "exec"), env)
    return env


def chunk(tag, payload, declared=None):
    return tag + struct.pack("<I", len(payload) if declared is None else declared) + payload


def wave(channels=2, fmt=True, rate=48000, bits=16, encoding=1, data=b"\x01\x00\x02\x00",
         declared=None, prefix=b"", include_data=True, block=None, byte_rate=None):
    align = channels * (bits // 8) if block is None else block
    spec = struct.pack("<HHIIHH", encoding, channels, rate,
                       rate * align if byte_rate is None else byte_rate, align, bits)
    content = b"WAVE" + prefix
    if fmt:
        content += chunk(b"fmt ", spec)
    if include_data:
        content += chunk(b"data", data, declared)
    return b"RIFF" + struct.pack("<I", len(content)) + content


class HostFixtureTests(unittest.TestCase):
    def setUp(self):
        self.env = load_helpers()

    def read_wav(self, data, channels=2, open_size=False):
        with tempfile.TemporaryDirectory() as t:
            path = Path(t) / "audio.wav"
            path.write_bytes(data)
            return self.env["wav_samples"](path, channels, allow_open_size=open_size)

    @unittest.skipUnless(all(shutil.which(tool) for tool in ("sfdisk", "mkfs.fat", "mmd", "mcopy", "mdir")), "NVMe fixture tools are not installed")
    def test_independent_nvme_fixture(self):
        with tempfile.TemporaryDirectory() as temp:
            path = str(Path(temp) / "fresh.img")
            make = self.env["make_nvme_fixture"]
            make(path)
            self.assertEqual(Path(path).stat().st_size, 64 * 1024 * 1024)
            out = subprocess.run(["mdir", "-i", path + "@@1M", "::/"], check=True, capture_output=True,
                                 text=True, env=dict(os.environ, MTOOLS_SKIP_CHECK="1")).stdout
            self.assertIn("AURORA-DATA", out)
            self.assertIn("Projects", out)
            # A replacement also starts from a fresh disk, even if an earlier
            # suite left a truncated or otherwise damaged image.
            Path(path).write_bytes(b"bad image")
            make(path)
            self.assertEqual(Path(path).stat().st_size, 64 * 1024 * 1024)

    def test_valid_pcm16_formats(self):
        self.assertEqual(self.read_wav(wave()), ((1, 2, 48000, 192000), (1, 2)))
        self.assertEqual(self.read_wav(wave(channels=1), 1), ((1, 1, 48000, 96000), (1, 2)))
        # RIFF ancillary chunks can have an odd length, padded to an even offset.
        self.assertEqual(self.read_wav(wave(prefix=chunk(b"JUNK", b"x") + b"\x00"))[1], (1, 2))

    def test_qemu_open_data_sizes_only_for_capture(self):
        for size in (0, 0xFFFFFFFF):
            with self.subTest(size=size):
                recording = wave(declared=size)
                self.assertEqual(self.read_wav(recording, open_size=True)[1], (1, 2))
                with self.assertRaises(RuntimeError):
                    self.read_wav(recording)

    def test_bad_wav_oracles(self):
        malformed = {
            "not RIFF": b"junk" + wave()[4:],
            "missing fmt": wave(fmt=False),
            "short fmt": b"RIFF\x00\x00\x00\x00WAVE" + chunk(b"fmt ", b"\x00" * 12),
            "wrong rate": wave(rate=44100),
            "wrong channels": wave(channels=1),
            "wrong width": wave(bits=8),
            "wrong encoding": wave(encoding=3),
            "wrong alignment": wave(block=2),
            "wrong byte rate": wave(byte_rate=96000),
            "truncated declared size": wave(declared=8),
            "incomplete stereo frame": wave(data=b"\x01\x00"),
            "odd trailing byte": wave(data=b"\x01\x00\x02"),
            "empty data": wave(data=b""),
            "missing data": wave(include_data=False),
        }
        for case, recording in malformed.items():
            with self.subTest(case=case), self.assertRaisesRegex(RuntimeError, "host WAV"):
                self.read_wav(recording)

    def test_cargo_reference_failure_cannot_be_used(self):
        self.env["subprocess"] = Mock()
        decode = self.env["decoded_audio_reference"]
        run = self.env["subprocess"].run
        run.return_value = subprocess.CompletedProcess([], 0, b"\x01\x00\x02\x00", b"")
        self.assertEqual(decode("clip.avi"), b"\x01\x00\x02\x00")
        run.return_value = subprocess.CompletedProcess([], 17, b"\x01\x00\x02\x00", b"decoder error")
        with self.assertRaisesRegex(RuntimeError, "decoder error"):
            decode("clip.avi")
        for payload in (b"", b"\x01", b"\x01\x00"):
            run.return_value = subprocess.CompletedProcess([], 0, payload, b"")
            with self.assertRaisesRegex(RuntimeError, "incomplete stereo PCM"):
                decode("clip.avi")

    def test_bad_ext4_block_list_stops_fixture(self):
        for block in ("", "error", "3 4", "0", "-2"):
            with self.subTest(block=block), tempfile.TemporaryDirectory() as t:
                cwd = os.getcwd()
                try:
                    os.chdir(t)
                    Path("target").mkdir()
                    runner = Mock(side_effect=[
                        subprocess.CompletedProcess([], 0, "", ""),
                        subprocess.CompletedProcess([], 0, block, ""),
                    ])
                    self.env["fixture_sh"] = runner
                    with self.assertRaisesRegex(RuntimeError, "unexpected ext4 block list"):
                        self.env["make_boot8_disks"]()
                    # No journal write or later disk setup must happen.
                    self.assertEqual(runner.call_count, 2)
                finally:
                    os.chdir(cwd)

    def test_exfat_listing_support_is_precise(self):
        run = Mock(return_value=subprocess.CompletedProcess([], 0, "usage: --sector-size", ""))
        names = Mock(return_value=["old fallback"])
        listing = Mock(return_value=subprocess.CompletedProcess([], 0, "new listing", ""))
        self.env.update(sh=run, exfat_names=names, fixture_sh=listing)
        self.assertEqual(self.env["exfat_listing"]("image"), "old fallback")
        listing.assert_not_called()
        run.assert_called_once_with("dump.exfat --help")
        run.return_value = subprocess.CompletedProcess([], 0, "usage: -s, --show", "")
        self.assertEqual(self.env["exfat_listing"]("image"), "new listing")
        listing.assert_called_once_with("dump.exfat -r -s / image")

    def test_replay_status_and_empty_fsck_diagnostics(self):
        def run(cmd):
            table = {
                "dumpe2fs -h": (0, "needs_recovery", ""),
                "e2fsck -E": (8, "recovering journal", ""),
                "e2fsck -fn": (0, "clean", ""),
                "debugfs -R 'cat": (0, "Written by AuroraOS on ext4", ""),
                "debugfs -R 'ls /Documents": (0, "From Aurora.txt", ""),
                "debugfs -R 'ls /'": (0, "first note.txt", ""),
                "fsck.exfat -n": (2, "", ""),
            }
            status, out, err = next(v for k, v in table.items() if cmd.startswith(k))
            return subprocess.CompletedProcess([], status, out, err)
        self.env.update(sh=run, exfat_listing=lambda _: "Hello from Aurora.txt\nRecipes\nsadza.md")
        self.env["check_boot8_disks"]()
        failures = self.env["failures"]
        self.assertEqual(len(failures), 2)
        self.assertIn("journal replay failed (8)", failures[0])
        self.assertIn("fsck.exfat after AuroraOS edits (2)", failures[1])


if __name__ == "__main__":
    unittest.main()
