//! The GPU worker: computes with one program's shaders (docs/AGX.md).
//!
//! The kernel starts one `gpud` for each program that asks, under the GPU account, with a system-call filter that leaves it the
//! console, memory and messages: no files, processes, sockets or devices. Shaders are read and checked here, so a broken one can
//! only end this process. The protocol to the program is in `abi/gpuipc.rs`.
//!
//! Where the host takes Vulkan calls the kernel gives the worker a box for messages to the display driver, and a part of the
//! device's memory (`abi/gpubox.rs`). It writes the calls itself (`gfx/src/agx/venus.rs`), and the buffers are in memory that both it
//! and the GPU see, so nothing is copied on the way. Everywhere else it computes on the processor, with the same results. When the
//! device is lost it says so and ends; that also ends whatever the GPU still does for it.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::gpuipc::{self as ipc, Answer, Ask};
use aurora_userland::sysabi::{self as s, Errno};
use aurora_userland::*;
use core::mem::offset_of;
use core::ptr::{addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use gfx::agx::compute::{self, Error, Worker};
use gfx::agx::venus::call::Memory;
use gfx::agx::venus::device::{self, marked, Device, Host, Lost, Until, Use, LEAST_ROOM, MARK};
#[path = "../../../abi/gpubox.rs"]
#[allow(dead_code)]
mod gpubox;
use gpubox::{Control, AT_ONCE, FINE, OPEN, SEND, SHARE, SHARED, SLOT_BYTES, STREAM_AT, STREAM_BYTES, UNSHARE, WINDOW_BYTES};
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
/// Mapped up front and filled in as it is touched, like the heap, whose size the kernel says.
const STACK_BYTES: usize = 2 << 20;
/// Buffers may be this part of the heap where they are in it (3/8), and so much where they are in the device's memory.
const BUFFERS: u64 = 48 << 20;
/// How long the device may take over one thing, and how often the driver is asked whether it is still there.
const LIMIT_MS: u64 = 5000;
const ASK_AGAIN_MS: u64 = 500;
/// Looks at the mark before the wait for it sleeps.
const LOOKS: u32 = 64;
/// Steps of the interpreter in one piece of work where there is no device: seconds, or minutes on an emulated processor.
const STEPS: u64 = 1 << 30;

fn bail(why: &str) -> ! { Line::new().s("gpud: ").s(why).say(); exit(1) }

fn map(bytes: usize) -> *mut u8 { mmap_anon(bytes, true, false).unwrap_or_else(|_| bail("no memory")) }

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let mut b = [0u8; s::MSG_MAX + 4];
    let [mem, h, mib, logs, boxed, window] = loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, 10_000) {
            if let Some(w) = Some(&b[4..]).filter(|b| n == 25 && b[0] == ipc::MSG_START).and_then(|b| ipc::words::<6>(&b[1..])) { break w; }
        }
    };
    let Ok(mem) = mmap_shm(mem, ipc::PAGES as usize, true, false) else { bail("no shared memory") };
    let heap = (mib as usize) << 20;
    unsafe {
        START = Some(Start { p: Peer { h, mem, logs: logs != 0 }, line: (boxed, window), heap });
        ALLOC.init(map(heap), heap);
    }
    let top = (map(STACK_BYTES) as u64 + STACK_BYTES as u64) & !15;
    // Shaders are read by functions that call themselves; that needs more stack than a process starts with.
    unsafe { core::arch::asm!("mov rsp, {0}", "call {1}", "ud2", in(reg) top, in(reg) run as extern "C" fn() -> !, options(noreturn)) }
}

/// Set once, before the stack is changed; there is one thread.
static mut START: Option<Start> = None;
struct Start { p: Peer, line: (u32, u32), heap: usize }

/// The channel to the program, and the memory shared with it.
struct Peer { h: u32, mem: *mut u8, logs: bool }
impl Peer {
    /// Copies out of the shared memory: the program may change it at any time.
    fn take(&self, n: usize) -> Option<Vec<u8>> {
        if n > ipc::DATA_BYTES { return None; }
        let mut v = alloc::vec![0; n];
        unsafe { core::ptr::copy_nonoverlapping(self.mem, v.as_mut_ptr(), n) };
        Some(v)
    }
    fn give(&self, b: &[u8]) { let n = b.len().min(ipc::DATA_BYTES); unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.mem, n) } }
    fn log(&self, l: impl FnOnce(&mut Line) -> &mut Line) { if self.logs { l(Line::new().s("gpud: ")).say(); } }
}

