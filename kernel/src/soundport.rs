//! The sound port: the kernel's side of the sound daemon (`soundd`, see `abi/soundipc.rs`).
//!
//! `soundd` mixes what programs play into the ring the sound card plays from. The kernel does not touch the sound: it makes
//! the streams (shared-memory objects of the program that plays, which `soundd` may map as well), lends `soundd` the sound
//! driver's ring, and starts and stops the card when `soundd` asks for it, waking the controller first if it is suspended.
//!
//! `soundd` reads what there is ([`state`]) instead of being told of each change, so that nothing can be lost: whatever
//! changes, it is only woken. A `soundd` that starts anew finds the streams and goes on with them.
use crate::proc::{self, sysabi, sysabi::Errno};
use crate::usnd::Hda;
use crate::{runtime_pm, serial, shm};
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU32, Ordering};

#[path = "../../abi/soundipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const SOUND_UID: u32 = 912;
/// Every stream and the card's ring, with room to spare.
const MAP_LIMIT_PAGES: u64 = ipc::PAGES * (ipc::STREAMS as u64 + 1) + 64;
/// The first places are kept for the screen reader and the Player; the others are for programs, so many for each at most.
const SPEECH_AT: usize = 0;
const PLAYER_AT: usize = 1;
const FREE_FROM: usize = 2;
const EACH: usize = 2;

/// A stream: its object (0: none), whose it is, and what it is.
#[derive(Clone, Copy)]
struct Slot { id: u32, pid: u32, uid: u32, kind: u32, over: bool }
const NONE: Slot = Slot { id: 0, pid: 0, uid: 0, kind: 0, over: false };

/// What `soundd` wants the card to do, for the main loop.
#[derive(Clone, Copy)]
struct Wish { run: bool, begun: u32, played: u64, nr: u32 }

/// The lock rule: `PORT` is a leaf (docs/KERNEL-INVARIANTS.md §1): nothing is called while it is held. System calls take it
/// too, under the scheduler lock, so it is only taken with interrupts off ([`with`]).
struct Port {
    pid: u32,
    slots: [Slot; ipc::STREAMS],
    /// The card's part of the state, and the driver whose ring is lent.
    card: u32,
    of: u32,
    begun: u32,
    running: bool,
    at: u32,
    asked: u32,
    done: u32,
    wish: Option<Wish>,
    /// Streams there were.
    made: u64,
    /// Who is at the screen. What other people's programs play is not heard.
    person: u32,
}
static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(Port { pid: 0, slots: [NONE; ipc::STREAMS], card: 0, of: 0, begun: 0, running: false, at: 0, asked: 0, done: 0, wish: None, made: 0, person: 0 });
fn with<R>(f: impl FnOnce(&mut Port) -> R) -> R { x86_64::instructions::interrupts::without_interrupts(|| f(&mut PORT.lock())) }
/// A `soundd` initd started that the main loop has not let go yet (0: none).
static PENDING: AtomicU32 = AtomicU32::new(0);

pub fn pid() -> u32 { with(|p| p.pid) }

/// initd starts `soundd` (its `soundd` unit): created held, under its own account and sandbox. A running one is the one a
/// restarted initd gets.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = pid();
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] sound: initd took over the running soundd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let image = crate::PROGRAMS.iter().find(|(n, _)| *n == "soundd").map(|(_, i)| *i).ok_or_else(|| String::from("soundd is not installed"))?;
    let pid = proc::spawn_held("soundd", image, SOUND_UID, "sound")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    // Sound that is late is heard: ahead of ordinary programs, never real-time. It has little to do.
    proc::set_prio(pid, sysabi::PRIO_HIGH);
    proc::mark_port(pid);
    PENDING.store(pid, Ordering::Relaxed);
    Ok(pid)
}

/// `sound(SOUND_OPEN)` for the process `pid`: the stream's object, and the `soundd` to wake. The kernel task does this, with
/// the scheduler lock held. `gone`: whether a process has ended.
pub fn open(pid: u32, uid: u32, kind: u32, gone: impl Fn(u32) -> bool) -> Result<(u32, u32), Errno> {
    let speech = uid == crate::speechport::SPEECH_UID;
    if !matches!(kind, ipc::PLAIN | ipc::SPEECH) { return Err(Errno::Inval); }
    if speech != (kind == ipc::SPEECH) { return Err(Errno::Perm); }
    // Only the kernel task takes places and gives them up. One whose program has ended is free, though the stream is still there.
    let slots = with(|p| p.slots);
    let free = |i: &usize| { let s = &slots[*i]; s.id == 0 || s.over || gone(s.pid) };
    let at = if speech { Some(SPEECH_AT).filter(free) } else if uid == crate::player::MEDIA_UID { Some(PLAYER_AT).filter(free) } else {
        if (0..ipc::STREAMS).filter(|i| slots[*i].pid == pid && !free(i)).count() >= EACH { return Err(Errno::Again); }
        (FREE_FROM..ipc::STREAMS).find(free)
    }.ok_or(Errno::Again)?;
    let id = shm::stream(uid, ipc::PAGES, SOUND_UID)?;
    let soundd = with(|p| {
        p.made += 1;
        p.slots[at] = Slot { id, pid, uid, kind, over: false };
        p.pid
    });
    if slots[at].id != 0 { shm::detach(slots[at].id); }
    Ok((id, soundd))
}

/// `sound(SOUND_CLOSE)`: the main loop lets go of it.
pub fn close(pid: u32, id: u32) -> Result<(), Errno> {
    with(|p| p.slots.iter_mut().find(|s| s.id == id && id != 0 && s.pid == pid && !s.over).map(|s| s.over = true).ok_or(Errno::NoEnt))
}

