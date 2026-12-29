# Performance baselines

Roadmap §13: measure before optimizing, and track regressions over time. This page says what is measured, how,
the numbers today, and what the measurements already changed.

## How to measure

| Tool | What it measures | Where it runs |
|---|---|---|
| `perfbase` | System call, yield, pipe round trip and throughput, message round trip to itself and to another process (`switch`), starting a program (`spawn`), demand-paging fault, mmap and unmap, one call to the system service, file appends and mapped reads in AuraFS | Process suite (`scripts/qemu-test.py`, workflow `process`), or `run perfbase` in a terminal |
| Boot line | `boot: first frame after N ms of kernel uptime` on the serial log, every boot | Every suite |
| Frame lines | Test builds log each frame with the time to draw and present it in microseconds; the process suite takes the lower quartiles of whole-screen frames (`frame.full`) and partial ones (`frame.part`) over its run. A run has about ten whole-screen frames, half drawn while heavy test programs run; their median jumped between 51 and 127 ms from one run to the next, the lower quartile stays within 37 to 49 ms | Process suite |
| `nettest perf` | `net.udp.rtt` (a datagram to the host's echo server and back, median of 40), `net.http` (a whole small HTTP request, median of 9), `net.tcp.down` (1 MiB over one connection); in suite `netperf` also `net.tcp.up` (the other way, to a sink on the host) | Main suite, against QEMU's user network; written to `target/perf-main.txt` and compared with [`docs/evidence/perf-baseline-main.txt`](evidence/perf-baseline-main.txt) |
| `schedbench` | Scheduler scale and fairness (1 to 32 programs), nice shares, wake-up latency idle and loaded, start-and-reap cost and leaks | Process suite; numbers in [ROADMAP-STATUS](ROADMAP-STATUS.md#phase-1-62--scheduler-and-process-lifecycle) |
| `iotest` | Block cache hits, misses and read-ahead use for a file read twice | Storage suites |
| Player lines | Frames presented and dropped, presentation delay, A/V skew | Player suite (`boot1`) |
| `nettest` | TCP, UDP and DNS through the network daemon; per send call, its time as the program sees it | Network suites |
| `cpu` | The kernel loop: passes, the longest, passes over 50 ms, the time spent waiting for interrupts (`idle`), the slowest phases (total and longest stay); service calls taken and the wait from the call to being taken | `cpu` in a terminal; printed by the firewall and process suites |
| `net` | Sends on programs' connections and the time netd took for them | `net` in a terminal; printed by the firewall suite |
| desktopd's slow-frame note | A frame over 40 ms: where its time went (window bodies, composition, the copy, overlays, in millions of cycles) and which bodies were drawn again | Serial log, any suite |

`perfbase` times with the time-stamp counter, calibrated against the kernel's millisecond clock over 300 ms.
Each measurement repeats the operation thousands of times and reports the median of five rounds. It prints one
line per measurement, `perf: <key> <value> <unit>`.

The process suite writes these lines (and the boot time) to `target/perf-latest.txt`. It then runs
`scripts/perf-compare.py` against the recorded baseline, [`docs/evidence/perf-baseline.txt`](evidence/perf-baseline.txt),
and prints the comparison:

```
python3 scripts/perf-compare.py                    # target/perf-latest.txt against the baseline
python3 scripts/perf-compare.py run.txt base.txt   # any two runs
python3 scripts/perf-compare.py --record           # accept the latest run as the new baseline
```

A time more than twice its baseline, or a rate under half, is reported as `REGRESSED` and the script exits 1.
The suite reports this but does not fail on it, because QEMU timing depends on the host: the same build has
varied by up to 1.6x between runs. A whole 10 ms timer tick added to a path is a 2.5x to 1000x change, so the
comparison still catches it. Record a new baseline only for an intended change, and say why in the commit.

## Numbers today

Software-emulated (TCG) QEMU, 2 CPUs, 1 GiB, Linux host with 4 CPUs, 2026-12-22. Absolute values are what
emulation costs. They are not hardware numbers, and are meaningful only next to each other and over time.

| Measurement | Value | Notes |
|---|---|---|
| `syscall` | 4.2 µs | The cheapest call through the system-call path (uptime). The time page answers the same question with no call |
| `yield` | 6.0 µs | Giving up the CPU with nothing else ready |
| `pipe.rtt` | 21.8 µs | 64 bytes written to a pipe and read back |
| `pipe.mbps` | 11 MB/s | 16 MiB through a pipe in 16 KiB writes |
| `msg.rtt` | 12.5 µs | A 64-byte message to oneself and back |
| `fault` | 23 to 36 µs per page | First touch of anonymous memory, 2048 pages |
| `fault.pooled` | 3 to 16 µs per page | The same for 128 pages after a pause, with the kernel's zeroed frames ready (added 2026-12-23) |
| `zero` | 1.3 to 1.6 µs per page | Clearing one already-mapped page: what zeroing a frame costs (added 2026-12-23) |
| `mmap` | 55 to 67 µs | Map and unmap 1 MiB, now on the caller's CPU; 4.7 ms through the kernel task before 2026-12-23 (see below) |
| `service` | 1.0 ms | One call to the system service (the session summary) |
| `file.write` | 553 KB/s | 32 appends of 7000 bytes to a file in the program's own folder (encrypted); 239 KB/s before 2026-12-24. See below |
| `file.read` | 3.5 GB/s | The same file read through a mapping, every page touched: served from memory |
| `file.read.cold` | 9 to 24 MB/s | A 512 KiB file of random bytes (so not stored compressed) mapped and every page touched right after `sync drop` emptied the block cache (added 2026-12-24; main suite, `perfbase make`/`read`). Read-ahead brings the 128 blocks in with 9 misses and 12 disk requests (printed as `perfbase read:`). Runs on one machine differ this much with what else the host does; since files are mapped on demand (2026-12-25) it was 12 to 14 MB/s in the four runs so far |
| `file.part.cold` | 7 to 14 ms | 4000 bytes from the middle of that file after another `sync drop`: opened, read and closed (added 2026-12-25; `perfbase part`). Only the blocks they are in are read and checked. Before, opening read all of it, the 33 ms of a cold read, and that grew with the file |
| `file.read.warm` | 24 MB/s | The same mapping again, every block cached. The file is in the program's private folder, so this is mostly decryption (XChaCha20-Poly1305 in software, on QEMU's emulated CPU), not the cache: the disk adds about 12 ms of the cold read's 33. The emulated CPU sets this speed: run directly on the build machine, the same code opens 4 KiB blocks at 330 MB/s without and about 600 MB/s with vector instructions (2026-12-25) |
| `file.copy` | 2.4 to 5.0 MB/s | That 224 KB file copied whole four times, each copy written and committed to the disk (added 2026-12-23; emulated storage varies about 2x between runs) |
| `file.sync` | 11 ms | `sync` after a 4000-byte save, every volume flushed to its disk, median of 9 (added 2026-12-23) |
| `reclaim` | 1.6 to 4 µs per page | 8 MiB of touched memory given back with `munmap`, 1 to 2.5 GB/s; was 34 µs per page (added 2026-12-23, see below) |
| `boot` | 12.4 s | Kernel uptime at the first frame (firmware time not included) |
| `switch` | 118 µs | A 64-byte message to another process and its answer (added 2026-12-23): two wake-ups and two switches, against 16 µs for a message to oneself |
| `spawn` | 9.9 ms | Starting `perfbase exit` (a 57 KiB program) and reaping it, median of 9 (added 2026-12-23). 129 ms until 2026-12-24, see below |
| `frame.full` | 43 ms | Drawing and presenting a whole-screen frame, lower quartile over the process suite (added 2026-12-23) |
| `frame.part` | 61 ms | The same for frames that change part of the screen. Slower than whole frames in this suite: most are Terminal redraws, which draw the window body again (see "Frames and the network path") |
| `net.udp.rtt` | 4.2 ms | 67 ms until 2026-12-24: see below |
| `net.http` | 10 ms | A small HTTP request: connect, request, answer, close |
| `net.tcp.down` | 4700 KB/s | 1 MiB over one TCP connection. 1100 KB/s until 2026-12-25: see below |
| `net.tcp.up` | 2900 KB/s | The same the other way (suite `netperf`, added 2026-12-25). 710 to 770 KB/s in the 4 KB pieces it took before: see below |
| `mixed.read.idle` | 1.7 ms | A small file read through the system service, nothing else running (median of 40) |
| `mixed.read.busy` | 6.3 ms | The same read while another process saves 4000-byte files without pause (median of 40). 8.8 ms until 2026-12-25: waiting reads are now served right after each write and between the slow phases of a pass, instead of in the next pass; what is left is the write under way |
| `mixed.read.worst` | 10 to 17 ms | The slowest of those 40 |
| `mixed.write` | 332 KB/s | What the writer stored meanwhile |

`file.read` above times only touching pages that `mmap` had already filled, so it is memory speed; `file.read.warm` includes the read.

The files of `perfbase` are private: their seal is what is checked. The sums in plain files (AuraFS format 5) cost 0.17 ms for each MB read: from memory,
on the build machine, a 16 MB file is read at 2.2 GB/s instead of 3.5. Writing takes the same time as before (2026-12-26).

## What the measurements changed

**The comparison compared nothing (found 2026-12-23).** The process suite took the `perf:` lines from the log
after a mark that the next step (`exitstorm`, added later) moved. From then on `target/perf-latest.txt` held only
the boot time, and `perf-compare.py` reported every other measurement as missing, which nobody read because the
comparison does not fail the suite. The lines are now taken right after perfbase, and fewer than 20 fail the
suite. The first run after the fix found a real regression (next paragraph).

**A service call took 3.5 times as long as on 2026-12-22 (fixed 2026-12-24).** `service` measured 5.4 ms against the 1.5 ms
baseline; runs earlier on 2026-12-23 gave 3.2 and 3.9 ms. The call measured is `here`, which does no work, so
the time is the wait for the kernel task's loop to reach the call: a call is served once per pass, and passes
grew as work moved through the loop. The process suite now prints the loop's statistics (`cpu`) after perfbase
to show where a pass goes. The baseline kept 1.5 ms so the comparison went on reporting it. The first runs
with the statistics (and idle time counted apart, next paragraph) gave 2.8 ms for `service`; outside idle time
the loop spent 53 s redrawing, against 7 s serving calls and under 5 s in each other phase, and its longest
redraw took 370 ms. A call that comes in while the loop draws waits for the drawing to finish: the average
wait from a call to its being taken was 13 ms, the longest 5 s. Since 2026-12-24 calls that
neither draw nor concern the desktop are served while `desktopd` draws (`between_draws`), one at a time. The process
suite's first `cpu` then showed an average wait of 40 ms instead of 77 (one run each, start-up included). `service`
itself stayed near 3 ms. The cause was not the loop: the kernel's request that the program's processor take it up
again got lost, since that processor found the scheduler's lock taken and gave up ("Requests between processors" in
[KERNEL.md](KERNEL.md)), and the program went on at its next tick. Waiting for the lock for a moment brought
`service` to 0.70 to 0.82 ms (suite `perfbase`, three rounds each, 2.8 to 3.0 ms before).

