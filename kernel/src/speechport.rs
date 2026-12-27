//! The speech port: the kernel's side of the speech daemon (`speechd`, see `abi/speechipc.rs`).
//!
//! The screen reader's announcements (the desktop's `reader:` lines) are passed to `speechd`, which turns them
//! into sound; the main loop moves that sound to the HD Audio card while the Player is not using it. A new
//! announcement cuts the one before short, as a reader does when the focus moves on. initd starts `speechd`;
//! without it the reader still writes its captions and log lines.
use crate::proc::{self, sysabi};
use crate::serial;
use crate::usnd::Hda;
use alloc::format;
use alloc::string::String;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU32, Ordering};

#[path = "../../abi/speechipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const SPEECH_UID: u32 = 908;
/// The daemon's heap (8 MiB), its ring and control block, with room to spare.
const MAP_LIMIT_PAGES: u64 = 4096;
const START_WAIT_MS: u64 = 3_000;
/// Silent pages played after the last word, so the card never runs into old sound before it stops.
const TAIL_PAGES: usize = 2;
/// Pages the card holds at most (one page of its ring stays free).
const CARD_PAGES: usize = crate::usnd::CARD_PAGES;

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

/// The lock rule: `PORT` is a leaf (docs/KERNEL-INVARIANTS.md §1). `say` and `poll` copy what they need, let go,
/// call `proc` (which takes the scheduler lock), and store the result only if the same daemon is still there.
#[derive(Clone, Copy)]
struct Port {
    pid: u32,
    /// Counts takeovers: a result for an earlier `speechd` is dropped, even if the pid were the same.
    gen: u64,
    ctl: u64,
    ring: u64,
    /// Bytes taken from the ring.
    rd: u64,
    /// The last announcement sent, and whether its start was found in the ring yet.
    seq: u32,
    found: bool,
    /// The card is playing speech; silence has been queued after the end.
    playing: bool,
    tail: u64,
    /// Last position fed to the card; stop on underrun rather than replay old PCM.
    audio_end: u64,
    /// Announcements dropped while the Player held the card (logged once each time it starts holding it).
    held_noted: bool,
    /// Announcements passed on, pages played (for `services` and the tests).
    said: u64,
    pages: u64,
    first_noted: bool,
}

impl Port {
    const fn none(gen: u64) -> Port {
        Port { pid: 0, gen, ctl: 0, ring: 0, rd: 0, seq: 0, found: true, playing: false, tail: 0, audio_end: 0, held_noted: false, said: 0, pages: 0, first_noted: false }
    }
    fn same(&self, o: &Port) -> bool { self.pid == o.pid && self.gen == o.gen }
}

static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(Port::none(0));
// Serialize senders while keeping the port's leaf lock out of scheduler calls.
static SEND: crate::klock::Mutex<()> = crate::klock::outer(());
/// A `speechd` initd started that the main loop has not taken over yet (0: none).
static PENDING: AtomicU32 = AtomicU32::new(0);

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "speechd").map(|(_, i)| *i) }

fn prepare() -> Result<u32, String> {
    let image = image().ok_or_else(|| String::from("speechd is not installed"))?;
    let pid = proc::spawn_held("speechd", image, SPEECH_UID, "speech")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_port(pid);
    Ok(pid)
}

/// initd starts `speechd` (its `speechd` unit): created held, under its own account and sandbox; the main loop
/// hands it its start message on the next pass. A running `speechd` is the one a restarted initd gets.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = PORT.lock().pid;
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] speech: initd took over the running speechd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let pid = prepare()?;
    PENDING.store(pid, Ordering::Relaxed);
    Ok(pid)
}

pub fn pid() -> u32 { PORT.lock().pid }

/// Reads a u32 or u64 field of the control block.
fn get32(pid: u32, ctl: u64, off: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    proc::peek_at(pid, ctl, off as u64, &mut b).then(|| u32::from_le_bytes(b))
}
fn get64(pid: u32, ctl: u64, off: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    proc::peek_at(pid, ctl, off as u64, &mut b).then(|| u64::from_le_bytes(b))
}

