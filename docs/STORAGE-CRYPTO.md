# Storage encryption, keys, TPM and audit: design and review

This document covers roadmap §7.4. It says what protects data at rest today, what an attacker with the disk
can still do, how keys live and die, what encrypting the system volume will require, and how a TPM is to be
enrolled. Where something is a design and not code, it says so. Formats are in [AURAFS.md](AURAFS.md);
accounts and the audit log are in [SECURITY-BASELINE.md](SECURITY-BASELINE.md).

## What protects data at rest today

| Layer | Protects | Cipher | Authenticated | Source |
|---|---|---|---|---|
| File encryption (AuraFS `F_ENCRYPTED`) | Contents of Private files of accounts with a key vault | XChaCha20-Poly1305 under the owner's file key, per 4 KiB block with each block tied to the one before (older volumes: per file); associated data: inode number, owner, and for a block its number, whether it is the last, and the tag before it | Yes, for the file as a whole | `aurafs/src/lib.rs`, `sealed.rs` |
| Full-disk encryption (`fde`) | Every block of a second disk | Wide-block BEAR (keyed SHA-256 and XChaCha20), block number as tweak | No | `aurafs/src/fde.rs` |
| Account vault | File keys | XChaCha20-Poly1305 under a key from Argon2id of the PIN; an X25519 sealed-box copy for the admin | Yes | `aush/src/users.rs` |
| Offline backups (`.aab`) | Whole volume images | Authenticated, with a separate 32-byte key | Yes | `aurafs-tool` |
| Program images | Code that runs | Ed25519 signatures checked at every start | Yes (signature) | `kernel/src/programs.rs` |

The system volume itself is not encrypted. Names, sizes, owners, folders and every file that is not Private
are stored in the clear.

## Review: metadata integrity and rollback

Attacker model: someone with the powered-off disk who can read and write any block, and may come back later
(the "evil maid"). Results of reading the formats and code on 2026-12-22:

| # | Finding | Effect | Severity |
|---|---|---|---|
| M1 | Inodes, folders, the bitmap and the superblock carry CRC-32 checks, not keyed MACs | They can be changed and the CRC recomputed. Mount accepts the result | High, for an attacker with the disk |
| M2 | System files (`/etc/aura/users` and its copy, `/etc/aura/policy`, grants, `/etc/aura/audit.key`) are not encrypted or authenticated at rest | An attacker can replace the admin's PIN record and sign in as the admin. That does not give them anyone's file key: the old admin secret stays wrapped under the old PIN. They could also replace the admin's public key in the vault line, so that escrow copies made later (at the next `vault rotate` or enrolment) are sealed to them | High |
| M3 | The audit key file is on disk in the clear | Whoever reads it can add false records after the last true one. Records already written stay protected (forward integrity) | Medium, documented in SECURITY-BASELINE.md |
| M4 | File ciphertext is bound to the inode and owner but not to a version | An older ciphertext of the same file, with its old size, can be put back: a rollback of one file to an earlier state that still decrypts | Medium |
| M5 | Full-disk encryption has no authentication | A changed block decrypts to noise. AuraFS checksums catch it, in files since volume version 5. A whole earlier state of the disk goes unnoticed | Medium |
| M6 | Nothing counts volume generations outside the disk | The whole disk can be put back to an earlier state (rollback of every file, the accounts file and the audit log together). The audit log's own count is on the same disk | Medium |
| M7 | Program images are signed and checked at each start | Changing a program on the disk is caught; this part of the system is not at risk from M1 and M2 | OK |
| M8 | Encrypted file contents are authenticated | Changing one is caught at read (`Locked`/`Corrupt`), not silently returned | OK |

M1, M2 and M6 are the gaps that matter most. All three need a key the attacker does not have at boot, which is
what system-volume encryption with a preboot unlock (below) provides.

## Rekey crash recovery

The header records an explicit rotation phase: flags 5 indicate a clean boundary (including before the
first batch), flags 7 indicate a prepared batch whose CRC list applies at the recorded progress.
A batch is prepared in both header copies and flushed before data writes; after data flush, its new
boundary (or the final key) is recorded in both copies and flushed **before** returning to ordinary
I/O. Recovery completes only prepared batches, then persists a clean boundary. Unlock chooses the
newest valid header generation; if one copy cannot be read, the other can be used. A failed header
write, batch write or flush leaves the mounted instance unavailable until it is reopened, rather than
risking a second re-encryption of already changed data.

Idle legacy volumes (flags 1) remain readable. Finish rotations and back up important data before
upgrading, and do not open a rotation started by this version using an older kernel/tool: older
readers ignore the phase flags. Legacy in-flight headers with valid batch CRCs may be recovered;
ambiguous all-zero legacy CRC lists are rejected rather than guessed. This protocol assumes complete
block writes and honored flushes; it does not repair a torn ciphertext block, authenticate headers or
prevent offline rollback. Those remain separate release blockers.

