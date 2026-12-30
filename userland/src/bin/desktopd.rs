//! The desktop: the window manager, the built-in apps and everything they draw, outside the kernel.
//!
//! The kernel starts one `desktopd` per signed-in session (and one for the sign-in screen) under the desktop
//! account, with a system-call filter that leaves it the console, memory and messages: no files, processes,
//! sockets or devices. It sees the session only through the `Provider` calls the kernel answers and checks
//! (`gfx/src/wire.rs`), takes input as commands (`gfx/src/remote.rs`) and draws into its own memory, from
//! which the kernel copies finished pictures to the screen. A crafted file name, folder or package listing
//! that breaks the drawing code can only end this process; the kernel then starts another one. The protocol
//! is in `abi/deskipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec;
use alloc::vec::Vec;
use aurora_userland::deskipc::{self as ipc, Ctl};
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use gfx::remote::{self, Cmd};
use gfx::wire::{Link, Proxy, Wire, R, W};
use gfx::text::Face;
use gfx::{Desktop, Fonts};
entry!(main);

static FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular-sub.ttf");
static FONT_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold-sub.ttf");
static FONT_MONO: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-sub.ttf");
// Fallbacks for scripts Inter does not cover, shaped with rustybuzz (see `gfx/src/text.rs`; SIL OFL).
static FONT_ARABIC: &[u8] = include_bytes!("../../../assets/fonts/NotoSansArabic-sub.ttf");
static FONT_HEBREW: &[u8] = include_bytes!("../../../assets/fonts/NotoSansHebrew-sub.ttf");

fn fonts() -> Fonts {
    let mut f = Fonts::new(FONT_REGULAR, FONT_SEMIBOLD, FONT_MONO);
    f.add_more(Face::Regular, include_bytes!("../../../assets/fonts/Inter-Regular-more.ttf"));
    f.add_more(Face::Semibold, include_bytes!("../../../assets/fonts/Inter-SemiBold-more.ttf"));
    f.add_more(Face::Mono, include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    f.add_fallback(gfx::text::Script::Arabic, FONT_ARABIC);
    f.add_fallback(gfx::text::Script::Hebrew, FONT_HEBREW);
    f
}

#[global_allocator]
/// It grows with what is on the screen, up to what the kernel lets the desktop map: the desktop's pictures (screen, the layer
/// under the pointer, each window's body and shadow) are the bulk of it. What closed windows had is given back.
static ALLOC: GrowHeap = GrowHeap::new(8 << 20, usize::MAX);
const STACK_BYTES: usize = 1 << 20;
/// How long a session call may wait for the kernel before the desktop gives up on it.
const CALL_WAIT_MS: u64 = 120_000;

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

fn bail(why: &str) -> ! {
    Line::new().s("desktopd: ").s(why).say();
    exit(1)
}

fn map(bytes: usize, populate: bool) -> *mut u8 {
    match mmap_anon(bytes, true, populate) { Ok(p) => p, Err(_) => bail("out of memory") }
}

type Msg = [u8; s::MSG_MAX + 4];

fn wait_kernel(ms: u64) -> u8 {
    let mut b: Msg = [0; s::MSG_MAX + 4];
    match msg_recv_wait(&mut b, ms) { Ok((0, n)) if n > 0 => b[4], _ => 0 }
}

/// Session calls, answered by the kernel through the control block.
struct Kernel { call: *mut u8, ans: *const u8, seq: u32 }

impl Link for Kernel {
    fn ask(&mut self, req: &[u8]) -> Vec<u8> {
        if req.len() > ipc::CALL_MAX { return Vec::new(); }
        unsafe { core::ptr::copy_nonoverlapping(req.as_ptr(), self.call, req.len()) };
        self.seq = self.seq.wrapping_add(1);
        put!(call_len, req.len() as u32);
        fence(Ordering::SeqCst);
        put!(call_seq, self.seq);
        ring_kernel();
        let t0 = uptime_ms();
        while get!(ans_seq) != self.seq {
            if uptime_ms() - t0 > CALL_WAIT_MS { return Vec::new(); }
            wait_kernel(50);
        }
        fence(Ordering::SeqCst);
        // It may have been a PIN.
        gfx::wire::wipe(unsafe { core::slice::from_raw_parts_mut(self.call, req.len()) });
        let n = (get!(ans_len) as usize).min(ipc::ANS_MAX);
        let mut out = vec![0u8; n];
        unsafe { core::ptr::copy_nonoverlapping(self.ans, out.as_mut_ptr(), n) };
        out
    }
}

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let stack = map(STACK_BYTES, false) as u64;
    let top = (stack + STACK_BYTES as u64) & !15;
    unsafe { core::arch::asm!("mov rsp, {0}", "call {1}", "ud2", in(reg) top, in(reg) run as extern "C" fn() -> !, options(noreturn)) }
}

/// The sound of a notification, while it is played: the stream, and when it is given up at the latest.
struct Bell(Option<(sound::Stream, u64)>);
impl Bell {
    /// Two notes, low before high.
    const NOTES: [appkit::sound::Note; 2] = [appkit::sound::Note { at_ms: 0, hz: 784 }, appkit::sound::Note { at_ms: 110, hz: 1175 }];
    /// (Made at the first one; a machine without a sound card needs no memory for it.)
    fn ring(&mut self) {
        self.0 = None;
        let Ok(mut s) = sound::Stream::open(soundipc::PLAIN) else { return };
        // It fits in the stream as a whole. Half as loud as an app's own.
        let frames: Vec<i16> = appkit::sound::bells(&Self::NOTES).into_iter().map(|v| v / 2).collect();
        s.write(&frames);
        s.play(true);
        self.0 = Some((s, uptime_ms() + 4000));
    }
    fn go_on(&mut self) {
        if self.0.as_ref().is_some_and(|(s, t)| s.here() == Some(false) || s.clock().0 >= s.written() || uptime_ms() >= *t) { self.0 = None; }
    }
    fn wait_ms(&self) -> u64 { if self.0.is_some() { 200 } else { 1000 } }
}

