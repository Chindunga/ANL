# Contributing to AuroraOS

This guide is the starting point for changing AuroraOS: how to build it, run it, test one subsystem, debug a
crash, and get a change reviewed. Architecture is in [docs/ARCHITECTURE-MAP.md](docs/ARCHITECTURE-MAP.md),
interfaces in [docs/INTERFACES.md](docs/INTERFACES.md), decisions in [docs/adr/](docs/adr/), the plan in
[docs/ROADMAP.md](docs/ROADMAP.md) and its state in [docs/ROADMAP-STATUS.md](docs/ROADMAP-STATUS.md).

## 1. Build setup and cross-compilation

AuroraOS is built on a Linux host (Ubuntu 24.04 is what CI uses). Everything is Rust nightly, pinned in
`rust-toolchain.toml` and in the CI workflows.

```sh
curl -sSf https://sh.rustup.rs | sh -s -- -y
rustup toolchain install nightly --component rust-src
rustup target add --toolchain nightly x86_64-unknown-uefi x86_64-unknown-none
sudo apt-get install ovmf dosfstools mtools fdisk e2fsprogs ntfs-3g exfatprogs xorriso ffmpeg imagemagick \
    tesseract-ocr swtpm swtpm-tools tpm2-tools binutils
# QEMU 11.2.0 from source (Ubuntu's 8.2 cannot resume from S3; ADR 0005):
sudo apt-get install ninja-build libglib2.0-dev libpixman-1-dev libslirp-dev libfdt-dev flex bison python3-venv pkg-config
sudo bash scripts/build-qemu.sh && sudo ln -sf /opt/qemu-11.2.0/bin/qemu-system-x86_64 /usr/local/bin/
```

There are three kinds of target, all cross-compiled from the host:

| What | Target | Built by |
|---|---|---|
| Kernel | `kernel/x86_64-aurora-uefi.json` (a UEFI application, with `-Zbuild-std` and KCFI) | `scripts/build-media.sh` |
| User programs and drivers | `x86_64-unknown-none` (static PIE); `userland/x86_64-aurora-user-sse.json` for programs that use SSE (`mediad`, `desktopd`) | `scripts/build-media.sh` |
| Host crates and tools | the host | `cargo test`, `cargo run -p <tool>` |

`bash scripts/build-media.sh` builds and signs the user programs, builds the kernel and writes the boot
images under `target/`. `TEST_SERIAL=1` builds the test image the QEMU suites use (it traces to COM1; never
enter real credentials into it). A kernel-only type check is faster:

```sh
cargo check --release -p aurora-kernel --target kernel/x86_64-aurora-uefi.json -Zbuild-std=core,alloc \
    -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec --features test-serial
```

## 2. The standard QEMU profile

`scripts/run.sh` is the reference machine; the suites use the same devices. It boots OVMF on a q35 machine
with 1 GiB of memory and 2 CPUs (`SMP=` changes it), and:
a 32 MiB SATA disk (AuraFS root), a 64 MiB NVMe disk with a FAT32 partition, a 16 MiB USB stick, e1000 with
user networking (host port 8081 to guest port 80), HDA audio, a USB tablet and keyboard.

```sh
./scripts/run.sh                       # window, serial on the terminal
HEADLESS=1 ./scripts/run.sh            # no window
BOOT=media VGA=virtio ./scripts/run.sh # installation media on a virtio GPU
NETDUMP=net.pcap ./scripts/run.sh      # capture the guest's traffic
```

## 3. Testing a subsystem

Host tests first; they take seconds:

```sh
cargo test                       # the whole host workspace
cargo test -p aush               # the shell call layer
cargo test -p aurafs -p vfs      # file systems
cargo test -p aurora-abidoc      # docs/SYSCALLS.md is current
python3 scripts/doc-check.py     # no stale references in the docs
python3 scripts/lock-check.py    # the lock order in the kernel source
```

Then the QEMU suite for the area you changed. Build the test image once, then run suites without rebuilding:

```sh
TEST_SERIAL=1 bash scripts/build-media.sh
ONLY=<suite> RUN_BUILD=0 python3 scripts/qemu-test.py
```

