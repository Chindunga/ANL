"""The emulated TPM (swtpm) of the A/B tests, with the rollback counter that the boot selector needs: a factory would set
it up once; here the test does."""
import socket, struct, subprocess, time
from contextlib import contextmanager
from pathlib import Path

INDEX = 0x01804A55

@contextmanager
def emulator(state, work, raw=False):
    """Runs swtpm on `state` with its sockets in `work`; `raw`: for this script instead of QEMU."""
    ctrl, data = Path(work) / "tpm.ctrl", Path(work) / "tpm.data"
    for path in (ctrl, data): path.unlink(missing_ok=True)
    cmd = ["swtpm", "socket", "--tpm2", "--tpmstate", f"dir={state}", "--ctrl", f"type=unixio,path={ctrl}", "--flags", "not-need-init"]
    # In VM mode QEMU passes the data file descriptor over the control socket; a raw data listener is only for provisioning.
    if raw: cmd += ["--server", f"type=unixio,path={data}"]
    with subprocess.Popen(cmd) as proc:
        try:
            for _ in range(100):
                if ctrl.exists() and (not raw or data.exists()): break
                if proc.poll() is not None: raise RuntimeError("swtpm exited")
                time.sleep(0.01)
            else: raise RuntimeError("swtpm did not open its sockets")
            yield
        finally:
            if proc.poll() is None:
                proc.terminate()
                try: proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    # Some swtpm versions spin on SIGTERM after raw provisioning disconnects. Never leave a live child
                    # for Popen.__exit__ to wait on indefinitely.
                    proc.kill(); proc.wait(timeout=5)

def qemu(work):
    """QEMU's arguments for the TPM that `emulator` runs."""
    return ["-chardev", f"socket,id=tpmch,path={Path(work).absolute() / 'tpm.ctrl'}", "-tpmdev", "emulator,id=tpm0,chardev=tpmch", "-device", "tpm-tis,tpmdev=tpm0"]

def command(work, code, body, sessions=False):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(5); conn.connect(str(Path(work) / "tpm.data"))
        conn.sendall(struct.pack(">HII", 0x8002 if sessions else 0x8001, 10 + len(body), code) + body)
        with conn.makefile("rb") as f:
            _, size, status = struct.unpack(">HII", f.read(10))
            assert 10 <= size <= 128 and status == 0, (hex(code), hex(status))
            return f.read(size - 10)

def counter(state, work, up, make=False):
    """Moves the counter `up` steps (and makes it first, at 0); answers what it is then."""
    with emulator(state, work, raw=True):
        pw = struct.pack(">IIHBH", 9, 0x40000009, 0, 0, 0)
        handles = struct.pack(">II", INDEX, INDEX) + pw
        command(work, 0x144, b"\0\0")  # TPM2_Startup(CLEAR)
        if make:
            # Only the factory fixture provisions using empty platform auth.
            public = struct.pack(">IHIHH", INDEX, 11, 0x42044014, 0, 8)
            command(work, 0x12A, struct.pack(">I", 0x4000000C) + pw + struct.pack(">HH", 0, len(public)) + public, True)
        for _ in range(up): command(work, 0x134, handles, True)
        data = command(work, 0x14E, handles + struct.pack(">HH", 8, 0), True)
        command(work, 0x145, b"\0\0")  # TPM2_Shutdown(CLEAR)
        assert data[4:6] == b"\0\x08", data.hex()
        return struct.unpack(">Q", data[6:14])[0]
