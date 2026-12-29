//! The Player's kernel side: the file and the screen.
//!
//! Files are parsed and decoded outside the kernel, in `mediad` (see `abi/mediaipc.rs` and
//! `userland/src/bin/mediad.rs`): one process per opened file, under the media account, with a system-call
//! filter that leaves it the console, memory and messages. On every pass of the desktop loop the kernel copies in the
//! parts of the file that it asks for and takes the newest picture. The sound does not come this way (`soundport`). A file that
//! breaks a decoder ends `mediad`, not the kernel: the Player shows an error.
use crate::proc;
use crate::proc::sysabi;
use alloc::format;
use alloc::string::String;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::mem::offset_of;
use core::sync::atomic::Ordering;

#[path = "../../abi/mediaipc.rs"]
pub mod ipc;
use ipc::Ctl;

pub const BARS: usize = ipc::BARS;
/// The media account: owns no files, and its processes count against the user memory budget like any other.
pub const MEDIA_UID: u32 = 902;
/// Pages `mediad` may map: its heap, what it keeps of the file, the sound ring, and a picture as large as the screen.
const MAP_LIMIT_PAGES: u64 = 32768;
const OPEN_WAIT_MS: u64 = 5_000;
const PARSE_WAIT_MS: u64 = 60_000;
/// How long it may take to pause before the machine sleeps.
const REST_WAIT_MS: u64 = 300;

/// A desktop pass this soon after the one before is calm: the next picture can be taken in time.
const CALM_MS: u64 = 150;
/// The longest the sound waits for a calm pass after the file turned out readable.
const START_HOLD_MS: u64 = 1500;

/// What the event loop hands to the desktop after one step.
/// `frame`: the newest picture, still in `mediad`'s slot: (address there, width, height). It is copied straight
/// to where it is shown (see `udesk::Screen::media_tick`), then handed back with [`Playback::release`].
pub struct Step { pub frame: Option<(u64, usize, usize)>, pub pos_ms: u64, pub levels: Option<[f32; BARS]> }

pub struct Playback {
    pub path: String,
    dec: Decoder,
    pub playing: bool,
    pub ended: bool,
    pub log: Vec<String>,
    pub error: Option<String>,
    pub audio_failed: bool,
    video: String,
    audio: String,
    dur_ms: u64,
    flags: u32,
    presented: u64,
    /// `presented` when a picture was last shown here, for the log.
    shown: u64,
    dropped: u64,
    pos_ms: u64,
    frame_seen: u32,
    log_seen: u32,
    levels_seen: u32,
    cmd_seq: u32,
    /// What the person did that was not yet handed to `mediad` (command, moment), and whether something is waiting for its answer.
    todo: VecDeque<(u32, u64)>,
    asked: bool,
    /// Where it is going: that is where it is, for the window and the next step from there, until `mediad` is there.
    aim: Option<u64>,
    /// When the last step ran and how many slow passes were logged (diagnostics: a long desktop pass delays pictures).
    last_step: u64,
    gap_notes: u32,
    gone: bool,
    /// While the file is brought and `mediad` reads it: since when (ms). The desktop loop does not wait for it.
    opening: Option<u64>,
    /// Set by the step in which the file turned out readable: the caller hands the details to the desktop.
    opened: bool,
    /// When the file turned out readable (ms; 0 before): the sound waits for a calm desktop pass after it.
    opened_at: u64,
    /// The sound may start.
    started: bool,
    /// Size of the file handed over, in bytes (for the log).
    pub size: u64,
    /// Something about the file could not be read, and was logged.
    noted: bool,
}

pub fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

/// Waits (letting interrupts and other CPUs run) until `done` or `ms` pass.
/// The kernel task serves `pid`'s memory requests meanwhile (the desktop loop that normally does is waiting here).
fn wait_until(pid: u32, ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let t0 = now_ms();
    loop {
        proc::serve_memory_only(pid);
        if done() { return true; }
        if now_ms().saturating_sub(t0) > ms { return false; }
        proc::doze();
    }
}

// SAFETY: `repr(C)`, only integers, floats and byte arrays.
unsafe impl proc::Plain for Ctl {}
fn read_ctl(pid: u32, at: u64) -> Option<Ctl> {
    let c: Ctl = proc::peek_plain(pid, at)?;
    (c.magic == ipc::MAGIC && c.version == ipc::VERSION).then_some(c)
}

