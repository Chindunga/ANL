//! The desktop in ring 3: `desktopd` (see `abi/deskipc.rs` and `userland/src/bin/desktopd.rs`).
//!
//! [`Screen`] is what the event loop draws through. Normally it is a [`Remote`]: the window manager, the
//! built-in apps and all their drawing run in `desktopd`, under the desktop account with a system-call filter
//! (console, memory and messages only), and reach the session only through the `Provider` calls the kernel
//! answers here (`aurora_gfx::wire`). The kernel sends input and timer steps as commands, serves the calls
//! `desktopd` makes while it works on one, and copies finished pictures from `desktopd`'s memory to the screen.
//! If `desktopd` ends or stops answering, a new one is started with a locked screen (3 times); after that, or
//! if it cannot start at all, the desktop runs in the kernel as before ([`Screen::Local`]).
use crate::proc;
use crate::proc::sysabi;
use crate::serial;
use crate::smp;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_gfx::provider::{Effect, MediaCtl, Provider};
use aurora_gfx::remote::{Cmd, Outcome};
use aurora_gfx::wire::{self, Wire, R, W};
use aurora_gfx::{App, Canvas, Desktop, Event, Fonts, MediaDraw, MediaTick, Redraw};
use core::mem::offset_of;
use core::sync::atomic::{fence, AtomicU64, Ordering};

#[path = "../../abi/deskipc.rs"]
#[allow(dead_code)]
mod ipc;
use ipc::Ctl;

/// The desktop account: owns no files.
pub const DESKTOP_UID: u32 = 906;
/// Pages `desktopd` may map, for its heap, stack and buffers: a quarter of the memory, as every window's picture is there and
/// a large screen's has 33 MB, but no less than 128 MiB and no more than 1 GiB. It takes only what it needs of that.
fn map_limit_pages() -> u64 { (crate::paging::ram_frames().1 / 4096 / 4).clamp(32 << 10, 256 << 10) }
const START_WAIT_MS: u64 = 5_000;
/// How long `desktopd` may go without answering or asking anything during one command.
const STALL_MS: u64 = 15_000;
/// Absolute bounds, even if a compromised desktop keeps making provider calls.
const COMMAND_MS: u64 = 120_000;
const COMMAND_CALLS_MAX: u32 = 4096;
const QUEUED_EVENTS_MAX: usize = 4096;
const TRACE_BYTES_MAX: usize = 256 * 1024;
const RESTARTS: u32 = 3;
/// Timer steps go to `desktopd` at most this often (each is a round trip); input and media go at once.
const TICK_MS: u64 = 20;
/// `desktopd` is ticked at least this often even when it asked for nothing (a safety net).
const FLOOR_MS: u64 = 1000;
/// Commands slower than this are noted in the test log.
const SLOW_MS: u64 = 40;
/// Commands sent and session calls served (for `drivers` and the tests).
pub static COMMANDS: AtomicU64 = AtomicU64::new(0);
pub static CALLS: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

// SAFETY: `repr(C)`, only integers, floats and byte arrays.
unsafe impl proc::Plain for Ctl {}
fn read_ctl(pid: u32, at: u64) -> Option<Ctl> {
    let c: Ctl = proc::peek_plain(pid, at)?;
    (c.magic == ipc::MAGIC && c.version == ipc::VERSION).then_some(c)
}

fn redraw_of(code: u8) -> Redraw { match code { 2 => Redraw::Full, 1 => Redraw::Cursor, _ => Redraw::None } }

/// `desktopd` and the kernel's copy of what it last drew.
pub struct Remote {
    pid: u32,
    ctl: u64,
    seq: u32,
    served: u32,
    pic_cap: u64,
    primary: (usize, usize),
    pub back: Canvas,
    /// The kernel's copy is new (first picture, other size, other `desktopd`): the next render copies all of it.
    fresh: bool,
    pub cursor: (i32, i32),
    pub zoom: u32,
    pub smooth: bool,
    /// The factor, and the volume, were chosen where they could not be kept yet.
    chosen: (bool, bool),
    pub view: (i32, i32),
    pub locked: bool,
    last_input: u64,
    ticked: u64,
    /// The last `TICK_MS` slot looked at, when the desktop asked to be woken next (`Outcome::wake`), and what the
    /// session's prompts looked like at the last tick.
    slot: u64,
    wake: u64,
    ask: u64,
    status: String,
    pub trace: Vec<String>,
    pub media_requests: Vec<MediaCtl>,
    /// Input for program windows, from the outcomes (see `surface.rs`).
    surface_events: Vec<(u32, u32, u32, u32)>,
    /// The GPU layer the last frame reported (seq, x, y, w, h), and where its pixels are in `desktopd`.
    layer: Option<(u32, i32, i32, u32, u32)>,
    layer_addr: u64,
}

