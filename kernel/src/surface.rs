//! App surfaces (`CALL_SURFACE`, ABI 1.15): windows of ordinary programs on the desktop.
//!
//! A program asks for a surface of `w` x `h` pixels; `desktopd` opens a window for it and keeps a pixel buffer
//! of that size. The program draws into a buffer of its own and commits it with the parts that changed: the
//! kernel checks the request, copies those rows straight from the program's memory into `desktopd`'s buffer
//! (`proc::transfer`: one copy, no kernel buffer) and tells `desktopd`, which damages only what changed. When
//! the call returns the buffer is released: the program may draw into it again. The program is blocked in
//! the call while its buffer is read, so the copy never sees a half-drawn picture.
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
use core::sync::atomic::{AtomicU64, Ordering};

struct Surf {
    id: u32,
    pid: u32,
    w: u32,
    h: u32,
    title: String,
    /// `desktopd` (its pid) and where the surface's pixels are in its memory.
    dpid: u32,
    addr: u64,
    commits: u64,
    bytes: u64,
}

#[derive(Default)]
pub struct Surfaces { list: Vec<Surf>, next: u32 }

/// Since start: surfaces made, commits taken, requests refused (shown by `display`), and how many are open.
static CREATED: AtomicU64 = AtomicU64::new(0);
static COMMITS: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static OPEN: AtomicU64 = AtomicU64::new(0);
fn bump(c: &AtomicU64) { c.fetch_add(1, Ordering::Relaxed); }