/// Sends the start message and waits for the control block. Called without the `PORT` lock (the wait dozes).
fn handshake(pid: u32) -> Result<(u64, u64), String> {
    if !proc::kernel_send(pid, &[ipc::MSG_START]) { return Err(String::from("it did not take the start message")); }
    let t0 = now_ms();
    let mut ctl = 0;
    while ctl == 0 && proc::alive(pid) && now_ms().saturating_sub(t0) < START_WAIT_MS {
        proc::serve_memory_only(pid);
        for l in proc::take_lines(pid) {
            match l.strip_prefix("speechd: ctl 0x") { Some(h) => ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0), None => serial::write_line(&l) }
        }
        if ctl == 0 { proc::doze(); }
    }
    if ctl == 0 { return Err(String::from("it did not answer")); }
    let ok = get32(pid, ctl, offset_of!(ipc::Ctl, magic)) == Some(ipc::MAGIC) && get32(pid, ctl, offset_of!(ipc::Ctl, version)) == Some(ipc::VERSION);
    let ring = get64(pid, ctl, offset_of!(ipc::Ctl, ring_addr)).unwrap_or(0);
    if !ok || !ipc::layout_valid(ctl, ring) || proc::user_span(ctl, 0, core::mem::size_of::<ipc::Ctl>() as u64).is_none()
        || proc::user_span(ring, 0, ipc::RING_BYTES as u64).is_none() { return Err(String::from("its control block or buffer is not valid")); }
    if get64(pid, ctl, offset_of!(ipc::Ctl, ring_rd)) != Some(0) ||
        get64(pid, ctl, offset_of!(ipc::Ctl, ring_wr)) != Some(0) { return Err(String::from("its sound ring did not start empty")); }
    Ok((ctl, ring))
}

/// Something for the reader to say, and what of it may be logged. Dropped when `speechd` is not running (the caption
/// still shows it).
pub fn say(text: &str, logged: &str) {
    let _send = SEND.lock();
    let p = *PORT.lock();
    if p.pid == 0 { return; }
    let seq = p.seq.wrapping_add(1).max(1);
    let mut m = alloc::vec::Vec::with_capacity(5 + ipc::TEXT_MAX);
    m.push(ipc::MSG_SAY);
    m.extend_from_slice(&seq.to_le_bytes());
    // At most TEXT_MAX bytes, cut at a character boundary.
    let mut end = text.len().min(ipc::TEXT_MAX);
    while !text.is_char_boundary(end) { end -= 1; }
    m.extend_from_slice(&text.as_bytes()[..end]);
    if !proc::kernel_send(p.pid, &m) { return; }
    {
        let mut now = PORT.lock();
        if !now.same(&p) { return; }
        now.seq = seq;
        now.found = false;
        now.said += 1;
    }
    // Test images log what was passed on (the reader's lines are logged there too), for the voice check.
    if crate::TEST_SERIAL { serial::write_line(&format!("speech: say {}", if logged == text { &text[..end] } else { logged })); }
}

