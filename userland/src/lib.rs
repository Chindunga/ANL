//! `aurora_rt`: the user-mode runtime for AuroraOS programs.
//!
//! Programs run in ring 3 inside their own address space and talk to the
//! kernel only through `int 0x80`. The syscall numbers reuse the Aura Call
//! List where a call already exists (`say` 0x49 writes text, `up` 0x42 reads
//! the uptime, `end` 0x62 ends the caller), plus three process-only numbers.
#![no_std]

pub const SYS_SAY: u64 = 0x49;   // write(ptr, len) -> bytes written
pub const SYS_UP: u64 = 0x42;    // uptime in ms
pub const SYS_END: u64 = 0x62;   // exit(code) -> never returns
pub const SYS_PID: u64 = 0x64;   // own pid
pub const SYS_YIELD: u64 = 0x65; // give up the rest of this time slice
pub const SYS_SLEEP: u64 = 0x66; // sleep(ms)
pub const SYS_READ: u64 = 0x67;  // read(buf, cap) -> bytes; blocks for a console line
pub const SYS_CALL: u64 = 0x68;  // call(req, len, reply, cap) -> reply bytes; kernel runs one Aura call
pub const SYS_CPU: u64 = 0x69;   // index of the CPU running the caller

pub use linked_list_allocator;

#[inline(always)]
pub fn syscall(n: u64, a: u64, b: u64) -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("int 0x80", inlateout("rax") n => r, in("rdi") a, in("rsi") b, options(nostack)) };
    r
}

#[inline(always)]
pub fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("int 0x80", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, options(nostack)) };
    r
}

/// Writes all of `b`, waiting while the console buffer is full.
pub fn say_all(mut b: &[u8]) {
    while !b.is_empty() {
        let n = syscall(SYS_SAY, b.as_ptr() as u64, b.len().min(4096) as u64) as usize;
        if n == 0 || n > b.len() { sleep(10); continue; }
        b = &b[n..];
    }
}
/// Blocks until the console delivers a line; returns its length.
pub fn read_line(buf: &mut [u8]) -> usize { syscall(SYS_READ, buf.as_mut_ptr() as u64, buf.len() as u64) as usize }
/// Sends one request to the kernel system service and waits for the answer.
pub fn call(req: &[u8], reply: &mut [u8]) -> usize {
    syscall4(SYS_CALL, req.as_ptr() as u64, req.len() as u64, reply.as_mut_ptr() as u64, reply.len() as u64) as usize
}
pub fn cpu() -> u64 { syscall(SYS_CPU, 0, 0) }

pub fn say(s: &str) { syscall(SYS_SAY, s.as_ptr() as u64, s.len() as u64); }
pub fn uptime_ms() -> u64 { syscall(SYS_UP, 0, 0) }
pub fn pid() -> u64 { syscall(SYS_PID, 0, 0) }
pub fn yield_now() { syscall(SYS_YIELD, 0, 0); }
pub fn sleep(ms: u64) { syscall(SYS_SLEEP, ms, 0); }
pub fn exit(code: i32) -> ! { syscall(SYS_END, code as u64, 0); loop {} }

/// Small fixed-buffer formatter so programs can print numbers without a heap.
pub struct Line { buf: [u8; 256], n: usize }
impl Line {
    pub const fn new() -> Line { Line { buf: [0; 256], n: 0 } }
    pub fn s(&mut self, t: &str) -> &mut Self { for &b in t.as_bytes() { if self.n < 255 { self.buf[self.n] = b; self.n += 1; } } self }
    pub fn u(&mut self, mut v: u64) -> &mut Self {
        let mut d = [0u8; 20]; let mut i = 0;
        loop { d[i] = b'0' + (v % 10) as u8; v /= 10; i += 1; if v == 0 { break; } }
        while i > 0 { i -= 1; if self.n < 255 { self.buf[self.n] = d[i]; self.n += 1; } }
        self
    }
    pub fn hex(&mut self, v: u64) -> &mut Self {
        self.s("0x");
        let mut started = false;
        for i in (0..16).rev() {
            let nib = ((v >> (i * 4)) & 0xF) as u8;
            if nib != 0 || started || i == 0 { started = true; let c = if nib < 10 { b'0' + nib } else { b'a' + nib - 10 }; if self.n < 255 { self.buf[self.n] = c; self.n += 1; } }
        }
        self
    }
    pub fn say(&mut self) { self.s("\n"); syscall(SYS_SAY, self.buf.as_ptr() as u64, self.n as u64); self.n = 0; }
}

