//! Huge (2 MiB) pages: alignment, contents, protection, whole-region unmap and use as a system call buffer.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("hugetest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
const HUGE: usize = 2 * 1024 * 1024;
fn main() -> i32 {
    ok("length not a multiple of 2 MiB refused", mmap_raw(HUGE + 4096) == Some(Errno::Inval));
    let (_, res0) = mem_info();
    let p = match mmap_huge(2, true) { Ok(p) => p, Err(e) => { Line::new().s("hugetest: map failed: ").s(e.text()).say(); return 1; } };
    let (_, res1) = mem_info();
    Line::new().s("hugetest: 4 MiB at ").h(p as u64).s(", ").u(res1 - res0).s(" pages resident at once, ").u(mem_stat(STAT_HUGE)).s(" huge pages").say();
    ok("aligned to 2 MiB", p as usize % HUGE == 0);
    ok("backed at once (1024 pages)", res1 - res0 == 1024 && mem_stat(STAT_HUGE) == 1024);
    let zero = (0..2 * HUGE).step_by(4093).all(|i| unsafe { p.add(i).read() == 0 });
    ok("zero filled", zero);
    for i in 0..2 * HUGE { unsafe { p.add(i).write((i >> 12) as u8 ^ (i >> 20) as u8 ^ 0x33); } }
    ok("4 MiB written and read back", (0..2 * HUGE).step_by(97).all(|i| unsafe { p.add(i).read() } == ((i >> 12) as u8 ^ (i >> 20) as u8 ^ 0x33)));
    // The kernel writes into the middle of the huge page on our behalf.
    let mid = unsafe { core::slice::from_raw_parts_mut(p.add(HUGE - 8), 16) };
    ok("system call buffer across two huge pages", random(mid).is_ok() && mid.iter().any(|&b| b != 0));
    ok("mprotect whole region read-only", mprotect(p, 2 * HUGE, false).is_ok());
    ok("mprotect back to writable", mprotect(p, 2 * HUGE, true).is_ok() && { unsafe { p.write(7); p.read() == 7 } });
    ok("partial mprotect refused", mprotect(p, 4096, false) == Err(Errno::Inval));
    ok("partial unmap refused", munmap(p, HUGE) == Err(Errno::Inval));
    ok("one page unmap refused", munmap(unsafe { p.add(4096) }, 4096) == Err(Errno::Inval));
    ok("whole unmap", munmap(p, 2 * HUGE).is_ok());
    let (_, res2) = mem_info();
    Line::new().s("hugetest: resident ").u(res0).s(" before, ").u(res2).s(" after, mapped ").u(mem_stat(STAT_MAPPED)).s(", huge ").u(mem_stat(STAT_HUGE)).say();
    ok("frames returned", res2 == res0 && mem_stat(STAT_HUGE) == 0 && mem_stat(STAT_MAPPED) == 0);
    let q = mmap_huge(1, true);
    ok("map again after unmap", q.is_ok());
    // Huge and small mappings side by side keep their guard pages.
    let small = mmap_anon(4096, true, true);
    ok("small mapping next to it", small.is_ok());
    if let (Ok(q), Ok(s)) = (q, small) { unsafe { q.write(1); s.write(2); } ok("both usable", unsafe { q.read() + s.read() } == 3); let _ = munmap(s, 4096); let _ = munmap(q, HUGE); }
    let a = mmap_huge(4, true);
    let b = mmap_huge(4, true);
    ok("limit of the quota", a.is_ok() && b.is_ok() && mmap_huge(1, true) == Err(Errno::NoMem));
    say("hugetest: done\n");
    0
}
fn checked_raw(r: u64) -> Option<Errno> { if is_error(r) { Errno::from_ret(r) } else { None } }
fn mmap_raw(len: usize) -> Option<Errno> { checked_raw(syscall6(SYS_MMAP, 0, len as u64, 3, MAP_HUGE, 0, 0)) }