**The loop's slowest phase was its idle time (found 2026-12-23).** `cpu` named `media` as the loop's slowest
phase by far (58 s of a process-suite run, against 52 s for redrawing) although nothing played. The wait for
the next interrupt at the top of each pass was charged to the phase that ran last, which is `media`. That wait
is now a phase of its own, `idle`, reported apart from the others.

**The network path was slow (measured inside and fixed 2026-12-24).** A datagram to the host and back took 60 ms
and a download read 40 KB/s, against well under a millisecond for QEMU's user network itself. The calls were not
what took the time: a send waited 9 ms for the kernel and 5 ms in netd, and still took 47 ms for the program.

| Cause | Fix | Round trip | Small HTTP request | Download |
|---|---|---|---|---|
| | before | 60 ms | 200 ms | 40 KB/s |
| After each frame a network driver looked for more 500 times, giving way in between. It ranks above programs, so one on the same CPU did not run for 40 ms | A driver whose interrupt has proven itself sleeps at once, and rings the kernel's doorbell for the frames it delivered | 9 ms | 19 ms | 136 KB/s |
| netd told its TCP stack that the link takes bursts of one frame. The stack cuts the window it offers to that, so each frame waited for the answer to the one before, 10 ms with the stack's delayed answers | Bursts of 16 frames, half of what an adapter's ring holds. The RTL8139's ring grew from 8 to 32 KiB for it | 5 to 10 ms | 10 to 22 ms | 770 to 1280 KB/s |