impl Remote {
    /// Starts `desktopd` and has it make a desktop of `w` x `h`.
    fn start(w: usize, h: usize, p: &mut dyn Provider, boot_log: Vec<String>, clock: String) -> Result<Remote, String> {
        let img = crate::program("desktopd").ok_or_else(|| String::from("desktopd is not installed"))?;
        let elf = crate::verified("desktopd", &img)?;
        let pid = proc::spawn_held("desktopd", elf, DESKTOP_UID, "desktop")?;
        proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
        proc::set_map_limit(pid, map_limit_pages());
        // Input is answered on time: ahead of ordinary programs, never real-time.
        proc::set_prio(pid, sysabi::PRIO_HIGH);
        proc::mark_service(pid);
        proc::mark_interactive(pid);
        // On CPU 0, as the desktop was in the kernel: the kernel waits for every command anyway and lends it CPU 0
        // meanwhile, and the application processors stay free for programs (a video decoder above all).
        if smp::online() > 1 { proc::set_pin(pid, 0); }
        proc::release(pid);
        let mut r = Remote { pid, ctl: 0, seq: 0, served: 0, pic_cap: 0, primary: (w, h), back: Canvas::new(1, 1, Default::default()), fresh: true, cursor: ((w / 2) as i32, (h / 2) as i32), zoom: 1, smooth: true, chosen: (false, false), view: (0, 0),
            locked: false, last_input: 0, ticked: 0, slot: 0, wake: 0, ask: 0, status: String::new(), trace: Vec::new(), media_requests: Vec::new(), surface_events: Vec::new(),
            layer: None, layer_addr: 0 };
        proc::kernel_send(pid, &[ipc::MSG_HELLO]);
        let t0 = now_ms();
        while r.ctl == 0 {
            proc::serve_memory_only(pid);
            for l in proc::take_lines(pid) {
                if let Some(h) = l.strip_prefix("desktopd: ctl 0x") { r.ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0); }
                else { serial::write_line(&format!("[warn] {}", l)); }
            }
            if !proc::alive(pid) || now_ms() - t0 > START_WAIT_MS { r.kill(); return Err(String::from("desktopd did not start")); }
            proc::lend(pid);
            proc::doze();
            proc::unlend();
        }
        if read_ctl(pid, r.ctl).is_none_or(|c| c.state != ipc::STATE_READY) { r.kill(); return Err(String::from("desktopd did not answer")); }
        let o = r.cmd(Cmd::Init { w: w as u32, h: h as u32, mm: millimetres(), boot_log, clock }, p).ok_or_else(|| String::from("desktopd did not make the desktop"))?;
        let _ = o;
        serial::write_line(&format!("[ ok ] desktop: window manager and apps in desktopd (pid {}, uid {}, console/memory/messages only)", pid, DESKTOP_UID));
        Ok(r)
    }


    fn kill(&mut self) {
        if self.pid != 0 && proc::alive(self.pid) { let _ = proc::end(self.pid, 0, true); }
        self.pid = 0;
    }

    fn put(&self, off: usize, bytes: &[u8]) -> bool { proc::poke_at(self.pid, self.ctl, off as u64, bytes) }
    fn wake(&self) { proc::kernel_send(self.pid, &[ipc::MSG_WAKE]); }

    /// Sends one command and serves the session calls it makes until it is done. None if `desktopd` ended,
    /// broke its control block or stalled (it is ended then).
    fn cmd(&mut self, cmd: Cmd, p: &mut dyn Provider) -> Option<Outcome> {
        self.command(cmd, p, true)
    }

    /// Detached commands may update a parked desktop's private memory, but must never use the
    /// provider (which is bound to the person currently at the screen).
    fn command(&mut self, cmd: Cmd, p: &mut dyn Provider, permit_calls: bool) -> Option<Outcome> {
        if self.pid == 0 || !proc::alive(self.pid) { self.pid = 0; return None; }
        // The daemon may acknowledge only a size dictated by a trusted display command.
        let init = matches!(&cmd, Cmd::Init { .. });
        let proposed = match &cmd {
            Cmd::Init { w, h, .. } => Some((*w as usize, *h as usize)),
            Cmd::Extend { w, h, .. } => self.primary.0.checked_add(if *w != 0 && *h != 0 { *w as usize } else { 0 }).map(|w| (w, self.primary.1)),
            Cmd::Outputs(list) => list.iter().take(aurora_gfx::compositor::MAX_EXT)
                .filter(|o| o.0 != 0 && o.1 != 0)
                .try_fold(self.primary.0, |w, o| w.checked_add(o.0 as usize)).map(|w| (w, self.primary.1)),
            _ => None,
        };
        let mut w = W::new();
        cmd.put(&mut w);
        let (kind, t0, calls0) = (w.0[0], now_ms(), CALLS.load(Ordering::Relaxed));
        if w.0.len() > ipc::CMD_MAX { return None; }
        let Some(c) = read_ctl(self.pid, self.ctl) else { self.kill(); return None; };
        if !proc::poke(self.pid, c.cmd_addr, &w.0) { self.kill(); return None; }
        if !self.put(offset_of!(Ctl, cmd_len), &(w.0.len() as u32).to_le_bytes()) { self.kill(); return None; }
        fence(Ordering::SeqCst);
        self.seq = self.seq.wrapping_add(1);
        if !self.put(offset_of!(Ctl, cmd_seq), &self.seq.to_le_bytes()) { self.kill(); return None; }
        self.wake();
        COMMANDS.fetch_add(1, Ordering::Relaxed);

        let mut last = now_ms();
        let mut idle = 0u32;
        let mut calls = 0u32;
        loop {
            if now_ms().saturating_sub(t0) > COMMAND_MS {
                serial::write_line("[warn] desktop: absolute command deadline exceeded");
                self.kill();
                return None;
            }
            let Some(c) = read_ctl(self.pid, self.ctl) else { self.kill(); return None };
            if c.call_seq != self.served {
                if calls >= COMMAND_CALLS_MAX || !ipc::valid_call(c.call_seq, self.served, c.call_len) || !self.serve_call(&c, p, permit_calls) {
                    serial::write_line("[warn] desktop: invalid or excessive provider calls");
                    self.kill();
                    return None;
                }
                calls += 1;
                last = now_ms();
                idle = 0;
                continue;
            }
            if c.done_seq == self.seq {
                let n = c.out_len as usize;
                let mut out = Vec::new();
                if n == 0 || n > ipc::OUT_MAX || out.try_reserve_exact(n).is_err() { self.kill(); return None; }
                out.resize(n, 0u8);
                if !proc::peek(self.pid, c.out_addr, &mut out) { self.kill(); return None; }
                let mut r = R::new(&out);
                let o = match r.u8() { Some(1) => Outcome::get(&mut r), _ => None };
                let Some(o) = o.filter(|_| r.done()) else { self.kill(); return None };
                let ms = now_ms() - t0;
                if ms >= SLOW_MS && crate::TEST_SERIAL {
                    serial::write_line(&format!("[ ok ] desktop: command {} took {} ms ({} session calls)", kind, ms, CALLS.load(Ordering::Relaxed) - calls0));
                }
                if !self.note(&o, &c, proposed, init) {
                    serial::write_line("[warn] desktop: invalid outcome or picture buffer");
                    self.kill();
                    return None;
                }
                return Some(o);
            }
            idle += 1;
            // On every wake-up once it dozes: a program that asks for something rings the doorbell.
            if idle % 64 == 0 || idle > 256 {
                p.between();
                proc::serve_memory_only(self.pid);
                // Other programs' memory calls need not wait for this command to finish.
                proc::serve_memory_quick();
                if !proc::alive(self.pid) { self.pid = 0; return None; }
                if now_ms() - last > STALL_MS {
                    serial::write_line(&format!("[warn] desktop: desktopd (pid {}) did not answer in {} s; ended", self.pid, STALL_MS / 1000));
                    // What it said and where it stood, to tell a slow command from a stuck one.
                    for l in proc::take_lines(self.pid) { serial::write_line(&format!("[warn] desktop:   said: {}", l)); }
                    for l in proc::list().iter().filter(|l| l.contains("desktopd")) { serial::write_line(&format!("[warn] desktop:   {}", l.trim())); }
                    serial::write_line(&format!("[warn] desktop:   command {} seq {}, call_seq {} served {}", kind, self.seq, c.call_seq, self.served));
                    self.kill();
                    return None;
                }
            }
            if idle < 256 { for _ in 0..64 { core::hint::spin_loop(); } } else {
                // CPU 0 has nothing to do but wait (and holds no lock here): it may run desktopd meanwhile.
                proc::lend(self.pid);
                proc::doze();
                proc::unlend();
            }
        }
    }

    /// One session call from `desktopd`, answered by the provider.
    fn serve_call(&mut self, c: &Ctl, p: &mut dyn Provider, permit_calls: bool) -> bool {
        let n = c.call_len as usize;
        let mut req = Vec::new();
        if n == 0 || n > ipc::CALL_MAX || req.try_reserve_exact(n).is_err() { return false; }
        req.resize(n, 0u8);
        if !proc::peek(self.pid, c.call_addr, &mut req) { return false; }
        // A successful fast-user sign-in changes the provider's identity inside this command.
        // The old desktop is allowed to learn that it is switching, but nothing about the new
        // session until Desk::sessions has installed that person's own desktop.
        let switch_query = req.len() == 1 && wire::CALLS.iter().any(|&(id, name)| id == req[0] && name == "switching");
        if !ipc::provider_call_allowed(permit_calls, p.switching(), switch_query) { return false; }
        let ans = wire::serve(p, &req).unwrap_or_default();
        // It may have been a PIN.
        aurora_gfx::wire::wipe(&mut req);
        // An answer that does not fit is not sent at all; the desktop shows the call as failed.
        let ans = if ans.len() > ipc::ANS_MAX { Vec::new() } else { ans };
        if !ans.is_empty() && !proc::poke(self.pid, c.ans_addr, &ans) { return false; }
        if !self.put(offset_of!(Ctl, ans_len), &(ans.len() as u32).to_le_bytes()) { return false; }
        fence(Ordering::SeqCst);
        self.served = c.call_seq;
        if !self.put(offset_of!(Ctl, ans_seq), &self.served.to_le_bytes()) { return false; }
        CALLS.fetch_add(1, Ordering::Relaxed);
        self.wake();
        true
    }

    /// Keeps what the event loop looks at, and where the desktop's picture is now.
    fn note(&mut self, o: &Outcome, c: &Ctl, proposed: Option<(usize, usize)>, init: bool) -> bool {
        let (w, h) = (c.back_w as usize, c.back_h as usize);
        let before = (self.back.pw, self.back.ph);
        let Some(n) = ipc::back_pixels(c.back_w, c.back_h, before, proposed, init, map_limit_pages() * 4096 / 4) else { return false; };
        if !ipc::screen_point(o.cursor.0, o.cursor.1) || !ipc::screen_point(o.view.0, o.view.1) { return false; }
        if let Some((_, x, y, lw, lh)) = o.layer {
            let Some(pixels) = ipc::layer_pixels(x, y, lw, lh, map_limit_pages() * 4096 / 4) else { return false; };
            if o.layer_addr % 4 != 0 || proc::user_span(o.layer_addr, 0, pixels as u64 * 4).is_none() { return false; }
        }
        if c.back_addr % 4 != 0 || proc::user_span(c.back_addr, 0, n as u64 * 4).is_none()
            || c.pic_cap > ipc::PIC_MAX_PIXELS
            || (c.pic_cap != 0 && (c.pic_addr % 4 != 0 || proc::user_span(c.pic_addr, 0, c.pic_cap * 4).is_none()))
            || !(1..=aurora_gfx::desktop::ZOOM_MAX).contains(&o.zoom) || o.redraw > 2 || o.media > 2
            || self.surface_events.len().saturating_add(o.surface_events.len()) > QUEUED_EVENTS_MAX
            || self.media_requests.len().saturating_add(o.media_requests.len()) > QUEUED_EVENTS_MAX {
            return false;
        }
        if before != (w, h) {
            let more = n.saturating_sub(self.back.px.len());
            if self.back.px.try_reserve_exact(more).is_err() { return false; }
            self.back.px.resize(n, 0);
            self.back.px.fill(0);
            self.back.sized(w, h);
            self.fresh = true;
        }
        self.cursor = o.cursor;
        self.zoom = o.zoom;
        self.smooth = o.smooth;
        self.chosen = o.chosen;
        self.view = o.view;
        self.locked = o.locked;
        self.last_input = o.last_input.min(now_ms());
        self.wake = o.wake;
        if !o.status.is_empty() { self.status = o.status.clone(); }
        let mut trace_bytes = self.trace.iter().map(|l| l.len()).sum::<usize>();
        for line in &o.trace {
            trace_bytes = trace_bytes.saturating_add(line.len());
            if trace_bytes > TRACE_BYTES_MAX || self.trace.len() >= 1024 { break; }
            self.trace.push(line.clone());
        }
        self.media_requests.extend(o.media_requests.iter().copied());
        self.surface_events.extend(o.surface_events.iter().copied());
        self.pic_cap = c.pic_cap;
        true
    }

    /// Copies rows `y0..y1`, columns `x0..x1` of the desktop's picture into the kernel's copy.
    fn pull(&mut self, x0: usize, y0: usize, x1: usize, y1: usize) -> bool {
        let Some(c) = read_ctl(self.pid, self.ctl) else { return false };
        let (w, h) = (self.back.pw, self.back.ph);
        if c.back_w as usize != w || c.back_h as usize != h || c.back_addr == 0 { return false; }
        let (x1, y1) = (x1.min(w), y1.min(h));
        if x0 >= x1 || y0 >= y1 { return true; }
        crate::video::stats::add(&crate::video::stats::PULLED, ((x1 - x0) * (y1 - y0) * 4) as u64);
        let px = &mut self.back.px;
        if x0 == 0 && x1 == w {
            // Whole rows: one copy.
            let dst = &mut px[y0 * w..y1 * w];
            let bytes = crate::video::pixel_bytes(dst);
            return proc::peek_at(self.pid, c.back_addr, (y0 * w * 4) as u64, bytes);
        }
        for y in y0..y1 {
            let dst = &mut px[y * w + x0..y * w + x1];
            let bytes = crate::video::pixel_bytes(dst);
            if !proc::peek_at(self.pid, c.back_addr, ((y * w + x0) * 4) as u64, bytes) { return false; }
        }
        true
    }

    /// Hands a Player picture over (more room first if it does not fit): copied once, straight from the
    /// decoder's slot into `desktopd`'s picture buffer.
    fn give_picture(&mut self, src: Picture, p: &mut dyn Provider) -> bool {
        let Some(n) = ipc::picture_pixels(src.w, src.h).map(|n| n as u64) else { return false; };
        if self.pic_cap < n && self.cmd(Cmd::PicRoom(n), p).is_none() { return false; }
        let Some(c) = read_ctl(self.pid, self.ctl) else { return false };
        if c.pic_cap < n || c.pic_cap > ipc::PIC_MAX_PIXELS { return false; }
        proc::transfer(src.pid, src.addr, self.pid, c.pic_addr, n as usize * 4)
    }
}

