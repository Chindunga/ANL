//! Conversion to 48 kHz stereo: channel mapping, then linear interpolation
//! in 32.32 fixed point (exact pass-through when the rate is already 48 kHz).
use crate::{Pcm, RATE};
use alloc::vec::Vec;

pub fn to_stereo48(p: &Pcm) -> Vec<i16> {
    let ch = p.channels.max(1) as usize;
    let frames = p.samples.len() / ch;
    // Down/up-mix to stereo: mono is copied, extra channels are dropped
    // after front left/right.
    let lr = |i: usize| -> (i32, i32) {
        let f = &p.samples[i * ch..i * ch + ch];
        if ch == 1 { (f[0] as i32, f[0] as i32) } else { (f[0] as i32, f[1] as i32) }
    };
    if p.rate == RATE {
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames { let (l, r) = lr(i); out.push(l as i16); out.push(r as i16); }
        return out;
    }
    if frames == 0 { return Vec::new(); }
    let n = (frames as u64 * RATE as u64 / p.rate as u64) as usize;
    let step = ((p.rate as u64) << 32) / RATE as u64;
    let mut out = Vec::with_capacity(n * 2);
    let mut pos: u64 = 0;
    for _ in 0..n {
        let i = (pos >> 32) as usize;
        let frac = (pos & 0xFFFF_FFFF) as i64;
        let (a, b) = (lr(i.min(frames - 1)), lr((i + 1).min(frames - 1)));
        let mix = |x: i32, y: i32| (x as i64 + (((y - x) as i64 * frac) >> 32)) as i16;
        out.push(mix(a.0, b.0)); out.push(mix(a.1, b.1));
        pos += step;
    }
    out
}
