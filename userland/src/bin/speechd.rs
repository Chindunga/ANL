//! The speech daemon: the screen reader's voice, outside the kernel.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory and messages. It
//! turns the text the kernel sends into sound (the `speech` crate) and plays it (`aurora_userland::sound`). The protocol is in
//! `abi/speechipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::sound::Stream;
use aurora_userland::speechipc as ipc;
use aurora_userland::sysabi as s;
use aurora_userland::*;
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
const HEAP_BYTES: usize = 8 << 20;

type Msg = [u8; s::MSG_MAX + 4];

fn bail(why: &str) -> ! {
    Line::new().s("speechd: ").s(why).say();
    exit(1)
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
    let heap = match mmap_anon(HEAP_BYTES, true, true) { Ok(p) => p, Err(_) => bail("out of memory") };
    unsafe { ALLOC.init(heap, HEAP_BYTES) };
    let mut b: Msg = [0; s::MSG_MAX + 4];
    let test = loop { if let (ipc::MSG_START, n) = wait_kernel(1000, &mut b) { break n > 1 && b[5] != 0; } };
    let voice = speech::Voice::default();
    let mut out: Option<Stream> = None;
    let mut now: Option<Saying> = None;
    // How often it spoke, and frames that were heard; where the stream was when they were counted.
    let (mut said, mut heard, mut counted) = (0u32, 0u64, 0u64);
    loop {
        // While there is something to write, or to be heard, it looks again soon.
        let talking = out.as_ref().is_some_and(|o| o.playing());
        let (k, n) = wait_kernel(if now.is_some() { 20 } else if talking { 50 } else { 60_000 }, &mut b);
        if k == ipc::MSG_SAY || k == ipc::MSG_MORE {
            let pcm = speech::speak(core::str::from_utf8(&b[5..4 + n]).unwrap_or(""), &voice);
            // (Without a stream there is no sound; the caption still shows what is said.)
            if out.is_none() { out = Stream::open(soundipc::SPEECH).ok(); }
            if let (Some(o), true) = (out.as_mut(), k == ipc::MSG_SAY) {
                // The old sound stops here.
                heard += o.clock().0 - counted;
                o.drop_rest();
                (counted, now) = (o.written(), None);
                said += 1;
            }
            match now.as_mut() {
                Some(sp) => sp.pcm.extend_from_slice(&pcm),
                None => now = (!pcm.is_empty()).then_some(Saying { pcm, at: 0 }),
            }
        }
        let Some(o) = out.as_mut() else { now = None; continue };
        if o.here() == Some(false) {
            // No sound card (any more): nothing waits for it.
            now = None;
            if o.playing() { o.play(false); }
            if o.clock().0 < o.written() { o.drop_rest(); counted = o.written(); }
            continue;
        }
        if let Some(sp) = now.as_mut() {
            let mut part = [0i16; 1024];
            while sp.at < sp.pcm.len() {
                let n = (sp.pcm.len() - sp.at).min(part.len() / 2);
                for (f, v) in part.chunks_exact_mut(2).zip(&sp.pcm[sp.at..sp.at + n]) { f.fill(*v); }
                let wrote = o.write(&part[..n * 2]);
                sp.at += wrote;
                if wrote < n { break; }
            }
            if sp.at >= sp.pcm.len() { now = None; }
            o.play(true);
        }
        if now.is_none() && o.playing() && o.clock().0 >= o.written() {
            o.play(false);
            heard += o.written() - counted;
            counted = o.written();
            if test { Line::new().s("speech: done, ").u(said as u64).s(" announcement(s) and ").u(heard).s(" frames of sound so far").say(); }
        }
    }
}
