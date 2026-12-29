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
be enabled; it reports the mode returned by firmware. The kernel measures
what it loads into the TPM and can attest to it (see
[Measured boot and attestation](SECURITY-BASELINE.md#measured-boot-and-attestation));
TPM-backed key protection remains separate work.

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

Since 2026-12-23 `sign` writes a version-2 manifest, which also signs a
compatibility record taken from the tree the tool was built from: the
console ABI the image serves (1.28 today) and the AuraFS on-disk format
versions its kernel mounts (1 to 5). `verify` prints it. The selector reads
version-1 manifests as before, without the check below.

Before it tries a new image, the selector compares the two records. A
trial runs on the confirmed system's volumes and installed programs, and
the confirmed system must still run after a fall-back, so the new image
must serve the same ABI major version and at least the same minor version,
and must mount every format version the confirmed one mounts. An image
that does not is never started: the selector says `inactive B generation 4
refused: <why>`, boots the confirmed slot, and notes the refusal once in
the update history (Software > History shows it in red). `sign-as` signs a
chosen record, for testing this.

## Boot a verified A/B image

The preview selector is a separate EFI executable with a build-time trusted
Ed25519 public key. It verifies both the signed detached manifest and the
exact image bytes passed to firmware. It requires Secure Boot in user mode
and a provisioned TPM 2.0 counter exposed by firmware over TCG2. Authenticode
sign the selector and both kernels. Never use the public lab keys outside a
disposable VM.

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
The running system does this by itself when a new version comes from an update server ("New versions from a server",
below). Health is proved by the trial kernel itself.

The TPM counter is the minimum bootable release generation. With no
matching firmware state, the selector first boots an image at **exactly**
that generation. It offers any generation from `floor + 1` to
`floor + 64` as a trial, so a computer may skip releases, also after one
that did not prove itself there. Release engineers must never
sign different payloads at the same generation under the same update key.
The selector records the trial before launching it without advancing the
counter.

A trial that works confirms itself. Before starting it, the selector takes
a fresh 32-byte secret from the TPM's random generator (mixed with the
firmware RNG when there is one). It keeps the secret in a UEFI variable
with boot-services access only, which the running system cannot read, and
hands it to the trial image in its load options. The trial kernel reads
and wipes it before boot services end. Once the trial has run healthily
for 30 seconds after its first frame, with the root volume mounted and
initd's logd, powerd and devd running, the kernel writes
SHA-256("aurora-trial-health-v1" || secret) to `\aurora\slots\health` on
the boot partition. No shell call can write that file. At the next startup
the selector confirms the slot when the proof matches the kept secret
(`trial ... proved healthy; confirming`).

A trial whose kernel stops with a fault starts the computer again by itself after 30 seconds ([Kernel](KERNEL.md),
"When the kernel stops"). There is no proof then, so the selector goes back to the confirmed slot with nobody there.

The selector keeps an update history in `\aurora\slots\history` on the
boot partition: one line per decision, with the firmware's time, newest
last, at most 24 lines. It records each trial (`trial of generation 3 in
slot A`), how it ended (`confirmed ... (it proved its health)`, `confirmed
... (confirmed by hand)`, `... did not prove its health; kept generation
2 in slot B`, a trial image that returned or that the firmware rejected)
and each recovery of the boot state. A fall-back is noted once, on the
first start after the trial. The running system logs the newest line at
its first frame (`update: N system update events in /media/<esp>/...;
latest: ...`), and the admin can read the whole file under that mount.
Software > History shows the same events among the package installs and
updates, with a red mark and the reason for a trial that fell back.
The file holds status text only, never a secret or a proof. Writing it is
best effort: a full or damaged boot partition does not stop a boot. The selector
writes the new history to `history.new` and replaces the old file only once all
of it is written, so a full boot partition loses the new line (the selector says
`the update history could not be written`), not the history; a start cut off
between the two steps leaves `history.new`, which the next note reads.

Power cuts and a full partition during an update are tested in the A/B smoke: a
manifest beside half an image (the copy was cut) is rejected and the confirmed
slot starts; a manifest without its image is passed over; a trial on a full boot
partition runs, cannot write its health proof (the kernel warns, `confirm with C`)
or the history line, the next start keeps the confirmed generation, and the
history from before is intact.

Without a valid proof, the selector asks for `C` as before: press it only
if the trial worked. Without confirmation, the previous confirmed slot
boots. A trial gets one chance to prove itself: after its boot the secret
and any proof are deleted, so a proof written later, or by hand, does not
count. Automatic confirmation does not change rollback protection. The
counter only ever moves to the generation of a signed image that
the selector itself tried. A forged proof could at most confirm such an
image, never boot an older one.

On confirmation, firmware must first accept the verified EFI bytes. The
selector persists and reads back a confirmation-intent bit together with
the tried image identity (generation and digest) before incrementing the
TPM counter. It then locks the counter, reads it back, saves the confirmed
slot and clears the intent. A cut before or between increments can continue
only that exact signed image, never another higher generation. For a
legacy selector's interrupted automatic confirmation, an exact recorded
attempt plus its valid retained health proof can authorize completion
when the TPM has already advanced. Without either authorization, a
missing or stale UEFI record can be recovered only from a unique signed
identity at the exact TPM floor. A missing or unprovisioned TPM, malformed
index, newer UEFI record than the TPM, or no authorized image at or above
an intermediate floor fails closed instead of choosing the nearest higher
signed release. A slot change
does not revert changes to user data.

### New versions from a server

A new version of the system comes with the other updates ([App packages](APP-PACKAGES.md#updates-from-a-server)). It is
two files on the server, the signed image and its manifest, named in the signed list. `updaterd` fetches the image; the
kernel's service layer (`aush/src/sysupdate.rs`) writes it into the slot that is not in use:

1. It takes only what can follow the system that runs: signed with the key built into the selector, a generation above
   the TPM's counter and at most 64 ahead, above one that failed here before, serving this ABI and mounting these volumes,
   not revoked.
2. The slot's manifest is removed first, then the image is written in pieces and its SHA-256 compared with the manifest.
   The manifest goes to `next.man`, which the selector does not read. A power cut at any point leaves nothing that starts.
3. "Update" in Software, or `pkg update system`, by an administrator, writes the manifest to the slot; with
   `config set auto-update all` that happens by itself, while nobody is at the machine. From then on the
   version starts at the next restart, on trial. "Keep <version>" (`pkg rollback system`) takes it away again.
4. After the restart people are told that it runs for the first time, or that it did not run well and the version before
   was kept. A version that failed is not fetched again; a later one is.

While a system is on trial nothing is written: the other slot is the way back. How things stand the selector says in
`AuroraBootInfo1`, a volatile variable that only boot services can read or write (slot, trial, generation, counter, what
became of the other slot, the update key). A system that was started without the selector says in `pkg check` that it is
renewed from the install medium. The current selector also writes a fresh random marker to `/aurora/slots/boot.id`
on its own EFI volume, and passes the value in the boot-services-only volatile
`AuroraBootVolume1` variable. The kernel binds slot reads and writes, health
proofs, and update history to the unique matching boot-time read-only FAT
mount, including its mount incarnation. A duplicate marker or a removed,
replaced, or unbound volume disables these operations instead of selecting
another disk. Older selectors without the marker still boot and can confirm
a trial by hand, but must be upgraded from the installation medium before
in-system A/B renewal is enabled. The marker is an incarnation check, not
cryptographic proof of ownership of a physical disk.

Automatic confirmation requires thirty seconds of continuously observed
health after the desktop's first frame, with an installed root (not a RAM
fallback), a successful root sync, and the same live logd, powerd, and devd
process identities. A real suspend also restarts that interval. A missing or restarted daemon, backwards
clock, or observation gap exceeding five seconds restarts that interval.
A transient health-file write failure is retried while health remains
valid; a successful proof is written only once.

The boot partition must have room for the image and 256 KiB more; otherwise the new
version is refused, and people are told why.

Tested by the host test `a_newer_system_goes_into_the_other_slot`, the A/B smoke (generations skipped after a failed
trial, a cut while the counter goes up, one too far ahead) and the QEMU suite `system-update`, with Secure Boot and a
TPM: 0.9.0 to 0.9.1 by Software, 0.9.2 cut off during its trial, 0.9.3 after it.

### Provisioning and trust boundary

The selector never provisions, clears, or replaces its NV index. An
authorized platform provisioning workflow must reserve index `0x01804A55`
before installing the new selector. Check for existing use and do not
redefine an occupied index. The required index is an 8-byte SHA-256-named
[TPM 2.0 NV counter](https://trustedcomputinggroup.org/resource/tpm-library-specification/)
with attributes `0x42044014` (platform-created, counter, index-auth read
and write, no dictionary-attack accounting, write-lock until restart).
The index auth value is empty; ordinary owner authorization cannot delete
this platform-created index. Boot stays blocked until it is initialized.

For an authorized provisioning environment with TPM platform-hierarchy
access, the [tpm2-tools NV provisioning commands](https://tpm2-tools.readthedocs.io/en/latest/man/tpm2_nvdefine.1/)
are:

```sh
tpm2_nvdefine 0x01804A55 -C p -g sha256 -s 8 -a 0x42044014
tpm2_nvincrement 0x01804A55 -C 0x01804A55
tpm2_nvread 0x01804A55 -C 0x01804A55 -s 8 | xxd -p
```

Supply platform authorization through the platform's approved procedure;
many firmwares do not expose it to the running OS. Use the read-back value
(big-endian) as the provisioned baseline; do not assume the first increment
always returns 1 on a reused TPM. For migration, establish a baseline **at
least as high as** the independently verified currently trusted generation
before switching boot paths, and install a matching signed image. Never use
only editable UEFI variables to decide that minimum.

This protects against restoring the ESP and UEFI variables while the
provisioned TPM's NV state is retained. Use a Secure Boot policy that
prevents booting old selectors or kernels directly, including through
alternate boot paths. The selector cannot enforce that platform policy
itself. A party able to replace the TPM, re-provision the platform index, or
roll back the entire VM including vTPM state is outside this guarantee.
Code with TPM access before the lock can raise the counter and prevent
boot, but cannot lower it through the counter API. This is one index per
platform; there is no multi-installation namespace, measured boot or key
sealing, or release-key revocation here. The health proof shows that the
trial reached a healthy state, not that every feature works.

In a network-isolated, disposable checkout with `swtpm`, test EFI startup with
`AURORA_GATE_DISPOSABLE=1 bash scripts/test-ab.sh`. The smoke uses two signed
manifests, OVMF Secure Boot, and a persistent software TPM. The smoke
tests fallback, manual confirmation, automatic confirmation of a healthy
trial, refusal of a forged health proof, firmware-variable replay, a lower-only
ESP, and refusal without a usable TPM. It also checks rejection of a
same-length modified kernel and verifies recovery of the AuraFS primary
header on the scratch root disk. This does not establish physical TPM,
firmware, or storage behavior.

## Recover a whole system from a backup onto new storage

When the system disk has failed or the installation no longer boots, the backup disk and its passphrase are
enough to make a new system disk. On another machine with this repository:

```sh
export AURAFS_BACKUP_PASSPHRASE='the passphrase given to `backup to`'
cargo run --locked -p aurafs-tool --bin aurafs -- tm-stores backup-disk.img
cargo run --locked -p aurafs-tool --bin aurafs -- tm-verify backup-disk.img <store>
cargo run --locked -p aurafs-tool --bin aurafs -- tm-list backup-disk.img <store>
cargo run --locked -p aurafs-tool --bin aurafs -- tm-rebuild backup-disk.img <store> latest new-system.img 512
```

`backup-disk.img` is an image of the backup disk, or the disk device itself, read only. `tm-rebuild` takes a
snapshot number from `tm-list` or `latest`, and a size in MiB (32 by default). It:

1. formats a new AuraFS volume and puts this build's system files on it (the folders backups skip, such as
   `/bin` and `/System`);
2. copies every folder and file of the snapshot onto it with the owner, sphere, access list, labels and tags each had. That includes
   `/etc`, so the accounts, their PINs and key vaults, the settings and the backup configuration come back;
3. checks the new volume and writes it to a new file (an existing file is never overwritten).

Write `new-system.img` to the replacement disk's AuraFS partition (or use it as the whole disk in a VM) and
boot. Each person signs in with the PIN they had. The backup key reopens when the admin signs in, so backups go
on to the same store.

Limits:
- Private files are written unencrypted, because the tool has no account keys. Each is sealed again when its
  owner signs in, and the admin's sign-in seals every account escrowed to the admin. Until then keep the image
  and the new disk private. The blocks that held the unencrypted copies are freed, not erased: run
  `disk scrub` as the admin (it overwrites free space) if the disk will leave your hands.
- Full-disk encryption of the old volume is not carried over. Turn it on again on the new disk.
- Files changed since the snapshot are lost, like with any restore.

The QEMU `backup` suite does this end to end: it rebuilds a system disk from the backup that the VM wrote,
boots it, signs alice in with her PIN, reads her private file, and reads the admin's file.

## Check or recover an AuraFS image offline

Shut down or unmount the source first. Use a private, regular image copy of the
AuraFS volume, not the installer GPT image or a live disk device. The current
tool loads the entire image into RAM.

```sh
cargo run --locked -p aurafs-tool --bin aurafs -- check aurafs-backup.img
cargo run --locked -p aurafs-tool --bin aurafs -- recover aurafs-backup.img aurafs-recovered.img
cargo run --locked -p aurafs-tool --bin aurafs -- check aurafs-recovered.img
```

A volume that was damaged is repaired the same way, to a new image: `aurafs repair aurafs-backup.img aurafs-repaired.img`
does what `check repair` does on a running computer, and prints what it did. That names files of every account.

The tool replays a valid journal in memory, then checks the file system.
Recovery writes a new, private output and refuses to overwrite an existing
path. Neither edits the source, decrypts private
files without their keys, or resets an enrolled administrator. Preserve the
source and original backup; inspect or test a recovered copy on a disposable
VM before using it. Discard any output marked incomplete.
