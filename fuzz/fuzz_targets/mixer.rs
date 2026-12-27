//! The sound daemon's mixer, with owners of streams that say anything. The first stream is honest: whatever the others
//! claim, as much of it is heard as without them, and no stream is read where its owner never said to have written.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mixer::{Asked, Mixer, SLOTS};

const RING: u64 = 512;
const GUARD: u64 = 16;

fuzz_target!(|data: &[u8]| {
    let mut d = data.iter().copied();
    let mut all = Mixer::new(RING, GUARD);
    let mut one = Mixer::new(RING, GUARD);
    all.open(0, false, 0, 0);
    one.open(0, false, 0, 0);
    let mut asks = [Asked::default(); SLOTS];
    // The most that each said it had. (What it had said before it took that back may still be heard.)
    let mut most = [0u64; SLOTS];
    let mut clock = 0u64;
    while let Some(op) = d.next() {
        let slot = 1 + op as usize % (SLOTS - 1);
        let arg = u64::from(d.next().unwrap_or(0));
        let a = &mut asks[slot];
        match op >> 4 {
            0 => { all.close(slot); }
            1 => { all.open(slot, arg & 1 == 1, a.skips, a.from); }
            2 => a.play = arg & 1 == 1,
            3 => a.written = a.written.wrapping_add(arg * 4),
            4 => a.written = u64::from_le_bytes(core::array::from_fn(|_| d.next().unwrap_or(0xFF))),
            5 => a.from = u64::from_le_bytes(core::array::from_fn(|_| d.next().unwrap_or(0xFF))),
            6 => a.skips = a.skips.wrapping_add(arg as u32),
            7 => a.from = a.written,
            // The honest one: more of it, stopped, gone on, or at another place.
            8 | 9 => { let h = &mut asks[0]; h.written += arg.min(RING - (h.written - one.played(0)).min(RING)); }
            10 => asks[0].play = arg & 1 == 1,
            11 => { let h = &mut asks[0]; if arg & 7 == 0 { h.from = h.written; h.skips += 1; } }
            12 => if arg & 15 == 0 { all.begin_again(); one.begin_again(); clock = 0; },
            _ => clock += arg,
        }
        // As `soundd` does it: what comes before a place it went to is gone.
        for (a, most) in asks.iter_mut().zip(&mut most) { a.written = a.written.max(a.from); *most = a.written.max(*most); }
        let running = op & 8 == 0;
        let alone = core::array::from_fn(|k| if k == 0 { asks[0] } else { Asked::default() });
        one.turn(clock, running, &alone);
        let w = all.turn(clock, running, &asks);
        for (from, to) in [w.mix, w.still] {
            assert!(from <= to && to - from <= RING, "{w:?}");
            assert!(from == to || from >= clock && to <= clock + RING, "{w:?} at {clock}");
        }
        let mut part = [0i16; 2 * RING as usize];
        all.mix(w.mix.0, &mut part[..2 * (w.mix.1 - w.mix.0) as usize], &mut |k, from, into| {
            let n = into.len() as u64 / 2;
            assert!(n <= RING && from.checked_add(n).is_some_and(|end| end <= most[k]), "stream {k}: {n} from {from} of {}", most[k]);
            into.fill(if k == 0 { 1000 } else { i16::MIN });
        });
        assert_eq!((all.played(0), all.gaps(0), all.sounds(0)), (one.played(0), one.gaps(0), one.sounds(0)));
        for k in 0..SLOTS { assert!(all.played(k) <= most[k]); }
    }
});
