//! How finely to draw. While the model moves, a picture has to come soon, and may be coarse; when it stands still there is time for
//! all pixels, and then for smooth edges.
use alloc::vec::Vec;

/// How long a picture should take while something moves.
const SOON_MS: u64 = 45;
/// With less than this there is time for more pixels.
const SPARE_MS: u64 = 18;
/// Smooth edges are not worth the wait where a picture took longer than this: a hand that moves the model again has to wait for them too.
const LONG_MS: u64 = 600;
/// Pixels of the screen for one that is drawn, each way, at most.
const COARSEST: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    /// One pixel for so many of the screen, each way.
    Coarse(u32),
    /// Every pixel.
    Full,
    /// Every pixel, with edges looked at in four places of each.
    Smooth,
}

/// What of a view has been drawn, and what comes next.
pub struct Pace { coarse: u32, done: Option<Detail>, moved: u64, long: bool, /// Whether there is memory for four samples of each pixel.
    pub smooth: bool }

/// So long without a movement it stands still.
const STILL_MS: u64 = 120;

impl Pace {
    /// `coarse`: what to begin with, before anything has been measured.
    pub fn new(coarse: u32, smooth: bool) -> Pace { Pace { coarse: coarse.clamp(1, COARSEST), done: None, moved: 0, long: false, smooth } }
    /// There is something else to be drawn: because it `moves`, or once, as for another size.
    pub fn change(&mut self, now: u64, moves: bool) { self.done = None; self.moved = if moves { now } else { 0 }; }
    pub fn next(&self, now: u64) -> Option<Detail> {
        let still = now >= self.moved + STILL_MS;
        match self.done {
            // Where all of it takes long, something is to be seen first.
            None => Some(if self.coarse == 1 { Detail::Full } else { Detail::Coarse(self.coarse) }),
            Some(Detail::Coarse(_)) if still => Some(Detail::Full),
            Some(Detail::Full) if still && self.smooth && !self.long => Some(Detail::Smooth),
            _ => None,
        }
    }
    /// Whether something is still to come when it has stood still for long enough.
    pub fn waits(&self) -> bool { self.done != Some(if self.smooth && !self.long { Detail::Smooth } else { Detail::Full }) }
    /// A picture has come, after `ms`. `same`: nothing has changed since it was asked for.
    pub fn drawn(&mut self, d: Detail, ms: u64, same: bool) {
        if same { self.done = Some(d); }
        if d == Detail::Full { self.long = ms > LONG_MS; }
        let n = match d { Detail::Coarse(n) => n, Detail::Full => 1, Detail::Smooth => return };
        // Twice as coarse is up to four times as fast.
        self.coarse = if ms > SOON_MS * 4 { n * 2 } else if ms > SOON_MS { n + 1 } else if ms < SPARE_MS && n > 1 && n == self.coarse { n - 1 } else if n == 1 { 1 } else { self.coarse }.clamp(1, COARSEST);
    }
}

/// Whether images for a picture of this size fit into so many bytes, and which: pixels of the screen for one of the finest picture
/// each way, and whether there is room for a smooth one. A pixel takes 4 bytes for its colour and 4 for how near it is,
/// and in a smooth one each of its four samples as much again while it is drawn.
pub fn room(size: (u32, u32), bytes: u32) -> (u32, bool) {
    let of = |(w, h): (u32, u32)| w as u64 * h as u64;
    if of(size) * (8 + 4 * 8) <= bytes as u64 && size.0.max(size.1) <= 8192 { return (1, true); }
    ((1..COARSEST).find(|n| of(coarse(size, *n)) * 8 <= bytes as u64).unwrap_or(COARSEST), false)
}

/// How large a coarse picture is.
pub fn coarse(size: (u32, u32), n: u32) -> (u32, u32) { (size.0.div_ceil(n), size.1.div_ceil(n)) }

/// Of two colours the mix: `k` of 256 parts of the second.
fn mix(a: u32, b: u32, k: u32) -> u32 {
    let part = |mask: u32| (((a & mask) * (256 - k) + (b & mask) * k) >> 8) & mask;
    part(0x00FF_00FF) | ((((a >> 8) & 0xFF) * (256 - k) + ((b >> 8) & 0xFF) * k) & 0xFF00)
}
/// For each of `n` pixels the two of `of` between which it lies, and how close it is to the second.
fn between(n: usize, of: usize) -> Vec<(u32, u32, u32)> {
    (0..n).map(|i| {
        let at = ((2 * i + 1) * of * 128 / n).saturating_sub(128);
        let first = (at / 256).min(of - 1);
        (first as u32, (first + 1).min(of - 1) as u32, (at % 256) as u32)
    }).collect()
}
/// A coarse picture made as large as the screen has room for.
pub fn grown(px: &[u32], from: (u32, u32), to: (u32, u32)) -> Vec<u32> {
    let (fw, fh, w, h) = (from.0 as usize, from.1 as usize, to.0 as usize, to.1 as usize);
    if fw == 0 || fh == 0 || px.len() != fw * fh { return Vec::new(); }
    if from == to { return px.into(); }
    let across = between(w, fw);
    let mut out = Vec::with_capacity(w * h);
    // Rows made wider, of which two are needed at a time.
    let wide = |y: u32, row: &mut Vec<u32>| { let line = &px[y as usize * fw..][..fw]; row.clear(); row.extend(across.iter().map(|&(a, b, k)| mix(line[a as usize], line[b as usize], k))); };
    let (mut rows, mut have) = ([Vec::with_capacity(w), Vec::with_capacity(w)], [u32::MAX; 2]);
    for (a, b, k) in between(h, fh) {
        if have[0] != a { if have[1] == a { rows.swap(0, 1); have.swap(0, 1); } else { wide(a, &mut rows[0]); have[0] = a; } }
        if have[1] != b { wide(b, &mut rows[1]); have[1] = b; }
        out.extend(rows[0].iter().zip(&rows[1]).map(|(a, b)| mix(*a, *b, k)));
    }
    out
}