/// A `mediad` that reads a file. It ends with this.
pub struct Decoder {
    pub pid: u32,
    ctl: u64,
    size: u64,
    /// Parts of the file it was given (or refused), which of the last ones were refused, and how far the next one is.
    got: u32,
    bad: u32,
    done: usize,
    /// It ended, or was ended: its number may be another process's now.
    over: bool,
}

impl Decoder {
    /// Starts one for a file of `size` bytes and gives it `msg`, which says what the file is for.
    pub fn start(size: u64, image: &[u8], msg: &[u8], prio: Option<u64>) -> Result<Decoder, String> {
        if size == 0 { return Err(String::from("the file is empty")); }
        let pid = proc::spawn_held("mediad", image, MEDIA_UID, "media").map_err(|e| format!("the decoder did not start: {}", e))?;
        proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
        proc::set_map_limit(pid, MAP_LIMIT_PAGES);
        if let Some(p) = prio { proc::set_prio(pid, p); }
        proc::mark_service(pid);
        proc::release(pid);
        let mut d = Decoder { pid, ctl: 0, size, got: 0, bad: 0, done: 0, over: false };
        if !proc::kernel_send(pid, msg) { return Err(String::from("the decoder did not take the file")); }
        // mediad names its control block once it has filled it in.
        let mut ctl = 0;
        wait_until(pid, OPEN_WAIT_MS, || {
            for l in proc::take_lines(pid) {
                if let Some(h) = l.strip_prefix("mediad: ctl 0x") { ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0); }
            }
            ctl != 0 || !proc::alive(pid)
        });
        d.ctl = ctl;
        d.look().ok_or_else(|| String::from("the decoder did not answer"))?;
        Ok(d)
    }
    /// The control block, while it runs.
    pub fn look(&self) -> Option<Ctl> { if self.ctl != 0 && !self.over && proc::alive(self.pid) { read_ctl(self.pid, self.ctl) } else { None } }
    /// Gives it the parts of the file it asks for: `read` brings what is at a place, no more than that many bytes and at least
    /// one. For one tick at most, so that the desktop goes on. Says how much there was, and the first thing that went wrong.
    pub fn serve(&mut self, mut read: impl FnMut(u64, usize) -> Result<Vec<u8>, String>) -> (usize, Option<String>) {
        let (t0, mut sum, mut wrong) = (now_ms(), 0, None);
        while let Some(c) = self.look().filter(|c| c.want_seq != self.got) {
            let slot = self.got as usize % ipc::WANTS;
            let w = c.wants[slot];
            let len = w.len as usize;
            // It asks for something the file does not have, or for more than was agreed: nothing is read for it.
            let fair = len > 0 && w.len <= ipc::PART_MAX && c.want_seq.wrapping_sub(self.got) <= ipc::WANTS as u32 && w.at.checked_add(len as u64).is_some_and(|end| end <= self.size);
            let r = if !fair { Err(String::from("the decoder asked for a part that is not there")) } else {
                read(w.at + self.done as u64, len - self.done).and_then(|part| {
                    let part = &part[..part.len().min(len - self.done)];
                    if part.is_empty() { return Err(String::from("the file is shorter than it was")); }
                    if !proc::poke_at(self.pid, w.addr, self.done as u64, part) { return Err(String::from("the decoder has no room for it")); }
                    Ok(part.len())
                })
            };
            let bad = r.is_err();
            match r { Ok(n) => { self.done += n; sum += n; } Err(e) => wrong = wrong.or(Some(e)) }
            if bad || self.done >= len {
                self.bad = self.bad & !(1 << slot) | (bad as u32) << slot;
                (self.got, self.done) = (self.got.wrapping_add(1), 0);
                self.put(offset_of!(Ctl, got_bad), &self.bad.to_le_bytes());
                self.put(offset_of!(Ctl, got_seq), &self.got.to_le_bytes());
                proc::kernel_send(self.pid, &[ipc::MSG_WAKE]);
            }
            if now_ms() != t0 { break; }
        }
        (sum, wrong)
    }
    fn put(&self, off: usize, bytes: &[u8]) -> bool { !self.over && proc::poke_at(self.pid, self.ctl, off as u64, bytes) }
    pub fn end(&mut self) {
        if !self.over && proc::alive(self.pid) { let _ = proc::end(self.pid, 0, true); }
        self.over = true;
    }
}
impl Drop for Decoder { fn drop(&mut self) { self.end(); } }