#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[no_mangle]
        pub extern "C" fn _start() -> ! { let code: i32 = $main(); $crate::exit(code) }
        #[panic_handler]
        fn panic(_: &core::panic::PanicInfo) -> ! { $crate::say("panic in user program\n"); $crate::exit(101) }
    };
}

/// Gives a program a heap of `$size` bytes (in its own .bss) for `alloc`.
#[macro_export]
macro_rules! heap {
    ($size:expr) => {
        static mut HEAP_SPACE: [u8; $size] = [0; $size];
        #[global_allocator]
        static ALLOC: $crate::UserHeap = $crate::UserHeap::empty();
        pub fn heap_init() { unsafe { ALLOC.init(core::ptr::addr_of_mut!(HEAP_SPACE) as *mut u8, $size); } }
    };
}

/// Allocator for single-threaded user processes (no lock needed).
pub struct UserHeap(core::cell::UnsafeCell<linked_list_allocator::Heap>);
unsafe impl Sync for UserHeap {}
impl UserHeap {
    pub const fn empty() -> Self { Self(core::cell::UnsafeCell::new(linked_list_allocator::Heap::empty())) }
    pub unsafe fn init(&self, p: *mut u8, n: usize) { (*self.0.get()).init(p, n) }
}
unsafe impl core::alloc::GlobalAlloc for UserHeap {
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        (*self.0.get()).allocate_first_fit(l).map(|p| p.as_ptr()).unwrap_or(core::ptr::null_mut())
    }
    unsafe fn dealloc(&self, p: *mut u8, l: core::alloc::Layout) {
        if let Some(p) = core::ptr::NonNull::new(p) { (*self.0.get()).deallocate(p, l) }
    }
}

/// Calls for user-mode drivers. The kernel answers them only for a process
/// it started as the driver of one PCI device; anyone else gets nothing.
pub mod drv {
    use super::{syscall, syscall4};
    pub const SYS_DEV: u64 = 0x80;
    pub const SYS_CFG: u64 = 0x81;
    pub const SYS_MAP: u64 = 0x82;
    pub const SYS_DMA: u64 = 0x83;
    pub const SYS_PHYS: u64 = 0x84;
    pub const SYS_SCREEN: u64 = 0x85;
    const SYS_PROBE_READ: u64 = 0x86;
    const SYS_VCS_PROBE: u64 = 0x87;

    /// Native probe only: read one kernel-allowlisted display register.
    pub fn probe_read32(offset: u64) -> Option<u32> {
        u32::try_from(syscall(SYS_PROBE_READ, offset, 0)).ok()
    }

    /// Signed Haswell live probe only; no arguments or DMA addresses.
    pub fn vcs_probe() -> u64 { syscall4(SYS_VCS_PROBE, 0, 0, 0, 0) }

    #[derive(Clone, Copy, Default)]
    pub struct Bar { pub base: u64, pub len: u64, pub mem: bool }
    #[derive(Clone, Copy, Default)]
    pub struct Dev { pub vendor: u16, pub device: u16, pub bus: u8, pub dev: u8, pub func: u8, pub irq: u8, pub bars: [Bar; 6] }

    fn u64_at(b: &[u8], o: usize) -> u64 { let mut a = [0u8; 8]; a.copy_from_slice(&b[o..o + 8]); u64::from_le_bytes(a) }

