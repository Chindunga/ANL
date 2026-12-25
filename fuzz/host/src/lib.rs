//! What the USB drivers' shared code and powerd use of the userland library, for the host: memory in blocks of their
//! own (so the sanitizer sees an access past one), the two mailboxes, a clock that moves when it is read, and a log
//! that refuses a line a program may not print.
use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::cell::{Cell, RefCell};

#[path = "../../../abi/syscall.rs"]
#[allow(dead_code)]
pub mod sysabi;

type Block = (*mut u8, Layout, u64);

thread_local! {
    static BLOCKS: RefCell<Vec<Block>> = const { RefCell::new(Vec::new()) };
    static CLOCK: Cell<u64> = const { Cell::new(0) };
    static ASLEEP: Cell<Option<fn()>> = const { Cell::new(None) };
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

/// A run begins at time 0 with no memory. `asleep` runs whenever the driver sleeps: the kernel's turn.
pub fn start(asleep: fn()) { stop(); ASLEEP.set(Some(asleep)); }
/// Gives back the run's memory.
pub fn stop() {
    BLOCKS.with_borrow_mut(|v| for (p, l, _) in v.drain(..) {
        // SAFETY: allocated in `drv::dma` with this layout, and dropped from the list here.
        unsafe { dealloc(p, l) }
    });
    CLOCK.set(0);
}

/// Milliseconds: each look moves the clock on by one, so a wait ends after as many looks.
pub fn uptime_ms() -> u64 { CLOCK.set(CLOCK.get() + 1); CLOCK.get() }
pub fn sleep(ms: u64) { CLOCK.set(CLOCK.get() + ms); if let Some(f) = ASLEEP.get() { f() } }

/// Time passes, and nobody looks.
pub fn advance(ms: u64) { CLOCK.set(CLOCK.get() + ms); }
/// The clock, without moving it.
pub fn now() -> u64 { CLOCK.get() }

/// One log line, with or without its end. A device's or a client's words are in it: they must not be able to end it,
/// or to move the cursor.
pub fn say(l: &str) {
    let l = l.strip_suffix('\n').unwrap_or(l);
    assert!(!l.chars().any(char::is_control), "a log line with a control character: {l:?}");
    LAST.with_borrow_mut(|s| { s.clear(); s.push_str(l); });
}
/// The last line printed.
pub fn last_line() -> String { LAST.with_borrow(|s| s.clone()) }

// ---- a daemon's surroundings

/// The program's own heap: here, everyone's.
pub struct GrowHeap;
impl GrowHeap { pub const fn new(_step: usize, _limit: usize) -> GrowHeap { GrowHeap } }
// SAFETY: passes everything on to the system's allocator.
unsafe impl std::alloc::GlobalAlloc for GrowHeap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { unsafe { std::alloc::System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { std::alloc::System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 { unsafe { std::alloc::System.realloc(p, l, n) } }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { unsafe { std::alloc::System.alloc_zeroed(l) } }
}
/// A program's entry: never run here; its parts are.
#[macro_export]
macro_rules! entry { ($main:path) => { const _: fn() -> i32 = $main; }; }
pub fn exit(code: i32) -> ! { panic!("the program ended with code {code}: {}", last_line()) }
pub fn mmap_anon(len: usize, _write: bool, _populate: bool) -> Result<*mut u8, sysabi::Errno> { drv::dma(len.div_ceil(4096)).map(|(v, _)| v as *mut u8).ok_or(sysabi::Errno::NoMem) }
pub fn restrict(_allow: u32, _kill: bool) -> Result<u32, sysabi::Errno> { Ok(0) }
pub fn msg_recv_wait(_b: &mut [u8], _ms: u64) -> Result<(u32, usize), sysabi::Errno> { Err(sysabi::Errno::Again) }
pub fn ring_kernel() {}

/// The library's fixed-size line.
#[derive(Default)]
pub struct Line { b: Vec<u8> }
impl Line {
    pub fn new() -> Line { Line::default() }
    pub fn s(&mut self, t: &str) -> &mut Self { let room = 255 - self.b.len(); self.b.extend(t.bytes().take(room)); self }
    pub fn u(&mut self, v: u64) -> &mut Self { self.s(&v.to_string()) }
    pub fn h(&mut self, v: u64) -> &mut Self { self.s(&format!("{v:#x}")) }
    pub fn say(&mut self) { say(&String::from_utf8_lossy(&core::mem::take(&mut self.b))); }
}

pub mod drv {
    use super::*;
    /// The device address of the first block; the next ones follow with gaps.
    const FIRST: u64 = 0x10_0000;
    const APART: u64 = 0x100_0000;

    pub fn dma(pages: usize) -> Option<(u64, u64)> {
        let l = Layout::from_size_align(pages * 4096, 4096).ok()?;
        // SAFETY: `l` is not empty for any block a driver asks for.
        let p = unsafe { alloc_zeroed(l) };
        BLOCKS.with_borrow_mut(|v| { let pa = FIRST + v.len() as u64 * APART; v.push((p, l, pa)); Some((p as u64, pa)) })
    }
    /// What a device reaches at `pa`: `len` bytes of one block, or nothing.
    pub fn reach(pa: u64, len: usize) -> Option<*mut u8> {
        BLOCKS.with_borrow(|v| v.iter().find_map(|&(p, l, at)| {
            let o = usize::try_from(pa.checked_sub(at)?).ok()?;
            // SAFETY: `o` is inside the block.
            (o.checked_add(len)? <= l.size()).then(|| unsafe { p.add(o) })
        }))
    }
    pub fn blk_register(b: u64) -> bool { wr32(b + sysabi::blk::O_MAGIC as u64, sysabi::blk::MAGIC); true }
    pub fn usb_register(b: u64) -> bool { wr32(b + sysabi::usb::O_MAGIC as u64, sysabi::usb::MAGIC); true }
    // SAFETY (all three): the drivers' shared code passes addresses in the blocks above; the sanitizer checks it.
    pub fn rd32(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
    pub fn wr32(a: u64, v: u32) { unsafe { core::ptr::write_volatile(a as *mut u32, v) } }
    pub fn wr8(a: u64, v: u8) { unsafe { core::ptr::write_volatile(a as *mut u8, v) } }
}