/// Device memory in the window: the number the device knows it by, where it is, how long.
struct Piece { id: u32, at: u64, bytes: u64 }
/// The way to the device: the box for the driver, and the window.
struct Gpu { boxed: *mut u8, window: *mut u8, nr: u32, answers: u32, pieces: Vec<Piece> }
/// Why the device was lost: at which of the driver's operations, and what came of it (`gpubox`); or that work took too long.
static mut WHY: (u32, u32, u32) = (0, 0, 0);
fn lost<T>(op: u32, how: u32, r: u32) -> Result<T, Lost> { unsafe { WHY = (op, how, r) }; Err(Lost) }
/// In place of an answer to `op`: the driver has ended; it took too long.
const GONE: u32 = 100;
const LATE: u32 = 101;

impl Gpu {
    /// A context on the device, and memory there for its answers. None: the driver will have none of it.
    fn open((boxed, window): (u32, u32)) -> Option<Gpu> {
        if boxed == 0 || window == 0 { return None; }
        let boxed = mmap_shm(boxed, SLOT_BYTES / 4096, true, false).ok()?;
        let window = mmap_shm(window, (WINDOW_BYTES / 4096) as usize, true, false).ok()?;
        let mut g = Gpu { boxed, window, nr: 0, answers: 0, pieces: Vec::new() };
        g.ask(OPEN, [0; 6]).ok()?;
        g.answers = g.piece(0, LEAST_ROOM).ok()??;
        Some(g)
    }
    fn control(&self) -> *mut Control { self.boxed.cast() }

    /// Has the driver do something, and waits until it has. Anything but a yes means that nothing more will come of this device.
    fn ask(&mut self, op: u32, a: [u32; 6]) -> Result<u32, Lost> {
        self.nr = self.nr.checked_add(1).ok_or(Lost)?;
        let c = self.control();
        // SAFETY: the box is mapped as long as this process lives, and `Control` is at its start.
        unsafe {
            wv(addr_of_mut!((*c).op), op);
            wv(addr_of_mut!((*c).a), a);
            fence(Ordering::SeqCst);
            wv(addr_of_mut!((*c).ask), self.nr);
        }
        fence(Ordering::SeqCst);
        let t0 = uptime_ms();
        loop {
            // (Also when it was asked before: a driver that has ended is not heard of in any other way.)
            if gpu_kick().is_err() { return lost(op, GONE, 0); }
            let next = uptime_ms() + ASK_AGAIN_MS;
            while uptime_ms() < next {
                // SAFETY: as above.
                let (done, gone) = unsafe { (rv(addr_of_mut!((*c).done)), rv(addr_of_mut!((*c).lost))) };
                fence(Ordering::SeqCst);
                if gone != 0 { return lost(op, gpubox::LOST, 0); }
                if done == self.nr {
                    // SAFETY: as above.
                    let (how, r) = unsafe { (rv(addr_of_mut!((*c).how)), rv(addr_of_mut!((*c).r))[0]) };
                    return if how == FINE { Ok(r) } else { lost(op, how, r) };
                }
                sleep(ASK_AGAIN_MS);
            }
            if uptime_ms().saturating_sub(t0) > LIMIT_MS { return lost(op, LATE, 0); }
        }
    }

    /// Device memory `id` in the window, where there is room for it.
    fn piece(&mut self, id: u64, bytes: u64) -> Result<Option<u32>, Lost> {
        let Some(bytes) = bytes.checked_next_multiple_of(4096).filter(|b| *b <= WINDOW_BYTES) else { return Ok(None) };
        // They are kept in the order they are in there.
        let mut at = 0;
        let i = self.pieces.iter().position(|p| { let here = at + bytes <= p.at; if !here { at = p.at + p.bytes; } here }).unwrap_or(self.pieces.len());
        if at + bytes > WINDOW_BYTES || self.pieces.len() >= SHARED { return Ok(None); }
        let r = self.ask(SHARE, [id as u32, (id >> 32) as u32, at as u32, (at >> 32) as u32, (bytes / 4096) as u32, 0])?;
        self.pieces.insert(i, Piece { id: r, at, bytes });
        Ok(Some(r))
    }
    /// Where `n` bytes from byte `at` of a piece on are.
    fn place(&self, id: u32, at: u64, n: usize) -> Result<*mut u8, Lost> {
        let p = self.pieces.iter().find(|p| p.id == id).ok_or(Lost)?;
        if at.checked_add(n as u64).is_none_or(|end| end > p.bytes) { return Err(Lost); }
        // SAFETY: inside the piece, which is inside the window.
        Ok(unsafe { self.window.add((p.at + at) as usize) })
    }
}

