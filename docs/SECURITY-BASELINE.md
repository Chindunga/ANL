# AuroraOS security baseline

AuroraOS is a development OS, not an assessed or certified platform. Treat
installer images and generated signing keys as development material. Normal
media requires authenticated first-boot enrollment. An existing private
administrator credential remains valid, while the retired public credential
cannot sign in. Enrollment cannot reset an existing installation.

## Implemented controls

- **Enrollment:** The trusted installer supplies a verifier for a randomly
  generated setup code kept separately by the owner. A blank local root
  receives a pending record, not an account. The local setup screen replaces
  that record with one Argon2id administrator account; a separate sign-in is
  required. A separate recovery code can replace a lost setup code before
  enrollment, but cannot take over an existing account. See
  [the enrollment guide](ENROLLMENT.md) for the trust boundary and limitations.
- **Entropy:** The kernel refuses to begin PCI device bring-up, mount or
  format storage, or provision accounts without a successful CPU-backed seed.
  Reseeding also requires successful hardware samples. Hosts building for
  Unix use the host's `/dev/urandom` for the host crypto crate. There is no
  timing-only fallback. CPUs or hypervisors that do not provide usable
  `RDSEED` or `RDRAND` cannot run this kernel as configured. The design trusts
  the CPU and hypervisor; it does not claim independent entropy attestation.
- **Identifiers:** the ring-3 e1000 driver uses a kernel-chosen a fresh, locally administered unicast MAC
  per boot, including for DHCP, and reuses it across S3 resume. Network
  stack randomness comes from the kernel generator. This reduces passive
  link-layer tracking. It does not
  conceal IP addresses, traffic, application identities or firmware-level
  identifiers. It can break network access tied to a fixed MAC address.
- **Serial privacy:** Normal builds do not emit interactive terminal input,
  output, or per-frame desktop traces. Boot diagnostics remain visible.
  Firmware can still disclose device identifiers before AuroraOS starts.
  `TEST_SERIAL=1` builds separate media with raw traces for disposable test
  systems only. Even there, commands that carry a PIN, password or
  passphrase (`become`/`su`, `unlock`/`login`, `enrol`, `repin`,
  `backup to`, `volumes unlock|encrypt|keys add|remove`) are traced as their
  first word and `[arguments hidden]`, as the Terminal shows them. Program
  output is still traced, so do not attach production volumes or enter real
  credentials in those runs.
- **Local signing:** Build key files are created without overwriting an
  existing key and with private Unix file permissions at creation. The
  development signing key protects program admission only after a trusted
  kernel has started; it is not a firmware root of trust.
