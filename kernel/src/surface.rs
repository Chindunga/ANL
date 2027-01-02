//! App surfaces (`CALL_SURFACE`, ABI 1.15): windows of ordinary programs on the desktop.
//!
//! A program asks for a surface of `w` x `h` pixels; `desktopd` opens a window for it and keeps a pixel buffer
//! of that size. The program draws into a buffer of its own and commits it with the parts that changed: the
//! kernel checks the request, copies those rows straight from the program's memory into `desktopd`'s buffer
//! (`proc::transfer`: one copy, no kernel buffer) and tells `desktopd`, which damages only what changed. When
//! the call returns the buffer is released: the program may draw into it again. The program is blocked in
//! the call while its buffer is read, so the copy never sees a half-drawn picture.
//!
//! The contract (generation, stride, format, acquire/submit/release, sequence numbers) is in
//! `aurora_gfx::surfspec`; `SURF_SUBMIT` names it in full, `SURF_COMMIT` is the packed, current-generation
//! case. After each presented frame the programs whose submissions are now on the screen are told
//! (`SURF_EV_PRESENTED`), so they can pace themselves to the display.
//!
//! Input for a focused surface (keys, clicks in its content) and a person closing its window arrive as
//! messages from pid 0. A surface goes when its program destroys it, when its window is closed, when its
//! program ends, and when `desktopd` is replaced (the new one has none of the old buffers).
use crate::proc::{self, sysabi::{self, Errno}};
use crate::udesk::Screen;
use aurora_gfx::Redraw;
use aurora_gfx::provider::Provider;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicU64, Ordering};
use aurora_gfx::scale::Scale;
use aurora_gfx::surfspec::{Desc, Refusal};

fn footprint(desc: Desc) -> u64 { desc.bytes(desc.min_stride()) }

struct Surf {
    group: u32,
    id: u32,
    pid: u32,
    /// Size, format and generation (the contract's rules are in `aurora_gfx::surfspec`).
    desc: Desc,
    /// The last accepted submission, and the last one reported on the screen (`SURF_EV_PRESENTED`).
    seq: u32,
    shown: u32,
    title: String,
    /// The program's name (to offer reopening it if it stops).
    prog: String,
    /// `desktopd` (its pid) and where the surface's pixels are in its memory.
    dpid: u32,
    addr: u64,
    commits: u64,
    bytes: u64,
    /// When its program last posted a notification (ms since boot; `SURF_NOTE_GAP_MS` apart at least).
    noted: Option<u64>,
    /// When a new size was last logged.
    sized: u64,
    /// Input its program's message queue had no room for yet (`MSG_DEPTH` is small): sent, in order, as soon
    /// as there is room, so a press is never followed by a lost release. At most `PENDING_MAX`.
    pending: VecDeque<[u8; sysabi::SURF_MSG_LEN]>,
}

const PENDING_MAX: usize = 64;
const LATE_MAX: usize = 64;

fn valid_buffer(addr: u64, desc: Desc) -> bool {
    addr % 4 == 0 && proc::user_span(addr, 0, desc.bytes(desc.min_stride())).is_some()
}

#[derive(Default)]
pub struct Surfaces {
    list: Vec<Surf>,
    next: u32,
    active: Option<u32>,
    /// Input of closed surfaces not delivered yet (the close notice last): (pid, messages).
    late: Vec<(u32, VecDeque<[u8; sysabi::SURF_MSG_LEN]>)>,
}

/// Since start: surfaces made, commits taken, requests refused (shown by `display`), and how many are open.
static CREATED: AtomicU64 = AtomicU64::new(0);
static COMMITS: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static OPEN: AtomicU64 = AtomicU64::new(0);
static RESIZES: AtomicU64 = AtomicU64::new(0);
static PRESENTED: AtomicU64 = AtomicU64::new(0);
/// ABI 1.22 application services answered (notifications shown, clipboard uses, appearance asks, plays).
static NOTES: AtomicU64 = AtomicU64::new(0);
static CLIPS: AtomicU64 = AtomicU64::new(0);
static LOOKS: AtomicU64 = AtomicU64::new(0);
static PLAYS: AtomicU64 = AtomicU64::new(0);
/// Print sheets programs asked for (ABI 1.36).
static SHEETS: AtomicU64 = AtomicU64::new(0);
static DROPS: AtomicU64 = AtomicU64::new(0);
static ACCESS: AtomicU64 = AtomicU64::new(0);
/// Sizes a window may have and new titles, told by programs (ABI 1.31).
static TOLD: AtomicU64 = AtomicU64::new(0);
static GRANTS_USED: AtomicU64 = AtomicU64::new(0);
static CRASHES: AtomicU64 = AtomicU64::new(0);