**Downloads moved 4 KB a call (fixed 2026-12-25).** `nettest perf` now says where a download's time goes: 257 receives
took all of it, 2 to 3 ms each, and the program never waited for data. netd answers a receive in 0.4 ms; the rest is
the wait for the kernel loop. The call takes 16 KB, but the program library asked for 4 KB, the size of its buffer on
the stack. It now has the kernel answer straight into the program's buffer when that is large enough. A download in
suite `netperf` went from 1360 to 1980 KB/s to 3270 to 5520 KB/s, in 67 receives. `net` shows the same counts for all
programs.

**Uploads moved 4 KB a call too (fixed 2026-12-25).** A request to the system service could hold 8 KB, and a send took
4 KB of it. A request now holds 16 KB and what goes before it (`CALL_REQUEST_MAX`), and `net_send_placed` in the program
library sends that much without copying it first; print jobs use it, and the shell and the SDK write files in pieces of
that size. Suite `netperf` measures both in one run: 2912 KB/s in 16 KB pieces, 708 to 771 KB/s in 4 KB pieces.
Requests that wait in the kernel (`SYS_CALL_ASYNC`) stay at 8 KB.

A held `CALL_NET_WAIT` is also looked at when frames arrive, not only once a tick. The suites `netperf` (e1000)
and `nic-vendors` (RTL8139, virtio-net) fail when a download falls under 600 KB/s or differs from the file. The disk drivers look 200 times
in the same way, and there it pays: the kernel posts requests back to back. Without it (suite `perfbase`, three
rounds each) `file.write` fell from 466 to 414 KB/s and `file.copy` from 1680 to 1230 KB/s, so it stays.