impl Playback {
    /// Starts `mediad` for a file of `size` bytes, whose parts the caller then brings with `supply` as long as this lives.
    /// `step` reports when it knows what is in it, or the error.
    pub fn open(path: &str, size: u64, image: &[u8]) -> Result<Playback, String> {
        // The path as mediad names the file in its log lines (the end of it, if it is too long for one message).
        let name = path.as_bytes();
        let name = &name[name.len().saturating_sub(sysabi::MSG_MAX - 9)..];
        let mut msg = Vec::with_capacity(sysabi::MSG_MAX);
        msg.push(ipc::MSG_OPEN);
        msg.extend_from_slice(&size.to_le_bytes());
        msg.extend_from_slice(name);
        // Pictures are due on time: ahead of ordinary programs, never real-time.
        let dec = Decoder::start(size, image, &msg, Some(sysabi::PRIO_HIGH))?;
        let mut pb = Playback { path: String::from(path), dec, playing: false, ended: false, log: Vec::new(), error: None,
            audio_failed: false, video: String::new(), audio: String::new(), dur_ms: 0, flags: 0, presented: 0, shown: 0, dropped: 0, pos_ms: 0,
            frame_seen: 0, log_seen: 0, levels_seen: 0, cmd_seq: 0, todo: VecDeque::new(), asked: false, aim: None, last_step: 0, gap_notes: 0, gone: false,
            opening: None, opened: false, opened_at: 0, started: false, size, noted: false };
        pb.opening = Some(now_ms());
        Ok(pb)
    }
    /// Brings the parts of the file that `mediad` wants now (see `Decoder::serve`).
    pub fn supply(&mut self, read: impl FnMut(u64, usize) -> Result<Vec<u8>, String>) {
        let (n, wrong) = self.dec.serve(read);
        if n > 0 && self.opening.is_some() { self.opening = Some(now_ms()); }
        if let Some(e) = wrong.filter(|_| !core::mem::replace(&mut self.noted, true)) { self.log.push(format!("player: {} cannot be read any further: {}", self.path, e)); }
    }
    /// The file could not be opened.
    fn fail(&mut self, why: String) {
        self.opening = None;
        self.log.push(format!("player: cannot open {}: {}", self.path, why));
        self.error = Some(why);
        self.end_decoder();
    }

    /// Whether `mediad` runs, and may want more of the file.
    pub fn reads(&self) -> bool { !self.gone }
    /// True once, after the step in which the file turned out readable.
    pub fn take_opened(&mut self) -> bool { core::mem::take(&mut self.opened) }

    /// While opening: None until `mediad` has read the file, then Ok, or the reason it could not.
    fn poll_open(&mut self) -> Option<Result<(), String>> {
        let since = self.opening?;
        if proc::alive(self.dec.pid) { proc::serve_memory_only(self.dec.pid); }
        let c = self.dec.look();
        let r = match c {
            None => Err(String::from("the decoder ended while reading the file")),
            Some(c) if c.state == ipc::STATE_OPENED => {
                self.video = String::from(ipc::text(&c.video_text));
                self.audio = String::from(ipc::text(&c.audio_text));
                self.dur_ms = c.dur_ms;
                self.flags = c.flags;
                Ok(())
            }
            Some(c) if c.state == ipc::STATE_FAILED => Err(String::from(ipc::text(&c.error))),
            Some(c) if !matches!(c.state, ipc::STATE_STARTING | ipc::STATE_READING) => Err(String::from("the decoder reported something impossible")),
            Some(_) if now_ms().saturating_sub(since) > PARSE_WAIT_MS => Err(String::from("the decoder took too long to read the file")),
            Some(_) => return None,
        };
        self.opening = None;
        Some(r)
    }

