# Graphics and desktop development | GPT | 2 January 2027

This is a software checkpoint. Track completion with the tests for the exact commit.
The hardware checklist below is deferred. The disabled physical copy backend stays disabled.

## Work in priority order

1. **Graphics drivers.** The native copy scheduler admits up to 64 pending validated
   requests for one engine and one active submission. It preserves mappings on
   timeout and requires external quiescence before recovery. It does not publish
   rings or supply a hardware interrupt handler. The CPU transport in copy::simulation now rotates between up to 16
   clients, validates decoded packets and checks cancellation and deadlines.
   Clients can now request one to eight transfers per turn. Fixed delay and optional bandwidth
   models are available. Weights control dispatch count, not
   byte throughput. Cancellation and empty queues forfeit unused credit.
   Retirement returns an idle client's destination while other work continues.
   The 46e8c6c AGX, host, fuzz and QEMU smoke workflows passed.
   Wait is measured from enqueue at the last simulated poll to dispatch.
   Count cancelled commands separately. A timeout earns no completed bytes.
   Next evaluate byte-based fairness under mixed-size workloads.
   Hardware execution and Moore Threads packet support remain deferred.
2. **AGX.** SoftwareQueue::generate_mips takes preallocated consecutive levels,
   checks all descriptors up front and uses alpha-aware linear filtering. A single
   serial covers the chain. Odd dimensions halve with truncation to at least one
   texel. SoftwareQueue::sample_mips selects the smallest supplied full-image level that
   avoids upscaling either axis. Shader derivative LOD, anisotropic filtering, more SPIR-V operations,
   depth/stencil and a conformant Vulkan driver remain open.
3. **Monitoring.** CPU percentages use deltas of task CPU milliseconds over
   elapsed milliseconds times online logical CPU count. The four-Hz display has
   10 ms kernel tick granularity. A new PID, worker count change, reset or long gap
   suppresses a reading. A PID currently identifies a task. No thread-group
   aggregation or process-start token is inferred. The selected process footer reports file and network
   byte rates from independent counter deltas. Physical disk rates already
   have their own graph. Per-core counters and interface rates remain open. Keep queue wait separate from engine busy.
4. **Desktop.** Shelf icons lift on hover or keyboard focus. Hit regions stay
   stationary. Reduced motion suppresses the enlargement. Multi-output scaling
   and broader consistency work remain open.
5. **Performance.** Full damage lists consider the incoming rectangle when
   choosing the lowest extra area. The gallery logs host tick and render latency for 60 GPU monitor updates.
   QEMU frame pacing remains separate.
6. **Multimedia.** In a seekable Player, keys 0 through 9 jump to tenths of
   the duration. End seeks to the final millisecond. Arrow seeks saturate.
   The JPEG decoder now rejects missing end markers before decoding. Both
   recorded media fuzz timeout inputs are regression tests. Scrubbing clamps to the last millisecond, unknown duration hides the knob,
   and the player fits metadata and output labels around the play button.
7. **Testing.** The AGX workflow compares two independent software gallery runs,
   including selected process rates, CPU and shelf views. This catches nondeterminism. Compare to a
   reviewed previous build for appearance changes. The prior 64ac6b3 GPU boot
   suite passed. The clock fixture now uses a fixed 1999 date with a moving time of day.
   The clock and media fuzz checks passed on e2d8131. The updates smoke
   test required one retry on that commit.

## Deferred physical validation

| Area | Hardware and evidence needed before enabling or claiming support |
| --- | --- |
| AMD | Exact RDNA2 SDMA 5.2 device and authorized firmware. Verify reset, ring publication, GPU VM, IOMMU isolation, fence and full-page readback. |
| Intel | Separate the Haswell register probe from Gen8 BLT execution. Verify exact generation, GGTT/PPGTT mappings, engine reset and readback on the matched board. |
| NVIDIA | Matched Turing card, firmware and authorized channel setup. Verify GPFIFO retirement, semaphore visibility and teardown. |
| Moore Threads | Confirm device revision and obtain a verified command and firmware interface. Memory metadata alone cannot authorize submission. |
| Memory, scheduling and recovery | On each board validate private contexts, preemption, eviction, VRAM pressure, interrupt routing, timeout recovery and DMA revocation across sleep and reset. |
| Displays and power | Test connectors, hotplug, mixed DPI, HDR, variable refresh, scanout timing, thermal limits, clocks, battery draw and suspend on compatible systems. |
| Monitoring and media | Correlate trusted engine counters, per-process residency and hardware encode/decode with independent device measurements. |
| Release | Run device-specific Vulkan conformance, long stress sessions and installer/recovery tests on expendable hardware. Record board IDs, firmware, build SHA, logs and checksums. |

Hardware is unnecessary for queue models, software shader development, CPU
reference rendering, QEMU integration and negative tests. Continue these while
physical devices are unavailable. Do not count CPU replays as hardware results.
