# DMA and IOMMU posture

Roadmap Sprint 3, "document DMA/IOMMU posture". This page says what a PCI
device and its ring-3 driver can reach in each configuration. It also says
what AuroraOS claims and does not claim. Code: `kernel/src/iommu.rs` (policy; `iommu/vtd.rs` and `iommu/amdvi.rs` know the hardware),
`kernel/src/udrv.rs`, `kernel/src/uirq.rs`.

## Configurations

| | Intel VT-d covering the device (`INCLUDE_PCI_ALL`, a resolved endpoint path, or a validated bridge bus range), or AMD-Vi covering it (named in the IVRS table, and not behind a bridge that puts its own number on requests) | No IOMMU, or a device outside what its table proves |
|---|---|---|
| Device of a ring-3 driver | Own domain. It reaches only the driver's DMA buffers (and, for display drivers, the screen buffer), mapped IOVA = physical | **Any physical memory** if the driver is allowed to start; the device is limited only by the driver's honesty and the device's correctness |
| Driver admission | Starts only after the kernel proves coverage and installs its own domain | With a DMAR or IVRS table present but no usable unit, or with no proven device scope, ring-3 driver start is refused. With neither table, existing policy applies; `iommu=required` blocks selected packages |
| Device of an in-kernel driver (ATA PIO, legacy) | Blocked: these drivers move data with the CPU, and need no DMA | Bus mastering off |
| Device without a driver | Blocked: no entry in the unit's tables, and bus mastering off | Bus mastering off (the device is trusted to honour the bit) |
| Display device before its driver starts | Pass-through or identity: all RAM, because the firmware's picture may still be scanned out by DMA. Its own domain once a driver starts | All RAM |
| After its driver ends | Bus mastering off and context entry cleared; further DMA is blocked and logged as a fault | Bus mastering off only |
| Interrupt messages | The unit passes only the one message the kernel gave the device, and drops the rest. Not on a VT-d unit without interrupt remapping; the boot log then says `interrupts not checked` | A device can send any message it is able to forge |
| Tested | QEMU `intel-iommu` and `amd-iommu,dma-remap=on` (`iommu` and `hostile-driver` suites) | every other suite |

## What a ring-3 driver is given

- Its own device's memory BARs (mapped uncached) and its own configuration
  registers. BAR registers are read-only to it, and the MSI/MSI-X capability
  is protected (`uirq` holes).
- Physically contiguous DMA memory, at most 16 MiB, from the kernel heap,
  owned by the driver's address space.
- Its interrupts, as wake-ups. It is never given another device, port I/O
  outside its BARs (except named legacy ranges), or the kernel's memory.

## From the firmware to the first driver

The firmware leaves devices with access to memory: the disk it started from, a network card set up for a network start,
USB controllers. The kernel treats that memory as free once boot services have ended, and it is a while until the IOMMU
is on, if there is one.

1. **Right after `ExitBootServices`,** before the memory map is used, the kernel turns bus mastering off in every PCI
   function except displays, bridges and an AMD IOMMU (`pci::host_part`), and reads it back (`hw::after_firmware`,
   `drivers/busmaster.rs`). The log says `[ ok ] DMA: N device(s) the firmware left with access to memory stopped`. (Since
   2026-12-26. Before, this came with the driver setup, after page tables, ACPI, the IOMMU and the other processors.)
2. The IOMMU is switched on with nothing allowed but displays.
3. Before the first driver, the bus is scanned again. A device that has access to memory again is stopped and named in a
   `[warn] DMA:` line.

A device whose bit is fixed, so that it cannot be turned off, is named in a `[warn] DMA:` line. It does not keep the
machine from starting: with an IOMMU it is blocked in step 2, and without one any device could ignore the bit as
well. A function that answers with all ones is gone, and counts as stopped.

What this does not cover: DMA before `ExitBootServices`, the few milliseconds the scan takes, displays, devices that
are not PCI functions, and functions that hide themselves from the scan.

## Teardown order

When a driver task ends (exit, crash or `end`):

1. `udrv::ended` disarms its interrupt, clears bus mastering in the command
   register and reads it back, and, with an IOMMU, blocks the device and
   invalidates what the unit remembers of its domain.
2. The driver's address space, which holds its DMA buffers, goes to a
   **quarantine** for 50 ms before its frames return to the heap. Writes the
   device had already posted then land in memory nobody else uses yet.
   (Added 2026-12-16. Before that, the memory was freed at once.)
