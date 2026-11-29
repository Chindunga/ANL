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