    pub fn pid(&self) -> u32 { self.dec.pid }
    pub fn duration_ms(&self) -> u64 { self.dur_ms }
    pub fn video_text(&self) -> String { self.video.clone() }
    pub fn audio_text(&self) -> String { self.audio.clone() }
    pub fn native_video(&self) -> bool { self.flags & ipc::FLAG_NATIVE_VIDEO != 0 }
    pub fn native_audio(&self) -> bool { self.flags & ipc::FLAG_NATIVE_AUDIO != 0 }

    fn put(&self, off: usize, bytes: &[u8]) -> bool { self.dec.put(off, bytes) }

    /// Play or pause (handed to mediad on the next step).
    pub fn toggle(&mut self) { if !self.gone && self.error.is_none() && self.todo.len() < 4 { self.todo.push_back((ipc::CMD_TOGGLE, 0)); } }
    /// Goes to a moment. Of several that `mediad` has not heard of the last one counts.
    pub fn seek(&mut self, to_ms: u64) {
        if self.gone || self.error.is_some() { return; }
        self.todo.retain(|c| c.0 != ipc::CMD_SEEK);
        self.todo.push_back((ipc::CMD_SEEK, to_ms));
        self.aim = Some(to_ms);
    }

    /// Stops for good (window closed). The decoder ends, and its stream of sound with it.
    pub fn stop(&mut self) {
        self.end_decoder();
        self.playing = false;
    }

    fn command(&mut self, cmd: u32, arg: u64) {
        self.cmd_seq = self.cmd_seq.wrapping_add(1);
        self.put(offset_of!(Ctl, cmd), &cmd.to_le_bytes());
        self.put(offset_of!(Ctl, cmd_arg), &arg.to_le_bytes());
        self.put(offset_of!(Ctl, cmd_seq), &self.cmd_seq.to_le_bytes());
        proc::kernel_send(self.dec.pid, &[ipc::MSG_WAKE]);
        self.asked = true;
    }
    /// Pauses, and waits a moment until it has: the machine is about to sleep. It is there after the wake, where it was.
    pub fn rest(&mut self) {
        if self.gone || self.opening.is_some() { return; }
        self.todo.clear();
        self.aim = None;
        // What it was asked before may have been to pause.
        for ask in [false, true] {
            if ask { if !self.dec.look().is_some_and(|c| c.playing != 0) { return; } self.command(ipc::CMD_TOGGLE, 0); }
            let (dec, seq) = (&self.dec, self.cmd_seq);
            wait_until(dec.pid, REST_WAIT_MS, || dec.look().is_none_or(|c| c.cmd_ack == seq));
        }
    }

    fn end_decoder(&mut self) {
        self.dec.end();
        self.gone = true;
    }