/// A picture in another process's memory (a decoder's slot), `w` x `h` pixels at `addr`.
#[derive(Clone, Copy)]
pub struct Picture { pub pid: u32, pub addr: u64, pub w: usize, pub h: usize }

/// How large the picture of the primary output is, as the desktop's commands say it.
fn millimetres() -> Option<(u32, u32)> { crate::monitor::size().map(|(w, h)| (w as u32, h as u32)) }

/// A desktop was started since this was last asked: it knows nothing yet of what the kernel says only when it changes.
pub fn started_anew() -> bool { ANEW.swap(false, Ordering::Relaxed) }
static ANEW: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

impl Picture {
    /// Even the in-kernel desktop fallback must validate and allocate fallibly.
    fn read(self) -> Result<Vec<u32>, String> {
        let n = ipc::picture_pixels(self.w, self.h).ok_or_else(|| String::from("invalid picture size"))?;
        let mut px = Vec::new();
        px.try_reserve_exact(n).map_err(|_| String::from("there is no room for the picture"))?;
        px.resize(n, 0);
        if !proc::peek(self.pid, self.addr, crate::video::pixel_bytes(&mut px)) { return Err(String::from("it cannot be read")); }
        Ok(px)
    }
}

fn in_kernel(w: usize, h: usize, fonts: Fonts, p: &mut dyn Provider, boot_log: Vec<String>, clock: String) -> Desktop {
    let mut d = Desktop::on_screen_of(w, h, None, fonts, p, boot_log, clock);
    d.set_screen_size(crate::monitor::size());
    d
}

