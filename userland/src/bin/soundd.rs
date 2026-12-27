//! The sound daemon: what the sound card plays.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory and messages. It mixes the streams
//! of sound that programs play into the ring the card plays from (the `mixer` crate), both of which are memory it shares: no
//! sound goes through the kernel. The protocol is in `abi/soundipc.rs`.
//!
//! Nothing of what the streams' owners write is trusted: numbers that cannot be are nothing to play.
#![no_std]
#![no_main]
use aurora_userland::soundipc::{self as ipc, Head};
use aurora_userland::sysabi as s;
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, null_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use mixer::{Asked, Mixer, RATE, SLOTS};
entry!(main);

/// How often it looks while the card plays. The ring always holds all that there is, so this is for the streams' clocks.
const PLAYS_MS: u64 = 20;
/// Without anything to do. (The kernel wakes it for every change.)
const IDLE_MS: u64 = 60_000;
/// The card goes on this long after the last sound: the next one often comes at once.
const LINGER: u64 = RATE;
/// How far ahead of what it says the card may have read. (Real ones some hundred bytes, QEMU's 8 KiB at a time.)
const GUARD: u64 = RATE / 20;
/// A card that did not start is asked again after this long.
const AGAIN_MS: u64 = 1000;

/// How long the kernel may take to answer after the start.
const START_MS: u64 = 10_000;

const _: () = assert!(SLOTS == ipc::STREAMS && ipc::FRAMES >= ipc::CARD_FRAMES);

type Frame = [i16; 2];

/// Shared memory of `soundd`'s: a first page, then a ring of frames.
struct Shared { id: u32, at: *mut u8, pages: usize }
impl Shared {
    const NONE: Shared = Shared { id: 0, at: null_mut(), pages: 0 };
    fn map(id: u32, pages: u64) -> Shared {
        if id == 0 { return Shared::NONE; }
        match mmap_shm(id, pages as usize, true, false) { Ok(at) => Shared { id, at, pages: pages as usize }, Err(_) => Shared::NONE }
    }
    fn frames(&self) -> *mut Frame { unsafe { self.at.add(ipc::RING_AT) as *mut Frame } }
}
impl Drop for Shared { fn drop(&mut self) { if !self.at.is_null() { let _ = munmap(self.at, self.pages * 4096); } } }

struct Source { mem: Shared, held: bool, asked: Asked, told: ([u64; 3], u32, u32, u32) }
impl Source {
    const NONE: Source = Source { mem: Shared::NONE, held: false, asked: Asked { play: false, written: 0, skips: 0, from: 0 }, told: ([0; 3], 0, 0, 0) };
    fn head(&self) -> *mut Head { self.mem.at as *mut Head }
    /// What its owner asks for. While that is being changed, what it was.
    fn ask(&mut self) {
        if self.mem.id == 0 { return; }
        let h = self.head();
        unsafe {
            let turn = rv(addr_of!((*h).turn));
            fence(Ordering::SeqCst);
            let a = Asked { play: rv(addr_of!((*h).play)) != 0, written: rv(addr_of!((*h).written)), skips: rv(addr_of!((*h).skips)), from: rv(addr_of!((*h).from)) };
            fence(Ordering::SeqCst);
            if turn & 1 == 0 && turn == rv(addr_of!((*h).turn)) { self.asked = a; }
        }
        // Its ring holds so much and no more; and what comes before a place it went to is gone.
        if self.asked.from > self.asked.written { self.asked.written = self.asked.from; }
    }
    /// Tells it how much was heard, and when.
    fn tell(&mut self, heard: u64, at: u64, gaps: u32, here: u32) {
        if self.mem.id == 0 { return; }
        let now = ([heard, at, heard ^ at], self.asked.skips, gaps, here);
        if now == self.told { return; }
        let h = self.head();
        unsafe {
            wv(addr_of_mut!((*h).clock), now.0);
            wv(addr_of_mut!((*h).gaps), gaps);
            fence(Ordering::SeqCst);
            wv(addr_of_mut!((*h).seen), now.1);
            wv(addr_of_mut!((*h).here), here);
        }
        self.told = now;
    }
}