extern "C" fn run() -> ! {
    while wait_kernel(1000) != ipc::MSG_HELLO {}
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes, true) as *mut Ctl };
    let cmd = map(ipc::CMD_MAX, true);
    let call = map(ipc::CALL_MAX, true);
    // Populated: the kernel writes answers straight into these pages.
    let ans = map(ipc::ANS_MAX, true);
    let out = map(ipc::OUT_MAX, true);
    put!(cmd_addr, cmd as u64);
    put!(call_addr, call as u64);
    put!(ans_addr, ans as u64);
    put!(out_addr, out as u64);
    put!(version, ipc::VERSION);
    put!(state, ipc::STATE_READY);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("desktopd: ctl ").h(ctl() as u64).say();

    let mut p = Proxy::new(Kernel { call, ans, seq: 0 });
    let mut desk: Option<Desktop> = None;
    let mut pic: Vec<u32> = Vec::new();
    let mut seen = 0u32;
    let mut bell = Bell(None);
    loop {
        let seq = get!(cmd_seq);
        if seq == seen { wait_kernel(bell.wait_ms()); bell.go_on(); continue; }
        fence(Ordering::SeqCst);
        let n = (get!(cmd_len) as usize).min(ipc::CMD_MAX);
        let bytes = unsafe { core::slice::from_raw_parts(cmd as *const u8, n) }.to_vec();
        let t0 = uptime_ms();
        let mut r = R::new(&bytes);
        let o = match Cmd::get(&mut r) {
            Some(c @ Cmd::Init { .. }) => {
                desk = remote::make(&c, fonts(), &mut p);
                // Pictures of programs' windows are here twice, and there is more than those: a sixth of the memory for them.
                if let Some(d) = desk.as_mut() { d.client_room = (mem_stat(sysabi::STAT_MAP_LIMIT) as usize) * 1024 / 6; }
                // Test images check every partial redraw against the previous picture (see `Desktop::render`).
                if let Some(d) = desk.as_mut() { d.set_verify(cfg!(feature = "test-units")); }
                // (There windows move only when told to, so that a fast computer shows the tests what a slow one does.)
                if let (true, Some(d)) = (cfg!(feature = "test-units"), desk.as_mut()) { d.hold_motion(); }
                desk.as_mut().map(|d| remote::apply(d, Cmd::IdleReset, &mut p, &pic))
            }
            Some(Cmd::PicRoom(px)) => {
                // (Without room for it the kernel finds the old size, and does not send the picture.)
                let more = (px as usize).saturating_sub(pic.len());
                if px <= ipc::PIC_MAX_PIXELS && pic.try_reserve_exact(more).is_ok() { pic.resize(pic.len() + more, 0); }
                put!(pic_addr, pic.as_ptr() as u64);
                put!(pic_cap, pic.len() as u64);
                desk.as_mut().map(|d| remote::apply(d, Cmd::PicRoom(px), &mut p, &pic))
            }
            Some(c @ (Cmd::Backdrop { .. } | Cmd::Glance { .. })) => {
                let o = desk.as_mut().map(|d| remote::apply(d, c, &mut p, &pic));
                // Large, and not needed again soon.
                pic = Vec::new();
                put!(pic_cap, 0);
                o
            }
            Some(c) => desk.as_mut().map(|d| { d.input_ms = t0; remote::apply(d, c, &mut p, &pic) }),
            None => None,
        };
        // The picture to copy from moves when the desktop is made or the screen size changes.
        if let Some(d) = desk.as_ref() {
            put!(back_addr, d.back().px.as_ptr() as u64);
            put!(back_w, d.back().pw as u32);
            put!(back_h, d.back().ph as u32);
        }
        let took = uptime_ms() - t0;
        if let (Some(&12), Some(d)) = (bytes.first(), desk.as_mut()) { d.paced(took); }
        // Slow commands are noted in the kernel log (the kind is the command's first byte).
        if took >= 40 {
            let mut l = Line::new();
            l.s("desktopd: command ").u(bytes.first().copied().unwrap_or(0) as u64).s(" took ").u(took).s(" ms");
            // A slow frame: where it went (millions of cycles), bodies, composition, copy, the rest.
            if bytes.first() == Some(&12) { if let Some(d) = desk.as_ref() {
                let c = d.render_cycles();
                l.s(" (Mcycles: bodies ").u(c[0] / 1_000_000).s(", compose ").u(c[1] / 1_000_000).s(", copy ").u(c[2] / 1_000_000).s(", overlays ").u(c[3] / 1_000_000).s(")");
                for b in d.redrawn() { l.s("; ").s(b); }
            } }
            l.say();
        }
        let mut w = W::new();
        match o { Some(o) => { w.u8(1); o.put(&mut w); } None => { w.u8(0); } }
        let len = w.0.len().min(ipc::OUT_MAX);
        unsafe { core::ptr::copy_nonoverlapping(w.0.as_ptr(), out, len) };
        put!(out_len, len as u32);
        fence(Ordering::SeqCst);
        seen = seq;
        put!(done_seq, seq);
        ring_kernel();
        // (After the answer: what is on the screen does not wait for it.)
        if desk.as_mut().is_some_and(|d| d.take_ring()) { bell.ring(); }
        bell.go_on();
    }
}
