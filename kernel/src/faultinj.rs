//! Fault injection for test images (`kselftest fault ...`): makes chosen kernel operations fail on purpose,
//! so the error paths behind them run. Production builds compile every check to `false`.
//!
//! A point fails every `every`-th call until it has failed `count` times. Points:
//! `frame` (user memory, page tables of programs, shared memory: every fallible frame allocation),
//! `chan` (channel and pipe creation), `spawn` (process creation; optionally only of one program), `pagein` (a user page fault finds no
//! frame; optionally only for programs whose name starts with a given word), `blkerr` (a request to a disk
//! served by a user-mode driver comes back as a device error), `blkhang` (such a request is treated as unanswered:
//! the driver is ended and the request sent again to its replacement); the block points can name a disk
//! (`nvme0n1`, `sata0`) the way `pagein` names a program; `pmlate` (a suspend or resume request to a driver
//! is dropped, so the driver misses the deadline; it can name the driver), `dmastop` (it is not confirmed that the device
//! of a driver that ended can no longer write to memory); `sndhang` ignores an audio command acknowledgement
//! until the real broker timeout expires; `drvstart` leaves a selected replacement driver held until the startup watchdog ends it.
//! `sleepflush` refuses a suspend durability preflight; `protectrevoke` and `protectpublish` withhold the respective
//! protection-stage result from a named caller after real TLB IPIs have completed; `sleeppark` withholds the
//! commit of the AP parking rendezvous, exercising its cancellation and driver resume; `sleepdma` withholds
//! the final DMA containment result after the actual retry check; `cachewrite` makes a deferred mapped-file
//! writeback return a transient disk error before writing; `sessionroom` finds no room for one more person's session.
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy)]
pub enum Point { Frame = 0, Chan = 1, Spawn = 2, PageIn = 3, BlkErr = 4, BlkHang = 5, PmLate = 6, DmaStop = 7, SndHang = 8, DrvStart = 9, SleepFlush = 10, ProtectRevoke = 11, ProtectPublish = 12, SleepPark = 13, SleepDma = 14, CacheWrite = 15, SessionRoom = 16 }
const N: usize = 17;
#[cfg_attr(not(feature = "test-serial"), allow(dead_code))]
pub const NAMES: [&str; N] = ["frame", "chan", "spawn", "pagein", "blkerr", "blkhang", "pmlate", "dmastop", "sndhang", "drvstart", "sleepflush", "protectrevoke", "protectpublish", "sleeppark", "sleepdma", "cachewrite", "sessionroom"];

static EVERY: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static LEFT: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static CALLS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static FAILED: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Per point: the first 8 bytes of the program names it applies to (0: every program).
static TARGET: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

fn prefix(b: &[u8]) -> u64 { let mut x = [0u8; 8]; let n = b.iter().take(8).position(|&c| c == 0).unwrap_or(b.len().min(8)); x[..n].copy_from_slice(&b[..n]); u64::from_le_bytes(x) }

/// As `fail`, for a call made on behalf of the program called `name` (its 16-byte task name).
#[inline]
pub fn fail_named(p: Point, name: &[u8; 16]) -> bool { fail_for(p, name) }

/// As `fail`, for a call made for `name` (a program or a disk); a point that names one fails only for it.
#[inline]
pub fn fail_for(p: Point, name: &[u8]) -> bool {
    if !cfg!(feature = "test-serial") { return false; }
    let t = TARGET[p as usize].load(Relaxed);
    if EVERY[p as usize].load(Relaxed) == 0 || (t != 0 && t != prefix(name)) { return false; }
    fail(p)
}

/// True when this call at `p` must fail.
#[inline]
pub fn fail(p: Point) -> bool {
    if !cfg!(feature = "test-serial") { return false; }
    let i = p as usize;
    let every = EVERY[i].load(Relaxed);
    if every == 0 || LEFT[i].load(Relaxed) == 0 { return false; }
    if (CALLS[i].fetch_add(1, Relaxed) + 1) % every != 0 { return false; }
    let mut n = LEFT[i].load(Relaxed);
    loop {
        if n == 0 { return false; }
        match LEFT[i].compare_exchange_weak(n, n - 1, Relaxed, Relaxed) { Ok(_) => break, Err(m) => n = m }
    }
    FAILED[i].fetch_add(1, Relaxed);
    true
}

#[cfg_attr(not(feature = "test-serial"), allow(dead_code))]
/// `fault <point> <every> <count>`, `fault off`, `fault status`: the answer line.
pub fn command(args: &str) -> alloc::string::String {
    let w: alloc::vec::Vec<&str> = args.split_whitespace().collect();
    match w.as_slice() {
        ["off"] => { for i in 0..N { EVERY[i].store(0, Relaxed); LEFT[i].store(0, Relaxed); TARGET[i].store(0, Relaxed); } alloc::string::String::from("fault: all points off") }
        ["status"] => {
            let mut s = alloc::string::String::from("fault:");
            for i in 0..N { s += &alloc::format!(" {} {} failed of {} calls, {} left;", NAMES[i], FAILED[i].load(Relaxed), CALLS[i].load(Relaxed), LEFT[i].load(Relaxed)); }
            s
        }
        [name, every, count, rest @ ..] if rest.len() <= 1 => match (NAMES.iter().position(|n| n == name), every.parse::<u64>(), count.parse::<u64>()) {
            (Some(i), Ok(e), Ok(c)) if e > 0 => {
                CALLS[i].store(0, Relaxed); FAILED[i].store(0, Relaxed);
                TARGET[i].store(rest.first().map_or(0, |w| prefix(w.as_bytes())), Relaxed);
                LEFT[i].store(c, Relaxed); EVERY[i].store(e, Relaxed);
                alloc::format!("fault: {} fails every {} call(s), {} time(s){}", name, e, c, rest.first().map_or(alloc::string::String::new(), |w| alloc::format!(", for {} only", w)))
            }
            _ => alloc::string::String::from("fault: usage: fault frame|chan|spawn|pagein|blkerr|blkhang|pmlate|dmastop|sndhang|drvstart|sleepflush|protectrevoke|protectpublish|sleeppark|sleepdma|cachewrite <every> <count> [program or disk] | off | status"),
        },
        _ => alloc::string::String::from("fault: usage: fault frame|chan|spawn|pagein|blkerr|blkhang|pmlate|dmastop|sndhang|drvstart|sleepflush|protectrevoke|protectpublish|sleeppark|sleepdma|cachewrite <every> <count> [program or disk] | off | status"),
    }
}
