//! A card that plays the ring round and round, and streams whose every frame can be told from what it plays.
use mixer::*;

const RING: u64 = 8_192;
const GUARD: u64 = 480;

/// Frame `f` of stream `k`: a digit from 1 to 7 of its own in the sum, on the left for the first four, on the right for the others.
fn sample(k: usize, f: u64) -> [i16; 2] {
    let v = ((f % 7 + 1) << (3 * (k % 4))) as i16;
    if k < 4 { [v, 0] } else { [0, v] }
}
fn digit(k: usize, s: [i16; 2]) -> u64 { (s[k / 4] as u64) >> (3 * (k % 4)) & 7 }

struct Card { m: Mixer, ring: Vec<i16>, at: u64, running: bool, heard: Vec<[i16; 2]>, asked: [Asked; SLOTS], mixed: u64 }

impl Card {
    fn new() -> Card { Card { m: Mixer::new(RING, GUARD), ring: vec![0; RING as usize * 2], at: 0, running: true, heard: Vec::new(), asked: Default::default(), mixed: 0 } }
    /// The card plays `n` frames.
    fn plays(&mut self, n: u64) {
        for _ in 0..n { let i = (self.at % RING) as usize * 2; self.heard.push([self.ring[i], self.ring[i + 1]]); self.at += 1; }
    }
    fn put(&mut self, from: u64, to: u64, sound: bool) {
        if from == to { return; }
        assert!(from >= self.at + if self.running { GUARD } else { 0 }, "{from} is too close to the card at {}", self.at);
        assert!(to <= self.at + RING, "{to} is more than a round ahead of {}", self.at);
        let mut b = vec![0i16; (to - from) as usize * 2];
        if sound {
            self.m.mix(from, &mut b, &mut |k, f, out| for (i, o) in out.chunks_mut(2).enumerate() { o.copy_from_slice(&sample(k, f + i as u64)); });
            self.mixed += to - from;
        }
        for (i, v) in b.chunks(2).enumerate() { let at = ((from + i as u64) % RING) as usize * 2; self.ring[at..at + 2].copy_from_slice(v); }
    }
    fn turn(&mut self) {
        let w = self.m.turn(self.at, self.running, &self.asked);
        self.put(w.mix.0, w.mix.1, true);
        self.put(w.still.0, w.still.1, false);
        // The whole ring is as it would be if it were mixed from nothing.
        let from = self.at + if self.running { GUARD } else { 0 };
        let mut b = vec![0i16; (self.at + RING - from) as usize * 2];
        self.m.mix(from, &mut b, &mut |k, f, out| for (i, o) in out.chunks_mut(2).enumerate() { o.copy_from_slice(&sample(k, f + i as u64)); });
        for (i, v) in b.chunks(2).enumerate() { let at = ((from + i as u64) % RING) as usize * 2; assert_eq!(self.ring[at..at + 2], *v, "output frame {}", from + i as u64); }
    }
    /// What was heard of stream `k`: the runs of frames without a gap, as (first output frame, digits).
    fn runs(&self, k: usize) -> Vec<(usize, Vec<u64>)> {
        let mut r: Vec<(usize, Vec<u64>)> = Vec::new();
        let mut on = false;
        for (i, s) in self.heard.iter().enumerate() {
            let d = digit(k, *s);
            if d == 0 { on = false; continue; }
            if !on { r.push((i, Vec::new())); on = true; }
            r.last_mut().unwrap().1.push(d);
        }
        r
    }
}
fn ask(play: bool, written: u64) -> Asked { Asked { play, written, skips: 0, from: 0 } }
fn digits(from: u64, n: usize) -> Vec<u64> { (0..n as u64).map(|i| (from + i) % 7 + 1).collect() }