**Starting a program took 90 to 130 ms, nearly all of it waiting for its end (fixed 2026-12-24).** `spawn` starts a
program that ends at once and waits for it. Timed apart: checking the signature 2 ms, making the process 1.4 ms, the
whole start call 5 to 9 ms, and `wait` 80 to 250 ms. An ended program's handles were closed and its parent woken only
where the kernel loop clears programs away, after the redraw that the previous program's last line had caused. That
step is now separate (`settle_exits`), an exit rings the kernel's doorbell for it, and it is also done while
`desktopd` draws. `spawn` measures 5.9 to 8.8 ms (suite `perfbase`, three rounds).

**The desktop took 3 to 4 s to start (fixed 2026-12-24).** The kernel waits for `desktopd` meanwhile, so nothing else
moved either. The wallpaper worked out some 15 sines per pixel that depend on the column alone, and the blur behind the
sign-in screen went down each column of the picture on its own, missing the cache at every pixel. Both now give the same
bytes (host tests compare them with the first versions) for less work. From the suites' logs (sessions, prism, process and display after the change):

| Command to `desktopd` | Before | After |
|---|---|---|
| Making the desktop | 1.8 to 4.7 s | 0.7 to 1.3 s |
| Locking the screen for the first time | 1.4 to 2.9 s | 0.3 to 0.5 s |

**Requests wait for the kernel task's next turn, not for the timer.** Memory requests (mmap, munmap,
mprotect, heap growth, shared memory), spawn, threads, msync and every call to the system service are served
by the kernel task on CPU 0. That task dozed until the next 10 ms timer tick unless a server rang its doorbell,
and these requests did not ring it. Each request therefore waited for a tick:

| Measurement | Before | After |
|---|---|---|
| `service` | 10.2 ms | 1.5 ms (6.6x faster) |
| `mmap` (map plus unmap) | 20.3 ms | 4.7 ms (4.3x) |

Now a request rings the doorbell as it blocks (`ask_kernel` in `kernel/src/proc/scheduler.rs`). The caller waits until
the request is served, so a program cannot ring the doorbell faster than the kernel answers. `schedbench`
fairness, nice shares and wake-up latency are unchanged.

The kernel loop also no longer halts while the doorbell is rung: a request that arrived during a pass used to
wait for the next timer tick, because the loop's halt at the top of each pass did not look at the doorbell.

The time left is one pass of the kernel task's loop. Memory requests come late in the pass, after storage,
desktop and power work. Serving them earlier in the pass, or moving them off the kernel task, is the next
step. This is why the `mmap` number is still in milliseconds. Serving them at the start of the pass was
tried and measured. It made no difference, because on average a request waits for the rest of the current
pass wherever in the pass it is served. Serving memory requests on the calling CPU needs the kernel heap to
be usable outside the kernel task, which is a larger change.

**Appending to a file rewrote it (fixed 2026-12-24).** AuraFS stored a file's content as one unit, so an append
read the whole file and wrote it back, and n appends cost O(n²) bytes: about 29 ms per 7000-byte append in
`file.write` (239 KB/s). An append now copies the last block only, and private files are sealed block by block
([ADR 0007](adr/0007-aurafs-sealed-by-block.md)). The same benchmark takes about 13 ms per append (553 KB/s, one run).
That is for a file of at most 224 KB. The old cost grew with the file and the new one does not: in the host test an
append to a 600 KB log takes about 10 block writes, where a rewrite takes over 150. The system's own logs gain the
same way.