/// The desktop the event loop draws through.
pub enum Screen { Local(Box<Desktop>), Remote(Remote, u32) }

impl Screen {
    /// The desktop in `desktopd`, or in the kernel if that cannot start.
    pub fn new(w: usize, h: usize, fonts: impl Fn() -> Fonts, p: &mut dyn Provider, boot_log: Vec<String>, clock: String) -> Screen {
        ANEW.store(true, Ordering::Relaxed);
        match Remote::start(w, h, p, boot_log.clone(), clock.clone()) {
            Ok(r) => Screen::Remote(r, 0),
            Err(e) => {
                serial::write_line(&format!("[warn] desktop: {}; the desktop runs in the kernel", e));
                Screen::Local(Box::new(in_kernel(w, h, fonts(), p, boot_log, clock)))
            }
        }
    }

    /// Runs a command on the remote desktop; if `desktopd` failed, starts another one with a locked screen
    /// (or, past the limit, the kernel's own desktop) and reports a full redraw.
    fn remote(&mut self, cmd: Cmd, p: &mut dyn Provider, fonts: &dyn Fn() -> Fonts) -> Option<Outcome> {
        let Screen::Remote(r, restarts) = self else { return None };
        if let Some(o) = r.cmd(cmd, p) { return Some(o); }
        // Do not restart the departing desktop with the arriving user's provider: Desk::sessions
        // is responsible for installing the right desktop. Leave the failed old one stopped.
        if p.switching() {
            r.kill();
            return Some(Outcome { redraw: 2, media: 2, ..Outcome::default() });
        }
        // The picture spans an extended display too; the new desktop is made at the primary output's size.
        let (w, h, cursor, zoom) = (r.primary.0, r.primary.1, r.cursor, (r.zoom, r.chosen));
        let n = *restarts + 1;
        r.kill();
        serial::write_line(&format!("[warn] desktop: desktopd ended or stopped answering; {}", if n <= RESTARTS { "starting another (screen locked)" } else { "the desktop now runs in the kernel" }));
        let clock = String::new();
        ANEW.store(true, Ordering::Relaxed);
        let mut next = if n <= RESTARTS {
            match Remote::start(w, h, p, Vec::new(), clock.clone()) { Ok(nr) => Screen::Remote(nr, n), Err(_) => Screen::Local(Box::new(in_kernel(w, h, fonts(), p, Vec::new(), clock))) }
        } else { Screen::Local(Box::new(in_kernel(w, h, fonts(), p, Vec::new(), clock))) };
        next.carry(cursor, zoom, p);
        next.lock(aurora_gfx::desktop::FAILED, p);
        *self = next;
        Some(Outcome { redraw: 2, media: 2, ..Outcome::default() })
    }

