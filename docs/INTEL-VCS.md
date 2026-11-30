# Aurora Intel VCS submission and DMA confinement

This is the kernel submission broker for the first native Intel Haswell VCS
completion test. The target is Intel desktop GT2 `8086:0412` at
`0000:00:02.0`. This milestone builds the command stream and the DMA page
table image, and tests the submission lifecycle. It does **not** install a
live VT-d context, write Intel GPU registers, start GPU DMA, or decode video.
The shipping backend refuses every hardware attachment. Player remains on
its CPU path, and the RAM-only probe image keeps using the firmware display.

## What crosses the boundary

- The signed live driver can request the fixed probe through syscall `0x87`
  with no input arguments. General driver PCI config, BAR mapping and DMA
  grants remain unavailable to the native probe. The request is rejected
  outside the live build, for other drivers, and for a different PCI function.
- The kernel synthesizes a fixed Haswell video-command-streamer ring payload.
  It writes a nonzero request sequence into the hardware status page and
  polls for both the matching sequence and full ring retirement. It follows
  the Gen7 XCS status-write workaround from
  [Linux i915](https://raw.githubusercontent.com/torvalds/linux/v6.17/drivers/gpu/drm/i915/gt/gen6_engine_cs.c);
  the probe does not use interrupts, arbitrary batches, or codec packets.
- The [VT-d legacy second-level](https://cdrdv2-public.intel.com/774206/vt-directed-io-spec%20.pdf)
  table builder constructs a 39-bit, three-level 4 KiB layout. The ring
  leaf is device-read-only, the status leaf is read/write, and every other
  IOVA is absent. The builder rejects aliased, unaligned, zero, or
  out-of-range frames and clears the table image on rejection.
- The broker accepts only a backend that can attest exclusive engine and DMA
  ownership. A fault, timeout or partial submission requests reset and
  revocation. If teardown cannot prove DMA has stopped and invalidations
  have completed, the backend must pin the pages and the broker rejects
  subsequent submissions. The scheduler's general physical DMA API is not
  used for this path.

## Firmware and hardware gates

ACPI DMAR discovery validates the table and scopes without touching VT-d
registers. An exact IGD scope takes precedence over a segment-wide DRHD.
Malformed or duplicate records and IGD or unresolved reserved-memory
scopes block eligibility. A DMAR route is only an inventory result, not
proof of active isolation.

A live backend must still safely take the engine from firmware, check
DRHD capabilities and requester ownership, program the device context
and isolated GPU mappings, invalidate stale translations, and verify
quiescence, BME state, and fault status. Those are prerequisites to
submitting even the fixed ring payload. Do not change the shipping
backend to permit physical addresses or enable bus mastering solely
because the firmware reports DMAR. Never test a deliberately out-of-window
DMA transaction on a system without a previously established isolated
test environment.

## Test

From `aurora/`:

```sh
mkdir -p target
rustc --edition=2024 --test kernel/src/intel_media.rs -o target/intel-media-tests
target/intel-media-tests
ONLY=native-probe ./scripts/qemu-test.sh
```

Host tests use a state model to check sequence handling, ring encoding,
page-table permissions, failure handling and quarantine. The live image
smoke test boots QEMU both with and without an emulated Intel IOMMU and
checks that DMA stays disabled, GOP comes up and the attached SATA
sentinel is unchanged. Neither test executes the ring on Haswell or
demonstrates in-hardware DMA enforcement.
