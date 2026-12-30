//! The media decoder: parses and decodes the file the Player opens, or a person's wallpaper, outside the kernel.
//!
//! The kernel starts one `mediad` per opened file under the media account, with a system-call filter that
//! leaves it the console, memory and messages: no files, processes, sockets or devices. A file that breaks a
//! decoder can only end this process. The protocol is in `abi/mediaipc.rs`.
//!
//! The file comes in parts, as it is read: what was read lately is kept, and what comes next is asked for in time.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::mediaipc::{self as ipc, Ctl};
use aurora_userland::sound::Stream;
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use core::cell::RefCell;
use media::playback::{Playback, Sink};
use media::source::Source;
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
/// Heap and stack: mapped up front, filled in as they are touched.
const HEAP_BYTES: usize = 80 << 20;
const STACK_BYTES: usize = 2 << 20;
/// Heap faulted in before the file arrives.
const WARM_BYTES: usize = 8 << 20;
/// How long `mediad` sleeps between player steps when nothing wakes it; and while nothing plays.
const STEP_MS: u64 = 5;
const REST_MS: u64 = 250;

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }

macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

fn bail(why: &str) -> ! {
    Line::new().s("mediad: ").s(why).say();
    exit(1)
}

/// A received message: the sender pid (4 bytes), then the message.
type Msg = [u8; s::MSG_MAX + 4];

/// Waits up to `ms` for a message from the kernel; returns its kind (first byte, 0 for none) and length.
/// The message is at `buf[4..4 + length]`.
fn wait_kernel(ms: u64, buf: &mut Msg) -> (u8, usize) {
    match msg_recv_wait(buf, ms) {
        Ok((0, n)) if n > 0 => (buf[4], n),
        _ => (0, 0),
    }
}

/// The sound card, through this program's stream (None: there is none to be had). `from`: the frame of the stream at which the
/// player's clock began. `told`: the last position given to the player, which never goes back while the sound runs.
struct Remote { out: Option<Stream>, from: u64, told: u64 }

/// How far the position is counted on from when `soundd` last read it, at most.
const COUNT_ON_MS: u64 = 400;
/// How long the sound waits for the window: the kernel says when that is on the screen (`go`).
const WINDOW_MS: u64 = 2000;
/// Frames in the pieces of sound that the player hands over.
const PAGE: u64 = 1024;

impl Sink for Remote {
    fn ready(&self) -> bool {
        let mut b: Msg = [0; s::MSG_MAX + 4];
        loop { match self.out.as_ref().map(|o| o.here()) { Some(None) => { wait_kernel(10, &mut b); } h => return h == Some(Some(true)) } }
    }
    fn start(&mut self) {
        let (t0, mut b): (u64, Msg) = (uptime_ms(), [0; s::MSG_MAX + 4]);
        while get!(go) == 0 && uptime_ms() - t0 < WINDOW_MS { wait_kernel(10, &mut b); }
        self.told = 0;
        if let Some(o) = self.out.as_mut() { o.play(true); }
    }
    fn pause(&mut self) { if let Some(o) = self.out.as_mut() { o.play(false); } }
    fn stop(&mut self) {
        let Some(o) = self.out.as_mut() else { return };
        o.play(false);
        if o.clock().0 < o.written() { o.drop_rest(); }
        (self.from, self.told) = (o.written(), 0);
    }
    fn played(&mut self) -> u64 {
        let Some(o) = self.out.as_ref() else { return 0 };
        let (heard, at) = o.clock();
        let heard = heard.saturating_sub(self.from);
        if at == 0 || !o.playing() { return heard.max(self.told); }
        // 48 frames a millisecond since then, but never past what there is.
        let on = uptime_ms().saturating_sub(at).min(COUNT_ON_MS) * 48;
        self.told = self.told.max((heard + on).min(o.written() - self.from));
        self.told
    }
    fn underruns(&self) -> u32 { self.out.as_ref().map_or(0, |o| o.gaps()) }
    fn feed_pages(&mut self, pages: usize, src: &mut dyn FnMut(&mut [i16]) -> usize) {
        let Some(o) = self.out.as_mut() else { return };
        let queued = o.written() - o.clock().0;
        let mut left = (pages as u64).min(soundipc::FRAMES / PAGE).saturating_sub(queued.div_ceil(PAGE));
        // AAC decoding is slow here (soft float, ~15 ms a page): once it plays, decode in small pieces so a picture that
        // falls due is not held up behind a long refill. One page per step while more than 8 (~170 ms) are waiting, up to 4
        // when it is less. Before it starts, everything is filled.
        if o.playing() { left = left.min(if queued / PAGE > 8 { 1 } else { 4 }); }
        let mut tmp = [0i16; PAGE as usize * 2];
        while left > 0 && o.room() >= PAGE {
            let n = src(&mut tmp);
            tmp[n..].fill(0);
            o.write(&tmp);
            left -= 1;
        }
    }
}