**A small read waits behind writes.** With a second process saving files without pause, a small read takes
about four times as long (12.1 ms against 3.1 ms) and at worst seven times. The system service handles one
request at a time, and the block layer one disk request at a time (KERNEL.md, "Block requests"), so a read
queues behind whatever save is in progress, including that save's flushes. There is no priority between
readers and writers, and no read can overtake a write. Splitting large saves into steps the service can
interleave, or serving reads of cached blocks without the queue, would shorten the wait.

## Frames and the network path (measured 2026-12-22)

Where a frame's time goes, from desktopd's slow-frame note during the firewall suite's upload (the Terminal and
Files open, the Terminal's caret and output changing):

| Measurement | Before | After |
|---|---|---|
| Terminal body drawn again | about 180 Mcycles | about 70 Mcycles |
| A frame while the Terminal changes | 90 to 130 ms | 50 to 60 ms |

Nearly all of a frame was the Terminal's body: its rounded background and outline went through the per-pixel
distance function over the whole 600 x 430 window, twice, and every float operation is slow under emulation.
`fill_rrect` and `stroke_rrect` now skip the pixels whose coverage is known (fully inside the fill, inside the
outline's ring), pixel for pixel the same (`rrect_shortcuts_match_per_pixel`). What remains is mostly text.

(As measured then; an upload now runs at about 2.9 MB/s, see "Uploads moved 4 KB a call too" above.)
The network upload is not limited by the link. `nettest upload` (256 KiB to a host sink) took 3.2 to 4.6 s from
run to run, in 65 send calls of about 4 KiB. netd takes about 5 ms for each; the rest of a call's 50 to 70 ms is
the wait for the kernel loop to take it (36 to 54 ms on average), because the kernel loop serves service calls
between its other work, drawing included. Frames between the adapter and netd, and network calls, are now also
taken between the loop's slow phases, not once a pass; that did not change the upload time measurably. Serving
network calls outside the kernel loop (programs to netd directly) is the remaining fix, and it is not done.

## Memory calls no longer wait for the desktop (2026-12-23)

The first `reclaim` measurement gave 34 µs a page for 8 MiB, slower than first touching the page. Taking a
page out of the process's page list was a linear search per page; making it one pass at the end did not move
the number, so the search was not the cost. The cost was the wait: `mmap`, `munmap`, `mprotect`, heap growth
and page-out are served by the kernel task, once per pass of the desktop loop, and a pass can wait hundreds of
milliseconds for `desktopd` to draw. While it waits, the loop now also serves every program's memory calls that
need no file and no new process (`proc::serve_memory_quick`). `reclaim` fell to 1.6 µs a page. `mmap` (a map
and an unmap of 1 MiB, 200 times while the desktop is idle) stayed at about 5.5 ms per pair: there the wait was
for the kernel task to be scheduled at all. Three changes followed:

- When a doorbell ends the kernel task's idle wait (`proc::doze`, `telemetry::halt`), it serves those memory
  calls before the rest of its pass: 5.5 to 4.0 ms.
- A lazy anonymous mapping only records a region, so the system call makes it on the caller's CPU.
- Unmapping or protecting up to 1 MiB in a single-threaded program needs no shootdown (no other CPU holds its
  translations), so the system call does it too, with a local flush. Larger ranges, and programs with other
  threads, still go to the kernel task: the work holds the scheduler lock, which every CPU needs to switch
  tasks, and 8 MiB took 8 ms.

`mmap` fell to 55 to 67 µs per pair, 60 to 70 times faster.

## First-touch faults (looked at 2026-12-23)

A first touch costs 23 to 36 µs a page over 8 MiB, against 3 to 16 µs for 128 pages with zeroed frames
ready. Zeroing a page costs 1.3 to 1.6 µs, so it is not the difference. Counted in the kernel: no fault of the
run was over the memory budget (user pages stood at 639 of 12288), and no fault during the measurement found
the frame pool empty (260 did earlier in the boot), so neither `make_room` nor fault retries explain it.
Ringing the kernel task to refill the pool when it fell below half changed nothing measurable and was not
kept. The spread between identical runs (`fault.pooled` 3 to 16 µs) is as large as the effect, so this is
left until it can be measured on hardware.

## Under memory pressure (2026-12-24)

The `sync-reclaim` suite has three programs hold 12 MiB each and write flat out on their own CPUs, while a fourth
asks for 16 MiB at once. The page budget is 48 MiB (as on the smallest machine; the test sets it). One run in QEMU (5 emulated CPUs on a 4-CPU host that was
also fuzzing):

| Step | Time |
|---|---|
| 16 MiB granted and filled with zeroes, 1461 pages of it taken from the running programs (2 TLB shootdowns) | 20 ms |
| Each program then reads its 12 MiB again, with what was taken coming back from the swap area | 0, 160 and 1100 ms |

- Nobody was ended, and every page came back intact.
- What was found and changed: a program waiting for a page on disk used to retry its fault until the page came.
  It burned 17 to 75 s of CPU for 4 s of work. It now sleeps, and up to 16 neighbouring pages come with the page
  it wants. The same work takes 3 to 4 s of CPU (R-18 in [RISKS.md](RISKS.md)). The suite fails above 9 s.
- **Pages from disk:** the kernel task fetches them between its slow phases, not once per pass, brings in the rest
  of the 32-page cluster it had to read anyway, and stays up to 1 ms for the program's next request (20 ms in all).
  `swapdisk` walks 640 pages with 343 to 347 on disk in 140 and 170 ms; before, 270 ms (swap-partition suite, one run
  before and two after).
- What remains: a walk over 12 MiB whose pages were taken still takes 650 to 840 ms (three runs), since the kernel
  task reads and opens one cluster at a time for all programs that wait.

## Requests to the disk

A disk takes a request of 128 KiB in little more time than one of 4 KiB, so what counts is how many there are. Every write used
to be one block (4 KiB) at a time, whatever the drivers could take: 128 KiB have been possible since the drivers moved to ring 3.
Measured on the host at the disk's driver, on an empty volume (2026-12-26; `aurafs/tests/io_cost.rs` and `vfs/src/tests_cost.rs`, which
fail beyond limits a little above these numbers):