    /// The device this driver was started for.
    pub fn dev() -> Option<Dev> {
        let mut b = [0u8; 8 + 6 * 16];
        let n = syscall4(SYS_DEV, b.as_mut_ptr() as u64, b.len() as u64, 0, 0);
        if n != b.len() as u64 { return None; }
        let mut d = Dev { vendor: u16::from_le_bytes([b[0], b[1]]), device: u16::from_le_bytes([b[2], b[3]]), bus: b[4], dev: b[5], func: b[6], irq: b[7], bars: [Bar::default(); 6] };
        for i in 0..6 {
            let (base, l) = (u64_at(&b, 8 + i * 16), u64_at(&b, 16 + i * 16));
            d.bars[i] = Bar { base, len: l & !(1 << 63), mem: l >> 63 == 0 && l != 0 };
        }
        Some(d)
    }
    pub fn cfg_read(off: u8) -> u32 { syscall(SYS_CFG, off as u64, u64::MAX) as u32 }
    pub fn cfg_write(off: u8, v: u32) -> bool { syscall(SYS_CFG, off as u64, v as u64) == 0 }
    /// Maps memory BAR `i` (uncached); returns its address in this process.
    pub fn map_bar(i: usize) -> Option<u64> { match syscall(SYS_MAP, i as u64, 0) { 0 | u64::MAX => None, a => Some(a) } }
    /// Zeroed, physically contiguous memory: (address here, physical address for the device).
    pub fn dma(pages: usize) -> Option<(u64, u64)> {
        match syscall(SYS_DMA, pages as u64, 0) { 0 | u64::MAX => None, va => Some((va, phys(va))) }
    }
    pub fn phys(va: u64) -> u64 { syscall(SYS_PHYS, va, 0) }
    /// Maps the desktop's screen buffer: (address, width, height); 32-bit BGRX pixels, rows packed.
    pub fn screen() -> Option<(u64, u32, u32)> {
        let mut b = [0u8; 16];
        if syscall(SYS_SCREEN, 0, b.as_mut_ptr() as u64) != 0 { return None; }
        Some((u64_at(&b, 0), u32::from_le_bytes([b[8], b[9], b[10], b[11]]), u32::from_le_bytes([b[12], b[13], b[14], b[15]])))
    }
    pub enum Damage { Nothing, Rect(u32, u32, u32, u32), Reset }
    /// The area the desktop drew since the last call (or Reset after wake from sleep).
    pub fn damage() -> Damage {
        match syscall(SYS_SCREEN, 1, 0) {
            0 => Damage::Nothing,
            u64::MAX => Damage::Nothing,
            r if r >> 63 == 1 => Damage::Reset,
            r => Damage::Rect(r as u32 & 0xFFFF, (r >> 16) as u32 & 0xFFFF, (r >> 32) as u32 & 0xFFFF, (r >> 48) as u32 & 0xFFFF),
        }
    }
    /// Tells the kernel the screen is now on the display.
    pub fn shown() { syscall(SYS_SCREEN, 2, 0); }

    #[inline(always)] pub fn rd8(a: u64) -> u8 { unsafe { core::ptr::read_volatile(a as *const u8) } }
    #[inline(always)] pub fn rd16(a: u64) -> u16 { unsafe { core::ptr::read_volatile(a as *const u16) } }
    #[inline(always)] pub fn rd32(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
    #[inline(always)] pub fn wr8(a: u64, v: u8) { unsafe { core::ptr::write_volatile(a as *mut u8, v) } }
    #[inline(always)] pub fn wr16(a: u64, v: u16) { unsafe { core::ptr::write_volatile(a as *mut u16, v) } }
    #[inline(always)] pub fn wr32(a: u64, v: u32) { unsafe { core::ptr::write_volatile(a as *mut u32, v) } }
    #[inline(always)] pub fn wr64(a: u64, v: u64) { wr32(a, v as u32); wr32(a + 4, (v >> 32) as u32); }
}