/// One pass of the main loop: takes over a `speechd` initd started, passes its log lines on, and moves its sound
/// to the card. `player` is true while the Player holds the card: speech waits (and what is queued is dropped).
pub fn poll(mut hda: Option<&mut Hda>, player: bool) {
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && PORT.lock().pid == 0 {
        PENDING.store(0, Ordering::Relaxed);
        match handshake(pending) {
            Ok((ctl, ring)) => {
                { let mut p = PORT.lock(); *p = Port { pid: pending, ctl, ring, ..Port::none(p.gen + 1) }; }
                serial::write_line(&format!("[ ok ] speech: speechd (pid {}, uid {}, console/memory/messages only) started by initd; the screen reader speaks", pending, SPEECH_UID));
            }
            Err(e) => {
                serial::write_line(&format!("[warn] speech: speechd did not start ({}); the screen reader shows captions only", e));
                if proc::alive(pending) { let _ = proc::end(pending, 0, true); }
            }
        }
    }
    let old = *PORT.lock();
    if old.pid == 0 { return; }
    let pid = old.pid;
    if !proc::alive(pid) {
        serial::write_line(&format!("[warn] speech: speechd (pid {}) ended; initd decides whether it starts again", pid));
        if old.playing { if let Some(h) = hda { h.stop(); } }
        let mut p = PORT.lock();
        if p.same(&old) { *p = Port::none(old.gen); }
        return;
    }
    for l in proc::take_lines(pid) { serial::write_line(&l); }
    let mut p = old;
    if !move_sound(&mut p, hda.as_deref_mut(), player) {
        if p.playing { if let Some(h) = hda { h.stop(); } }
        serial::write_line("[warn] speech: invalid sound transport; initd may restart speechd");
        if proc::alive(pid) { let _ = proc::end(pid, 0, true); }
        let mut now = PORT.lock();
        if now.same(&old) { *now = Port::none(old.gen); }
        return;
    }
    let mut now = PORT.lock();
    if !now.same(&old) { return; }
    // What `say` changed meanwhile stays: its announcement has not been looked for yet.
    if now.seq != old.seq { p.found = now.found; }
    p.seq = now.seq;
    p.said = now.said;
    *now = p;
}

/// Reads one stable announcement and PCM window. A changing sequence is
/// retried on the next pass; an invalid layout, cursor or failed copy is fatal.
fn snapshot(p: &Port) -> Result<Option<(u64, u32, u64, u32)>, ()> {
    let (pid, ctl) = (p.pid, p.ctl);
    if get32(pid, ctl, offset_of!(ipc::Ctl, magic)) != Some(ipc::MAGIC) ||
        get32(pid, ctl, offset_of!(ipc::Ctl, version)) != Some(ipc::VERSION) ||
        get64(pid, ctl, offset_of!(ipc::Ctl, ring_addr)) != Some(p.ring) ||
        get64(pid, ctl, offset_of!(ipc::Ctl, ring_rd)) != Some(p.rd) { return Err(()); }
    let gen = get32(pid, ctl, offset_of!(ipc::Ctl, say_gen)).ok_or(())?;
    if gen & 1 != 0 { return Ok(None); }
    core::sync::atomic::fence(Ordering::SeqCst);
    let seq = get32(pid, ctl, offset_of!(ipc::Ctl, say_seq)).ok_or(())?;
    let at = get64(pid, ctl, offset_of!(ipc::Ctl, say_at)).ok_or(())?;
    let wr = get64(pid, ctl, offset_of!(ipc::Ctl, ring_wr)).ok_or(())?;
    let idle = get32(pid, ctl, offset_of!(ipc::Ctl, idle)).ok_or(())?;
    core::sync::atomic::fence(Ordering::SeqCst);
    if get64(pid, ctl, offset_of!(ipc::Ctl, ring_wr)).ok_or(())? != wr ||
        get32(pid, ctl, offset_of!(ipc::Ctl, say_gen)).ok_or(())? != gen { return Ok(None); }
    if idle > 1 || at > wr || at % ipc::PAGE_BYTES != 0 || ipc::ring_window(p.rd, wr).is_none() { return Err(()); }
    Ok(Some((wr, seq, at, idle)))
}

fn stop(p: &mut Port, h: &mut Hda) {
    if p.playing { h.stop(); }
    p.playing = false;
    p.tail = 0;
    p.audio_end = 0;
}

