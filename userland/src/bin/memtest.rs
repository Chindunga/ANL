//! Exercises mmap, munmap and mprotect: demand paging, guard gaps, splitting, refusals and layout randomisation.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("memtest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let a_local = 0u8;
    // Layout: where the code, stack and mappings landed this run (they change from run to run).
    let f0 = mem_stat(STAT_FAULTS);
    let (_, res0) = mem_info();
    let big = match mmap_anon(64 * 4096, true, false) { Ok(p) => p, Err(e) => { Line::new().s("memtest: mmap failed: ").s(e.text()).say(); return 1; } };
    Line::new().s("memtest: layout code=").h(main as usize as u64).s(" stack=").h(&a_local as *const u8 as u64).s(" map=").h(big as u64).say();
    let (_, res1) = mem_info();
    ok("lazy mapping holds no pages until touched", res1 == res0 && mem_stat(STAT_MAPPED) == 64);
    // Touch three pages; each is a demand fault that returns zeroed memory.
    let zero = unsafe { big.read() == 0 && big.add(10 * 4096 + 77).read() == 0 && big.add(63 * 4096 + 4095).read() == 0 };
    unsafe { big.write(1); big.add(10 * 4096).write(2); big.add(63 * 4096).write(3); }
    let f1 = mem_stat(STAT_FAULTS);
    let (_, res2) = mem_info();
    Line::new().s("memtest: demand paging, ").u(f1 - f0).s(" faults, ").u(res2 - res1).s(" pages resident, zero-filled ").s(if zero { "yes" } else { "NO" }).say();
    // Fill everything and check it back.
    for i in 0..64 * 4096 { unsafe { big.add(i).write((i / 4096) as u8 ^ 0x5A); } }
    let mut good = true;
    for i in (0..64 * 4096).step_by(97) { if unsafe { big.add(i).read() } != (i / 4096) as u8 ^ 0x5A { good = false; } }
    ok("64 pages written and read back", good);
    // Protection: make the first half read-only, check contents survive, then writable again.
    ok("mprotect read-only", mprotect(big, 32 * 4096, false).is_ok() && mem_stat(STAT_REGIONS) == 2 && unsafe { big.add(5 * 4096).read() } == 5 ^ 0x5A);
    ok("mprotect writable again", mprotect(big, 32 * 4096, true).is_ok() && { unsafe { big.add(5 * 4096).write(9); } unsafe { big.add(5 * 4096).read() == 9 } });
    // Unmap the middle: the region splits and the resident pages drop.
    let (_, before) = mem_info();
    let mid = unsafe { big.add(16 * 4096) };
    let used = mem_stat(STAT_USED);
    ok("munmap of the middle", munmap(mid, 16 * 4096).is_ok());
    let (_, after) = mem_info();
    Line::new().s("memtest: resident pages ").u(before).s(" to ").u(after).s(", regions ").u(mem_stat(STAT_REGIONS)).s(", system pages in use ").u(used).s(" to ").u(mem_stat(STAT_USED)).say();
    ok("two regions after the split", mem_stat(STAT_REGIONS) == 2 && mem_stat(STAT_MAPPED) == 48);
    ok("the ends still hold data", unsafe { big.read() == 0x5A && big.add(63 * 4096).read() == 63 ^ 0x5A });
    // Refusals.
    ok("unaligned munmap refused", munmap(unsafe { big.add(1) }, 4096) == Err(Errno::Inval));
    ok("guard page cannot be unmapped", munmap(unsafe { big.sub(4096) }, 4096) == Err(Errno::Inval));
    ok("unmapped range refused", munmap(mid, 4096) == Err(Errno::Inval));
    ok("executable mapping refused", checked_raw(syscall6(SYS_MMAP, 0, 4096, 5, 0, 0, 0)) == Some(Errno::Inval));
    ok("fixed address refused", checked_raw(syscall6(SYS_MMAP, 0x4000_0000_0000, 4096, 3, 0, 0, 0)) == Some(Errno::Inval));
    ok("zero length refused", checked_raw(syscall6(SYS_MMAP, 0, 0, 3, 0, 0, 0)) == Some(Errno::Inval));
    // As much as it may map in all (ABI 1.41), 4096 pages at least.
    let most = mem_stat(STAT_MAP_LIMIT) as usize;
    ok("oversized mapping refused", mmap_anon((most + 1) * 4096, true, false) == Err(Errno::Inval));
    let first = mmap_anon(most / 40 * 39 * 4096, true, false);
    let more = mmap_anon(most / 40 * 39 * 4096, true, false);
    ok("quota refuses more than it may map", most >= MMAP_MAX_PAGES as usize && first.is_ok() && more == Err(Errno::NoMem));
    if let Ok(f) = first { let _ = munmap(f, most / 40 * 39 * 4096); }
    // Eager mapping and the guard gap between regions.
    let (_, r0) = mem_info();
    let eager = mmap_anon(8 * 4096, true, true);
    let (_, r1) = mem_info();
    ok("populate maps pages at once", eager.is_ok() && r1 - r0 == 8);
    if let Ok(e) = eager {
        ok("a new region keeps its guard pages (not placed flush against the hole)", e as u64 != mid as u64);
        ok("munmap of a whole region", munmap(e, 8 * 4096).is_ok());
    }
    ok("rest released", munmap(big, 16 * 4096).is_ok() && munmap(unsafe { big.add(32 * 4096) }, 32 * 4096).is_ok() && mem_stat(STAT_REGIONS) == 0 && mem_stat(STAT_MAPPED) == 0);
    // Splitting existing regions must not bypass the VMA quota. A refused unmap must
    // leave both the mapping and its contents intact, not just its VMA bookkeeping.
    // Every other page gets other rights (neighbours with the same are one region) until the kernel keeps no more pieces.
    let cap_pages = MMAP_MAX_PAGES as usize - 64;
    let cap = match mmap_anon(cap_pages * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    let page = |i: usize| unsafe { cap.add(i * 4096) };
    let probe = page(cap_pages - 3);
    unsafe { probe.write_volatile(0xC5); }
    let mut cut = 0;
    let end = loop {
        if 2 * cut + 8 > cap_pages { break Ok(()); }
        match mprotect(page(2 * cut), 4096, false) { Ok(()) => cut += 1, Err(e) => break Err(e) }
    };
    // One more piece may still fit where two do not.
    let _ = mprotect(page(cap_pages - 1), 4096, false);
    ok("region splits respect the quota", end == Err(Errno::NoMem) && 2 * cut > MMAP_MAX_REGIONS && mprotect(probe, 4096, false) == Err(Errno::NoMem));
    ok("refused split unmap preserves data", munmap(probe, 4096) == Err(Errno::NoMem) && unsafe { probe.read_volatile() } == 0xC5);
    ok("split regions can still be released", munmap(cap, cap_pages * 4096).is_ok() && mem_stat(STAT_REGIONS) == 0);
    say("memtest: done\n");
    0
}
fn checked_raw(r: u64) -> Option<Errno> { if is_error(r) { Errno::from_ret(r) } else { None } }