/// `sound(SOUND_KICK)`: the `soundd` to wake.
pub fn kick(pid: u32, id: u32) -> Result<u32, Errno> {
    with(|p| match p.slots.iter().any(|s| s.id == id && id != 0 && s.pid == pid && !s.over) {
        false => Err(Errno::NoEnt),
        true if p.pid == 0 => Err(Errno::Srch),
        true => Ok(p.pid),
    })
}

/// `sound(SOUND_STATE)`, for `soundd` only.
pub fn state(pid: u32) -> Result<[u32; ipc::STATE_WORDS], Errno> {
    with(|p| {
        if pid != p.pid { return Err(Errno::Perm); }
        let mut st = ipc::State { card: p.card, begun: p.begun, running: p.running as u32, at: p.at, done: p.done, ..ipc::State::default() };
        for (to, s) in st.streams.iter_mut().zip(&p.slots).filter(|(_, s)| !s.over) {
            let away = s.uid != p.person && !proc::system_account(s.uid);
            *to = ipc::Stream { id: s.id, kind: s.kind | if away { ipc::HELD } else { 0 } };
        }
        Ok(st.words())
    })
}

/// `sound(SOUND_CARD)`, for `soundd` only: the number of the request, which the main loop carries out.
pub fn card(pid: u32, run: bool, begun: u32, played: u64) -> Result<u32, Errno> {
    with(|p| {
        if pid != p.pid { return Err(Errno::Perm); }
        p.asked = p.asked.wrapping_add(1);
        p.wish = Some(Wish { run, begun, played, nr: p.asked });
        Ok(p.asked)
    })
}

/// For `services`: how many streams there are, and whether the card plays.
pub fn summary() -> String {
    let (n, made, card, running) = with(|p| (p.slots.iter().filter(|s| s.id != 0 && !s.over).count(), p.made, p.card, p.running));
    format!("{} of {} stream(s) open, {} so far; {}", n, ipc::STREAMS, made, if card == 0 { "no sound card" } else if running { "the sound card plays" } else { "the sound card stands still" })
}

/// One pass of the main loop: takes over a `soundd` initd started, lets go of streams that ended, lends the card's ring anew
/// when its driver is another one, and starts or stops the card. `person`: who is at the screen.
pub fn poll(mut hda: Option<&mut Hda>, person: u32) {
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && pid() == 0 {
        PENDING.store(0, Ordering::Relaxed);
        if let Some(h) = hda.as_deref_mut() { if h.running() { h.stop(); } }
        with(|p| p.pid = pending);
        serial::write_line(&format!("[ ok ] sound: soundd (pid {}, uid {}, console/memory/messages only) started by initd; it mixes what programs play", pending, SOUND_UID));
    }
    let daemon = pid();
    if daemon != 0 {
        for l in proc::take_lines(daemon) { serial::write_line(&l); }
        if !proc::alive(daemon) {
            serial::write_line(&format!("[warn] sound: soundd (pid {}) ended; initd decides whether it starts again", daemon));
            // What is in the ring would be played round and round.
            if let Some(h) = hda.as_deref_mut() { if h.running() { h.stop(); } }
            with(|p| (p.pid, p.wish) = (0, None));
        }
    }
    // (One that was just taken over may be waiting for that.)
    let mut news = (pending != 0) | (with(|p| core::mem::replace(&mut p.person, person)) != person);
    // Streams that were closed, or whose program is gone.
    let slots = with(|p| p.slots);
    for (i, s) in slots.iter().enumerate().filter(|(_, s)| s.id != 0) {
        if !s.over && proc::alive(s.pid) { continue; }
        with(|p| p.slots[i] = NONE);
        shm::detach(s.id);
        news = true;
    }
    let Some(h) = hda else { return };
    news |= tend(h);
    if let Some(w) = with(|p| p.wish.take()) {
        // One about the time before the card began anew means nothing now.
        if w.begun == h.begun() {
            if w.run && !h.running() {
                if let Some(l) = runtime_pm::hda_wake(h) { serial::write_line(&l); }
                h.start();
            } else if !w.run && h.running() {
                if crate::TEST_SERIAL { serial::write_line(&format!("sound: stop after {} frames", w.played)); }
                h.stop();
            }
        }
        tend(h);
        with(|p| p.done = w.nr);
        news = true;
    }
    if news && daemon != 0 { proc::nudge(daemon); }
}

/// Brings the card's part of the state up to date. True: something is not as it was.
fn tend(h: &mut Hda) -> bool {
    h.look();
    let (card, of) = with(|p| (p.card, p.of));
    // The ring is the driver's: another driver has another one.
    let now = if h.ready() { h.driver() } else { 0 };
    let lent = if now == of { card } else {
        let id = h.block().and_then(|block| shm::lend(block, LENT_AT, ipc::CARD_PAGES as usize, SOUND_UID)).unwrap_or(0);
        if card != 0 { shm::detach(card); }
        id
    };
    let is = (lent, h.begun(), h.running(), h.position_at());
    with(|p| {
        let was = (p.card, p.begun, p.running, p.at);
        ((p.card, p.begun, p.running, p.at), p.of) = (is, now);
        was != is
    })
}

/// Where in the driver's block the lent pages begin.
const LENT_AT: usize = {
    use sysabi::snd::{POSITION_AT, RING_AT, RING_BYTES};
    assert!(RING_AT == POSITION_AT + ipc::RING_AT && RING_BYTES == ipc::CARD_FRAMES as usize * 4);
    POSITION_AT
};