#[test]
fn one_stream_is_played_as_it_is() {
    let mut c = Card::new();
    c.running = false;
    assert!(c.m.open(0, false, 0, 0) && !c.m.open(0, false, 0, 0) && !c.m.open(SLOTS, false, 0, 0));
    c.asked[0] = ask(true, 5_000);
    c.turn();
    c.running = true;
    // Its owner writes more as it is heard.
    while c.at < 60_000 {
        c.plays(333);
        c.turn();
        assert_eq!(c.m.played(0), c.at.min(50_000));
        c.asked[0].written = (c.m.played(0) + 6_000).min(50_000);
    }
    assert_eq!(c.runs(0), [(0, digits(0, 50_000))]);
    assert_eq!((c.m.gaps(0), c.m.silent_from() <= c.at + GUARD), (0, true));
    // Nothing was mixed twice.
    assert_eq!(c.mixed, 50_000);
}

#[test]
fn a_pause_is_heard_at_once_and_loses_nothing() {
    let mut c = Card::new();
    c.m.open(2, false, 0, 0);
    c.asked[2] = ask(true, 6_000);
    c.turn();
    c.plays(2_000);
    c.asked[2].play = false;
    c.turn();
    c.plays(1_000);
    c.turn();
    let stood = c.m.played(2);
    assert_eq!(stood, 2_000);
    c.plays(3_000);
    c.asked[2].play = true;
    c.turn();
    c.plays(6_000);
    c.turn();
    let r = c.runs(2);
    assert_eq!(r, [(GUARD as usize, digits(0, 2_000)), (6_000 + GUARD as usize, digits(2_000, 4_000))]);
    assert_eq!((c.m.played(2), c.m.gaps(2)), (6_000, 0));
}

#[test]
fn somewhere_else_at_once() {
    let mut c = Card::new();
    c.m.open(1, false, 7, 0);
    c.asked[1] = Asked { play: true, written: 6_000, skips: 7, from: 0 };
    c.turn();
    c.plays(1_000);
    // Its owner drops the rest, and writes what comes from there on behind it.
    c.asked[1] = Asked { play: true, written: 6_000, skips: 8, from: 6_000 };
    c.turn();
    assert_eq!(c.m.played(1), 6_000);
    c.plays(100);
    c.asked[1].written = 7_000;
    c.turn();
    c.plays(3_000);
    c.turn();
    assert_eq!(c.runs(1), [(GUARD as usize, digits(0, 1_000)), (1_100 + GUARD as usize, digits(6_000, 1_000))]);
    assert_eq!((c.m.played(1), c.m.gaps(1)), (7_000, 0));
}

#[test]
fn a_slow_owner_makes_a_gap_and_loses_nothing() {
    let mut c = Card::new();
    c.m.open(0, false, 0, 0);
    c.asked[0] = ask(true, 1_000);
    c.turn();
    c.plays(3_000);
    c.turn();
    c.asked[0].written = 2_000;
    c.turn();
    c.plays(3_000);
    c.turn();
    assert_eq!(c.runs(0), [(GUARD as usize, digits(0, 1_000)), (3_000 + GUARD as usize, digits(1_000, 1_000))]);
    assert_eq!(c.m.gaps(0), 1);
}

#[test]
fn others_are_quiet_while_somebody_speaks() {
    let mut m = Mixer::new(RING * 32, GUARD);
    m.open(0, false, 0, 0);
    m.open(5, true, 0, 0);
    let mut asked = [Asked::default(); SLOTS];
    asked[0] = ask(true, 200_000);
    let level = |m: &Mixer, at: u64| { let mut b = [0i16; 2]; m.mix(at, &mut b, &mut |k, _, out| out.fill(if k == 0 { 8_000 } else { 100 })); b[0] };
    m.turn(0, true, &asked);
    assert_eq!(level(&m, 9_000), 8_000);
    // Two sentences with a moment between them.
    asked[5] = ask(true, 48_000);
    let w = m.turn(10_000, true, &asked);
    assert_eq!(w.mix, (10_480, 200_480));
    assert_eq!((level(&m, 10_480), level(&m, 13_000), level(&m, 90_000)), (8_100, 2_100, 2_000));
    let mid = level(&m, 11_440);
    assert!((4_900..5_300).contains(&mid), "on its way down: {mid}");
    m.turn(65_000, true, &asked);
    asked[5].written = 60_000;
    m.turn(75_000, true, &asked);
    assert_eq!((level(&m, 74_000), level(&m, 80_000), level(&m, 100_000)), (2_000, 2_100, 2_000));
    // Then as loud as before.
    m.turn(105_000, true, &asked);
    m.turn(112_000, true, &asked);
    assert_eq!((level(&m, 112_480), level(&m, 115_000), level(&m, 190_000)), (2_000, 8_000, 8_000));
    // What was loud all along is not touched.
    assert_eq!(m.turn(113_000, true, &asked).mix, (0, 0));
}