    fn go(&mut self, cmd: Cmd, p: &mut dyn Provider) -> Option<Outcome> { self.remote(cmd, p, &crate::fonts) }

    pub fn handle(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        match self { Screen::Local(d) => { d.input_ms = now_ms(); if let Event::Pointer { x, y } = ev { d.pointer_at_px(x, y, p) } else { d.handle(ev, p) } } _ => self.go(Cmd::Event(ev), p).map_or(Redraw::None, |o| redraw_of(o.redraw)) }
    }
    /// Time passes. `desktopd` is woken only when it asked to be (an animation frame, a toast going, the idle
    /// lock, a Task Manager sample), when `ask` (the session's pending prompts) changed, or after `FLOOR_MS`.
    pub fn tick(&mut self, now_ms: u64, ask: u64, p: &mut dyn Provider) -> Redraw {
        match self {
            Screen::Local(d) => d.tick(now_ms, p),
            Screen::Remote(r, _) if now_ms.saturating_sub(r.slot) < TICK_MS && ask == r.ask => Redraw::None,
            Screen::Remote(r, _) => {
                r.slot = now_ms;
                if now_ms < r.wake && ask == r.ask && now_ms.saturating_sub(r.ticked) < FLOOR_MS {
                    crate::video::stats::add(&crate::video::stats::TICKS_SKIPPED, 1);
                    return Redraw::None;
                }
                r.ticked = now_ms;
                r.ask = ask;
                crate::video::stats::add(&crate::video::stats::TICKS_SENT, 1);
                self.go(Cmd::Tick(now_ms), p).map_or(Redraw::None, |o| redraw_of(o.redraw))
            }
        }
    }
    /// When `desktopd` next asked to be woken, in ms from `now_ms` (None: nothing scheduled, or the local desktop).
    pub fn next_wake_in(&self, now_ms: u64) -> Option<u64> {
        match self { Screen::Remote(r, _) if r.wake != u64::MAX => Some(r.wake.saturating_sub(now_ms)), _ => None }
    }
    pub fn print(&mut self, lines: &[String], p: &mut dyn Provider) -> Redraw {
        if lines.is_empty() { return Redraw::None; }
        match self { Screen::Local(d) => d.print(lines), _ => self.go(Cmd::Print(lines.to_vec()), p).map_or(Redraw::None, |o| redraw_of(o.redraw)) }
    }
    /// A background user's program can still write to that user's terminal. This command never
    /// restarts a failed parked daemon or gives it access to the foreground user's provider.
    pub fn parked_print(&mut self, lines: &[String], p: &mut dyn Provider) {
        if lines.is_empty() { return; }
        match self {
            Screen::Local(d) => { d.print(lines); }
            Screen::Remote(r, _) => { let _ = r.command(Cmd::Print(lines.to_vec()), p, false); }
        }
    }

    /// The old desktop is being detached: its Player may close without any session RPC.
    pub fn park(&mut self, p: &mut dyn Provider) {
        match self {
            Screen::Local(d) => d.close(App::Player),
            Screen::Remote(r, _) => { let _ = r.command(Cmd::Close(App::Player), p, false); }
        }
    }

