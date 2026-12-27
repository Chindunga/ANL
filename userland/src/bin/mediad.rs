//! The media decoder: parses and decodes the file the Player opens, or a person's wallpaper, outside the kernel.
//!
//! The kernel starts one `mediad` per opened file under the media account, with a system-call filter that
//! leaves it the console, memory and messages: no files, processes, sockets or devices. A file that breaks a
//! decoder can only end this process. The protocol is in `abi/mediaipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::mediaipc::{self as ipc, Ctl};
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use media::playback::{Playback, Sink};
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
/// Heap and stack: mapped up front, filled in as they are touched.
const HEAP_BYTES: usize = 48 << 20;
const STACK_BYTES: usize = 2 << 20;
/// Heap faulted in before the file arrives.
const WARM_BYTES: usize = 8 << 20;
/// How long `mediad` sleeps between player steps when nothing wakes it.
const STEP_MS: u64 = 5;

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

/// The sound card in the kernel, reached through the control block.
/// `told`: the last position given to the player, which never goes back while the card runs.
struct Remote { base_wr: u64, running: bool, told: u64 }

/// How far the position is counted on from the kernel's last reading, at most.
const COUNT_ON_MS: u64 = 400;

/// The kernel's last reading of the card's position: (sample frames, when; 0: the card stands still).
fn reading() -> (u64, u64) {
    loop {
        let [played, at, both] = get!(clock);
        if played ^ at == both { return (played, at); }
        core::hint::spin_loop();
    }
}

impl Remote {
    /// Asks the kernel to start, pause or stop the card and waits until it has.
    fn request(&mut self, op: u32) {
        let seq = get!(sink_seq).wrapping_add(1);
        put!(sink_op, op);
        fence(Ordering::SeqCst);
        put!(sink_seq, seq);
        let t0 = uptime_ms();
        let mut b: Msg = [0; s::MSG_MAX + 4];
        while get!(sink_ack) != seq && uptime_ms() - t0 < 2000 { wait_kernel(10, &mut b); }
        let took = uptime_ms() - t0;
        if took > 40 { Line::new().s("mediad: the kernel took ").u(took).s(" ms to answer sound request ").u(op as u64).say(); }
    }
}

impl Sink for Remote {
    fn ready(&self) -> bool { get!(hda_ready) != 0 }
    fn start(&mut self) { self.request(ipc::SINK_START); self.running = true; self.told = 0; }
    fn pause(&mut self) { self.request(ipc::SINK_PAUSE); self.running = false; }
    fn stop(&mut self) {
        self.request(ipc::SINK_STOP);
        self.running = false;
        // The kernel dropped what was left in the ring.
        self.base_wr = get!(ring_wr);
    }
    fn played(&mut self) -> u64 {
        let (played, at) = reading();
        if at == 0 || !self.running { return played; }
        // 48 frames a millisecond since then, but never past what the card was given.
        let on = uptime_ms().saturating_sub(at).min(COUNT_ON_MS) * 48;
        let given = (get!(ring_wr) - self.base_wr) / 4;
        self.told = self.told.max((played + on).min(given.max(played)));
        self.told
    }
    fn underruns(&self) -> u32 { get!(underruns) }
    fn feed_pages(&mut self, pages: usize, src: &mut dyn FnMut(&mut [i16]) -> usize) {
        let ring = ipc::RING_BYTES;
        let pages = pages.min((ring / 4096) as usize - 1) as u64;
        let wr = get!(ring_wr);
        let queued = (wr - self.base_wr).saturating_sub(reading().0 * 4);
        let mut left = (pages * 4096).saturating_sub(queued) / 4096;
        // AAC decoding is slow here (soft float, ~15 ms a page): once the card plays, decode in small pieces so a
        // picture that falls due is not held up behind a long refill. One page per step while the card holds more
        // than 8 (~170 ms), up to 4 when it holds less. Before the card starts, the whole queue is filled.
        if self.running { left = left.min(if queued / 4096 > 8 { 1 } else { 4 }); }
        let base = get!(ring_addr);
        let mut wr = wr;
        let mut tmp = [0i16; 2048];
        while left > 0 && wr + 4096 - get!(ring_rd) <= ring {
            let n = src(&mut tmp);
            for v in tmp[n..].iter_mut() { *v = 0; }
            unsafe { core::ptr::copy_nonoverlapping(tmp.as_ptr() as *const u8, (base + wr % ring) as *mut u8, 4096) };
            wr += 4096;
            left -= 1;
        }
        fence(Ordering::SeqCst);
        put!(ring_wr, wr);
    }
}