fn map(bytes: usize, populate: bool) -> *mut u8 {
    match mmap_anon(bytes, true, populate) { Ok(p) => p, Err(_) => bail("out of memory") }
}

/// The file, a block at a time.
const BLOCK: u64 = ipc::PART_MAX as u64;
/// Blocks kept: 6 MiB of the file. As many are asked for ahead of one that is read.
const BLOCKS: usize = 24;
const AHEAD: u64 = 8;

#[derive(Clone, Copy, PartialEq)]
enum State { Empty, Coming(u32), There }
#[derive(Clone, Copy)]
struct Slot { block: u64, state: State, uses: u32, used: u64 }
struct Blocks { mem: *mut u8, slots: [Slot; BLOCKS], clock: u64, asked: u32, settled: u32 }
struct File { len: u64, blocks: RefCell<Blocks> }

impl Blocks {
    /// Takes note of the parts the kernel brought since.
    fn settle(&mut self) {
        let got = get!(got_seq);
        while self.settled != got {
            fence(Ordering::SeqCst);
            let n = self.settled;
            let bad = get!(got_bad) >> (n as usize % ipc::WANTS) & 1 != 0;
            if let Some(s) = self.slots.iter_mut().find(|s| s.state == State::Coming(n)) { s.state = if bad { State::Empty } else { State::There }; }
            self.settled = n.wrapping_add(1);
        }
    }
    fn at(&self, block: u64) -> Option<usize> { self.slots.iter().position(|s| s.state != State::Empty && s.block == block) }
    fn full(&self) -> bool { self.asked.wrapping_sub(self.settled) >= ipc::WANTS as u32 }
    /// Asks for a block, in the place of the one that was not used for the longest time. Not while `full`.
    fn ask(&mut self, block: u64, len: u64) -> usize {
        let i = (0..BLOCKS).filter(|&i| !matches!(self.slots[i].state, State::Coming(_))).min_by_key(|&i| if self.slots[i].state == State::Empty { 0 } else { self.slots[i].used }).unwrap_or(0);
        let (n, at) = (self.asked, block * BLOCK);
        let want = ipc::Want { at, addr: self.mem as u64 + i as u64 * BLOCK, len: (len - at).min(BLOCK) as u32, _pad: 0 };
        // (One that is asked for ahead counts as used now, so that the next ones do not take its place.)
        self.slots[i] = Slot { block, state: State::Coming(n), uses: 0, used: self.clock };
        unsafe { wv(addr_of_mut!((*ctl()).wants[n as usize % ipc::WANTS]), want) };
        fence(Ordering::SeqCst);
        self.asked = n.wrapping_add(1);
        put!(want_seq, self.asked);
        i
    }
}