    pub fn shell_effects(&mut self, fx: Vec<Effect>, p: &mut dyn Provider) -> Redraw {
        match self { Screen::Local(d) => d.shell_effects(fx, p), _ => self.go(Cmd::ShellEffects(fx), p).map_or(Redraw::None, |o| redraw_of(o.redraw)) }
    }
    pub fn set_clock(&mut self, c: String, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.set_clock(c), _ => { self.go(Cmd::SetClock(c), p); } }
    }
    pub fn set_net(&mut self, s: u8, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.set_net(s), _ => { self.go(Cmd::NetState(s), p); } }
    }
    pub fn set_machine(&mut self, m: aurora_gfx::provider::Machine, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.set_machine(m), _ => { self.go(Cmd::Machine(m), p); } }
    }
    pub fn files_changed(&mut self, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.files_changed(), _ => { self.go(Cmd::FilesChanged, p); } }
    }
    pub fn lock(&mut self, why: &str, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.lock(why, p), _ => { self.go(Cmd::Lock(String::from(why)), p); } }
    }
    pub fn resume(&mut self, p: &mut dyn Provider, now_ms: u64, fresh: bool) {
        match self { Screen::Local(d) => d.resume(p, now_ms, fresh), _ => { self.go(Cmd::Resume { now_ms, fresh }, p); } }
    }
    /// The machine goes off or starts again: what is open now is what the person had open.
    pub fn leaving(&mut self, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.leaving(p), _ => { self.go(Cmd::Leaving, p); } }
    }
    pub fn close(&mut self, app: App, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.close(app), _ => { self.go(Cmd::Close(app), p); } }
    }
    pub fn ensure_open(&mut self, app: App, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.ensure_open(app, p), _ => { self.go(Cmd::EnsureOpen(app), p); } }
    }
    /// Every extended output: (width, height, side, beside which; 0 the primary, id, how far along the edge). A layout the desktop refuses
    /// leaves the outputs as they were (it logs why).
    pub fn set_outputs(&mut self, list: &[(u32, u32, u8, u8, u8, i32)], p: &mut dyn Provider) {
        match self {
            Screen::Local(d) => {
                let outs: Vec<aurora_gfx::desktop::Out> = list.iter().map(|o| aurora_gfx::desktop::Out { w: o.0 as usize, h: o.1 as usize, side: aurora_gfx::compositor::Side::from_u8(o.2), of: o.3, id: o.4, along: o.5 as i16 }).collect();
                if let Err(e) = d.set_outputs(&outs) { d.trace.push(alloc::format!("wm: display layout refused: {}", e)); }
            }
            _ => { self.go(Cmd::Outputs(list.to_vec()), p); }
        }
    }
    /// Another monitor on the primary output: everything may have another size on it.
    pub fn screen_size(&mut self, p: &mut dyn Provider) {
        match self { Screen::Local(d) => { d.set_screen_size(crate::monitor::size()); } _ => { self.go(Cmd::ScreenSize(millimetres()), p); } }
    }
    /// Pointer and magnifier from the desktop this one replaces, and the extended display it showed on.
    pub fn carry(&mut self, cursor: (i32, i32), (zoom, chosen): (u32, (bool, bool)), p: &mut dyn Provider) {
        self.set_outputs(&crate::video::desk_list(), p);
        match self { Screen::Local(d) => d.carry(cursor, zoom, chosen), _ => { self.go(Cmd::Carry { cursor, zoom, chosen }, p); } }
    }
    pub fn idle_reset(&mut self, p: &mut dyn Provider) {
        match self { Screen::Local(d) => d.idle_ms = 0, _ => { self.go(Cmd::IdleReset, p); } }
    }
    /// Draws everything; returns the picture and the rectangles of it that changed: the whole picture when the kernel's copy of it is
    /// new, none when it looks as it did (or only the GPU layer moved).
    pub fn render(&mut self, p: &mut dyn Provider) -> (&Canvas, Vec<(usize, usize, usize, usize)>) {
        let mut rects: Vec<(usize, usize, usize, usize)> = Vec::new();
        let mut same = false;
        if let Screen::Remote(r, _) = self {
            let before = r.pid;
            if let Some(o) = self.go(Cmd::Render, p) {
                if let Screen::Remote(r, _) = self {
                    // A desktopd started in place of one that failed draws its first picture now.
                    let mut damage = o.damage;
                    (r.layer, r.layer_addr) = (o.layer, o.layer_addr);
                    if r.pid != before {
                        (damage, r.layer) = r.cmd(Cmd::Render, p).map(|o| (o.damage, None)).unwrap_or_default();
                        r.fresh = true;
                    }
                    // (A desktop that cannot say what changed names the whole picture.)
                    same = damage.is_empty() && !r.fresh;
                    let (w, h) = (r.back.pw, r.back.ph);
                    let partial = !same && !r.fresh && damage.len() <= aurora_gfx::damage::MAX_RECTS;
                    if partial {
                        for (x0, y0, x1, y1) in damage {
                            let (x0, y0, x1, y1) = (x0 as usize, y0 as usize, (x1 as usize).min(w), (y1 as usize).min(h));
                            if x0 >= x1 || y0 >= y1 { continue; }
                            if !r.pull(x0, y0, x1, y1) { rects.clear(); break; }
                            rects.push((x0, y0, x1, y1));
                        }
                    }
                    if rects.is_empty() && !same {
                        if r.fresh { crate::video::stats::add(&crate::video::stats::FRESH, 1); }
                        if r.pull(0, 0, w, h) { r.fresh = false; }
                        rects.push((0, 0, w, h));
                    }
                }
            }
        }
        match self {
            Screen::Local(d) => {
                d.render();
                let rects = d.take_damage_px();
                (d.back(), rects)
            }
            Screen::Remote(r, _) => {
                if rects.is_empty() && !same { rects.push((0, 0, r.back.pw, r.back.ph)); }
                (&r.back, rects)
            }
        }
    }
    /// Moves the pointer sprite; the region to present from [`Screen::back`].
    pub fn update_cursor(&mut self, p: &mut dyn Provider) -> (usize, usize, usize, usize) {
        match self {
            Screen::Local(d) => d.update_cursor(),
            _ => match self.go(Cmd::UpdateCursor, p).and_then(|o| o.rect) {
                Some((x0, y0, x1, y1)) => {
                    let (x0, y0, x1, y1) = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
                    if let Screen::Remote(r, _) = self { r.pull(x0, y0, x1, y1); }
                    (x0, y0, x1, y1)
                }
                None => (0, 0, 0, 0),
            },
        }
    }
    pub fn back(&self) -> &Canvas { match self { Screen::Local(d) => d.back(), Screen::Remote(r, _) => &r.back } }
    /// The details of the file the Player is opening, once `mediad` has read it.
    pub fn media_info(&mut self, m: aurora_gfx::provider::MediaInfo, p: &mut dyn Provider) -> Redraw {
        match self { Screen::Local(d) => { d.media_info(m); Redraw::Full } _ => self.go(Cmd::MediaInfo(m), p).map_or(Redraw::None, |o| redraw_of(o.redraw)) }
    }
    /// The picture for the wallpaper is there, or why it is not.
    pub fn backdrop(&mut self, pic: Result<Picture, String>, p: &mut dyn Provider) -> Redraw {
        if let Screen::Local(d) = self {
            let got = pic.and_then(|pc| pc.read().map(|px| (px, pc.w, pc.h)));
            return d.backdrop(match &got {
                Ok((px, w, h)) => Ok((px.as_slice(), *w, *h)),
                Err(why) => Err(why.clone()),
            }, p);
        }
        let (size, why) = match (pic, &mut *self) {
            (Ok(pc), Screen::Remote(r, _)) => if r.give_picture(pc, p) { (Some((pc.w as u32, pc.h as u32)), String::new()) } else { (None, String::from("there is no room for it")) },
            (Ok(_), _) => return Redraw::None,
            (Err(e), _) => (None, e),
        };
        self.go(Cmd::Backdrop { size, why }, p).map_or(Redraw::None, |o| redraw_of(o.redraw))
    }
    /// The picture for a quick look is there, or why it is not; `of`: how large it is in its file.
    pub fn glanced(&mut self, pic: Result<Picture, String>, of: (u32, u32), p: &mut dyn Provider) -> Redraw {
        if let Screen::Local(d) = self {
            let got = pic.and_then(|pc| pc.read().map(|px| (px, pc.w, pc.h)));
            return d.glanced(match &got { Ok((px, w, h)) => Ok((px.as_slice(), *w, *h)), Err(why) => Err(why.clone()) }, of);
        }
        let (size, why) = match (pic, &mut *self) {
            (Ok(pc), Screen::Remote(r, _)) => if r.give_picture(pc, p) { (Some((pc.w as u32, pc.h as u32)), String::new()) } else { (None, String::from("there is no room for it")) },
            (Ok(_), _) => return Redraw::None,
            (Err(e), _) => (None, e),
        };
        self.go(Cmd::Glance { size, of, why }, p).map_or(Redraw::None, |o| redraw_of(o.redraw))
    }
    /// The small picture for Files is there, or why it is not.
    pub fn previewed(&mut self, pic: Result<Picture, String>, p: &mut dyn Provider) -> Redraw {
        if let Screen::Local(d) = self {
            let got = pic.and_then(|pc| pc.read().map(|px| (px, pc.w, pc.h)));
            return d.previewed(match &got { Ok((px, w, h)) => Ok((px.as_slice(), *w, *h)), Err(why) => Err(why.clone()) }, p);
        }
        let (size, why) = match (pic, &mut *self) {
            (Ok(pc), Screen::Remote(r, _)) => if r.give_picture(pc, p) { (Some((pc.w as u32, pc.h as u32)), String::new()) } else { (None, String::from("there is no room for it")) },
            (Ok(_), _) => return Redraw::None,
            (Err(e), _) => (None, e),
        };
        self.go(Cmd::Preview { size, why }, p).map_or(Redraw::None, |o| redraw_of(o.redraw))
    }
    /// One Player step; `pic` is the new picture, if any (`t.frame` is ignored).
    pub fn media_tick(&mut self, t: MediaTick, pic: Option<Picture>, p: &mut dyn Provider) -> MediaDraw {
        if let Screen::Local(d) = self {
            // The kernel's own desktop needs the pixels here.
            let buf = pic.and_then(|pc| pc.read().ok().map(|px| (px, pc.w, pc.h)));
            let t = MediaTick { frame: buf.as_ref().map(|(px, w, h)| (px.as_slice(), *w, *h)), ..t };
            return d.media_tick_px(t);
        }
        let frame = match (pic, &mut *self) {
            (Some(pc), Screen::Remote(r, _)) => r.give_picture(pc, p).then_some((pc.w as u32, pc.h as u32)),
            _ => None,
        };
        let cmd = Cmd::Media { frame, pos_ms: t.pos_ms, dur_ms: t.dur_ms, playing: t.playing, ended: t.ended, presented: t.presented, dropped: t.dropped,
            levels: t.levels.map(|l| l.to_vec()), error: t.error.map(String::from), audio_failed: t.audio_failed };
        match self.go(cmd, p) {
            Some(o) if o.media == 1 => match o.rect {
                Some((x0, y0, x1, y1)) => {
                    let (x0, y0, x1, y1) = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
                    if let Screen::Remote(r, _) = self { if !r.pull(x0, y0, x1, y1) { return MediaDraw::Full; } }
                    MediaDraw::Rect(x0, y0, x1, y1)
                }
                None => MediaDraw::Full,
            },
            Some(o) if o.media == 2 => MediaDraw::Full,
            _ => MediaDraw::None,
        }
    }
    pub fn status(&self) -> String { match self { Screen::Local(d) => d.status(), Screen::Remote(r, _) => r.status.clone() } }
    pub fn last_input(&self) -> u64 { match self { Screen::Local(d) => d.last_input(), Screen::Remote(r, _) => r.last_input } }
    pub fn locked(&self) -> bool { match self { Screen::Local(d) => d.locked.is_some(), Screen::Remote(r, _) => r.locked } }
    pub fn cursor(&self) -> (i32, i32) { match self { Screen::Local(d) => d.cursor_px(), Screen::Remote(r, _) => r.cursor } }
    /// Tells `desktopd` whether the display driver composes GPU layers (it lifts dragged windows onto one).
    pub fn set_layers(&mut self, on: bool, p: &mut dyn Provider) {
        if let Screen::Remote(..) = self { self.go(Cmd::GpuLayers(on), p); }
    }
    /// After a frame is presented: hands the GPU layer the frame reported to the display driver (`video::layer`).
    /// A line for the test log when a layer goes up or comes down.
    pub fn sync_layer(&mut self) -> Option<String> {
        match self {
            Screen::Remote(r, _) if r.pid != 0 => crate::video::layer::update(r.pid, r.layer, r.layer_addr),
            _ => crate::video::layer::update(0, None, 0),
        }
    }
    pub fn zoom(&self) -> (u32, bool) { match self { Screen::Local(d) => (d.zoom, d.access.smooth), Screen::Remote(r, _) => (r.zoom, r.smooth) } }
    /// The magnifier for the desktop after this one: the factor, and whether it was chosen on the sign-in screen.
    pub fn zoomed(&self) -> (u32, (bool, bool)) { match self { Screen::Local(d) => (d.zoom, (d.zoom_chosen(), d.volume_chosen())), Screen::Remote(r, _) => (r.zoom, r.chosen) } }
    /// Top left corner of the part of the screen the magnifier shows.
    pub fn view(&self) -> (i32, i32) { match self { Screen::Local(d) => d.view(), Screen::Remote(r, _) => r.view } }
    pub fn take_trace(&mut self) -> Vec<String> {
        match self { Screen::Local(d) => core::mem::take(&mut d.trace), Screen::Remote(r, _) => core::mem::take(&mut r.trace) }
    }
    pub fn take_media_requests(&mut self) -> Vec<MediaCtl> {
        match self { Screen::Local(d) => core::mem::take(&mut d.media_requests), Screen::Remote(r, _) => core::mem::take(&mut r.media_requests) }
    }
    /// The `desktopd` process (None while the desktop runs in the kernel, which takes no program windows).
    pub fn desktop_pid(&self) -> Option<u32> { match self { Screen::Remote(r, _) if r.pid != 0 => Some(r.pid), _ => None } }
    /// A window for surface `id`: where its pixels go in `desktopd` (0 or None: refused).
    pub fn surface_new(&mut self, id: u32, w: u32, h: u32, title: &str, prog: &str, p: &mut dyn Provider) -> Option<u64> {
        if matches!(self, Screen::Local(_)) { return None; }
        self.go(Cmd::SurfaceNew { id, w, h, title: String::from(title), prog: String::from(prog) }, p).map(|o| o.surface_addr)
    }
    pub fn surface_commit(&mut self, id: u32, p: &mut dyn Provider) -> Redraw {
        if matches!(self, Screen::Local(_)) { return Redraw::None; }
        self.go(Cmd::SurfaceCommit(id), p).map_or(Redraw::None, |o| redraw_of(o.redraw))
    }
    /// Surface `id` takes a new size: where its new buffer is in `desktopd` (0 or None: refused).
    pub fn surface_resize(&mut self, id: u32, w: u32, h: u32, p: &mut dyn Provider) -> Option<u64> {
        if matches!(self, Screen::Local(_)) { return None; }
        self.go(Cmd::SurfaceResize { id, w, h }, p).map(|o| o.surface_addr)
    }
    /// Surface `id` takes another scale: where its new buffer is in `desktopd`, and the percentage it has (None: refused).
    pub fn surface_scale(&mut self, id: u32, percent: u32, p: &mut dyn Provider) -> Option<(u64, u32)> {
        if matches!(self, Screen::Local(_)) { return None; }
        let o = self.go(Cmd::SurfaceScale { id, percent }, p)?;
        Some((o.surface_addr, o.answer.parse().ok()?))
    }
    /// An application service command for surface `id` (ABI 1.22): `desktopd`'s reply (`ok ...` or `err <errno>
    /// <why>`), None if there is no `desktopd` to ask.
    pub fn surface_service(&mut self, cmd: Cmd, p: &mut dyn Provider) -> Option<String> {
        if matches!(self, Screen::Local(_)) { return None; }
        self.go(cmd, p).map(|o| o.answer)
    }
    /// What a program says about its window (its controls, ABI 1.30; its title, ABI 1.31): the reply, and whether the
    /// screen changed or the reader said something about it.
    pub fn surface_told(&mut self, cmd: Cmd, p: &mut dyn Provider) -> (Option<String>, Redraw) {
        if matches!(self, Screen::Local(_)) { return (None, Redraw::None); }
        self.go(cmd, p).map_or((None, Redraw::None), |o| (Some(o.answer), redraw_of(o.redraw)))
    }
    /// The program of surface `id` stopped (`why`); its notice comes before the window goes.
    pub fn app_crashed(&mut self, id: u32, prog: &str, why: &str, p: &mut dyn Provider) {
        if matches!(self, Screen::Local(_)) { return; }
        self.go(Cmd::AppCrashed { id, prog: String::from(prog), why: String::from(why) }, p);
    }
    pub fn surface_gone(&mut self, id: u32, p: &mut dyn Provider) {
        if matches!(self, Screen::Local(_)) { return; }
        self.go(Cmd::SurfaceGone(id), p);
    }
    pub fn take_surface_events(&mut self) -> Vec<(u32, u32, u32, u32)> {
        match self { Screen::Remote(r, _) => core::mem::take(&mut r.surface_events), Screen::Local(d) => { d.surface_events.clear(); Vec::new() } }
    }
    /// Ends `desktopd` (a parked session that was signed out).
    pub fn end(&mut self) { if let Screen::Remote(r, _) = self { r.kill(); } }
}
