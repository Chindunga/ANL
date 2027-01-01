# Security review and fuzzing

This is the project's own review, not an independent one. It covers the code that reads input an
attacker can control: disks and files, packages, media, TPM replies, program images, shell lines,
network requests, and system calls from programs.

## Fuzzing the parsers

The `fuzz/` crate holds [libFuzzer](https://llvm.org/docs/LibFuzzer.html) targets, built with
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and AddressSanitizer. Each target runs the same code
the kernel runs; nothing is copied into a test double.

| Target | What it reads | Why it matters |
|---|---|---|
| `fs_image` | Partition tables (MBR, GPT) and every mountable file system: FAT12/16/32, exFAT, ext2/3/4, NTFS, ISO 9660, APFS and AuraFS. Each image is mounted, walked, read, checked and written to. | Any USB stick or disk image is mounted. Since the parsers moved to `fsd`, a failure ends that volume's process; AuraFS images are still parsed by the kernel. |
| `media` | Probing and opening WAV, MP3, JPEG, BMP, AVI (MJPEG), MP4 and H.264/HEVC streams, plus the first frames of video and their sound. | Any file can be opened. Decoding runs in `mediad`, a sandboxed process. |
| `hevc` | HEVC video to its last picture, through the same steps as the player. Whole NAL units are also repeated, dropped, moved and cut. | As above. |
| `aac` | AAC packets with the configurations the player accepts, also as silence with a bandwidth extension behind it. | As above. |
| `text` | Strings on their way to the screen: cleaned for the Terminal, taken apart into rows, wrapped, laid out in both directions with the fallback fonts, measured and drawn. | Programs, networks and files name things that the desktop shows. |
| `packages` | App manifests and packages, developer certificates and developer-signed packages, package deltas (also with the base hash forced to match, so the copy and insert operations are reached), revocation lists, driver package manifests, service unit files, program signatures. | These come from files and downloads. |
| `tpm2` | Every reply the kernel reads from a TPM, and the attestation structure. | A broken or hostile TPM must not stop the kernel. |
| `elf` | The kernel's ELF loader (`abi/elf.rs`, shared with the kernel), loading into a model address space. | It loads every program. |
| `print` | HTTP and IPP answers from a printer. | Any device on the network can say it is a printer. |
| `updates` | What an update server sends: addresses, HTTP answers cut anywhere, the list before and after its signature is checked; the facts the kernel writes for `updaterd`. | The server, or whoever answers in its place, may be hostile. |
| `certs` | The certificates a TLS server shows, checked against a trust store: names, dates, paths, signatures. It fails if anything counts that no authority there signed. | Anyone on the network can show certificates. |
| `tls` | A TLS connection (`tls/`), both versions, with a server in the same process and somebody between who changes, removes, repeats or adds bytes; or made-up bytes for a server. It fails if the program hears anything the server did not say, takes a cut connection for the end, or an honest one does not work. | Anyone on the way can do this. |
| `net` | The packet filter, router advertisements, DHCPv6 answers and certificates. | They arrive from the network. |
| `stack` | netd's TCP/IP stack: smoltcp with netd's features, sizes and sockets. Raw frames, TCP segments that follow its sequence numbers, DHCP and UDP datagrams, time passing and what programs do. Everything it sends must be whole, and it must come to rest. | Every frame the firewall lets in reaches it. |
| `wifi` | 802.11 frames as a station receives them, and the WPA handshake. | Anyone in radio range can send them. |
| `dns`, `wireguard` | DNS answers; WireGuard messages. | They arrive from the network. |
| `acpi` | ACPI tables and the AML device scan. | Broken firmware must not stop the boot. |
| `aml` | The firmware's bytecode, loaded and run by `acpid`'s interpreter, with hardware refused and with hardware that answers. | It comes from the firmware, and laptops need it for battery and lid. |
| `usb` | USB descriptors, the report descriptors and reports of mice and tablets, and PS/2 mouse packets. | Any device can be plugged in. |
| `usbbus` | The class drivers (hubs, keyboards, mice, sticks) with controllers and devices that mostly behave and then do not: they stall, fall silent, answer short, lie in their status, come and go. | As above. |
| `power` | The real `powerd` against a model of the kernel's power port, with clients that send anything. | Any program can talk to it, and it decides when the machine sleeps. |
| `mixer` | The sound daemon's mixer, with owners of streams that say anything about them beside one that is honest: as much of that one is heard as without the others. | Any program can have a stream. |
| `deskipc` | The desktop's messages to the kernel. | The desktop is an ordinary process. |
| `shell` | Lines typed at the shell, run as an account and as the admin on a fixture disk. | The shell runs inside the kernel. |

### Campaign of 2026-12-24

`scripts/fuzz.sh` ran every target for 10 minutes, on one CPU at the lowest priority. `fs_image` stopped on finding
14 while it was still loading its seeds, so it ran again for 20 minutes after the fix. No other target crashed, hung
or ran out of memory.

| Target | Runs | Edges covered |
|---|---|---|
| `print` | 13,064,797 | 592 |
| `net` | 6,609,319 | 1,980 |
| `wifi` | 4,256,656 | 1,359 |
| `acpi` | 1,095,766 | 537 |
| `dns` | 3,147,334 | 642 |
| `usb` | 20,781,676 | 466 |
| `deskipc` | 48,718,978 | 1,575 |
| `tpm2` | 14,223,617 | 467 |
| `wireguard` | 688,583 | 1,160 |
| `elf` | 27,603 | 252 |
| `packages` | 11,013,895 | 2,044 |
| `shell` | 95,660 | 5,734 |
| `media` | 471,597 | 16,286 |
| `fs_image` (after the fix) | 1,186,752 | 5,852 |

The `aml` target came a day later. Its first run stopped at once on finding 15; with the new interpreter, 395,000 runs
in 2 minutes and 120,000 with overflow checks in 4 were clean.

The `stack` target followed: 1,754,788 runs in 15 minutes, 3,147 edges, no finding in smoltcp 0.12. CI found the
first on 2026-12-29 (34).

The last five came on 2026-12-25, with the findings 16 to 19. After the fixes each ran for 7 minutes
without a finding: `usbbus` 192,415 runs and 4,033 edges, `power` 4,585 and 4,175, `hevc` 63,510 and 15,597, `aac`
85,768 and 7,039, `text` 7,892 and 6,788. `media` ran for as long with the films that HEVC and AAC added: 329,969
runs, 16,598 edges, clean.

The same day `updates` was added with the update server (876,399 runs in 4 minutes, 2,098 edges, clean after one fix),
and `fs_image` ran for 5 minutes on ext4 volumes with something in their journals (163,806 runs, 6,870 edges, clean).
On 2026-12-26 it ran for 15 minutes with a new rule, that a volume is clean for a check after its repair (91,560 runs, 7,518 edges, clean).
`certs` was added with the new certificate check (851,820 runs in 200 s, 3,267 edges, clean).
`tls` was added with the new TLS library (273,186), and `certs` learned lists of withdrawn certificates (4,753,096).

`elf` and `shell` run slowly, so their counts are low for the time spent.

Run it (nightly toolchain, from the repository root):

```
cargo install cargo-fuzz
bash fuzz/seeds.sh                      # seed corpora from real images, programs, media and tests
bash scripts/fuzz.sh 600                # every target, 10 minutes each
bash scripts/fuzz.sh 3600 fs_image      # or one, for longer
```

`.github/workflows/fuzz.yml` does this each week, once it is on the default branch, and briefly when the fuzz crate
changes. Each run adds runs and coverage per target to `fuzz/trend.tsv`, which its summary shows.

`seeds.sh` makes the seeds from `mkfs.fat`, `mke2fs`, `sfdisk`, the dfVFS test images in
`vfs/testdata`, signed programs and packages from a media build, `ffmpeg` output and shell lines from
the tests.

### Scheduled and manual campaign

The default-branch workflow [Scheduled and manual fuzzing](../.github/workflows/fuzz-schedule.yml)
is configured for Sunday at 01:23 UTC. It resolves the current `main`, `claude` and `GPT` heads
once, then plans and checks out those immutable commit SHAs. Manual runs may select one branch or
all three and set `seconds` per target (default 480; accepted 1–1800):

```sh
gh workflow run fuzz-schedule.yml --ref main -f branch=all -f seconds=60
```

Each selected snapshot supplies its own fuzz manifest, seeds and campaign harness. At the time of
this change, main declares 11 parser targets and Claude/GPT each declare 27; these are observed
counts, not permanent guarantees or evidence that every campaign passed. The worker rejects
invalid or missing target paths, partitions all declared targets into groups with at most 7200
seconds of requested fuzz time, and retains isolated branch/group corpora and trend records.
This is scheduled parser fuzzing, not continuous coverage or a substitute for QEMU system-call
tests or independent review. Claude/GPT's short push-triggered fuzz workflows remain separate.

## Fuzzing the system calls

`sysfuzz` starts 160 `sysfuzzkid` children, four at a time. Each child makes 3,000 system calls:
- **Calls:** nine in ten are known calls, the rest are numbers from 0 to 255.
- **Arguments:** a mix of:
  - small numbers, edge values and powers of two;
  - addresses inside the child's own memory, unaligned or running past its end;
  - kernel addresses, non-canonical addresses and random values.
- **Limits:** a child that still runs after 3 seconds is killed, which also tests ending a process blocked in any call. Children start their own session and never signal their parent; `end` is skipped.

The QEMU `sysfuzz` test (`ONLY=sysfuzz`) passes when there is no kernel panic and, afterwards, the
shell still answers, programs still start and files can still be written. Last run: 160 children in
110 s; 20 finished, 17 ended by a fault or signal, 123 were killed while blocked; no kernel panic.

## Review by hand

Checked by reading the code:
- **System calls:**
  - Buffer checks (`Space::user_buffer`) on every call that takes a pointer.
  - Length limits on every copy.
  - The `sigreturn` frame: only user addresses come back, the segment selectors stay the kernel's, flags are masked, and MXCSR is masked to supported bits.
  - `set_tls`: only user addresses.
  - Signals and process groups cannot reach another session.
- **Network:**
  - The HTTP server's request size limit, path decoding and confinement to `/public`.
  - Its access checks against accounts and labels.
- **Programs and services:**
  - The ELF loader's bounds and overflow checks.
  - The order of signature, revocation and sandbox checks when a program or package starts.
- **Packages and updates (December 2026):**
  - Developer certificates: parsing, signature by the build key, the `<id>-` name rule, the permission cap, the sandbox rule and revocation by id.
  - Deltas: every bound in `apply`, the hash of the package it applies to and of the result, and the signature check of the result.
  - Removing an app clears its grants and policy, so a later package of the same name starts with none.
- **Sessions and credentials (December 2026):**
  - Fast user switching: whose prompts are shown, which file keys stay loaded, and what `sessions end` stops.
  - Where typed credentials can end up: Terminal echo, history, the serial trace and freed memory.

## Findings and fixes

| # | Where | Problem | Effect | Fix |
|---|---|---|---|---|
| 1 | `vfs/src/part.rs` (GPT) | The entry size in a GPT header was not bounded. | A crafted disk made the kernel try to allocate up to 4 TiB, which stops the kernel. | Entry sizes must be a power of two from 128 to 1024 bytes; end sectors are checked. Found by `fs_image`. |
| 2 | `vfs/src/ntfs.rs` | A resident attribute shorter than its value header was read past its end. | Out-of-bounds read on a crafted NTFS volume, which stops the kernel. | Length checks, and all on-disk field readers (`le16/le32/le64`) now read a field past the end of its buffer as zero. Found by `fs_image`. |
| 3 | `vfs/src/lib.rs` (`Partition`) | Sector arithmetic could overflow with a crafted partition table. | Reads outside the partition. | Checked sums. |
| 4 | `media/vendor/rust_h264` | The decoder's `no_std` `OnceLock` never freed its value. | Every decoded H.264 picture leaked memory in the kernel during playback. | Vendored copy with a `Drop`. Found by `media` (LeakSanitizer). |
| 5 | `media/src/jpeg.rs` | Some JPEG sampling layouts hit an assertion inside zune-jpeg 0.4. | A crafted JPEG stopped the kernel. | Only layouts the decoder handles are accepted (one component, or 4:4:4, 4:2:2, 4:4:0, 4:2:0, with factors of 1 or 2; since 2026-12-23 counted relative to each other, so every component at 1x2 is 4:4:4). Found twice by `media`. |
| 6 | `kernel/src/paging.rs` (`user_buffer`) | A buffer in the mapping area was filled in page by page up to the length asked for, even after a page failed, while the scheduler lock was held. | One call with a huge length could hold every CPU for a long time. | It stops at the first page that cannot be filled. Found by review. |
| 7 | `kernel/src/main.rs` (HTTP server) | Files under `/public` were served without checking their sensitivity label. | A file labelled confidential under `/public` was readable from the network. | Visitors have public clearance: labelled paths answer 404 and are left out of listings. Found by review. |
| 8 | `abi/elf.rs` | Loadable segments had no total size limit within the program range. | A signed program could ask for 128 GiB of page mappings at load. | A 256 MiB limit. Found by review. |
| 9 | `aush/src/lib.rs`, `kernel/src/main.rs` (trace) | The diagnostic serial trace of `TEST_SERIAL` builds logged each Terminal line in full, PINs and passphrases included (`become admin 0000`, `volumes unlock ...`). | Anyone with the test serial log learned the credentials typed during the run. | Private commands are traced as their first word and `[arguments hidden]`; `backup to` and `volumes unlock/encrypt/keys add/remove` became private commands (also hidden from echo and history). Found by review (December 2026). |
| 10 | `gfx/src/sysui.rs` (admin rights prompt) | The PIN typed into the admin rights dialog was held in an ordinary `String`. | The PIN stayed in freed kernel heap after the answer. | A zeroizing field of fixed capacity, as on the sign-in screen. Found by review. |
| 11 | `apppkg/src/developer.rs` | Any well-formed id could be certified, including `aurora` or `system`. | A developer could ship `aurora-...` packages that pass for the system's own. | Reserved ids are refused when a certificate is made or opened. Found by review. |
| 12 | `kernel/src/main.rs` (fast user switching) | With low heap or 4 sessions running, signing in as someone with a parked session gave them the current shell instead of their own; a parked session whose shell had ended stayed listed and kept its file key. | Two shells for one person, a stale entry that could hide the live one on a later switch, and a file key left in memory. | Returning to a parked session always swaps; ended sessions are dropped at the next sign-in and their keys locked. Found by review. |
| 13 | `kernel/src/proc/syscall.rs` (`syscall_inner`) | A process ended from another CPU while it ran user code (`end`, a signal to its group, the out-of-memory policy, a filter kill of a sibling thread) could still enter a system call; the call set a new state over `Dead`, and the process ran on when the call completed. | An ended process, including a driver, kept running; the kernel then neither freed nor restarted it. Found by the QEMU `boot10` driver restart check, which failed about one run in three. | A dead task that enters a system call is switched away at once. |
| 14 | `vfs` (ISO 9660, NTFS, FAT, exFAT, ext) | A size read from the disk was used to reserve memory before it was compared with the disk. | A 48 KiB ISO image asked for 3.5 GB. `fsd` ended, and the volume with it. | `read_at` refuses a range that is not on the disk before it reserves anything; folders and attribute lists stop at 16 MiB; ext inode and descriptor sizes must fit in a block (a larger descriptor divided by zero). Found by `fs_image`; the siblings by reading. |
| 15 | `acpidev` (the `aml` crate 0.16.4, in `acpid`) | The interpreter panicked on AML that real firmware has (`Store (x, Debug)`, fields of the embedded controller), had no limit on loops, nesting or object sizes, and refused a whole table for one operator it did not know (`IndexField`, `Notify`, events). | One such method, or a hostile table, ended `acpid` (ring 3) and with it every battery, lid and temperature reading. | Our own interpreter, with every limit as an error, checked against ACPICA. Found by the first run of the `aml` target and by reading. |
| 16 | `userland/src/usbbus.rs`, `xhci.rs` | A stick's command counted as done when one byte of its status was zero. The rest of the status (its signature, which command it belongs to, how much was not moved) was not looked at, short data counted as whole, and nothing brought a confused stick back. | A failing or hostile stick could hand over old memory of the driver as file contents, or lose a write that was reported as done. | One bus driver for all three controllers, with every check of the specification and its recovery. The `usb` suite in QEMU makes every third command of a stick go wrong in one of five ways and compares every byte. Found by reading while making `usbbus`. |
| 17 | `kernel/src/pwrport.rs`, `powerd` | The kernel used what `powerd` put into the shared ring as it came, without a limit on how often, and an address near the top of memory overflowed. The notice that a client had ended was dropped when the queue was full. | A broken `powerd` could keep the kernel busy, or stop one built with overflow checks. An assertion could outlive the program that held it and keep the machine awake. | Records are read in one place with every field checked, changes have a rate, and the notice is never dropped. Found by reading while making `power`, and by it. |
| 18 | `kernel/src/calls.rs`, `gfx/src/sysui.rs` (permission prompt) | A path went into the prompt as the program gave it, with line breaks and characters that turn text around, and a long one ran off the card. The same text went to the kernel log. | An app could write lines of its own into the system's prompt and log, or hide the end of the file name it asked for. | Hidden characters show as `?`, a long path keeps its start and its end, and what a program says about itself stands last, in quotation marks. In the log a line break is marked. New files cannot have control characters in their names. Found by reading while making `text`. |
| 19 | `gfx/src/text.rs` | Every character a font lacks was kept as a drawing of its own, and nothing was ever dropped. Direction overrides worked, so `a<override>gnp.exe` showed as `aexe.png`. | A program that prints many different characters could use up the desktop's memory. A file could show under a name that is not its own. | At most 4,096 drawings are kept, one box stands for all that is missing, and forced direction changes show as boxes and do nothing. Found by reading while making `text`. |
| 20 | `kernel/src/services.rs` (crash reports) | Reports and core files in `/var/log/crash/` were system files, which every account may read. A core file holds up to 4 MiB of the program's memory. | Any account could read what another person's program had in memory when it crashed: documents, messages, keys. | They are private to the account the program ran as and encrypted with its key (system services: administrators only). Without the key the memory is left out. Files of earlier versions are closed at the first start (`process` and `hardening` suites). Found 2026-12-25 by reading the code. |
| 21 | `userland/src/tls.rs` (`embedded-tls` 0.19, `rustpki`) | The library checked the signature on each certificate a server showed, not whether the signer was an authority, or what an authority may sign for. | Whoever had an ordinary certificate under a trusted authority could make one for any other name and stand in for that server. `tlsget` and update servers with `https` were open to it; what an update server offers is signed by the build key as well, so nothing false could be installed. | `netproto::chain`: paths by `rustls-webpki`, signatures by RustCrypto's curves and `netproto::rsa`. Host tests with forged chains, the `certs` target, and servers that show a forged certificate in the `main` and `updates` suites. Found 2026-12-25 by reading the library. |
| 22 | `vfs/src` (all formats), `aurafs/src/lib.rs` (repair) | Damage at random in the tables of a volume (`vfs/src/tests_damage.rs`), which mutation of whole images had not reached. ext4 read past an extent root with a wrong count; APFS read past an inode's field list, and a tree that led back into itself was walked again at every turn; `check` followed FAT folders that contain themselves; exFAT searched for a free name without end when the table of capital letters made all digits one; a symbolic link of a few letters to a sparse file passed the size check, and up to 4 GiB were reserved for the file; an entry on ext4 longer than its room let a new name be written over the next. | A crafted or worn-out disk ended that volume's `fsd`, or kept a processor busy until it was ended. No other volume or program was affected, as each volume has a process of its own (finding 2's follow-up). | Bounds and visited sets in each reader, sizes from the disk multiplied with a check, and one limit for a file in the readers themselves. `check repair` on AuraFS called a volume repaired whose map did not count its own first blocks, or whose folders had damaged names: both are repaired now. With overflow checks on, 6,000 to 60,000 damaged volumes of each format (2,500 of ext2) are clean. Found 2026-12-26. |
| 23 | `vfs/src/ext.rs` (names) | A folder's entry on an ext4 volume may name any inode, also one of the format's own, such as the journal. Found by the damage tests for the repair. | Deleting or writing such a "file" gave the journal's blocks away; the volume was then damaged further. Only the volume itself was affected. | Entries, and the list of deleted files, may only name inodes that files can have; the others are not shown, and `check repair` removes them. Host tests; 32,000 damaged volumes of eight kinds pass `e2fsck` after a repair. Found 2026-12-26. |
| 24 | `aurafs/src/lib.rs`, `aush/src/lib.rs` | A folder's entry on an AuraFS volume was followed whatever inode it named, also one of another folder. A folder that was made to contain itself was walked without end. Lists of extents had no checksum. `check` named damaged files of everybody to every account. Found by the damage tests for the repair. | On a damaged disk an entry could lead into another folder's file, and past a private folder; deleting it there deleted that file. A search or a backup of such a disk ended in a stack overflow, on the system disk in the kernel. | An inode's own note of its folder decides, and an entry elsewhere is refused. Walks keep their own list and visit a folder once. Lists of extents have a CRC-32. What a repair cannot tell the owner of is the administrator's and private; `check` says to others only how many problems there are. Host tests: after random damage and after the repair no account reads more than before (40,000 volumes). Found 2026-12-26. |
| 25 | `aush/src/lib.rs`, `aurafs/src/lib.rs`, `kernel/src/ufs.rs` | A file was read whole into the kernel's memory, whatever its length, and `read` made a string of each line. A request for memory that fails stops the kernel. Found by reading, confirmed in QEMU (a file of 6 MiB that is no text). | Whoever could give a person a file, on a USB stick for instance, could stop the computer when it was shown; a program could with a file of its own. | What is shown, printed or served has a limit and is read up to it. Files are written, copied and encrypted in parts. A file that must be whole is refused if there is no memory for it (`NoMemory`). |
| 26 | `aush/src/files.rs`, `kernel/src/memserve.rs` (labels) | A program's read level counted only files it had opened, and for each thread by itself. The calls `read`, `put`, `add` and `tag`, an app's log, mapped files and `msync` were checked against the account's clearance, not against what the program had read. Found by reading. | An app that holds `files.read` and `files.write`, run by somebody with clearance, could copy labelled contents into a file that everybody reads, which the labels are there to prevent. So could a program with threads, or one that maps files. | One level for each process, raised by every way of reading and asked for by every way of writing. A program that writes to a mapped file is not given anything above it. `backup restore` asks for the levels too. |
| 27 | `vfs/src/exfat.rs`, `vfs/src/ext.rs`, `vfs/src/fat.rs` | Where a file goes was decided by the volume's map alone, so a damaged or made-up one could name the root folder, the map itself, a superblock or the journal as free. Found by the damage tests and the `fs_image` fuzzer. | A file written there destroyed the volume further, or was lost behind the end of its folder. Only the volume itself was affected. | What a volume needs is looked up at the mount and never given out (`Parts::needed`). A FAT32 volume with a broken root is opened to be read, and `check repair` joins it again from the second table. `ext4_keeps_what_the_volume_needs`, `exfat_keeps_what_the_volume_needs`, `fat32_with_a_broken_root` |
| 28 | `kernel/src/proc.rs` (`aio_outstanding`) | Two of the kernel's lists were locked in opposite orders: by a program's asynchronous call, and by the main loop when it put another one back. Found while reviewing a patch for nested locks; `lock-check.py` now finds such pairs. | Any program could stop the whole machine by making asynchronous calls often enough. Not seen in a test | Fixed: each list is counted on its own. Test images report every circle of locks |
| 29 | `kernel/src/udrv.rs` (`recover_blk`), `kernel/src/proc.rs` (`collect`) | A disk driver that hung was ended inside the disk request, and what became of its device was not passed on. | Its memory was free for other programs at once, also when the IOMMU had not confirmed that the disk controller was cut off. The controller could write into it | Fixed: the memory waits for the confirmation like any other driver's, and so does the next driver (QEMU `faults`) |
| 30 | `kernel/src/main.rs`, `kernel/src/hw.rs` | Devices the firmware had started kept their access to memory until the drivers were set up, while the kernel used that memory already. | A disk or network card still at work for the firmware could write into the kernel's memory. Not seen in a test | Fixed: bus mastering is turned off and read back right after boot services end (all QEMU suites check that this comes first) |
| 31 | `aush/src/jobs.rs`, `vfs/src/backup.rs` (labels) | A folder was checked for labels by its own label only when it went to a disk that keeps none, and backups did not hold labels. Found while copies were taken apart into steps. | A file with a label deeper in a folder lost it by a move to such a disk, and by a backup and its restoring. `backup show` gave names in folders above the asker's clearance | Fixed: every item is checked on the way and a move is refused before it begins; backups hold labels, and `backup show` and restoring go by them |
| 32 | `vfs/src/lib.rs`, `vfs/src/copying.rs`, `kernel/src/ufs.rs` | Foreign directory entries were accepted as paths, including navigation components. Tree operations had no common depth or work bound. | A hostile parser could redirect a recursive operation outside its partition or exhaust the kernel on a fabricated directory chain. | Require exact safe leaf names; reject malformed enumerations; join children without path normalization; bound iterative traversal, copying and removal. Host regressions exercise hostile names and depth limits. |
| 33 | `abi/fsipc.rs`, `kernel/src/ufs.rs` | A compromised filesystem daemon could ask for write I/O during a read, issue zero-length transfers or supply arbitrary multipart response extents. | Unnecessary disk mutation and kernel resource exhaustion were possible within the daemon's partition. | Authorize writes by operation, bound and validate sector ranges, charge discards by sector count, reject malformed sequences and require exact bounded response chunks. |
| 34 | `netproto/src/tcp.rs`, `userland/src/bin/netd.rs` | smoltcp takes any segment size a peer asks for, down to one byte (as Linux did until CVE-2019-11479), and TCP headers put together from fragments. Found by the `stack` fuzzer: the stack was still sending after 200 rounds. | A peer could have what a server or a program sends go out as one packet for each byte. A SYN in fragments could get to the stack without the size being seen | Fixed: segments are at least 48 bytes, and TCP headers in fragments, or fragments that lie on a header, are dropped before the stack. Tested in `netproto` and by the fuzzer, which now knows how many rounds what waits may take |

Since this review, more of these code paths left ring 0. A failure in the FAT, exFAT, ext, NTFS, ISO 9660 or
APFS parsers (as in finding 2) now ends that volume's `fsd` process, smoltcp runs in `netd`, and JPEG decoding
(finding 5) runs in `mediad`. The partition table scan (`vfs::part`, finding 1) and the partition bounds
(finding 3) are still the kernel's; the bounds are what keeps each `fsd` inside its own partition.
The sleep policy runs in `powerd`; the kernel enforces its own deadline on every sleep notice, so a stuck or
hostile `powerd` can delay a sleep by 25 s at most and cannot keep the machine awake against a request, and the
`power` call stamps each request with the caller's pid so one process cannot release another's assertion or
answer its notices. `powerd` can also sleep or turn off the machine whenever it wants: that is its job, and
nobody checks it. The `power` target runs its code and the records of the ring.

## Limits

- **Not an independent review:** the same project wrote and reviewed this code.
- **Fuzzing time:** each target ran for minutes to about half an hour in a container with 4 CPUs. Long campaigns (days, with coverage reports) have not been run.
- **Not fuzzed:**
  - Font files: only those built into the system are ever loaded, and they are signed with it.
  - What a USB controller itself writes to memory (its rings and queues). It is trusted as hardware; the IOMMU keeps it to the driver's memory.
- **System-call fuzzing limits:** it is random, without coverage feedback. Most children end up blocked in a waiting call and are killed after 3 seconds.


### IOMMU domain lifecycle confirmation (2027-01-01)

A retained domain allocation is not proof of active hardware confinement.
The IOMMU policy records confirmed, held and uncertain states; a failed
transition is sticky for the lifetime of that allocation. New mappings and
the driver confinement ABI flag require confirmed active state. Revocation
is still attempted for cleanup, but cannot authorize freeing backing pages
from an uncertain domain until full teardown. Driver-start failure schedules teardown
using allocation presence. A covered function without a private record
is explicitly blocked rather than assumed already isolated; firmware
display functions can be open before driver takeover. A private transition
invalidates its previous OPEN tag, and uncertain teardown confirms both
private and OPEN invalidation before reuse. No boot passthrough policy or
native hardware driver authorization is expanded. The new pure policy tests
and existing kernel/QEMU checks cover this checkpoint; physical IOMMU
verification remains outstanding.