impl File {
    fn new(len: u64) -> File {
        let slot = Slot { block: 0, state: State::Empty, uses: 0, used: 0 };
        // The kernel writes here: the pages are there from the start.
        File { len, blocks: RefCell::new(Blocks { mem: map(BLOCKS * BLOCK as usize, true), slots: [slot; BLOCKS], clock: 0, asked: 0, settled: 0 }) }
    }
}
impl Source for File {
    fn len(&self) -> u64 { self.len }
    fn read(&self, at: u64, buf: &mut [u8]) -> media::Result<()> {
        if at.checked_add(buf.len() as u64).is_none_or(|end| end > self.len) { return Err(media::Error::Truncated); }
        let mut b = self.blocks.borrow_mut();
        let mut msg: Msg = [0; s::MSG_MAX + 4];
        let mut done = 0;
        while done < buf.len() {
            let here = at + done as u64;
            let (block, off) = (here / BLOCK, (here % BLOCK) as usize);
            b.clock += 1;
            b.settle();
            let i = match b.at(block) {
                Some(i) => i,
                None => { while b.full() { wait_kernel(20, &mut msg); b.settle(); } b.ask(block, self.len) }
            };
            // The first time is a look, as at a header; from the second on, what follows will be read, too.
            let (n, clock) = (b.slots[i].uses.saturating_add(1), b.clock);
            (b.slots[i].uses, b.slots[i].used) = (n, clock);
            if n > 1 || block > 0 && b.at(block - 1).is_some() {
                for next in (block + 1..=block + AHEAD).take_while(|n| n * BLOCK < self.len) {
                    if b.full() { break; }
                    if b.at(next).is_none() { b.ask(next, self.len); }
                }
            }
            while matches!(b.slots[i].state, State::Coming(_)) { wait_kernel(20, &mut msg); b.settle(); }
            if b.slots[i].state != State::There { return Err(media::Error::Gone); }
            let n = (BLOCK as usize - off).min(buf.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(b.mem.add(i * BLOCK as usize + off), buf[done..].as_mut_ptr(), n) };
            done += n;
        }
        Ok(())
    }
}

impl pictures::Source for &File {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Option<usize> {
        let n = self.len.saturating_sub(off).min(buf.len() as u64) as usize;
        self.read(off, &mut buf[..n]).ok().map(|()| n)
    }
}

fn publish_text(f: *mut [u8; ipc::TEXT], s: &str) {
    let mut b = [0u8; ipc::TEXT];
    ipc::set_text(&mut b, s);
    unsafe { wv(f, b) };
}

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let heap = map(HEAP_BYTES, false);
    // Touch the start of the heap now, while the kernel waits for this process and serves its page faults
    // at once: during playback a fault waits for the desktop loop, which shows as late pictures.
    for off in (0..WARM_BYTES).step_by(4096) { unsafe { core::ptr::write_volatile(heap.add(off), 0) }; }
    unsafe { ALLOC.init(heap, HEAP_BYTES) };
    let stack = map(STACK_BYTES, false) as u64;
    let top = (stack + STACK_BYTES as u64) & !15;
    // The decoders want more stack than a process starts with.
    unsafe { core::arch::asm!("mov rsp, {0}", "call {1}", "ud2", in(reg) top, in(reg) run as extern "C" fn() -> !, options(noreturn)) }
}

/// How long the kernel may take to read why there is nothing.
const FAILED_MS: u64 = 5000;
fn failed(why: &str) -> ! {
    publish_text(unsafe { addr_of_mut!((*ctl()).error) }, why);
    fence(Ordering::SeqCst);
    put!(state, ipc::STATE_FAILED);
    // The kernel ends this process once it has read why. Gone before that, nobody would know.
    let (mut b, t0): (Msg, _) = ([0; s::MSG_MAX + 4], uptime_ms());
    while uptime_ms().saturating_sub(t0) < FAILED_MS { wait_kernel(100, &mut b); }
    exit(0)
}