/// Moves `speechd`'s new sound to the card, on a copy of the port (no lock held).
/// False means the daemon has broken its transport.
fn move_sound(p: &mut Port, hda: Option<&mut Hda>, player: bool) -> bool {
    let (pid, ctl) = (p.pid, p.ctl);
    let sample = match snapshot(p) { Ok(s) => s, Err(()) => return false };
    let Some(h) = hda else {
        let Some((wr, seq, _, _)) = sample else { return true };
        if seq == p.seq { p.found = true; }
        p.rd = wr;
        return proc::poke_at(pid, ctl, offset_of!(ipc::Ctl, ring_rd) as u64, &wr.to_le_bytes());
    };
    // Do not leave old speech looping while a new announcement is synthesized
    // or a control snapshot is temporarily unstable.
    if p.playing && (player || !p.found) { stop(p, h); }
    let Some((wr, seq, at, idle)) = sample else {
        if p.playing && h.past(p.audio_end) { stop(p, h); }
        return true;
    };
    // The Player holds the card: speech waits, and what was queued is dropped.
    if player {
        if wr != p.rd || !p.found {
            if !p.held_noted { serial::write_line("speech: held while the Player plays"); p.held_noted = true; }
            if proc::kernel_send(pid, &[ipc::MSG_STOP]) { p.found = true; }
            p.rd = wr;
            let rd = p.rd;
            if !proc::poke_at(pid, ctl, offset_of!(ipc::Ctl, ring_rd) as u64, &rd.to_le_bytes()) { return false; }
        }
        // Speech on the card when the Player opened: stopped (and rewound) before the Player's sound goes in.
        stop(p, h);
        return true;
    }
    p.held_noted = false;
    // A new announcement: drop what is left of the old one, on the card too.
    if !p.found && seq == p.seq {
        p.found = true;
        p.rd = p.rd.max(at);
        if !proc::poke_at(pid, ctl, offset_of!(ipc::Ctl, ring_rd) as u64, &p.rd.to_le_bytes()) { return false; }
        stop(p, h);
    }
    if !p.found || seq != p.seq { stop(p, h); return true; }
    let queued = h.queued_pages();
    let room = CARD_PAGES.saturating_sub(queued);
    let pages = (((wr - p.rd) / 4096) as usize).min(room);
    let mut moved = 0usize;
    if pages > 0 {
        let mut data = alloc::vec::Vec::new();
        if data.try_reserve_exact(pages * 4096).is_err() {
            if p.playing && h.past(p.audio_end) { stop(p, h); }
            return true;
        }
        data.resize(pages * 4096, 0);
        let mut got = 0usize;
        while got < data.len() {
            let off = (p.rd + got as u64) % ipc::RING_BYTES;
            let n = (data.len() - got).min((ipc::RING_BYTES - off) as usize);
            if !proc::peek_at(pid, p.ring, off, &mut data[got..got + n]) { return false; }
            got += n;
        }
        let got = got / 4096 * 4096;
        let mut off = 0usize;
        h.feed_pages(got / 4096, &mut |buf: &mut [i16]| {
            let n = (buf.len() * 2).min(got - off);
            for (j, v) in buf[..n / 2].iter_mut().enumerate() { *v = i16::from_le_bytes([data[off + 2 * j], data[off + 2 * j + 1]]); }
            off += n;
            n / 2
        });
        moved = off / 4096;
        p.rd += off as u64;
        p.pages += moved as u64;
        p.tail = 0;
        p.audio_end = h.end();
    }
    if moved > 0 && !h.running() {
        h.start();
        p.playing = h.running();
        if p.playing && !p.first_noted { p.first_noted = true; serial::write_line(&format!("[ ok ] speech: speaking on the HD Audio card ({} pages queued)", h.queued_pages())); }
    }
    // Everything said and handed over: a little silence, then the card stops (and rewinds) once it played it.
    if p.playing && idle == 1 && p.rd == wr {
        if p.tail == 0 {
            h.feed_pages(TAIL_PAGES, &mut |_buf: &mut [i16]| 0);
            p.tail = h.end();
            p.audio_end = p.tail;
        } else if h.past(p.tail) {
            stop(p, h);
            if crate::TEST_SERIAL { serial::write_line(&format!("speech: done, {} announcement(s) and {} pages of sound so far", p.said, p.pages)); }
        }
    }
    if p.playing && idle == 0 && moved == 0 && h.past(p.audio_end) { stop(p, h); }
    let rd = p.rd;
    if !proc::poke_at(pid, ctl, offset_of!(ipc::Ctl, ring_rd) as u64, &rd.to_le_bytes()) { return false; }
    if moved > 0 { let _ = proc::kernel_send(pid, &[ipc::MSG_WAKE]); }
    true
}