    /// One pass of the desktop loop: the newest picture, status, commands.
    pub fn step(&mut self, now_ms: u64) -> Step {
        let idle = Step { frame: None, pos_ms: self.pos_ms, levels: None };
        if self.gone { return idle; }
        if self.opening.is_some() {
            match self.poll_open() {
                None => return idle,
                Some(Ok(())) => { self.opened = true; self.opened_at = now_ms.max(1); self.last_step = 0; }
                Some(Err(e)) => { self.fail(e); return idle; }
            }
        }
        let gap = if self.last_step == 0 { u64::MAX } else { now_ms.saturating_sub(self.last_step) };
        if self.playing && self.last_step != 0 && now_ms - self.last_step > 80 && self.gap_notes < 6 {
            self.gap_notes += 1;
            self.log.push(format!("player: {} ms between two passes of the desktop loop", now_ms - self.last_step));
        }
        self.last_step = now_ms;
        let Some(c) = self.dec.look() else {
            self.log.push(format!("player: the decoder (pid {}) ended; playback of {} stopped", self.dec.pid, self.path));
            self.error = Some(String::from("the decoder stopped"));
            self.playing = false;
            self.end_decoder();
            return idle;
        };
        // It says itself how it is: anything else than a file that plays ends it here.
        if c.state != ipc::STATE_OPENED {
            let why = if c.state == ipc::STATE_FAILED { ipc::text(&c.error) } else { "the decoder reported something impossible" };
            self.log.push(format!("player: playback of {} stopped: {}", self.path, why));
            self.error = Some(String::from(why));
            self.playing = false;
            self.end_decoder();
            return idle;
        }
        // After the file turned out readable, the desktop draws the Player's details, its window and whatever else
        // changed (two to four slow frames under emulation). The sound, and with it the clock, starts in the first
        // calm pass after them (one that came within `CALM_MS` of the one before), so no picture falls due while
        // the desktop cannot take it; at most `START_HOLD_MS` after opening, however busy the desktop stays.
        let waited = now_ms.saturating_sub(self.opened_at);
        if !self.started && self.opened_at != 0 && (!self.opened && gap <= CALM_MS || waited >= START_HOLD_MS) {
            self.started = true;
            if waited > 2 * CALM_MS { self.log.push(format!("player: sound started {} ms after opening, once the desktop was calm", waited)); }
            self.put(offset_of!(Ctl, go), &1u32.to_le_bytes());
            proc::kernel_send(self.dec.pid, &[ipc::MSG_WAKE]);
        }
        // The newest picture.
        let mut frame = None;
        if c.frame_seq != self.frame_seen {
            let (w, h) = (c.frame_w, c.frame_h);
            let addr = c.slot_addr[(c.frame_seq % 2) as usize];
            if ipc::frame_pixels(w, h, ipc::PICTURE_MAX_SIDE)
                .is_some_and(|n| proc::user_span(addr, 0, n as u64 * 4).is_some()) {
                frame = Some((addr, w as usize, h as usize));
            }
            self.frame_seen = c.frame_seq;
            // Taken at once unless there is a picture to copy (then once it is copied: `release`).
            if frame.is_none() { self.release(); }
        }
        // Log lines.
        if c.log_seq.wrapping_sub(self.log_seen) > ipc::LOGS as u32 { self.log_seen = c.log_seq.wrapping_sub(ipc::LOGS as u32); }
        while self.log_seen != c.log_seq {
            self.log.push(ipc::text(&c.log[self.log_seen as usize % ipc::LOGS]).chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect());
            self.log_seen = self.log_seen.wrapping_add(1);
        }
        self.put(offset_of!(Ctl, log_taken), &self.log_seen.to_le_bytes());
        let levels = (c.levels_seq != self.levels_seen).then(|| { self.levels_seen = c.levels_seq; ipc::clean_levels(c.levels) });
        // Commands: one at a time, each answered before the next goes.
        if self.asked && c.cmd_ack == self.cmd_seq { self.asked = false; }
        if let Some((cmd, arg)) = if self.asked || c.cmd_ack != self.cmd_seq { None } else { self.todo.pop_front() } {
            self.command(cmd, arg);
        }
        self.playing = c.playing != 0;
        self.ended = c.ended != 0;
        self.presented = c.presented;
        self.dropped = c.dropped;
        self.audio_failed = c.audio_failed != 0;
        self.dur_ms = c.dur_ms;
        self.pos_ms = self.aim.unwrap_or(if c.dur_ms != 0 { c.pos_ms.min(c.dur_ms) } else { c.pos_ms });
        // (In the pass that sees the answer the place may still have been read before it.)
        if !self.asked && self.todo.iter().all(|t| t.0 != ipc::CMD_SEEK) { self.aim = None; }
        if c.has_error != 0 && self.error.is_none() { self.error = Some(String::from(ipc::text(&c.error))); }
        Step { frame, pos_ms: self.pos_ms, levels }
    }

    pub fn stats(&self) -> (u64, u64) { (self.presented, self.dropped) }
    /// The number of the picture this step brought, if the log is to have it: the first one seen of every 25. After a
    /// slow pass that is not picture 0, 25, ... itself, as the decoder does not wait.
    pub fn picture_note(&mut self) -> Option<u64> {
        let (was, now) = (core::mem::replace(&mut self.shown, self.presented.max(1)), self.presented.max(1));
        (was == 0 || now < was || (now - 1) / 25 != (was - 1) / 25).then_some(now - 1)
    }
    /// The picture of the last step has been copied: `mediad` may write its slot again.
    pub fn release(&mut self) { self.put(offset_of!(Ctl, frame_taken), &self.frame_seen.to_le_bytes()); }
}

impl Drop for Playback {
    fn drop(&mut self) { self.end_decoder(); }
}