fn map(bytes: usize, populate: bool) -> *mut u8 {
    match mmap_anon(bytes, true, populate) { Ok(p) => p, Err(_) => bail("out of memory") }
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

/// Makes a picture that covers `w` x `h` pixels, and waits for the kernel to take it (it ends this process then).
fn picture(file: &[u8], w: u32, h: u32) -> ! {
    let Some(n) = ipc::frame_pixels(w, h, ipc::STILL_MAX_SIDE) else { failed("the screen is too large for a wallpaper picture"); };
    let px = map(n * 4, false) as *mut u32;
    let out = unsafe { core::slice::from_raw_parts_mut(px, n) };
    match pictures::cover::cover(file, w, h, out) {
        Ok(damaged) => if damaged { Line::new().s("mediad: the picture is damaged; what could be read of it is shown").say(); },
        Err(e) => failed(e.text()),
    }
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
    // The open message: file length (u64, little-endian), then the name, or the size a picture is to have.
    let mut still = None;
    let (len, name) = loop {
        let (k, n) = wait_kernel(1000, &mut b);
        if k == ipc::MSG_STILL && n >= 17 {
            let at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            still = Some((at(13), at(17)));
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
    if len == 0 || len > ipc::FILE_MAX { bail("bad file length"); }
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes, true) as *mut Ctl };
    let file = map(len as usize, true);
    if still.is_none() {
        let ring = map(ipc::RING_BYTES as usize, true);
        put!(ring_addr, ring as u64);
    }
    put!(file_addr, file as u64);
    put!(file_cap, len);
    put!(version, ipc::VERSION);
    put!(state, ipc::STATE_BUFFER);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("mediad: ctl ").h(ctl() as u64).say();
    while wait_kernel(1000, &mut b).0 != ipc::MSG_GO {}
    let bytes: &'static [u8] = unsafe { core::slice::from_raw_parts(file, len as usize) };
    if let Some((w, h)) = still { picture(bytes, w, h) }
    let path = core::str::from_utf8(&name.0[..name.1]).unwrap_or("media");
    let mut pb = match Playback::open(path, bytes) { Ok(p) => p, Err(e) => failed(&e) };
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
    let mut sink = Remote { base_wr: 0, running: false, told: 0 };
    let mut slots: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut pending: Option<(Vec<u32>, usize, usize)> = None;
    let mut lines: alloc::collections::VecDeque<alloc::string::String> = alloc::collections::VecDeque::new();
    // Diagnostics: a step that takes long, or a sound position the kernel left unchanged for long, is logged
    // (a few times), since either makes pictures late.
    let (mut last_played, mut played_at, mut slow_notes) = (0u64, 0u64, 0u32);
    loop {
        let now = uptime_ms();
        let p = reading().0;
        if p != last_played {
            if last_played != 0 && now - played_at > 80 && slow_notes < 6 && pb.playing {
                slow_notes += 1;
                lines.push_back(alloc::format!("mediad: the sound position stood still for {} ms", now - played_at));
            }
            last_played = p; played_at = now;
        }
        if get!(cmd_seq) != get!(cmd_ack) {
            if get!(cmd) == ipc::CMD_TOGGLE { pb.toggle(Some(&mut sink), now); }
            put!(playing, pb.playing as u32);
            fence(Ordering::SeqCst);
            put!(cmd_ack, get!(cmd_seq));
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
        put!(playing, pb.playing as u32);
        put!(ended, pb.ended as u32);
        put!(audio_failed, pb.audio_failed as u32);
        if let Some(e) = &pb.error {
            if get!(has_error) == 0 { publish_text(unsafe { addr_of_mut!((*ctl()).error) }, e); fence(Ordering::SeqCst); put!(has_error, 1); }
        }
        wait_kernel(STEP_MS, &mut b);
    }
}