fn main() -> i32 {
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let born = uptime_ms();
    let mut m = Mixer::new(ipc::CARD_FRAMES, GUARD);
    let mut src = [const { Source::NONE }; SLOTS];
    let mut card = Shared::NONE;
    let mut begun = None;
    // When the card's place was read last, and where it was when there was sound last.
    let (mut seen_ms, mut busy) = (uptime_ms(), 0u64);
    // The last request about the card, until it is answered, and when the next one may be made.
    let (mut asked, mut again_ms) = (None, 0u64);
    loop {
        let st = match sound::state() {
            Ok(st) => st,
            // At first the kernel may not have noticed yet that this one runs.
            Err(_) if uptime_ms() < born + START_MS => { sleep(100); continue }
            Err(_) => { Line::new().s("soundd: the kernel does not say what there is to play").say(); return 1 }
        };
        if let Some((nr, run)) = asked {
            if nr == st.done { asked = None; if run && st.running == 0 { again_ms = uptime_ms() + AGAIN_MS; } }
        }
        if st.card != card.id {
            // (The old one is let go before the new one is taken: there is no room for both.)
            card = Shared::NONE;
            card = Shared::map(st.card, ipc::CARD_PAGES);
            begun = None;
        }
        if begun != Some(st.begun) {
            begun = Some(st.begun);
            m.begin_again();
            (busy, asked) = (0, None);
            // Whatever was written meanwhile.
            if card.id != 0 { unsafe { core::ptr::write_bytes(card.frames(), 0, ipc::CARD_FRAMES as usize) }; }
        }
        for (k, (s, now)) in src.iter_mut().zip(&st.streams).enumerate() {
            s.held = now.kind & ipc::HELD != 0;
            if now.id == s.mem.id { continue; }
            if s.mem.id != 0 { m.close(k); }
            *s = Source::NONE;
            (s.mem, s.held) = (Shared::map(now.id, ipc::PAGES), now.kind & ipc::HELD != 0);
            if s.mem.id == 0 { continue; }
            s.ask();
            // One that an earlier `soundd` played goes on where it was.
            let [heard, at, both] = unsafe { rv(addr_of!((*s.head()).clock)) };
            let heard = if heard ^ at == both && heard >= s.asked.from && heard <= s.asked.written { heard } else { s.asked.from };
            m.open(k, now.kind & !ipc::HELD == ipc::SPEECH, s.asked.skips, heard);
        }
        for s in src.iter_mut() { s.ask(); }
        if card.id == 0 {
            for (k, s) in src.iter_mut().enumerate() { s.tell(m.played(k), 0, 0, ipc::HERE_NONE); }
            sleep(IDLE_MS);
            continue;
        }

        let now = uptime_ms();
        let running = st.running != 0;
        let mut out = m.at();
        if running {
            let at = unsafe { rv(card.at.add(st.at as usize % ipc::RING_AT & !3) as *const u32) } as u64 / 4;
            out = m.place(at, now.saturating_sub(seen_ms) * (RATE / 1000));
        }
        seen_ms = now;
        // One that was asked to start may do so at any moment.
        let asks: [Asked; SLOTS] = core::array::from_fn(|k| Asked { play: src[k].asked.play && !src[k].held, ..src[k].asked });
        let w = m.turn(out, running || asked.is_some(), &asks);
        let ring = card.frames();
        let put = |at: u64, f: Frame| unsafe { wv(ring.add((at % ipc::CARD_FRAMES) as usize), f) };
        let mut part = [0i16; 512];
        let mut at = w.mix.0;
        while at < w.mix.1 {
            let n = ((w.mix.1 - at) as usize).min(part.len() / 2);
            m.mix(at, &mut part[..n * 2], &mut |k, from, into| {
                let ring = src[k].mem.frames();
                for (i, f) in into.chunks_exact_mut(2).enumerate() { f.copy_from_slice(&unsafe { rv(ring.add(((from + i as u64) % ipc::FRAMES) as usize)) }); }
            });
            for (i, f) in part[..n * 2].chunks_exact(2).enumerate() { put(at + i as u64, [f[0], f[1]]); }
            at += n as u64;
        }
        for at in w.still.0..w.still.1 { put(at, [0, 0]); }
        fence(Ordering::SeqCst);
        for (k, s) in src.iter_mut().enumerate() {
            s.tell(m.played(k), if running && m.sounds(k) { now } else { 0 }, m.gaps(k), ipc::HERE_YES);
        }

        let more = m.sound_until() > out;
        if more { busy = out; }
        if asked.is_none() && now >= again_ms && (more && !running || running && out > busy + LINGER) {
            asked = sound::card(more, st.begun, out).ok().map(|nr| (nr, more));
        }
        sleep(if running { PLAYS_MS } else if more { 100 } else { IDLE_MS });
    }
}
