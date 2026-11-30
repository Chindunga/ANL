# AuroraOS preview boot and recovery

## Sign an EFI kernel

Use an external operator-controlled certificate and key. Keep the private key
outside the checkout, and do not run this preview workflow with production
signing credentials. With `sbsign` and `sbverify` installed:

```sh
UEFI_SIGN_KEY=/secure/location/lab.key \
UEFI_SIGN_CERT=/secure/location/lab.pem \
  bash scripts/build-media.sh
```

The build signs `BOOTX64.EFI`, verifies it against the supplied certificate,
and packages `target/aurora-install-uefi-signed.img` without replacing
the default unsigned image. The UEFI firmware must already trust the
certificate for Secure Boot to enforce the signature. Do not replace a
physical machine's firmware keys or enroll public test keys. For local QA,
[`release-gate.sh`](../scripts/release-gate.sh) uses the disposable
[Debian OVMF signing fixture](https://metadata.ftp-master.debian.org/changelogs/main/e/edk2/edk2_2023.11-1_ovmf.README.Debian).

The signature authenticates the EFI executable, not the disk image as a whole.
In particular, the enrollment verifier is separate and the SHA-256 media
manifest is not authenticated. The installer does not require Secure Boot to
be enabled; it reports the mode returned by firmware. Measured boot and
TPM-backed key protection remain separate work.

## Sign and verify an EFI update manifest offline

`aurora-update` takes an operator-managed, raw 32-byte Ed25519 signing seed.
Keep it offline and use a dedicated update key, separate from UEFI signing
keys. On Unix the seed must not be readable by group or others. Supply the
trusted public key independently of the package being checked.

```sh
cargo run -p aurora-sign --bin aurora-update -- pub update.seed trusted.pub
cargo run -p aurora-sign --bin aurora-update -- sign update.seed 42 aurora.efi aurora.manifest
cargo run -p aurora-sign --bin aurora-update -- verify trusted.pub aurora.efi aurora.manifest
```

Sign the exact EFI bytes to distribute, after Authenticode signing if used.
The detached manifest binds the generation, payload size, and SHA-256
digest. The tool does not install an update or change firmware state.

## Boot a verified A/B image

The preview selector is a separate EFI executable with a build-time trusted
Ed25519 public key. It verifies both the signed detached manifest and the
exact image bytes passed to firmware. For trusted deployment, Authenticode
sign the selector and both kernels and boot with Secure Boot enforced. Never
use the public lab keys outside a disposable VM.

From the source root, build the selector with the raw public key created
above. Use a dedicated lab certificate for packaging and re-signing:

```sh
AURORA_UPDATE_PUB_HEX=$(xxd -p -c 32 trusted.pub) \
  cargo build --locked --release -p aurora-boot-selector \
  --target kernel/x86_64-aurora-uefi.json -Zbuild-std=core,alloc \
  -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec
sbsign --key lab.key --cert lab.pem --output selector-signed.efi \
  target/x86_64-aurora-uefi/release/aurora-boot-selector.efi
bash scripts/make-ab-media.sh installer.img new-ab.img selector-signed.efi trusted.pub \
  kernel-a-signed.efi a.man kernel-b-signed.efi b.man
```

`installer.img` is an Aurora installer with its ESP starting at 1 MiB.
The output is a new copy; its enrollment verifiers still match the original
installer's private code files. The final pair is optional. Stage replacement
EFI and manifest files in the *inactive* slot only, while the ESP is offline.
Keep the confirmed pair intact. A mismatch or incomplete pair is not booted.
There is no in-OS update writer or asynchronous health service yet.

On the first boot, verified A establishes the baseline. If a higher
generation is available on the next boot, the selector records the exact
trial before launching it. At the next startup, press `C` when prompted
only if the last trial worked. With no confirmation, the previous slot boots;
the same generation will not be tried again automatically. If the confirmed
slot fails verification, the selector refuses it rather than silently
booting an older generation. Data partition changes made by a trial kernel
are not rolled back by a boot-slot change.

The confirmed slot, version and trial record use one nonvolatile,
boot-services-only UEFI variable per machine. This survives tested QEMU
restarts but is not TPM-backed anti-rollback: firmware reset, privileged
pre-boot changes, and restoring NVRAM can defeat the stored version floor.
There is no multi-installation namespace, automatic health confirmation,
release-key revocation, or authenticated re-enrollment recovery yet.

In a network-isolated, disposable checkout, test real EFI startup with
`AURORA_GATE_DISPOSABLE=1 bash scripts/test-ab.sh`. The smoke uses two signed
manifests and fresh QEMU processes with the same OVMF variable store, tests
fallback and manual confirmation, and checks rejection of a same-length
modified kernel. It also damages and then checks the AuraFS primary header
on the scratch root disk. Nothing here establishes physical firmware or
storage durability.

## Check or recover an AuraFS image offline

Shut down or unmount the source first. Use a private, regular image copy of the
AuraFS volume, not the installer GPT image or a live disk device. The current
tool loads the entire image into RAM.

```sh
cargo run --locked -p aurafs-tool --bin aurafs -- check aurafs-backup.img
cargo run --locked -p aurafs-tool --bin aurafs -- recover aurafs-backup.img aurafs-recovered.img
cargo run --locked -p aurafs-tool --bin aurafs -- check aurafs-recovered.img
```

The tool replays a valid journal in memory, then checks the file system.
Recovery writes a new, private output and refuses to overwrite an existing
path. It does not edit the source, fix arbitrary corruption, decrypt private
files without their keys, or reset an enrolled administrator. Preserve the
source and original backup; inspect or test a recovered copy on a disposable
VM before using it. Discard any output marked incomplete.
