# DMA and IOMMU posture

Roadmap Sprint 3, "document DMA/IOMMU posture". This page says what a PCI
device and its ring-3 driver can reach in each configuration. It also says
what AuroraOS claims and does not claim. Code: `kernel/src/iommu.rs`,
`kernel/src/udrv.rs`, `kernel/src/uirq.rs`.

## Configurations

| | Intel VT-d present and covering the device (`INCLUDE_PCI_ALL`, a resolved endpoint path, or a validated bridge bus range) | No IOMMU, AMD-Vi, or device outside a proven DMAR scope |
|---|---|---|
| Device of a ring-3 driver | Own domain. It reaches only the driver's DMA buffers (and, for display drivers, the screen buffer), mapped IOVA = physical | **Any physical memory** if the driver is allowed to start; the device is limited only by the driver's honesty and the device's correctness |
| Driver admission | Starts only after the kernel proves DMAR coverage and installs its own domain | With a DMAR table present but no usable VT-d unit, or with no proven device scope, ring-3 driver start is refused. With no DMAR table, existing policy applies; `iommu=required` blocks selected packages |
| Device of an in-kernel driver (ATA PIO, legacy) | Pass-through or identity: all RAM | All RAM |
| Unbound device | Pass-through: all RAM | All RAM |
| After its driver ends | Bus mastering off and context entry cleared; further DMA is blocked and logged as a fault | Bus mastering off only |
| Interrupt remapping | **Not used**: a device can send any MSI it is able to forge | None |
| Tested | QEMU `intel-iommu` (`iommu` suite) | every other suite |

## What a ring-3 driver is given

- Its own device's memory BARs (mapped uncached) and its own configuration
  registers. BAR registers are read-only to it, and the MSI/MSI-X capability
  is protected (`uirq` holes).
- Physically contiguous DMA memory, at most 16 MiB, from the kernel heap,
  owned by the driver's address space.
- Its interrupts, as wake-ups. It is never given another device, port I/O
  outside its BARs (except named legacy ranges), or the kernel's memory.

## Teardown order

When a driver task ends (exit, crash or `end`):

1. `udrv::ended` disarms its interrupt, clears bus mastering in the command
   register, and, with VT-d, clears the device's context entry and
   invalidates the context cache and IOTLB.
2. The driver's address space, which holds its DMA buffers, goes to a
   **quarantine** for 50 ms before its frames return to the heap. Writes the
   device had already posted then land in memory nobody else uses yet.
   (Added 2026-12-16. Before that, the memory was freed at once.)
3. If the IOMMU does not confirm the invalidation, the space stays in
   quarantine until a retried block succeeds. The log says so.
4. The driver is restarted (at most three times), and the device gets a
   fresh domain.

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
   off; then its DMA buffers stay quarantined until the device is confirmed stopped (or, with VT-d, until the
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

The same suite runs with VT-d and makes the **device** hostile, through the DMA engine of QEMU's `edu`
device (since 2026-12-22). The driver learns from `dev` (flags bit 0) that the IOMMU confines its device, and only
then:
- copies 64 bytes into the device and back out inside its own DMA page. This works;
- has the device write to kernel memory at 0x100000, and 16 MiB past its own page. The IOMMU blocks both
  (fault reason 0x5, a write to a page that is not mapped), and the kernel logs
  `[deny] iommu: blocked DMA write by <device> at <page>`;
- **stale mapping:** each instance leaves its page's address in the device's destination register. After the
  crash, the next instance has the device write to that address, the previous driver's freed buffer. The IOMMU
  blocks it: the restarted driver gets a new domain without the old mappings.

Without an IOMMU the driver skips these writes, since they would land in memory that is not its own.

## Claims

AuroraOS claims, **only with VT-d covering all PCI devices**, that a device
driven by a ring-3 driver cannot read or write memory outside that driver's
DMA buffers. This claim is QEMU-tested, not hardware-validated.

AuroraOS does **not** claim:

- protection against a malicious or faulty device without an IOMMU;
- protection against forged MSIs (no interrupt remapping);
- malformed or inconsistent PCI bridge paths: those scopes are not accepted, and ring-3 driver admission remains fail-closed;
- protection against DMA by devices of in-kernel drivers or unbound devices
  (they stay in pass-through);
- protection before the kernel takes over (firmware and boot-time DMA);
- isolation of peer-to-peer traffic below a PCIe switch without ACS.

## Gaps and next steps

| Gap | Risk | Next step |
|---|---|---|
| No AMD-Vi support | R-04 | Driver for AMD IOMMU |
| No interrupt remapping | C1 on hostile devices | Enable IR in VT-d |
| Unbound devices in pass-through | C1 on hostile devices | Default-deny domain for unbound devices |
| No policy refused a DMA driver when no IOMMU is present | R-04 | **Done 2026-12-16 for driver packages:** `iommu=required` in `/system/drivers/dma-policy` (admin only) keeps network and display packages off without an IOMMU (QEMU tested, `iommu` suite). Built-in storage, USB and sound drivers still start: the machine must boot |
| Domain page tables of an ended driver are not freed (bounded by 3 restarts per device) | minor leak | Free them after a confirmed block |
| PCI bridge path resolution depends on live firmware bus numbering | malformed or inconsistent paths may prevent a device from starting | Add platform tests for multi-hop and nested bridge scopes; keep unresolved paths fail-closed |
| IOMMU invalidation failure during a failed DMA grant | backing allocation could still be reachable through stale IOTLB state | Keep the allocation pinned; retry/block the device before releasing it (implemented fail-safe) |
| Firmware advertises DMAR but VT-d cannot initialize | unrestricted DMA fallback could bypass the advertised protection | Refuse PCI ring-3 driver admission (implemented fail-closed) |
| One remapping unit only | multi-unit platforms unprotected | Parse every DRHD |


DMA allocation addresses use a monotonic per-address-space cursor. Mailbox registration validates the requested span against one live allocation, not merely the aggregate byte count, so a failed grant or reclaimed hole cannot authorize an adjacent or stale buffer.