- **Sensitivity labels:** see [Labels](#labels-and-clearances) below.
- **Audit log:** see [Audit log](#audit-log) below.

## Labels and clearances

Files and folders can carry a sensitivity level, and accounts a clearance. The levels, lowest first, are `public`, `internal`, `confidential` and `secret`.

| Command | What it does |
|---|---|
| `label <path>` | shows a path's level and where it comes from |
| `label <path> <level>` or `label <path> -` | (admin) sets or removes a label |
| `clearance [<user>]` | shows clearances (others see only their own) |
| `clearance <user> <level>` | (admin) sets one |

**How a level is found.** A label is the admin-only extended attribute `system.label`. A file's level is the highest label on it or on any folder above it. New files therefore take their folder's level, and moving a file into a labelled folder raises it.

**Clearances.** They are kept in `/etc/aura/clearance`. Accounts not listed are `public`, and the admin is always cleared for everything.

The rules apply to every caller: the Terminal, programs and apps through the system service, the desktop's Files and Find, and kernel file mappings and spawn by path. File owners, access lists and sharing cannot lift them.
- No account reads, lists, changes, tags or searches what lies above its clearance. Search results above it are left out.
- `dup`, `move` and `unpack` may not put contents at a lower level than they came from.
- Each refusal is recorded in the audit log.

Limits:
- An account cleared for a level can still retype what it read into a lower file. Only copies, moves and archives are stopped, and there is no per-session working level, as Bell-LaPadula's star property would need.
- Names of labelled files are visible in listings of a folder the reader may see.
- Labels live on AuraFS volumes. Other formats have no extended attributes, so their files are `public` unless a folder above them is labelled.
- Backups hold labels, and what is restored keeps its level. Those made before 2026-12-26 do not: what they bring back has the level that the file, or the folder it was in, has now.

## Audit log

Security events are recorded in `/var/log/audit.log`: sign-ins (and refused PINs), account changes, permission and policy changes, package installs, trust and sharing changes, labels and clearances, backups, volume encryption, power-off, and every refusal by labels, path limits or app permissions. Records never hold PINs or passphrases. Refusals are recorded at most 30 a minute; the rest of that minute is counted in one record.

| Command | What it does |
|---|---|
| `audit [<count>]` | (admin) the newest records, 20 by default |
| `audit verify` | (admin) checks the whole chain |

**Tamper evidence (forward integrity).**
- Each record carries an HMAC-SHA256 tag over the previous record's tag and its own fields.
- The key changes after every record (`k_{n+1} = SHA-256(… k_n)`), and only the newest key is kept on disk, in `/etc/aura/audit.key`. Someone who reads that key later, whether an intruder, the admin or someone with the disk, cannot forge or change any record written before.
- The first key is sealed to the admin's escrow key. It opens at the admin's sign-in, and `audit verify` checks every record from it.
- `audit verify` reports a changed record, records removed or added in the middle, and (by comparing with the writer's own count) the newest records removed.
- The log starts with the first event after an admin account exists. A record written just before a crash, whose key change was not saved, is stepped past at the next boot. A power cut at any device write of a record leaves the record whole or absent (tested at every write).
- Events that cannot be written (a full disk, a write error) are counted. `audit` and `audit verify` show the count, and the first record written once there is room says how many were missed. The count is lost if the machine restarts first.

Limits:
- Someone who holds the current key can add false records after the last true one.
- Someone who can change both the log and the key file can remove the newest records and set the count back. Keeping a copy elsewhere, such as in a backup, guards against that.
- Records are not sent off the machine, and nothing is signed with a key outside the machine.

Tested: `aush` host tests (labels, clearances, a changed record, a removed record, removed newest records, a forgery with a stolen later key, a restart) and QEMU `audit` (labels, clearances and a refused copy in the running system, and the chain verified again after a restart).

## Measured boot and attestation

When the machine has a TPM 2.0 (TIS interface, as QEMU's `tpm-tis` and most firmware TPMs offer), the kernel extends two PCRs and keeps an event log of what it extended:

| PCR | What is measured |
|---|---|
| 9 | the kernel version, the built-in programs, each driver package, the revocation list in force |
| 10 | each program or app package started (once per distinct image) |

Firmware and the boot manager measure PCRs 0 to 7 before the kernel runs. Without a TPM the log is still kept, and `attest` says no TPM was found.

| Command | What it does |
|---|---|
| `attest` | the TPM's state and how many measurements each PCR holds |
| `attest log` | the event log |
| `attest <nonce-hex> [to <file>]` | a report: a quote of PCRs 0 to 7, 9 and 10 over the nonce, signed by an attestation key the TPM derives under its endorsement hierarchy (the same key each time), plus the PCR values and the event log |

Checking on another machine: `python3 scripts/attest-verify.py <report> <nonce> [--ak <file>] [--golden <file>]` checks the signature and nonce with `tpm2_checkquote`, that the PCR values hash to the quoted digest, and that replaying the event log gives the quoted PCRs 9 and 10. `--ak` pins the attestation key recorded the first time; `--golden` compares PCRs 0 to 7 with recorded values.

Limits: the attestation key is trusted on first use (no endorsement-key certificate chain is checked); CRB TPMs are not driven; the firmware's own event log is not passed through, so PCRs 0 to 7 can only be compared as a whole; nothing is sealed to PCR values yet; tested with swtpm in QEMU only.

## Revocation

A revocation list names signed program images (by the SHA-256 of the whole signed file) and app packages up to a version that may no longer run. It is signed with the build key and carries a generation number.

- Build it on the signing machine: `aurora-revoke <key-dir> <out-file> <generation> image:FILE | sha256:HEX | package:NAME:VERSION ...`.
- Install it as the admin: `trust revoke <file>`. Only a higher generation than the one installed is accepted. The list is kept in `/etc/aura/revocation`, read at boot, measured into PCR 9 and recorded in the audit log.
- `trust revocations` lists it; `trust` marks revoked programs.
- The kernel refuses a revoked program or package at every start (shell, `run`, spawn by path, drivers and services). `pkg install` refuses a revoked package.

Limit: someone who can write `/etc/aura/revocation` with the disk out of the machine can put an older signed list back. The measurement in PCR 9 shows which list was in force, so an attestation verifier can catch that.

Tested: QEMU `attest` (with swtpm): status and log, a quote verified on the host and refused with the wrong nonce, a list blocking `hello` and sandboxapp 1.0.0, a refused rollback, and after a restart the list in force, measured and still attested.

## Admin rights for programs

A program can ask for admin rights while it runs (`CALL_ELEVATE`). The desktop shows its name, pid, user and reason, and asks for the admin's PIN or password. A grant changes the process's effective and saved user ids to the admin's; the program can drop and regain them with `setuid`, or give them up for good. There is no setuid bit on files.

The request is refused without a dialog for:
- installed apps;
- filtered or path-limited processes;
- other users' processes;
- a process refused once before.

Three wrong PINs, no answer within 120 s, or a change of user also refuse it. Wrong PINs count towards the sign-in pause. Every request and answer is in the audit log, and the PIN is never logged. Details and limits: [Credentials at runtime](KERNEL.md#credentials-at-runtime-and-the-admin-rights-prompt).

## Media files

Media files are untrusted input. The Player's parsers and decoders (AVI, MP4, MP3,
WAV, JPEG, BMP, H.264, HEVC, AAC) run in a `mediad` process per file, not in the kernel:
media account (uid 902), system-call filter console + memory + messages, no files,
processes, sockets or devices. The kernel reads its control block and pictures with
bounds checks and treats every value in them as untrusted. A file that breaks a decoder
ends that process and the Player shows an error. See [Player](PLAYER.md#the-decoder-process).

## Security review

Fuzzing of the parsers and system calls, and the project's own review with what it found and fixed, are in [Security review and fuzzing](SECURITY-REVIEW.md).

## Release gates

- **Provisioning follow-up:** Add enrolled-account recovery and a
  migration tool for volumes whose original keys were protected by the old
  public password. Replace inline terminal credential arguments with
  secret prompts. Credential arguments are omitted from desktop history,
  echo and the diagnostic serial trace, but visible while being typed.
  Administrator escrow is intentional and must be clearly disclosed.
- **Boot trust:** Done in QEMU: an A/B boot selector that needs Secure Boot
  and a TPM 2.0 NV counter ([Boot recovery](BOOT-RECOVERY.md)), and
  measured boot with remote attestation ([above](#measured-boot-and-attestation)).
  Still open: key sealing to PCRs, release-key revocation, and the same
  chain on physical firmware. See [Windows system security](https://learn.microsoft.com/en-us/windows/security/book/operating-system-security-system-security)
  for the comparison baseline.
- **Kernel and DMA:** Verify effective page permissions across physical
  aliases and secondary CPUs, and expand fault-path testing. With an Intel
  VT-d or AMD-Vi unit each ring-3 driver's device is limited to its own DMA
  buffers. That includes storage, USB and HD Audio. AuroraOS's Linux-host USB4
  tool does not implement native AuroraOS DMA isolation. See
  [Linux kernel self-protection](https://docs.kernel.org/security/self-protection.html)
  for strict memory permissions and related guidance.
- **Data protection:** Test power-failure recovery, define a whole-volume
  protection strategy and test migration and key recovery. Per-file
  ciphertext is not full-volume encryption and does not cover all metadata.
- **Verification:** Run on independent physical hardware and obtain an
  independent security evaluation. QEMU and unit tests establish regression
  behavior, not hardware coverage, independent assurance, or Linux and
  Windows parity.

The [1.0 release checklist](RELEASE-1.0.md) distinguishes regression fixes
from the evidence still required for a stable release.

## Regression checks

Run `ONLY=security-smoke ./scripts/qemu-test.sh` to boot normal media with
and without CPU entropy and check per-boot MAC rotation on the wire. To
check local DNS and MAC continuity across S3 without external network
access, run `LOCAL_DNS=1 ONLY=local-dns ./scripts/qemu-test.sh` inside an
isolated network namespace. That mode needs a namespace-local resolver
configuration with `nameserver 127.0.0.1` and permission to bind its UDP
port 53. Do not start the fixture on a host's normal network.