impl Host for Gpu {
    fn send(&mut self, stream: &[u8], until: Until, answer: &mut [u8]) -> Result<(), Lost> {
        if stream.len() > STREAM_BYTES { return Err(Lost); }
        let answers = self.place(self.answers, 0, LEAST_ROOM as usize)?;
        // SAFETY: `place` has checked the piece, and the message fits its room in the box.
        unsafe {
            core::ptr::write_bytes(answers, 0, LEAST_ROOM as usize);
            core::ptr::copy_nonoverlapping(stream.as_ptr(), self.boxed.add(STREAM_AT), stream.len());
        }
        self.ask(SEND, [stream.len() as u32, match until { Until::Called => AT_ONCE, Until::Done(t) => t }, 0, 0, 0, 0])?;
        // The device's process makes the calls when it gets to them; the last one leaves the mark.
        let (t0, mut looks) = (uptime_ms(), 0);
        loop {
            // SAFETY: the mark is the end of the piece.
            let mark = unsafe { rv(answers.add((LEAST_ROOM - MARK) as usize).cast::<[u8; MARK as usize]>()) };
            if marked(&mark) { break; }
            looks += 1;
            if looks < LOOKS { yield_now(); } else { sleep(1); }
            if uptime_ms().saturating_sub(t0) > LIMIT_MS { return lost(SEND, LATE, 1); }
        }
        fence(Ordering::SeqCst);
        // SAFETY: as above.
        unsafe { core::ptr::copy_nonoverlapping(answers, answer.as_mut_ptr(), answer.len().min(LEAST_ROOM as usize)) };
        Ok(())
    }
    fn answers(&self) -> (u32, u64) { (self.answers, LEAST_ROOM) }
    fn share(&mut self, memory: Memory, bytes: u64) -> Result<Option<u32>, Lost> { self.piece(memory.raw(), bytes) }
    fn unshare(&mut self, window: u32) {
        let Some(i) = self.pieces.iter().position(|p| p.id == window) else { return };
        self.pieces.remove(i);
        let _ = self.ask(UNSHARE, [window, 0, 0, 0, 0, 0]);
    }
    fn write(&mut self, window: u32, at: u64, data: &[u8]) -> Result<(), Lost> { let p = self.place(window, at, data.len())?; unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) }; Ok(()) }
    fn read(&mut self, window: u32, at: u64, out: &mut [u8]) -> Result<(), Lost> { let p = self.place(window, at, out.len())?; unsafe { core::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), out.len()) }; Ok(()) }
}

/// Where the work is done: on the device, if there is a place for this worker and Vulkan on it; otherwise here.
fn place(s: &Start) -> Worker<Gpu> {
    let limits = compute::Limits { bytes: BUFFERS, ..compute::Limits::default() };
    let t0 = uptime_ms();
    let on = Gpu::open(s.line).ok_or("the driver did not make a context").and_then(|g| {
        // (Memory for buffers beyond what a program may have: the device rounds up.)
        Device::open(g, device::Limits { stream: STREAM_BYTES, ..device::Limits::default() }).map_err(|_| "no Vulkan device that fits")
    });
    match on {
        Ok(d) => {
            let v = d.adapter.version;
            s.p.log(|l| l.s("computes on ").s(&d.adapter.properties.name).s(" (Vulkan ").u((v >> 22 & 127) as u64).s(".").u((v >> 12 & 1023) as u64).s("), there in ").u(uptime_ms() - t0).s(" ms"));
            Worker::on_device(d, limits)
        }
        Err(e) => {
            if s.line.0 != 0 { s.p.log(|l| l.s("not on the GPU: ").s(e)); }
            s.p.log(|l| l.s("computes on the processor"));
            Worker::on_processor(compute::Limits { bytes: BUFFERS.min(s.heap as u64 / 8 * 3), steps: STEPS, ..limits })
        }
    }
}