/// Makes a picture for `w` x `h` pixels (`how`: `STILL_COVER` or `STILL_WHOLE`), and waits for the kernel to take it (it ends
/// this process then).
fn picture(file: &File, w: u32, h: u32, how: u8) -> ! {
    if file.len > ipc::STILL_FILE_MAX { failed("the file is too large"); }
    let Some(n) = ipc::frame_pixels(w, h, ipc::STILL_MAX_SIDE) else { failed("the screen is too large for such a picture"); };
    let (px, w, h, damaged) = if how == ipc::STILL_WHOLE {
        match pictures::cover::whole(file, w, h) {
            Ok(p) => {
                put!(of_w, p.of.0);
                put!(of_h, p.of.1);
                (alloc::boxed::Box::leak(p.px.into_boxed_slice()).as_mut_ptr(), p.w, p.h, p.damaged)
            }
            Err(e) => failed(e.text()),
        }
    } else {
        let px = map(n * 4, false) as *mut u32;
        let out = unsafe { core::slice::from_raw_parts_mut(px, n) };
        match pictures::cover::cover(file, w, h, out) { Ok(damaged) => (px, w, h, damaged), Err(e) => failed(e.text()) }
    };
    if damaged { Line::new().s("mediad: the picture is damaged; what could be read of it is shown").say(); }
    unsafe { wv(addr_of_mut!((*ctl()).slot_addr[0]), px as u64) };
    put!(frame_w, w);
    put!(frame_h, h);
    fence(Ordering::SeqCst);
    put!(state, ipc::STATE_OPENED);
    let mut b: Msg = [0; s::MSG_MAX + 4];
    loop { wait_kernel(1000, &mut b); }
}