3. If that is not confirmed, by the IOMMU or, without one, by the device's own
   register, the space stays in quarantine until a later try succeeds. The log
   says so, and again when the memory is free.
4. Once it is confirmed, the driver is restarted (at most three times), and the
   device gets a fresh domain. Until then no driver starts for the device.
   (Before 2026-12-26 a restart that came too early failed, and the device
   stayed without a driver.)

The `faults` suite makes both a disk's and a network card's end go unconfirmed (`kselftest fault dmastop`) and checks
that the memory waits, that no driver starts meanwhile, and that both work again afterwards.

## Grant and shared-buffer lifetime (audited 2026-12-16)

| Object | Owner | Freed when | Kernel access rule |
|---|---|---|---|
| DMA buffers | driver's `Space` (`dma` list) | normally when the `Space` drops, after quarantine; a failed grant is unmapped and freed only after its IOMMU leaves are cleared and IOTLB invalidation succeeds; otherwise it stays pinned until teardown | — |
| Storage, network, sound, USB, character mailboxes | inside the driver's DMA buffers; must be page-aligned, physically contiguous and wholly inside them (checked at registration) | with the DMA buffers | only through `blk_with`/`nic_with`/`snd_with`/… under the `GRANTS` lock; `ended` removes the grant first, so no access after the driver ends |
| Screen buffer (display drivers) | kernel (`SCREEN`) | never while the system runs | `owner` cleared in `ended` |
| Device BARs | device | — | mapped into the driver only; MSI-X table pages cut out (`uirq::map_runs`) |
| Named shared memory | `shm` objects, per user | last detach | `Space::drop` detaches |

Result: no path was found where the kernel touches a driver's buffer after it
could be freed. The one ordering gap, in-flight DMA after bus-master off, is
covered by the quarantine above.

## Domains, invalidation and failure (reviewed 2026-12-24)

- **Default deny.** The unit is switched on with tables in which nothing is allowed except the display devices
  named above. The kernel clears the bus-master bit of every other device (bridges excepted) right after the firmware,
  and sets it again only when a driver is started for that device.
- **Order of a change.** An entry is cleared, flushed from the cache, rewritten, and only then marked present, so
  the unit never reads half of one. Then the context cache and the IOTLB are invalidated, with the write buffer
  flushed first where the unit asks for it (RWBF). An invalidation waits for an earlier one that is still
  pending. It counts as done only when the unit says so.
- **Not confirmed means not finished.** While an ended driver's domain has not been confirmed gone, its memory
  stays in quarantine and no new domain is made for the device: its next driver does not start. (Before
  2026-12-24 the restarted driver was given the old domain.)
- **Table pages** of an ended domain are freed after the confirmation (before, they leaked). Domain numbers stay
  below what the unit supports (CAP.ND) and are used again only after the confirmation.
- **After S3** the kernel gives devices their settings back with bus mastering off, turns the unit on (two tries),
  and only then restores bus mastering and the devices' interrupts. If the unit does not come back, bus mastering
  stays off and drivers that need confinement are refused. (Before 2026-12-24 bus mastering came first, for a moment
  without a unit in between.)
  GPT hardening: an empty unit is now a failure when remapping was advertised, even on later
  resume attempts; DMA revocation and MSI-vector release require confirmation rather than assuming
  a lost unit is harmless. PCI interrupts are not rearmed after that failure. A machine which never
  advertised remapping retains its existing compatibility behavior. Physical failure injection is
  still required; the QEMU IOMMU suite covers ordinary VT-d/AMD-Vi confinement and S3 recovery.
- `kselftest iommu` (test images) reads the unit's own tables back and fails if a device without a driver is open,
  or masters the bus.

## AMD-Vi

- **One table for all units.** The device table has an entry for each of the 65536 numbers a device can have (2 MiB),
  and every unit reads the same one. So a machine with several units is covered whole, unlike with VT-d. QEMU
  has one unit; more than one is not tested.
- **Blocked** means a valid entry that points at an empty page table. An entry that is not valid would let all DMA
  through, and QEMU also lets it through when translation is off with no rights set.
- **Changes** go through each unit's command buffer: the device's entry and all pages of its domain are
  invalidated, and a completion word in memory confirms it. Without the word the change counts as not confirmed.
- **Faults** come from the event log. AMD-Vi says whether an access was a read or a write only when the page was
  present, so most lines read `blocked DMA access by <device>`.