/// The answer of a file-style call: an empty header, then the line.
fn answer(req: &proc::CallReq, r: Result<String, (Errno, &str)>) {
    let body = match r {
        Ok(line) => format!("\0{}\n", line),
        Err((e, why)) => format!("\0\x03{} surface: {}\n", e as i32, why),
    };
    proc::answer_call(req, body.as_bytes());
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
        match op {
            sysabi::SURF_CREATE => {
                let (Some(w), Some(h)) = (u16_at(d, 2), u16_at(d, 4)) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                if w == 0 || h == 0 || w > sysabi::SURF_MAX_SIDE || h > sysabi::SURF_MAX_SIDE {
                    bump(&REFUSED);
                    answer(&req, Err((Errno::Inval, "a surface is 1 to 1024 pixels a side")));
                    return Redraw::None;
                }
                let raw = &d[6.min(d.len())..];
                if raw.len() > sysabi::SURF_TITLE_MAX { answer(&req, Err((Errno::Inval, "title too long"))); return Redraw::None; }
                let Ok(title) = core::str::from_utf8(raw) else { answer(&req, Err((Errno::Inval, "title is not UTF-8"))); return Redraw::None };
                if self.list.iter().filter(|s| s.pid == req.pid).count() >= sysabi::SURF_PER_PROCESS || self.list.len() >= sysabi::SURF_MAX {
                    bump(&REFUSED);
                    answer(&req, Err((Errno::NoMem, "too many surfaces")));
                    return Redraw::None;
                }
                let Some(dpid) = desk.desktop_pid() else { answer(&req, Err((Errno::NoSys, "the desktop runs in the kernel and takes no program windows"))); return Redraw::None };
                self.next = self.next.wrapping_add(1).max(1);
                let id = self.next;
                match desk.surface_new(id, w, h, title, p) {
                    Some(addr) if addr != 0 => {
                        self.list.push(Surf { id, pid: req.pid, w, h, title: String::from(title), dpid, addr, commits: 0, bytes: 0 });
                        bump(&CREATED);
                        OPEN.store(self.list.len() as u64, Ordering::Relaxed);
                        crate::serial::write_line(&format!("[ ok ] surface: {} for pid {} ({}x{} \"{}\")", id, req.pid, w, h, title));
                        answer(&req, Ok(format!("ok {}", id)));
                        Redraw::Full
                    }
                    _ => { bump(&REFUSED); answer(&req, Err((Errno::NoMem, "the desktop has no room for another window"))); Redraw::None }
                }
            }
            sysabi::SURF_COMMIT => {
                let (Some(id), Some(buf), Some(n)) = (u32_at(d, 2), u64_at(d, 6), d.get(14).map(|&n| n as usize)) else {
                    answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None
                };
                if n > sysabi::SURF_RECTS_MAX || d.len() < 15 + n * 8 { answer(&req, Err((Errno::Inval, "bad rectangle list"))); return Redraw::None; }
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else {
                    answer(&req, Err((Errno::NoEnt, "no such surface (its window was closed?)"))); return Redraw::None
                };
                if desk.desktop_pid() != Some(self.list[k].dpid) { self.drop_at(k); answer(&req, Err((Errno::NoEnt, "the desktop was restarted"))); return Redraw::None; }
                let (w, h, dpid, addr) = (self.list[k].w, self.list[k].h, self.list[k].dpid, self.list[k].addr);
                // Clipped to the surface; none (or nothing left) means all of it.
                let mut rects: Vec<(u32, u32, u32, u32)> = (0..n).filter_map(|i| {
                    let o = 15 + i * 8;
                    let (x0, y0, x1, y1) = (u16_at(d, o)?, u16_at(d, o + 2)?, u16_at(d, o + 4)?.min(w), u16_at(d, o + 6)?.min(h));
                    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
                }).collect();
                if rects.is_empty() { rects.push((0, 0, w, h)); }
                let mut bytes = 0u64;
                for &(x0, y0, x1, y1) in &rects {
                    for y in y0..y1 {
                        let off = (y as u64 * w as u64 + x0 as u64) * 4;
                        let len = ((x1 - x0) * 4) as usize;
                        if !proc::transfer(req.pid, buf.wrapping_add(off), dpid, addr + off, len) {
                            bump(&REFUSED);
                            answer(&req, Err((Errno::Fault, "the buffer is not readable (w * h 32-bit pixels)")));
                            return Redraw::None;
                        }
                        bytes += len as u64;
                    }
                }
                let s = &mut self.list[k];
                s.commits += 1;
                s.bytes += bytes;
                bump(&COMMITS);
                let r = desk.surface_commit(id, p);
                answer(&req, Ok(String::from("ok")));
                r
            }
            sysabi::SURF_DESTROY => {
                let Some(id) = u32_at(d, 2) else { answer(&req, Err((Errno::Inval, "short request"))); return Redraw::None };
                let Some(k) = self.list.iter().position(|s| s.id == id && s.pid == req.pid) else { answer(&req, Err((Errno::NoEnt, "no such surface"))); return Redraw::None };
                let s = self.drop_at(k);
                if desk.desktop_pid() == Some(s.dpid) { desk.surface_gone(id, p); }
                answer(&req, Ok(String::from("ok")));
                Redraw::Full
            }
            _ => { answer(&req, Err((Errno::Inval, "unknown surface operation"))); Redraw::None }
        }
    }

    fn drop_at(&mut self, k: usize) -> Surf {
        let s = self.list.remove(k);
        OPEN.store(self.list.len() as u64, Ordering::Relaxed);
        crate::serial::write_line(&format!("[ ok ] surface: {} of pid {} gone ({} commit(s), {} KiB copied)", s.id, s.pid, s.commits, s.bytes / 1024));
        s
    }

    /// Each pass: hands input to the programs, and drops surfaces whose window was closed, whose program ended,
    /// or whose `desktopd` was replaced. Returns whether the desktop must be drawn again.
    pub fn tend(&mut self, desk: &mut Screen, p: &mut dyn Provider) -> bool {
        let mut redraw = false;
        for (id, kind, a, b) in desk.take_surface_events() {
            let Some(k) = self.list.iter().position(|s| s.id == id) else { continue };
            let mut m = [0u8; sysabi::SURF_MSG_LEN];
            m[0] = sysabi::SURF_MSG;
            m[1..5].copy_from_slice(&id.to_le_bytes());
            m[5] = kind as u8;
            m[6..10].copy_from_slice(&a.to_le_bytes());
            m[10..14].copy_from_slice(&b.to_le_bytes());
            proc::kernel_send(self.list[k].pid, &m);
            if kind as u8 == sysabi::SURF_EV_CLOSED { self.drop_at(k); }
        }
        if self.list.is_empty() { return false; }
        let dp = desk.desktop_pid();
        let mut i = 0;
        while i < self.list.len() {
            let (id, pid, dpid) = (self.list[i].id, self.list[i].pid, self.list[i].dpid);
            if dp != Some(dpid) {
                // desktopd was replaced: the window is gone with it.
                proc::kernel_send(pid, &[sysabi::SURF_MSG, id as u8, (id >> 8) as u8, (id >> 16) as u8, (id >> 24) as u8, sysabi::SURF_EV_CLOSED, 0, 0, 0, 0, 0, 0, 0, 0]);
                self.drop_at(i);
            } else if !proc::alive(pid) {
                self.drop_at(i);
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
    format!("app surfaces: {} open, {} created, {} commit(s), {} refused", g(&OPEN), g(&CREATED), g(&COMMITS), g(&REFUSED))
}
