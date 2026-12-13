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