- **The IOMMU is a PCI function itself.** The kernel leaves its power and bus mastering alone.
- In QEMU, `amd-iommu` translates nothing unless it is started with `dma-remap=on`.

## Interrupt messages

An interrupt message (MSI) is a write to a special address range, so a device that masters the bus can make one up:
any vector, on any CPU. The MSI capability is protected from drivers, but that does not bind the device. Since
2026-12-24 the unit checks these messages too (`iommu::interrupt`, called by `uirq`).

- **VT-d.** A table of 256 entries, of which 16 are used, one for each driver vector. An entry names a vector, a CPU
  and the device that may use it; a message from another device, or for an empty entry, is dropped. The device's
  message carries only the entry's number. Messages in the old format, which name a vector directly, are dropped as
  well. A blocked one is logged: `[deny] iommu: blocked interrupt by <device>, entry N (fault reason 0x22)`.
- **AMD-Vi.** Each device's entry in the device table points at its own small interrupt table; a device without a
  vector has none, and all its messages are dropped.
- **A vector is used again** only after the unit confirmed that the old device lost it.
- **Legacy INTx** lines are wires to the interrupt controller, not messages, and are not checked.
- **A message on a vector no driver has** gives `[warn] irq: a message on vector 0x5f, which no driver has`, with
  or without an IOMMU. A made-up message on a vector in use only wakes that driver early.
- **What QEMU does not show.** Its VT-d lets old-format messages through, which the specification forbids, and it
  does not say which device a message written by DMA came from. So the refusal of old-format messages and the
  check of the sender on VT-d are written from the specification and not tested.

## Configurations that are not supported

| Configuration | What happens |
|---|---|
| AMD-Vi: devices behind a bridge that puts its own number on their requests | They cannot be told apart, so they get no ring-3 driver |
| AMD-Vi: memory the firmware wants a device to keep reaching (IVMD blocks) | Ignored; such a device is blocked like any other. The same holds for VT-d's RMRR |
| VT-d without interrupt remapping or without queued invalidation | DMA is confined; interrupt messages are not checked |
| More than one VT-d unit | One is used: the unit that covers all PCI devices if there is one (usual on Intel machines, where integrated graphics has its own), else the first. A device of another unit gets no ring-3 driver, and nothing stops its DMA but its bus-master bit |
| VT-d or AMD-Vi present but not usable (a damaged table, no 3- or 4-level tables, failed start) | PCI drivers in ring 3 are refused |
| Peer-to-peer traffic below a switch without ACS | Not seen by the unit, so not controlled |

## Shared-buffer ownership and lifetime rules

Roadmap §7.2. The rules every buffer shared between the kernel, a driver and a device follows. The table above
is how today's code meets them; a new kind of shared buffer must meet them too (see
[REVIEW-CHECKLIST.md](REVIEW-CHECKLIST.md)).

1. **One owner.** Every shared buffer belongs to exactly one address space (a driver's `Space`, or the kernel for
   the screen). Only the owner's teardown frees it.
2. **Registration checks containment.** A mailbox the kernel will read or write is accepted only if it is
   page-aligned, physically contiguous and wholly inside the registering driver's own DMA buffers, and only for
   the driver class the grant names (network, storage, sound, USB, character). Anything else is refused, and the
   driver keeps running.
3. **Kernel access only under the grant.** The kernel touches a driver's buffer only through the accessor for
   that class, under the `GRANTS` lock, and only while the grant exists.
4. **Revocation before release.** When a driver ends, its grant is removed first; then bus mastering is turned
   off; then its DMA buffers stay quarantined until the device is confirmed stopped (or, with an IOMMU, until the
   IOMMU leaves are cleared and the IOTLB invalidated). Only then are the frames freed.
5. **No reuse across drivers.** Frames of an ended driver are never handed to its replacement while
   quarantined; a restarted driver allocates and registers new buffers.
6. **Requests survive the driver, not its buffers.** In-flight requests are kept by the kernel and sent again
   to the restarted driver through its new mailbox.
7. **Physical addresses are not authority.** `phys` answers only for the caller's own DMA or screen memory;
   a driver cannot learn or name any other physical address, and configuration writes that would move a BAR or
   the ROM, or change the interrupt the kernel set up, are refused.

The `hostile-driver` QEMU suite tests rules 2, 3 and 7 from the driver's side (19 refused attempts), and that
the kernel restarts the crashing driver three times and then stops, with the other drivers and the disk
unaffected.

