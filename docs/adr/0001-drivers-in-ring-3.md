# 0001. Device drivers run as signed ring-3 processes

Status: Accepted
Date: 2026-12-22 (decision made during the userspace migration, see [USERSPACE-MIGRATION.md](../USERSPACE-MIGRATION.md))

## Context
A fault in a kernel driver takes the whole system down, and a compromised driver owns all memory. AHCI,
NVMe, HDA, USB host controllers, PS/2 and the network stack started in the kernel.

## Decision
Every device driver is a separate ring-3 process, loaded only from a signed package. The kernel grants it
its device's registers, interrupts and DMA buffers (with VT-d, the device reaches only those buffers), and
restarts it up to three times when it ends. Requests that were in flight are sent again.

## Consequences
- A driver crash costs a restart, not a reboot (tested by the storage, display and nic-vendors suites).
- Every request crosses a process boundary: I/O latency is higher than in-kernel drivers
  ([PERFORMANCE.md](../PERFORMANCE.md)). Requests to the kernel task ring a doorbell ([0004](0004-kernel-doorbell.md)).
- Without VT-d a driver's device can still reach all memory ([DMA-POSTURE.md](../DMA-POSTURE.md)).

## Revisit when
A device class needs latency the mailbox cannot meet, measured on hardware.