Host tests cover pre-batch interruption, writes on either side of a persisted boundary, repeated
reopen after recovery, legacy idle and prepared headers, ambiguous legacy CRC rejection, short-buffer
rejection, header-copy selection and injected write/flush failures. QEMU's existing
`fde` suite exercises the normal online rotation and reboot workflow.

## Design: authenticated integrity for encrypted storage

Status: design. Not implemented.

Goal: every block of an encrypted volume is authenticated, and the whole volume cannot be put back to an
earlier state without it being noticed. This answers M1, M4, M5 and M6 for encrypted volumes, and M2 once the
system volume is encrypted.

1. **Per-block tags.** Each 4 KiB block keeps BEAR (length-preserving, so the inner volume's layout does not
   change) and gets a 16-byte tag, `HMAC-SHA256(k_mac, volume id || block number || generation(block) ||
   ciphertext)` truncated to 16 bytes. Tags live in a tag area at the end of the device, 256 to a block (0.4%
   of the disk).
2. **A hash tree over the tag area.** Tag blocks are leaves of a Merkle tree with fan-out 128. The root is in
   the FDE header with a volume generation number. Reading a block checks its tag, its tag block against the
   tree path (cached), and the root against the header.
3. **Atomic updates.** The tag area and the tree are written copy-on-write, like AuraFS metadata. The new root
   and generation are written to the header (both copies, then flush) as the commit point of each AuraFS
   journal commit. A crash leaves the old root, which still matches the old blocks, because AuraFS never
   overwrites committed blocks in place.
4. **Rollback resistance.** The generation number is also written to a TPM NV counter (monotonic, owned by the
   OS) after each commit, or once a minute while the volume is busy, to limit NV wear. At unlock, a header
   generation lower than the counter is refused as a rollback. Without a TPM there is no anchor outside the
   disk, and the document must say that the volume is not rollback-resistant.
5. **Keys.** `k_mac` is derived from the master key with HKDF-SHA256 (`"aurora fde mac"`), separate from the
   data key. Key rotation re-tags blocks with the new data key's batch, as it already re-encrypts them.
6. **Cost.** One HMAC per block read or written (about 1.5 times the BEAR cost), and a tree path per tag-block
   miss. The tree for a 1 TB disk has 4 levels.

Alternatives considered: AEAD per block with stored nonces breaks the length-preserving layout (the inner
volume would need a translation layer); dm-integrity-style interleaved tags need a journal of their own for
atomic data-and-tag writes, which AuraFS copy-on-write already gives at the commit level. The tag area with a
tree root in the header reuses AuraFS's commit point.

## Requirements: system-volume encryption and preboot unlock

Status: requirements. Not implemented. These must all hold before the system volume is encrypted.

1. **Layout.** An unencrypted EFI system partition holds the boot loader and the signed kernel. The system
   volume is an `fde` volume holding AuraFS. Nothing secret is on the ESP.
2. **Preboot prompt.** The volume is unlocked before it is mounted, but every keyboard driver (PS/2 and USB)
   runs in ring 3, from programs on the system volume. So the prompt needs a minimal userspace from a signed
   initial image on the ESP: the keyboard drivers, the display path and the prompt. The other choice, a small
   ring-0 HID reader, is rejected because it would grow ring 0 again.