extern "C" fn run() -> ! {
    let mut b: Msg = [0; s::MSG_MAX + 4];
    // The open message: file length (u64, little-endian), then the name, or the size a picture is to have and how.
    let mut still = None;
    let (len, name) = loop {
        let (k, n) = wait_kernel(1000, &mut b);
        if k == ipc::MSG_STILL && n >= 18 {
            let at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            still = Some((at(13), at(17), b[21]));
            break (u64::from_le_bytes(b[5..13].try_into().unwrap()), ([0u8; s::MSG_MAX], 0));
        }
        if k == ipc::MSG_OPEN && n >= 9 {
            let m = &b[4..4 + n];
            let len = u64::from_le_bytes(m[1..9].try_into().unwrap());
            let mut name = [0u8; s::MSG_MAX];
            let nl = n - 9;
            name[..nl].copy_from_slice(&m[9..]);
            break (len, (name, nl));
        }
    };
    if len == 0 { bail("bad file length"); }
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes, true) as *mut Ctl };
    // Now already, so that `soundd` knows it when the sound is to start.
    let out = if still.is_none() { Stream::open(soundipc::PLAIN).ok() } else { None };
    put!(version, ipc::VERSION);
    put!(state, ipc::STATE_READING);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("mediad: ctl ").h(ctl() as u64).say();
    let file: &'static File = alloc::boxed::Box::leak(alloc::boxed::Box::new(File::new(len)));
    if let Some((w, h, how)) = still { picture(file, w, h, how) }
    let path = core::str::from_utf8(&name.0[..name.1]).unwrap_or("media");
    let mut pb = match Playback::open(path, file) { Ok(p) => p, Err(e) => failed(&e) };
    publish_text(unsafe { addr_of_mut!((*ctl()).video_text) }, &pb.video_text());
    publish_text(unsafe { addr_of_mut!((*ctl()).audio_text) }, &pb.audio_text());
    put!(dur_ms, pb.duration_ms());
    let mut flags = 0;
    if pb.native_video() { flags |= ipc::FLAG_NATIVE_VIDEO; }
    if pb.native_audio() { flags |= ipc::FLAG_NATIVE_AUDIO; }
    put!(flags, flags);
    pb.armed = true;
    fence(Ordering::SeqCst);
    put!(state, ipc::STATE_OPENED);
    let mut sink = Remote { out, from: 0, told: 0 };
    let mut slots: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut pending: Option<(Vec<u32>, usize, usize)> = None;
    let mut lines: alloc::collections::VecDeque<alloc::string::String> = alloc::collections::VecDeque::new();
    // Diagnostics: a step that takes long, or a sound position that stayed the same for long, is logged
    // (a few times), since either makes pictures late.
    let (mut last_played, mut played_at, mut slow_notes) = (0u64, 0u64, 0u32);
    loop {
        let now = uptime_ms();
        let p = sink.out.as_ref().map_or(0, |o| o.clock().0);
        if p != last_played {
            if last_played != 0 && now - played_at > 80 && slow_notes < 6 && pb.playing {
                slow_notes += 1;
                lines.push_back(alloc::format!("mediad: the sound position stood still for {} ms", now - played_at));
            }
            last_played = p; played_at = now;
        }
        let mut answer = None;
        if get!(cmd_seq) != get!(cmd_ack) {
            match get!(cmd) {
                ipc::CMD_TOGGLE => pb.toggle(Some(&mut sink), now),
                ipc::CMD_SEEK => pb.seek(Some(&mut sink), get!(cmd_arg), now),
                _ => {}
            }
            answer = Some(get!(cmd_seq));
        }
        let st = pb.step(Some(&mut sink), now);
        let took = uptime_ms() - now;
        if took > 40 && slow_notes < 6 && pb.playing { slow_notes += 1; lines.push_back(alloc::format!("mediad: one step took {} ms", took)); }
        // Decoding never waits for the screen: a picture the kernel has no free slot for waits here, and a newer
        // one replaces it (the kernel shows only the newest anyway).
        if let Some(f) = st.frame {
            if let Some((old, _, _)) = pending.replace(f) { pb.recycle(old); }
        }
        let next = get!(frame_seq).wrapping_add(1);
        // Slot next % 2 last held picture next - 2: free once the kernel has taken that one.
        if pending.is_some() && (next < 2 || get!(frame_taken).wrapping_add(2) >= next) {
            let (px, w, h) = pending.take().unwrap();
            let i = (next % 2) as usize;
            let n = u32::try_from(w).ok().zip(u32::try_from(h).ok())
                .and_then(|(w, h)| ipc::frame_pixels(w, h, ipc::PICTURE_MAX_SIDE))
                .filter(|&n| n <= px.len()).unwrap_or_else(|| failed("invalid decoded picture size"));
            let need = n * 4;
            // Slots come from the heap: it is mapped already, so no `mmap` waits on the kernel's desktop loop.
            if slots[i].len() < need {
                let more = need - slots[i].len();
                if slots[i].try_reserve_exact(more).is_err() { failed("out of memory for the picture"); }
                slots[i].resize(need, 0);
                unsafe { wv(addr_of_mut!((*ctl()).slot_addr[i]), slots[i].as_ptr() as u64) };
            }
            slots[i][..need].copy_from_slice(unsafe { core::slice::from_raw_parts(px.as_ptr() as *const u8, need) });
            put!(frame_w, w as u32);
            put!(frame_h, h as u32);
            fence(Ordering::SeqCst);
            put!(frame_seq, next);
            pb.recycle(px);
        }
        if let Some(l) = st.levels {
            unsafe { wv(addr_of_mut!((*ctl()).levels), l) };
            fence(Ordering::SeqCst);
            put!(levels_seq, get!(levels_seq).wrapping_add(1));
        }
        // Log lines wait in order for room in the ring; at most 64 are kept.
        lines.extend(pb.log.drain(..));
        while lines.len() > 64 { lines.pop_front(); }
        while !lines.is_empty() && get!(log_seq).wrapping_sub(get!(log_taken)) < ipc::LOGS as u32 {
            let l = lines.pop_front().unwrap();
            let k = get!(log_seq);
            publish_text(unsafe { addr_of_mut!((*ctl()).log[k as usize % ipc::LOGS]) }, &l);
            fence(Ordering::SeqCst);
            put!(log_seq, k.wrapping_add(1));
        }
        let (presented, dropped) = pb.stats();
        put!(presented, presented);
        put!(dropped, dropped);
        put!(pos_ms, st.pos_ms);
        put!(dur_ms, pb.duration_ms());
        put!(playing, pb.playing as u32);
        put!(ended, pb.ended as u32);
        put!(audio_failed, pb.audio_failed as u32);
        if let Some(e) = &pb.error {
            if get!(has_error) == 0 { publish_text(unsafe { addr_of_mut!((*ctl()).error) }, e); fence(Ordering::SeqCst); put!(has_error, 1); }
        }
        // Answered once the kernel can see what came of it.
        if let Some(n) = answer { fence(Ordering::SeqCst); put!(cmd_ack, n); }
        // (The kernel sends a message for whatever it wants.)
        wait_kernel(if pb.at_rest() && pending.is_none() && lines.is_empty() { REST_MS } else { STEP_MS }, &mut b);
    }
}