/// One-time reads granted by drag and drop: (app pid, desktop pid, absolute path, expiry ms).
static GRANTS: crate::klock::Mutex<Vec<(u32, u32, String, u64)>> = crate::klock::Mutex::new(Vec::new());

/// Whether process `pid` holds a drop grant for reading `path` (absolute); `take` uses it up. Grants that ran
/// out go here.
pub fn drop_grant(pid: u32, path: &str, take: bool) -> bool {
    let now = crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10;
    // GRANTS is a leaf lock, and `alive` takes SCHED: ask first.
    let pids: Vec<u32> = x86_64::instructions::interrupts::without_interrupts(|| GRANTS.lock().iter().flat_map(|x| [x.0, x.1]).collect());
    let ended: Vec<u32> = pids.into_iter().filter(|&p| !proc::alive(p)).collect();
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut g = GRANTS.lock();
        g.retain(|x| x.3 > now && !ended.contains(&x.0) && !ended.contains(&x.1));
        let Some(k) = g.iter().position(|x| x.0 == pid && x.2 == path) else { return false };
        if take { g.remove(k); GRANTS_USED.fetch_add(1, Ordering::Relaxed); }
        true
    })
}
fn bump(c: &AtomicU64) { c.fetch_add(1, Ordering::Relaxed); }

/// The answer of a file-style call: an empty header, then the line.
fn answer(req: &proc::CallReq, r: Result<String, (Errno, &str)>) {
    let body = match r {
        Ok(line) => format!("\0{}\n", line),
        Err((e, why)) => format!("\0\x03{} surface: {}\n", e as i32, why),
    };
    proc::answer_call(req, body.as_bytes());
}

/// Refuses a request before it reaches [`Surfaces::serve`] (the caller checked something it alone can).
pub fn refuse(req: &proc::CallReq, e: Errno, why: &str) { bump(&REFUSED); answer(req, Err((e, why))); }

/// Turns `desktopd`'s reply to a service command (`ok ...` or `err <errno> <why>`) into the call's answer.
fn service_answer(req: &proc::CallReq, reply: Option<String>, counter: &AtomicU64) {
    match reply {
        Some(r) if r == "ok" || r.starts_with("ok ") => { bump(counter); answer(req, Ok(r)); }
        Some(r) => {
            let rest = r.strip_prefix("err ").unwrap_or("");
            let (num, why) = rest.split_once(' ').unwrap_or((rest, "refused by the desktop"));
            let e = num.parse::<i32>().ok().and_then(|n| Errno::from_ret((n as i64).wrapping_neg() as u64)).unwrap_or(Errno::Inval);
            bump(&REFUSED);
            answer(req, Err((e, why)));
        }
        None => answer(req, Err((Errno::NoSys, "the desktop runs in the kernel and offers no application services"))),
    }
}

fn u16_at(d: &[u8], o: usize) -> Option<u32> { d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32) }
fn u32_at(d: &[u8], o: usize) -> Option<u32> { d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) }
fn u64_at(d: &[u8], o: usize) -> Option<u64> { d.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())) }