3. **Unlock methods**, in order:
   - TPM: the master key sealed to PCRs 0, 2, 4, 7 and 9 (firmware, option ROMs, boot loader, Secure Boot
     state, AuroraOS kernel and built-in programs), with a PIN as authorization value against offline
     guessing (the TPM's lockout limits tries).
   - Passphrase slots (up to 8, as `fde` has today).
   - A recovery key: 32 random bytes shown once as 64 hex digits in 8 groups, kept in one slot.
4. **After an update** that changes PCR 9, the key is resealed to the new values before the reboot (the update
   knows the new kernel's measurement), so the TPM path keeps working without the passphrase.
5. **Failure behaviour.** A wrong passphrase waits longer after each try (1, 2, 4 ... 60 s). A PCR mismatch falls
   back to the passphrase prompt and says the measurements changed, without naming which (that would help an
   attacker tune a change).
6. **Hibernation and suspend.** Suspend to RAM keeps the key in memory (the screen locks). Hibernation, if added,
   must encrypt the image with the volume key.
7. **Memory.** Keys are zeroed on lock and shutdown, and never written to the page-out file.
8. **Tests before release.** QEMU with swtpm: TPM unlock, PCR change falls back to the passphrase, recovery key,
   a power cut during rekey, and a rollback of the whole image refused by the NV counter.

## Key lifecycle

| Key | Generated | Derived or stored | Rotated | Recovered | Destroyed |
|---|---|---|---|---|---|
| PIN verifier and key-encryption key (KEK) | From the PIN at enrolment | Argon2id (19 MiB, 2 passes, 16-byte random salt) of `aurora:<name>:<pin>`, then HKDF-SHA256 into a verifier (stored) and the KEK (never stored) | `repin`: new salt, new record, keys re-wrapped | Not recoverable. The admin still reaches the account's files through escrow | Overwritten in the accounts file at `repin`; the KEK exists only in memory while used |
| File key (per account) | 32 bytes from the kernel CSPRNG at the first sign-in | Wrapped under the KEK (XChaCha20-Poly1305) and sealed to the admin's X25519 key (escrow) | `vault rotate <pin>`: a new key, every encrypted file rewritten. While that goes on both keys are kept (wrapped and in escrow); a power cut or a full disk leaves both until the next sign-in completes it | By the admin: the admin's sign-in opens the escrow copies | Replaced at `vault rotate`. `shred` and `disk scrub` remove data, not keys |
| Admin escrow key pair | X25519, from the CSPRNG when the admin enrols | Secret wrapped under the admin's KEK; public key in the vault line | Not rotated in place | Not recoverable: losing the admin PIN loses escrow | — |
| FDE master key | 32 bytes from the CSPRNG at `volumes encrypt` | Wrapped in each passphrase slot under Argon2id of the passphrase (cost stored per slot, at most 64 MiB) | Passphrases added and removed without re-encrypting; the master key itself is not rotated | Another slot | `volumes erase` overwrites both headers with random bytes |
| FDE data key | From the CSPRNG | Wrapped under the master key; the next key during a rotation | `volumes rekey`: batches of 64 blocks, resumed after a crash | — | Replaced at the end of a rotation |
| Audit keys | First key from the CSPRNG when the log starts | First key sealed to the admin's escrow key; each later key is SHA-256 of the one before; only the newest is on disk | After every record | The first key opens at the admin's sign-in | Each key is overwritten on disk by the next |
| Backup key | 32 random bytes from `aurafs-tool backup-keygen` | A separate file the person keeps | Not rotated | — | Deleting the file makes the backup unrecoverable |
| Build signing key | Offline, at release | Never on the machine; the public key is in the kernel | Not rotatable in place (a new kernel) | — | — |

The kernel CSPRNG is ChaCha20, seeded from RDSEED or RDRAND mixed with an interrupt and timing-jitter pool;
without a CPU generator it waits for enough jitter samples at boot (`kernel/src/entropy.rs`).

## TPM enrollment and trust establishment

Status: definition. The kernel drives TIS TPMs, extends PCRs 9 and 10 and produces quotes today; nothing is
sealed yet, and the attestation key is trusted on first use.

1. **Taking ownership.** At first boot with a TPM the OS sets random owner and lockout authorizations, stored
   only sealed to the admin's escrow key. A TPM already owned by another OS is left alone, and the TPM path is
   reported as unavailable.
2. **Endorsement key check.** The EK certificate is read from the TPM's NV index and checked against the
   manufacturer roots shipped with the OS (a short list, updated with the system). A TPM whose EK certificate
   does not check out is still used for sealing but is reported as unverified for attestation.
3. **Attestation key.** An AK is created under the endorsement hierarchy (as `attest` does now) and certified
   with `TPM2_Certify` and the EK, so a verifier can tie the AK to a genuine TPM through the EK certificate,
   instead of trusting it on first use.
4. **Sealing policy.** Keys are sealed with `PolicyPCR` over PCRs 0, 2, 4, 7 and 9, `PolicyAuthValue` (the PIN),
   and `PolicyNV` on the rollback counter. PCR 10 changes with every program started and is never sealed to.
5. **Golden values.** The release records PCR 9 for each build. `scripts/attest-verify.py --golden` checks
   against them.
6. **Clearing.** Clearing the TPM loses the sealed keys: the passphrase or recovery key is then required, and
   enrolment runs again.

## Audit log under disk-full and crash

Tested (aush host tests, 2026-12-22):

- **Power cut at every device write of a record** (`audit_log_survives_a_power_cut_at_every_write`): for every
  point in the write sequence of one record, the disk is cut there and remounted. The log never has a torn
  line, the record is there whole or not at all, `audit verify` reports the chain intact, and the next record
  after the restart keeps it intact. This holds because each append is one journaled AuraFS edit, and because
  a record saved without its key change is stepped past at the next boot.
- **Full disk** (`audit_log_counts_what_a_full_disk_kept_out`): with the disk filled (`NoSpace`), events cannot be
  written. Before this change they were dropped silently. Now the writer counts them; `audit` and `audit
  verify` show the count, and the first record written once there is room says how many were not written
  ("5 audit record(s) could not be written before this one"). The chain stays intact throughout.
- A log that fits in one block keeps being written on a full disk, because each rewrite frees the block of the
  one before. A larger log needs free space for a whole new copy.

Limits: the count of lost events is kept in memory only. If the machine restarts while the disk is still full,
the count is lost with it. The events themselves are not kept anywhere.

## Not done

- The integrity design, the system-volume encryption and the TPM enrolment above are not implemented.
- TPM measurements have been checked with swtpm in QEMU only, not on physical hardware.
- No independent security review has been done. Strong assurance claims wait for one (see
  [SECURITY-REVIEW.md](SECURITY-REVIEW.md)).
