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
key protection, signed atomic updates, and anti-rollback remain separate work.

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