| Area | Suites |
|---|---|
| Processes, scheduler, IPC, crash reports | `process`, `memory`, `sysfuzz` |
| Services, initd, diagnostics | `services`, `sessions` |
| Storage and file systems | `storage`, `aurafs-data`, `mend`, `power-cut`, `faults`, `fde`, `backup`, `hotswap`, `swap-partition`, `sync-reclaim`, `flush-order` |
| Display and desktop | `display`, `task-manager`, `accessibility`, `icons`, `prism` |
| Drivers and devices | `nic-vendors`, `pcie-links`, `iommu`, `radeon`, `acpi`, `hostile-driver`, `usb` |
| Security | `security-smoke`, `hardening`, `sandbox`, `app-permissions`, `elevation`, `acl`, `audit`, `attest`, `secure-boot`, `kaslr`, `entropy` |
| Networking | `firewall`, `local-dns`, `vpn` |
| Media | `player` |
| Accounts | `accounts` |
| Everything (boots 1 to 10, about 30 minutes) | no `ONLY` |

Run one QEMU suite at a time, and never rebuild the image while QEMU runs. A failure that matches
[docs/FLAKY-TESTS.md](docs/FLAKY-TESTS.md) is still a failure: rerun once and note the numbers there.

Each run leaves the serial log in `target/serial.log` (and `target/serial-<suite>.log`) and screenshots in
`target/shots/`.

## 4. Debugging and crash analysis

- **Serial log.** Every kernel line has a level tag and a subsystem: `[ ok ]`, `[info]`, `[warn]`, `[fail]`.
  In the guest, `log` shows the same lines with their uptime, led by the slowest boot steps.
- **Diagnostic report.** `diag to report.txt` collects the system state (processes, devices, drivers and their
  restart history, disks, services, network, recent crashes, boot log) in one file for a bug report.
- **A program crashed.** Its report is in `/var/log/crash/NNNN-<program>-<pid>.txt` and its memory in the
  `.core` next to it. On the host, name the functions with
  `python3 scripts/symbolize.py <report.txt>` (it finds the build in the userland `target` directory), and open the core
  with `gdb <program> <core>`, where `<program>` is the file in the `target` directory too: what is installed has no symbols.
- **A driver keeps failing.** `drivers` lists each driver with its restarts and its last events; `devices` shows each device's lifecycle state.
- **Tracing.** `ipc trace <pid>` logs a process's IPC; the `trace` program shows system calls; `tasks` shows
  the last context switches.
- **Performance.** `run perfbase` measures system calls, IPC, faults, mapping and files;
  `scripts/perf-compare.py` compares with [docs/evidence/perf-baseline.txt](docs/evidence/perf-baseline.txt).

## 5. Making a change

1. Work on a branch; keep one concern per change.
2. Run the host tests and the QEMU suites of the areas you touched.
3. Update the documents your change affects: `docs/ROADMAP-STATUS.md` for roadmap work, the interface
   document for interface changes, `CHANGELOG.md` for anything a user or developer would notice. A major
   design decision gets an ADR.
4. Go through [docs/REVIEW-CHECKLIST.md](docs/REVIEW-CHECKLIST.md). The pull-request template repeats its
   headings.
5. A fixed defect comes with the test that would have caught it.

Never log a secret: no PINs, passphrases, keys, disk serial numbers or clipboard text.

## 6. Ownership and issues

The project has one maintainer. [docs/ARCHITECTURE-MAP.md](docs/ARCHITECTURE-MAP.md) names the role that
should own each subsystem; open risks are in [docs/RISKS.md](docs/RISKS.md). Scope an issue to one subsystem
and name it in the title (`storage: ...`, `drivers/nvme: ...`), with the suite or command that shows the
problem and, for a crash, the symbolized report or a `diag` file.

[docs/OWNERS.md](docs/OWNERS.md) maps every path to an area and an owner role. The issue forms (bug report, work
item) ask for the area, the severity, the commit and the evidence; `doc-check` keeps the forms and that page in
step and fails when a new top-level directory has no owner.
