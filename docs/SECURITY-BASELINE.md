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
  systems only. Do not attach production volumes or enter real credentials
  in those runs.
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
- Backups keep a file's contents but not its label. A restore takes the level of the folder it lands in.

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
- The log starts with the first event after an admin account exists. A record written just before a crash, whose key change was not saved, is stepped past at the next boot.

Limits:
- Someone who holds the current key can add false records after the last true one.
- Someone who can change both the log and the key file can remove the newest records and set the count back. Keeping a copy elsewhere, such as in a backup, guards against that.
- Records are not sent off the machine, and nothing is signed with a key outside the machine.

Tested: `aush` host tests (labels, clearances, a changed record, a removed record, removed newest records, a forgery with a stolen later key, a restart) and QEMU `audit` (labels, clearances and a refused copy in the running system, and the chain verified again after a restart).

## Release gates

- **Provisioning follow-up:** Add enrolled-account recovery and a
  migration tool for volumes whose original keys were protected by the old
  public password. Replace inline terminal credential arguments with
  secret prompts. Credential arguments are omitted from desktop history and
  echo, but visible while being typed; diagnostic serial still captures them.
  Administrator escrow is intentional and must be clearly disclosed.
- **Boot trust:** Add a signed UEFI boot chain, TPM 2.0 measurements and
  key sealing, a signed update path with rollback protection, and a
  recovery process. See [Windows system security](https://learn.microsoft.com/en-us/windows/security/book/operating-system-security-system-security)
  for the comparison baseline.
- **Kernel and DMA:** Verify effective page permissions across physical
  aliases and secondary CPUs, expand fault-path testing, and enforce native
  IOMMU isolation for bus-mastering devices. AuroraOS's Linux-host USB4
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
