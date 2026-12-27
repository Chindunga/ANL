//! The speech daemon: the screen reader's voice, outside the kernel.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory and messages. It
//! turns the text the kernel sends into sound (the `speech` crate) and writes the sound into a ring the kernel
//! plays from. The protocol is in `abi/speechipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::speechipc::{self as ipc, Ctl};
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
const HEAP_BYTES: usize = 8 << 20;

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

type Msg = [u8; s::MSG_MAX + 4];

fn bail(why: &str) -> ! {
    Line::new().s("speechd: ").s(why).say();
    exit(1)
}

fn map(bytes: usize) -> *mut u8 {
    match mmap_anon(bytes, true, true) { Ok(p) => p, Err(_) => bail("out of memory") }
}

/// A message from the kernel (pid 0): its kind and length; the message is at `buf[4..4 + length]`.
fn wait_kernel(ms: u64, buf: &mut Msg) -> (u8, usize) {
    match msg_recv_wait(buf, ms) {
        Ok((0, n)) if n > 0 => (buf[4], n),
        _ => (0, 0),
    }
}

/// Sound still to write: 48 kHz mono samples and how far it got.
struct Saying { pcm: Vec<i16>, at: usize }

fn main() -> i32 {
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let heap = map(HEAP_BYTES);
    unsafe { ALLOC.init(heap, HEAP_BYTES) };
    let mut b: Msg = [0; s::MSG_MAX + 4];
    while wait_kernel(1000, &mut b).0 != ipc::MSG_START {}
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes) as *mut Ctl };
    let ring = map(ipc::RING_BYTES as usize) as u64;
    put!(ring_addr, ring);
    put!(version, ipc::VERSION);
    put!(idle, 1);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("speechd: ctl ").h(ctl() as u64).say();
    let voice = speech::Voice::default();
    let mut now: Option<Saying> = None;
    loop {
        // While there is sound to write, look again soon; the kernel also wakes this process when it took pages.
        let (k, n) = wait_kernel(if now.is_some() { 20 } else { 1000 }, &mut b);
        match k {
            ipc::MSG_SAY if n >= 5 => {
                let m = &b[4..4 + n];
                let seq = u32::from_le_bytes([m[1], m[2], m[3], m[4]]);
                let text = core::str::from_utf8(&m[5..n.min(5 + ipc::TEXT_MAX)]).unwrap_or("");
                // The old sound stops here; the new one starts at the current write position.
                put!(idle, 0);
                let pcm = speech::speak(text, &voice);
                let gen = get!(say_gen);
                put!(say_gen, gen.wrapping_add(1));
                fence(Ordering::SeqCst);
                put!(say_at, get!(ring_wr));
                put!(say_seq, seq);
                fence(Ordering::SeqCst);
                put!(say_gen, gen.wrapping_add(2));
                put!(said, get!(said).wrapping_add(1));
                put!(said_ms, get!(said_ms).wrapping_add((pcm.len() as u64 * 1000 / speech::RATE as u64) as u32));
                now = if pcm.is_empty() { None } else { Some(Saying { pcm, at: 0 }) };
            }
            ipc::MSG_STOP => now = None,
            _ => {}
        }
        // Whole pages while the ring has room: 1024 stereo frames each, the last padded with silence.
        if let Some(sp) = now.as_mut() {
            let mut wr = get!(ring_wr);
            while sp.at < sp.pcm.len() {
                let rd = get!(ring_rd);
                let Some(used) = ipc::ring_window(rd, wr) else { bail("invalid sound ring cursor") };
                if used >= ipc::RING_BYTES { break; }
                let Some(next) = wr.checked_add(ipc::PAGE_BYTES) else { bail("sound ring cursor overflow") };
                let mut page = [0i16; 2048];
                for (j, v) in sp.pcm[sp.at..(sp.at + 1024).min(sp.pcm.len())].iter().enumerate() { page[2 * j] = *v; page[2 * j + 1] = *v; }
                unsafe { core::ptr::copy_nonoverlapping(page.as_ptr() as *const u8, (ring + wr % ipc::RING_BYTES) as *mut u8, 4096) };
                sp.at += 1024;
                wr = next;
                fence(Ordering::SeqCst);
                put!(ring_wr, wr);
            }
            if sp.at >= sp.pcm.len() { now = None; }
        }
        if now.is_none() && get!(idle) == 0 { fence(Ordering::SeqCst); put!(idle, 1); }
    }
}