impl Surfaces {
    /// One `CALL_SURFACE` request. `screen_uid`: the user at the screen (the only one, besides root, whose
    /// programs may open windows on it).
    pub fn serve(&mut self, desk: &mut Screen, p: &mut dyn Provider, req: proc::CallReq, screen_uid: u32) -> Redraw {
        let d = &req.data;
        let op = d.get(1).copied().unwrap_or(0);
        if req.uid != 0 && req.uid != screen_uid {
            bump(&REFUSED);
            answer(&req, Err((Errno::Perm, "only programs of the person at the screen can open windows")));
            return Redraw::None;
        }
        // A restarted desktop owns none of the previous instance's windows.
        if op != sysabi::SURF_CREATE {
            if let Some(id) = u32_at(d, 2) {
                if self.list.iter().any(|s| s.id == id && s.pid == req.pid && Some(s.dpid) != desk.desktop_pid()) {
                    // A still-live parked desktop retains its registry entry; tend reaps dead instances.
                    answer(&req, Err((Errno::NoEnt, "the surface is not on the active desktop")));
                    return Redraw::None;
                }
            }
        }
        if desk.locked() && matches!(op, sysabi::SURF_DROP | sysabi::SURF_TAKE_TEXT | sysabi::SURF_CLIP_GET | sysabi::SURF_CLIP_SET | sysabi::SURF_DRAG) {
            answer(&req, Err((Errno::Perm, "the screen is locked")));
            return Redraw::None;
        }
        match op {
            sysabi::SURF_CREATE => {
                let (Some(w), Some(h)) = (u16_at(d, 2), u16_at(d, 4)) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Ok(desc) = Desc::new(0, w, h) else {
                    bump(&REFUSED);
                    answer(&req, Err((Errno::Inval, Refusal::Size.why())));
                    return Redraw::None;
                };
                let raw = &d[6.min(d.len())..];
                if raw.len() > sysabi::SURF_TITLE_MAX { answer(&req, Err((Errno::Inval, "title too long"))); return Redraw::None; }
                let Ok(title) = core::str::from_utf8(raw) else { answer(&req, Err((Errno::Inval, "title is not UTF-8"))); return Redraw::None };
                if title.chars().any(char::is_control) { answer(&req, Err((Errno::Inval, "title contains control characters"))); return Redraw::None; }
                if self.list.iter().filter(|s| s.pid == req.pid).count() >= sysabi::SURF_PER_PROCESS || self.list.len() >= sysabi::SURF_MAX {
                    bump(&REFUSED);
                    answer(&req, Err((Errno::NoMem, "too many surfaces")));
                    return Redraw::None;
                }
                let Some(dpid) = desk.desktop_pid() else { answer(&req, Err((Errno::NoSys, "the desktop runs in the kernel and takes no program windows"))); return Redraw::None };
                loop {
                    self.next = self.next.wrapping_add(1).max(1);
                    if !self.list.iter().any(|s| s.id == self.next) { break; }
                }
                let id = self.next;
                // (Only an app of the person at the screen can be started again by its name.)
                let prog = proc::package_of(req.pid, screen_uid).unwrap_or_default();
                match desk.surface_new(id, w, h, title, &prog, p) {
                    Some(addr) if desk.desktop_pid() == Some(dpid) && valid_buffer(addr, desc) => {
                        let group = proc::group_of(req.pid).unwrap_or(req.pid);
                        proc::surface_usage(group, |u| u.replace(0, footprint(desc)));
                        self.list.push(Surf { group, id, pid: req.pid, desc: Desc { id, ..desc }, seq: 0, shown: 0, title: String::from(title), prog: proc::name_of(req.pid).unwrap_or_default(), dpid, addr, commits: 0, bytes: 0, noted: None, sized: 0, pending: VecDeque::new() });
                        bump(&CREATED);
                        OPEN.store(self.list.len() as u64, Ordering::Relaxed);
                        crate::serial::write_line(&format!("[ ok ] surface: {} for pid {} ({}x{} \"{}\")", id, req.pid, w, h, title));
                        answer(&req, Ok(format!("ok {}", id)));
                        Redraw::Full
                    }
                    Some(addr) if addr != 0 => {
                        if desk.desktop_pid() == Some(dpid) { desk.surface_gone(id, p); }
                        bump(&REFUSED);
                        answer(&req, Err((Errno::Fault, "invalid desktop surface buffer")));
                        Redraw::None
                    }
                    _ => { bump(&REFUSED); answer(&req, Err((Errno::NoMem, "the desktop has no room for another window"))); Redraw::None }
                }
            }
            sysabi::SURF_COMMIT | sysabi::SURF_SUBMIT => {
                // SURF_COMMIT: id, buffer, count, rects; for the current generation, packed, XRGB8888.
                // SURF_SUBMIT: id, generation, buffer, stride, format, count, rects.
                let submit = op == sysabi::SURF_SUBMIT;
                let parsed = if submit {
                    (|| Some((u32_at(d, 2)?, Some(u32_at(d, 6)?), u64_at(d, 10)?, Some(u32_at(d, 18)?), Some(*d.get(22)?), *d.get(23)? as usize, 24)))()
                } else {
                    (|| Some((u32_at(d, 2)?, None, u64_at(d, 6)?, None, None, *d.get(14)? as usize, 15)))()
                };
                let Some((id, generation, buf, stride, format, n, at)) = parsed else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                if n > sysabi::SURF_RECTS_MAX || d.len() < at + n * 8 { answer(&req, Err((Errno::Inval, "bad rectangle list"))); return Redraw::None; }
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else {
                    answer(&req, Err((Errno::NoEnt, "no such surface (its window was closed?)"))); return Redraw::None
                };
                if desk.desktop_pid() != Some(self.list[k].dpid) { self.drop_at(k); answer(&req, Err((Errno::NoEnt, "the desktop was restarted"))); return Redraw::None; }
                let desc = self.list[k].desc;
                let (dpid, addr) = (self.list[k].dpid, self.list[k].addr);
                let raw: Vec<(u32, u32, u32, u32)> = (0..n).filter_map(|i| {
                    let o = at + i * 8;
                    Some((u16_at(d, o)?, u16_at(d, o + 2)?, u16_at(d, o + 4)?, u16_at(d, o + 6)?))
                }).collect();
                let stride = stride.unwrap_or(desc.min_stride());
                let rects = match desc.check(generation.unwrap_or(desc.generation), stride, format.unwrap_or(desc.format), &raw) {
                    Ok(r) => r,
                    Err(e) => {
                        bump(&REFUSED);
                        answer(&req, Err((if e == Refusal::Stale { Errno::Again } else { Errno::Inval }, e.why())));
                        return Redraw::None;
                    }
                };
                // Check the original bases and the complete virtual ranges before copying any row.
                if proc::user_span(buf, 0, desc.bytes(stride)).is_none() || !valid_buffer(addr, desc) {
                    bump(&REFUSED);
                    answer(&req, Err((Errno::Fault, "invalid surface buffer range")));
                    return Redraw::None;
                }
                let mut bytes = 0u64;
                for (src, dst, len) in desc.spans(stride, &rects) {
                    let (Some(src), Some(dst)) = (proc::user_span(buf, src, len as u64), proc::user_span(addr, dst, len as u64)) else {
                        answer(&req, Err((Errno::Fault, "invalid surface row range")));
                        return Redraw::None;
                    };
                    if !proc::transfer(req.pid, src, dpid, dst, len) {
                        bump(&REFUSED);
                        answer(&req, Err((Errno::Fault, "the buffer is not readable (h rows of the stride, 32-bit pixels)")));
                        return Redraw::None;
                    }
                    bytes += len as u64;
                }
                let s = &mut self.list[k];
                s.commits = s.commits.saturating_add(1);
                s.bytes = s.bytes.saturating_add(bytes);
                s.seq = s.seq.wrapping_add(1).max(1);
                let seq = s.seq;
                bump(&COMMITS);
                let r = desk.surface_commit(id, p);
                if desk.desktop_pid() != Some(dpid) {
                    self.drop_at(k);
                    answer(&req, Err((Errno::NoEnt, "the desktop was restarted")));
                    return r;
                }
                proc::surface_usage(self.list[k].group, |u| u.commit(bytes));
                answer(&req, Ok(if submit { format!("ok {}", seq) } else { String::from("ok") }));
                r
            }
            sysabi::SURF_RESIZE => {
                let (Some(id), Some(w), Some(h)) = (u32_at(d, 2), u16_at(d, 6), u16_at(d, 8)) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                let mut desc = self.list[k].desc;
                if desc.resize(w, h).is_err() { bump(&REFUSED); answer(&req, Err((Errno::Inval, Refusal::Size.why()))); return Redraw::None; }
                let dpid = self.list[k].dpid;
                match desk.surface_resize(id, w, h, p) {
                    Some(addr) if desk.desktop_pid() == Some(dpid) && valid_buffer(addr, desc) => {
                        let s = &mut self.list[k];
                        proc::surface_usage(s.group, |u| u.replace(footprint(s.desc), footprint(desc)));
                        s.desc = desc;
                        s.addr = addr;
                        bump(&RESIZES);
                        // Dragging an edge makes many of them.
                        let now = crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10;
                        let say = now >= s.sized.saturating_add(500) || s.sized == 0;
                        if say { s.sized = now; }
                        if say { crate::serial::write_line(&format!("[ ok ] surface: {} of pid {} resized to {}x{} (generation {})", id, req.pid, w, h, desc.generation)); }
                        answer(&req, Ok(format!("ok {}", desc.generation)));
                        Redraw::Full
                    }
                    reply if desk.desktop_pid() != Some(dpid) || reply.is_some_and(|addr| addr != 0) => {
                        // The old buffer may already have been released; do not reuse it.
                        self.drop_at(k);
                        if desk.desktop_pid() == Some(dpid) { desk.surface_gone(id, p); }
                        bump(&REFUSED);
                        answer(&req, Err((Errno::Fault, "invalid replacement surface buffer")));
                        Redraw::None
                    }
                    _ => { bump(&REFUSED); answer(&req, Err((Errno::NoMem, "the desktop could not resize the window"))); Redraw::None }
                }
            }
            sysabi::SURF_SCALE => {
                let (Some(id), Some(percent)) = (u32_at(d, 2), u16_at(d, 6)) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                if percent != 0 && Scale::from_percent(percent).is_none() { bump(&REFUSED); answer(&req, Err((Errno::Inval, "a scale is 100, 125, 150, 175, 200, 250 or 300 percent, or 0"))); return Redraw::None; }
                let (mut desc, dpid) = (self.list[k].desc, self.list[k].dpid);
                let was = desc.scale;
                let got = desk.surface_scale(id, percent, p).and_then(|(addr, percent)| { desc.rescale(Scale::from_percent(percent)?); Some(addr) });
                let Some(addr) = got.filter(|&addr| desk.desktop_pid() == Some(dpid) && valid_buffer(addr, desc)) else {
                    // The old buffer may already have been released; do not reuse it.
                    self.drop_at(k);
                    if desk.desktop_pid() == Some(dpid) { desk.surface_gone(id, p); }
                    bump(&REFUSED);
                    answer(&req, Err((Errno::Fault, "invalid replacement surface buffer")));
                    return Redraw::None;
                };
                proc::surface_usage(self.list[k].group, |u| u.replace(footprint(self.list[k].desc), footprint(desc)));
                (self.list[k].desc, self.list[k].addr) = (desc, addr);
                let (w, h) = desc.pixels();
                if desc.scale != was { crate::serial::write_line(&format!("[ ok ] surface: {} of pid {} drawn at {}%, {}x{} pixels (generation {})", id, req.pid, desc.scale.percent(), w, h, desc.generation)); }
                answer(&req, Ok(format!("ok {} {} {} {}", desc.generation, desc.scale.percent(), w, h)));
                Redraw::Full
            }
            sysabi::SURF_DESCRIBE => {
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(s) = self.list.iter().find(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                let x = s.desc;
                answer(&req, Ok(format!("ok {} {} {} {} {} {} {} {} {}", x.id, x.generation, x.w, x.h, x.format, x.min_stride(), s.seq, s.shown, x.scale.percent())));
                Redraw::None
            }
            sysabi::SURF_DESTROY => {
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                let s = self.drop_at(k);
                if desk.desktop_pid() == Some(s.dpid) { desk.surface_gone(id, p); }
                answer(&req, Ok(String::from("ok")));
                Redraw::Full
            }
            sysabi::SURF_DROP | sysabi::SURF_TAKE_TEXT => {
                let text = op == sysabi::SURF_TAKE_TEXT;
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(dpid) = self.list.iter().find(|s| s.id == id && s.pid == req.pid).map(|s| s.dpid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None; };
                let Some(token) = core::str::from_utf8(&d[6.min(d.len())..]).ok().and_then(|t| t.trim().parse::<u32>().ok()) else { answer(&req, Err((Errno::Inval, "the token is a decimal number"))); return Redraw::None };
                let reply = desk.surface_service(aurora_gfx::remote::Cmd::DropTake { id, token, text }, p);
                if let Some(path) = reply.as_deref().and_then(|r| r.strip_prefix("ok ")).filter(|_| !text && desk.desktop_pid() == Some(dpid) && !desk.locked()) {
                    let until = (crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10).saturating_add(sysabi::SURF_DROP_GRANT_MS);
                    x86_64::instructions::interrupts::without_interrupts(|| { let mut g = GRANTS.lock(); if g.len() >= 32 { g.remove(0); } g.push((req.pid, dpid, String::from(path), until)); });
                    crate::serial::write_line(&format!("[ ok ] surface: pid {} may read {} once (dropped on its window)", req.pid, path.escape_debug()));
                }
                service_answer(&req, reply, &DROPS);
                Redraw::None
            }
            sysabi::SURF_NOTIFY_ACT => {
                let (Some(id), Some(number), Some(flags)) = (u32_at(d, 2), u32_at(d, 6), d.get(10).copied()) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                let Ok(text) = core::str::from_utf8(&d[11..]) else { answer(&req, Err((Errno::Inval, "text is not UTF-8"))); return Redraw::None };
                if text.len() > sysabi::SURF_NOTE_ACT_MAX || flags & !sysabi::SURF_NOTE_QUIET != 0 { bump(&REFUSED); answer(&req, Err((Errno::Inval, "at most 320 bytes, and no flags but 1"))); return Redraw::None; }
                let now = crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10;
                // Taking one back is not one more.
                if !text.is_empty() {
                    if self.list[k].noted.is_some_and(|t| now < t + sysabi::SURF_NOTE_GAP_MS) { bump(&REFUSED); answer(&req, Err((Errno::Again, "one notification a second"))); return Redraw::None; }
                    self.list[k].noted = Some(now);
                }
                let cmd = aurora_gfx::remote::Cmd::SurfaceNotifyAct { id, number, quiet: flags & sysabi::SURF_NOTE_QUIET != 0, text: String::from(text) };
                let reply = desk.surface_service(cmd, p);
                service_answer(&req, reply, &NOTES);
                Redraw::Full
            }
            sysabi::SURF_NOTIFY | sysabi::SURF_CLIP_SET | sysabi::SURF_CLIP_GET | sysabi::SURF_APPEARANCE | sysabi::SURF_PLAY | sysabi::SURF_PRINT | sysabi::SURF_DOCUMENT => {
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                let Ok(text) = core::str::from_utf8(&d[6.min(d.len())..]) else { answer(&req, Err((Errno::Inval, "text is not UTF-8"))); return Redraw::None };
                let text = String::from(text);
                let now = crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10;
                use aurora_gfx::remote::Cmd;
                let (cmd, counter) = match op {
                    sysabi::SURF_NOTIFY => {
                        if text.is_empty() || text.len() > sysabi::SURF_NOTE_MAX { bump(&REFUSED); answer(&req, Err((Errno::Inval, "a notification is 1 to 160 bytes"))); return Redraw::None; }
                        if self.list[k].noted.is_some_and(|t| now < t.saturating_add(sysabi::SURF_NOTE_GAP_MS)) { bump(&REFUSED); answer(&req, Err((Errno::Again, "one notification a second"))); return Redraw::None; }
                        self.list[k].noted = Some(now);
                        (Cmd::SurfaceNotify { id, text }, &NOTES)
                    }
                    sysabi::SURF_CLIP_SET => {
                        if text.len() > sysabi::SURF_CLIP_MAX { bump(&REFUSED); answer(&req, Err((Errno::Inval, "too much text for the clipboard"))); return Redraw::None; }
                        (Cmd::ClipSet { id, text }, &CLIPS)
                    }
                    sysabi::SURF_CLIP_GET => (Cmd::ClipGet(id), &CLIPS),
                    sysabi::SURF_APPEARANCE => (Cmd::Appearance(id), &LOOKS),
                    // The caller's right to read the file was checked before this (`desk.rs`, as for CALL_OPEN), here too.
                    sysabi::SURF_PRINT => {
                        crate::serial::write_line(&format!("[ ok ] surface: pid {} asks for the print sheet", req.pid));
                        (Cmd::SurfacePrint { id, path: text }, &SHEETS)
                    }
                    sysabi::SURF_DOCUMENT => {
                        if text.len() > sysabi::SURF_DOCUMENT_MAX || text.contains(char::is_control) { bump(&REFUSED); answer(&req, Err((Errno::Inval, "a path has at most 1024 bytes, none of them control characters"))); return Redraw::None; }
                        (Cmd::SurfaceDocument { id, path: text }, &TOLD)
                    }
                    _ => {
                        crate::serial::write_line(&format!("[ ok ] surface: pid {} plays {}", req.pid, text.escape_debug()));
                        (Cmd::OpenFile { id, path: text }, &PLAYS)
                    }
                };
                let reply = desk.surface_service(cmd, p);
                let full = matches!(op, sysabi::SURF_PLAY | sysabi::SURF_PRINT) && reply.as_deref() == Some("ok");
                service_answer(&req, reply, counter);
                if full { Redraw::Full } else { Redraw::None }
            }
            sysabi::SURF_DRAG => {
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                if !self.list.iter().any(|s| s.id == id && s.pid == req.pid) { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None; }
                let text = &d[6.min(d.len())..];
                if text.is_empty() || text.len() > sysabi::SURF_CLIP_MAX { bump(&REFUSED); answer(&req, Err((Errno::Inval, "a drag has 1 to 16384 bytes of text"))); return Redraw::None; }
                let Ok(text) = core::str::from_utf8(text) else { answer(&req, Err((Errno::Inval, "text is not UTF-8"))); return Redraw::None };
                let (reply, r) = desk.surface_told(aurora_gfx::remote::Cmd::TextDrag { id, text: String::from(text) }, p);
                service_answer(&req, reply, &DROPS);
                r
            }
            sysabi::SURF_ACCESS | sysabi::SURF_MENUS => {
                use aurora_gfx::remote::Cmd;
                let menus = op == sysabi::SURF_MENUS;
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                if !self.list.iter().any(|s| s.id == id && s.pid == req.pid) { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None; }
                let text = &d[6.min(d.len())..];
                if text.len() > if menus { sysabi::SURF_MENUS_MAX } else { sysabi::SURF_ACCESS_MAX } { bump(&REFUSED); answer(&req, Err((Errno::TooBig, "a description is at most 4096 bytes"))); return Redraw::None; }
                let Ok(text) = core::str::from_utf8(text) else { answer(&req, Err((Errno::Inval, "text is not UTF-8"))); return Redraw::None };
                let text = String::from(text);
                let (reply, r) = desk.surface_told(if menus { Cmd::SurfaceMenus { id, text } } else { Cmd::SurfaceAccess { id, text } }, p);
                service_answer(&req, reply, if menus { &TOLD } else { &ACCESS });
                r
            }
            sysabi::SURF_LIMITS | sysabi::SURF_RETITLE => {
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                if !self.list.iter().any(|s| s.id == id && s.pid == req.pid) { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None; }
                use aurora_gfx::remote::Cmd;
                if op == sysabi::SURF_RETITLE {
                    let raw = &d[6..];
                    if raw.len() > sysabi::SURF_TITLE_MAX { bump(&REFUSED); answer(&req, Err((Errno::Inval, "title too long"))); return Redraw::None; }
                    let Ok(title) = core::str::from_utf8(raw) else { answer(&req, Err((Errno::Inval, "title is not UTF-8"))); return Redraw::None };
                    if title.chars().any(char::is_control) { answer(&req, Err((Errno::Inval, "title contains control characters"))); return Redraw::None; }
                    let (reply, r) = desk.surface_told(Cmd::SurfaceTitle { id, title: String::from(title) }, p);
                    service_answer(&req, reply, &TOLD);
                    return r;
                }
                let (Some(w0), Some(h0), Some(w1), Some(h1)) = (u16_at(d, 6), u16_at(d, 8), u16_at(d, 10), u16_at(d, 12)) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let reply = desk.surface_service(Cmd::SurfaceLimits { id, min: (w0, h0), max: (w1, h1) }, p);
                service_answer(&req, reply, &TOLD);
                Redraw::None
            }
            _ => { answer(&req, Err((Errno::Inval, "unknown surface operation"))); Redraw::None }
        }
    }

    /// Sends a surface's waiting input while its program's queue has room.
    fn flush(s: &mut Surf) {
        while let Some(m) = s.pending.front() {
            if !proc::kernel_send(s.pid, m) { break; }
            s.pending.pop_front();
        }
    }

    fn drop_at(&mut self, k: usize) -> Surf {
        let s = self.list.remove(k);
        proc::surface_usage(s.group, |u| u.replace(footprint(s.desc), 0));
        OPEN.store(self.list.len() as u64, Ordering::Relaxed);
        crate::serial::write_line(&format!("[ ok ] surface: {} of pid {} gone ({} commit(s), {} KiB copied)", s.id, s.pid, s.commits, s.bytes / 1024));
        s
    }

    /// After a frame went to the screen at `now_ms`: tells each program whose submissions are now shown
    /// (`SURF_EV_PRESENTED`, a = the latest seq, b = the time).
    pub fn presented(&mut self, now_ms: u64, dp: Option<u32>) {
        for s in self.list.iter_mut().filter(|s| s.seq != s.shown && dp == Some(s.dpid)) {
            let mut m = [0u8; sysabi::SURF_MSG_LEN];
            m[0] = sysabi::SURF_MSG;
            m[1..5].copy_from_slice(&s.id.to_le_bytes());
            m[5] = sysabi::SURF_EV_PRESENTED;
            m[6..10].copy_from_slice(&s.seq.to_le_bytes());
            m[10..14].copy_from_slice(&(now_ms as u32).to_le_bytes());
            // A full mailbox only loses a notice; the next frame reports the latest seq again.
            if proc::kernel_send(s.pid, &m) { s.shown = s.seq; bump(&PRESENTED); }
        }
    }

    /// Input and one-time read grants must never carry over a lock or user transition.
    pub fn clear_sensitive(&mut self) {
        x86_64::instructions::interrupts::without_interrupts(|| GRANTS.lock().clear());
        for s in &mut self.list { s.pending.clear(); }
        for (_, q) in &mut self.late { q.retain(|m| m[5] == sysabi::SURF_EV_CLOSED); }
    }

    /// Revoke grants immediately when the foreground desktop identity or lock state changes.
    pub fn sync_screen(&mut self, desk: &Screen) {
        let dp = desk.desktop_pid();
        if self.active != dp || desk.locked() {
            self.clear_sensitive();
            self.active = dp;
        }
    }

    /// Each pass: hands input to the foreground programs and reaps dead surfaces. A desktop kept
    /// for fast user switching is still live, so its windows remain registered but receive no input.
    pub fn tend(&mut self, desk: &mut Screen, parked: &[u32], p: &mut dyn Provider) -> bool {
        let mut redraw = false;
        self.sync_screen(desk);
        let dp = desk.desktop_pid();
        let locked = desk.locked();
        for (id, kind, a, b) in desk.take_surface_events() {
            let Ok(kind) = u8::try_from(kind) else { continue };
            // While the screen is locked a program hears only that its window closed, takes another size or lost the keyboard.
            let quiet = kind == sysabi::SURF_EV_CLOSED || kind == sysabi::SURF_EV_SIZE || (kind == sysabi::SURF_EV_FOCUS && a == 0);
            if !sysabi::surf_ev_of_desktop(kind) || (locked && !quiet) { continue; }
            let Some(k) = self.list.iter().position(|s| s.id == id && dp == Some(s.dpid)) else { continue };
            let mut m = [0u8; sysabi::SURF_MSG_LEN];
            m[0] = sysabi::SURF_MSG;
            m[1..5].copy_from_slice(&id.to_le_bytes());
            m[5] = kind;
            m[6..10].copy_from_slice(&a.to_le_bytes());
            m[10..14].copy_from_slice(&b.to_le_bytes());
            let s = &mut self.list[k];
            if s.pending.len() >= PENDING_MAX {
                // A program that reads none of its input: the oldest goes.
                s.pending.pop_front();
                bump(&REFUSED);
            }
            s.pending.push_back(m);
            Self::flush(s);
            if kind == sysabi::SURF_EV_CLOSED {
                let mut gone = self.drop_at(k);
                if !gone.pending.is_empty() {
                    if self.late.len() >= LATE_MAX { self.late.remove(0); bump(&REFUSED); }
                    self.late.push((gone.pid, core::mem::take(&mut gone.pending)));
                }
            }
        }
        for s in self.list.iter_mut().filter(|s| dp == Some(s.dpid) && !s.pending.is_empty()) { Self::flush(s); }
        self.late.retain_mut(|(pid, q)| {
            while let Some(m) = q.front() { if !proc::kernel_send(*pid, m) { break; } q.pop_front(); }
            !q.is_empty() && proc::alive(*pid)
        });
        if self.list.is_empty() { return false; }
        let mut i = 0;
        while i < self.list.len() {
            let (id, pid, dpid) = (self.list[i].id, self.list[i].pid, self.list[i].dpid);
            if dp != Some(dpid) {
                // A parked desktop remains alive and its window will be usable again on resume.
                // If its app dies, clean the window when the desktop returns (no background RPC).
                if parked.contains(&dpid) && proc::alive(dpid) { i += 1; continue; }
                // desktopd was replaced or the parked session ended: the window is gone with it.
                proc::kernel_send(pid, &[sysabi::SURF_MSG, id as u8, (id >> 8) as u8, (id >> 16) as u8, (id >> 24) as u8, sysabi::SURF_EV_CLOSED, 0, 0, 0, 0, 0, 0, 0, 0]);
                self.drop_at(i);
            } else if !proc::alive(pid) {
                let s = self.drop_at(i);
                if let Some(why) = proc::crash_reason(pid) {
                    bump(&CRASHES);
                    crate::serial::write_line(&format!("[warn] surface: {} (pid {}) stopped with its window open: {}", s.prog, pid, why));
                    desk.app_crashed(id, &s.prog, &why, p);
                }
                desk.surface_gone(id, p);
                redraw = true;
            } else { i += 1; }
        }
        redraw
    }

}

/// For `display`: surfaces now, and since start.
pub fn status() -> String {
    let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
    format!("app surfaces: {} open, {} created, {} commit(s), {} resize(s), {} presented notice(s), {} refused\napp services: {} notification(s), {} clipboard use(s), {} appearance ask(s), {} play(s), {} drop(s) taken, {} drop read(s), {} crash notice(s), {} description(s) for the reader, {} title(s) and size limit(s), {} print sheet(s)",
        g(&OPEN), g(&CREATED), g(&COMMITS), g(&RESIZES), g(&PRESENTED), g(&REFUSED), g(&NOTES), g(&CLIPS), g(&LOOKS), g(&PLAYS), g(&DROPS), g(&GRANTS_USED), g(&CRASHES), g(&ACCESS), g(&TOLD), g(&SHEETS))
}