fn serve(p: &Peer, w: &mut Worker<Gpu>, q: &Ask, more: &[u8]) -> Answer {
    let answer = |state, a, b| Answer { nr: q.nr, state, a, b };
    let r = match q.op {
        ipc::ABOUT => { let on = w.device().is_some(); return answer(ipc::DONE, if on { ipc::ON_DEVICE } else { ipc::ON_PROCESSOR }, w.limits().bytes as u32); }
        ipc::BUFFER => match q.b { ipc::UNIFORM => w.buffer(q.a as u64, Use::Uniform), ipc::STORAGE => w.buffer(q.a as u64, Use::Storage), _ => Err(Error::Unknown) },
        ipc::DROP => w.drop(q.a).map(|_| 0),
        ipc::WRITE => p.take(q.c as usize).ok_or(Error::Range).and_then(|d| w.write(q.a, q.b as u64, &d)).map(|_| 0),
        ipc::READ if q.c as usize <= ipc::DATA_BYTES => { let mut d = alloc::vec![0; q.c as usize]; w.read(q.a, q.b as u64, &mut d).map(|_| { p.give(&d); 0 }) }
        ipc::COMPUTE => match (p.take(q.a as usize), core::str::from_utf8(more)) { (Some(m), Ok(entry)) => w.pipeline(&m, entry), _ => Err(Error::Range) },
        ipc::GROUP if q.b as usize <= ipc::BINDINGS => {
            let them = p.take(q.b as usize * 12).unwrap_or_default();
            let them: Vec<_> = them.chunks_exact(12).filter_map(ipc::words::<3>).map(|w| (w[0], w[1], w[2])).collect();
            w.group(q.a, &them)
        }
        ipc::RUN => {
            let t0 = uptime_ms();
            let r = w.run(q.a, more, [q.b, q.c, q.d]);
            p.log(|l| l.s("ran ").u(q.b as u64).s(" x ").u(q.c as u64).s(" x ").u(q.d as u64).s(if r.is_ok() { " workgroups in " } else { " workgroups, not to the end, in " }).u(uptime_ms() - t0).s(" ms"));
            r.map(|_| 0)
        }
        _ => Err(Error::Unknown),
    };
    match r {
        Ok(id) => answer(ipc::DONE, id, 0),
        Err(e) => {
            use gfx::agx::shader::Error as S;
            match e {
                Error::Unknown | Error::Range => answer(ipc::WRONG, 0, 0),
                Error::Limit => answer(ipc::LIMIT, 0, 0),
                Error::Shader(S::Limit | S::Allocation) => answer(ipc::LIMIT, 0, 0),
                Error::Shader(S::Unsupported { word, .. } | S::Invalid { word, .. }) => answer(ipc::SHADER, word as u32, 0),
                Error::Shader(_) | Error::Unsupported => answer(ipc::SHADER, 0, 0),
                Error::Binding { set, binding } => answer(ipc::BINDING, set, binding),
                Error::Endless => answer(ipc::ENDLESS, 0, 0),
                Error::Lost => answer(ipc::LOST, 0, 0),
            }
        }
    }
}

extern "C" fn run() -> ! {
    let Some(s) = (unsafe { (*addr_of_mut!(START)).take() }) else { bail("no program") };
    let mut w = None;
    let mut b = alloc::vec![0u8; ipc::ASK + ipc::MORE_MAX];
    loop {
        match chan_read(s.p.h, &mut b, &mut []) {
            Ok((n, _)) => {
                let Some(q) = Ask::from(&b[..n]) else { bail("a request that is none") };
                let a = serve(&s.p, w.get_or_insert_with(|| place(&s)), &q, &b[ipc::ASK..n]);
                fence(Ordering::SeqCst);
                // (One request at a time, so there is always room. If the program is gone, the next read says so.)
                let _ = chan_write(s.p.h, &a.bytes(), &[]);
                // Nothing is left to work with. The end of this process also ends what the device still does for it.
                if a.state == ipc::LOST { let (op, how, r) = unsafe { WHY }; s.p.log(|l| l.s("the device is lost (at ").u(op as u64).s(": ").u(how as u64).s(", ").u(r as u64).s(")")); exit(0); }
            }
            Err(Errno::Again) => { let _ = chan_wait(&[s.p.h], 60_000); }
            // The program is gone, or is done with it.
            Err(_) => exit(0),
        }
    }
}
const _: () = assert!(offset_of!(Control, ask) == 0 && core::mem::size_of::<Control>() <= STREAM_AT);