#[test]
fn too_loud_is_cut_and_not_turned_round() {
    let mut m = Mixer::new(RING, GUARD);
    let mut asked = [Asked::default(); SLOTS];
    for k in 0..SLOTS { m.open(k, false, 0, 0); asked[k] = ask(true, 1_000); }
    m.turn(0, false, &asked);
    let mut b = [0i16; 4];
    m.mix(10, &mut b, &mut |_, _, out| for o in out.chunks_mut(2) { o.copy_from_slice(&[i16::MAX, i16::MIN]); });
    assert_eq!(b, [i16::MAX, i16::MIN, i16::MAX, i16::MIN]);
}

#[test]
fn the_card_is_found_after_whole_rounds() {
    let mut m = Mixer::new(RING, GUARD);
    m.turn(20_000, true, &Default::default());
    let here = 20_000 % RING;
    assert_eq!(m.place(here + 100, 96), 20_100);
    assert_eq!(m.place(here - 10, 5), 20_000, "read a little before");
    assert_eq!(m.place(here + 100, RING + 50), 20_100 + RING);
    assert_eq!(m.place(here + 100, 3 * RING + 500), 20_100 + 3 * RING);
    assert_eq!(m.place((here + RING - 100) % RING, RING - 60), 20_000 + RING - 100);
}

/// Anything in any order, with owners that say nonsense: the ring is always what it would be if it were mixed from nothing (`turn` of
/// the card looks), nothing is written too close to the card or too far ahead, and everything of an honest stream is heard once.
#[test]
fn whatever_happens() {
    for seed in 1..400u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut dice = |n: u64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 11) % n };
        let mut c = Card::new();
        // The last frames written count from the last skip on; the honest ones are 0 to 3.
        let mut heard_before = [0u64; SLOTS];
        for _ in 0..200 {
            let k = dice(SLOTS as u64) as usize;
            let a = c.asked[k];
            match dice(9) {
                0 if !c.m.is_open(k) => { c.m.open(k, false, 0, 0); c.asked[k] = Asked::default(); heard_before[k] = 0; }
                1 if dice(8) == 0 => c.m.close(k),
                2 => c.asked[k].play = !a.play,
                3 if k < 4 => { c.asked[k].skips += 1; c.asked[k].from = a.written; }
                3 | 4 if k >= 4 => c.asked[k] = Asked { play: dice(2) == 0, written: dice(u64::MAX), skips: dice(3) as u32, from: dice(u64::MAX) },
                5 if dice(10) == 0 => {
                    let was: Vec<u64> = (0..SLOTS).map(|k| c.m.played(k)).collect();
                    (c.at, c.running) = (0, false);
                    c.ring.fill(0);
                    c.m.begin_again();
                    for k in 0..SLOTS { assert_eq!(c.m.played(k), was[k]); }
                    c.heard.clear();
                }
                _ if k < 4 && c.m.is_open(k) => c.asked[k].written = a.written.max(c.m.played(k) + dice(RING)),
                _ => {}
            }
            c.turn();
            c.running = true;
            for k in 0..4 {
                let now = c.m.played(k);
                assert!(now >= heard_before[k] && now <= c.asked[k].written || !c.m.is_open(k), "seed {seed}: {k} from {} to {now}", heard_before[k]);
                heard_before[k] = now;
            }
            let n = if dice(30) == 0 { dice(3 * RING) } else { dice(700) };
            // (Longer than the ring lasts, and what was heard was heard twice.)
            c.plays(n);
        }
    }
}