The same suite runs with VT-d, then with AMD-Vi, and makes the **device** hostile, through the DMA engine of QEMU's `edu`
device (since 2026-12-22). The driver learns from `dev` (flags bit 0) that the IOMMU confines its device, and only
then:
- copies 64 bytes into the device and back out inside its own DMA page. This works;
- has the device write to kernel memory at 0x100000, and 16 MiB past its own page. The IOMMU blocks both
  (fault reason 0x5, a write to a page that is not mapped), and the kernel logs
  `[deny] iommu: blocked DMA write by <device> at <page>`;
- **stale mapping:** each instance leaves its page's address in the device's destination register. After the
  crash, the next instance has the device write to that address, the previous driver's freed buffer. The IOMMU
  blocks it: the restarted driver gets a new domain without the old mappings.

- **made-up interrupts:** the device writes two interrupt messages for vector 0x5F, which no driver has. AMD-Vi drops
  both. VT-d drops the one that names an empty table entry; the other passes in QEMU (see above).

Without an IOMMU the driver skips the memory writes, since they would land in memory that is not its own. It still
sends the plain interrupt message, and the suite checks that it arrives: the attack is real where nothing stops it.

## Claims

AuroraOS claims, **only with VT-d or AMD-Vi covering all PCI devices**, that a device
driven by a ring-3 driver cannot read or write memory outside that driver's
DMA buffers. This claim is QEMU-tested, not hardware-validated.

AuroraOS does **not** claim:

- protection against a malicious or faulty device without an IOMMU;
- protection against forged interrupt messages where the boot log does not say `interrupts checked`;
- malformed or inconsistent PCI bridge paths: those scopes are not accepted, and ring-3 driver admission remains fail-closed;
- protection against a display device before its driver starts (it stays in pass-through);
- that a device without an IOMMU honours a cleared bus-master bit;
- protection before the kernel takes over (DMA while the firmware runs, and until the first scan of the bus is through);
- isolation of peer-to-peer traffic below a PCIe switch without ACS.

## Gaps and next steps

| Gap | Risk | Next step |
|---|---|---|
| No AMD-Vi support | R-04 | **Done 2026-12-24** in QEMU; not tried on an AMD machine |
| No interrupt remapping | C1 on hostile devices | **Done 2026-12-24** in VT-d and AMD-Vi, in QEMU; old-format messages on VT-d need real hardware to test |
| Unbound devices in pass-through | C1 on hostile devices | **Done 2026-12-24:** blocked. What is left is the display device before its driver starts |
| No policy refused a DMA driver when no IOMMU is present | R-04 | **Done 2026-12-16 for driver packages:** `iommu=required` in `/system/drivers/dma-policy` (admin only) keeps network and display packages off without an IOMMU (QEMU tested, `iommu` suite). Built-in storage, USB and sound drivers still start: the machine must boot |
| PCI bridge path resolution depends on live firmware bus numbering | malformed or inconsistent paths may prevent a device from starting | Add platform tests for multi-hop and nested bridge scopes; keep unresolved paths fail-closed |
| IOMMU invalidation failure during a failed DMA grant | backing allocation could still be reachable through stale IOTLB state | Keep the allocation pinned; retry/block the device before releasing it (implemented fail-safe) |
| Firmware advertises an IOMMU that cannot be started | unrestricted DMA fallback could bypass the advertised protection | Refuse PCI ring-3 driver admission (implemented fail-closed) |
| One remapping unit only | Devices of the other units (usually only integrated graphics) are unprotected | Program every unit. Until 2026-12-24 the *first* unit was taken, so on such a machine storage and network drivers would have been refused |


DMA allocation addresses use a monotonic per-address-space cursor. Mailbox registration validates the requested span against one live allocation, not merely the aggregate byte count, so a failed grant or reclaimed hole cannot authorize an adjacent or stale buffer.

### Driver BAR and interrupt aperture hardening

The GPT branch rejects legacy synthetic BDFs at the PCI access boundary and
does not expose partial-page memory BARs or BARs crossing the private user
address-space aperture. This is intentionally fail-closed; hardware relying on
small unaligned BARs needs mediated MMIO support. The kernel validates both
MSI-X ranges and excludes their pages from driver mappings even when MSI or
INTx is selected. A malformed MSI-X capability refuses BAR mappings; after
resume a changed table layout is not programmed through the old grant. This
does not establish DMA confinement without an IOMMU, and real device/firmware
validation remains outstanding.
