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
be enabled; it reports the mode returned by firmware. Measured boot, TPM-backed
key protection and boot-time update enforcement remain separate work.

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

The A/B policy library models staging a newer verified image in the inactive
slot, allowing one trial, falling back to the last confirmed slot if not
acknowledged, and advancing the version floor only on confirmation. It is
not wired into boot. Durable slot writes and trial state, boot-time payload
reverification, a protected version floor, production key enrollment and
revocation, and authenticated recovery must be implemented before deployment.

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