| Work | Requests before | After |
|---|---|---|
| AuraFS: write a file of 4 MiB | 1040 | 41 |
| AuraFS: write 100 small files, each one safe on the disk | 1146, and 400 flushes | 741, and 300 flushes |
| AuraFS: read 100 small files from the disk | 102 | 9 |
| AuraFS: read 4 MiB from the disk | 39 | 36 |
| AuraFS: two files read in turn | 73 | 69 |
| AuraFS: what is in use, wanted again after 8 MiB of another file went by | 43 | 0 |
| FAT32: write 4 MiB | 1412 | 41 |
| exFAT: write 4 MiB | 1026 | 34 |
| ext4: write 4 MiB | 1042 | 42 |

What changed: neighbouring blocks go in one request in all file systems and on the swap area; FAT writes its table in runs, not a
sector at a time, and its data in pieces of 128 KiB, not of 32 clusters; a change of AuraFS takes three flushes, not four
([AURAFS.md](AURAFS.md), "Copy-on-write and journal"); and the block cache follows several readers, takes hints and keeps what is used
again ([KERNEL.md](KERNEL.md), "Block cache and read-ahead").

What that is in time, in QEMU: a file of 9 MB copied with `dup` in the image before the change and in the one after it, on the same
computer in the order old, new, new, old (2026-12-26; the 0.6 s that typing the command takes are left out):

| Copy | Before | After |
|---|---|---|
| FAT32 to the system disk | 0.74 s | 0.27 s |
| System disk to FAT32 | 0.74 s | 0.37 s |
| System disk to a private file (encrypted) | 0.76 s | 0.34 s |

Reading that file from the disk took the same time as before, on both: a long file read from start to end was read ahead already.
The files of `perfbase` have 224 KB, are encrypted and are flushed after each write, so its numbers hardly show the difference
(`file.write` 543 to 746 KB/s and `file.copy` 2.7 to 3.7 MB/s in three rounds, against 513 to 554 KB/s and 2.3 to 2.8 MB/s in the
last run before). An emulated disk has no way to go between requests; a real one, above all a USB stick, should gain more.
Not measured on real disks.

## Not measured yet

- Graphics: the time from a surface commit to presentation. The player measures presentation delay for video
  only.
- Reads of long files from the disk without decryption. `file.read.cold` reads 512 KiB of a private file, and
  that is mostly decryption. Writes are measured by `file.copy`, flushes by `file.sync`.
- How long one page takes to come back from the swap area. The section below gives whole walks only.
- Any number on real hardware. The [hardware matrix](HARDWARE-MATRIX.md) lists the machines to measure on.
