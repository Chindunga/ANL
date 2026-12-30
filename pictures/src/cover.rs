//! A picture made for an area: one that covers it whole, as the desktop's background does (its middle, as much of it as has
//! the area's shape, scaled to it), or all of the picture, as large as the area lets it be.
use crate::{room, Info, Job, Source, Turn, Want, Why, PIXELS_MAX};
use alloc::vec::Vec;

/// What is seen through a picture that is not opaque.
const BEHIND: u32 = 0x18_1C_2A;

/// What to read of a picture for an area of `w` x `h`, and what is in hand then, as it is seen.
fn part(i: &Info, w: u32, h: u32) -> Want {
    let ((w, h), (sw, sh)) = ((w.max(1), h.max(1)), i.turn.size(i.w, i.h));
    // The largest part with the area's shape, from the middle.
    let (pw, ph) = if sw as u64 * h as u64 > sh as u64 * w as u64 { (((sh as u64 * w as u64 / h as u64) as u32).clamp(1, sw), sh) } else { (sw, ((sw as u64 * h as u64 / w as u64) as u32).clamp(1, sh)) };
    let (mut tw, mut th) = (pw.min(w), ph.min(h));
    // Half as fine for a very large area: `Job` does not give more at once.
    while tw as u64 * th as u64 > PIXELS_MAX { (tw, th) = (tw.div_ceil(2), th.div_ceil(2)); }
    let (x, y, rw, rh) = i.turn.part(((sw - pw) / 2, (sh - ph) / 2, pw, ph), i.w, i.h);
    let (to_w, to_h) = i.turn.size(tw, th);
    Want { x, y, w: rw, h: rh, to_w, to_h }
}

/// Fills `out` (`w` x `h` pixels, 0x00RRGGBB) with the picture. Says whether part of the file could not be read.
pub fn cover<S: Source>(src: S, w: u32, h: u32, out: &mut [u32]) -> Result<bool, Why> {
    if w == 0 || h == 0 || out.len() != w as usize * h as usize { return Err(Why::TooLarge); }
    let mut job = Job::new(src, BEHIND, |i| part(i, w, h))?;
    while !job.step()? {}
    let (turn, want, damaged) = (job.info.turn, job.want, job.damaged());
    stretch(&job.take(), (want.to_w, want.to_h), turn, w, h, out);
    Ok(damaged)
}

/// How large all of a picture is, as it is seen, in an area of `w` x `h`: in its own proportions, and never enlarged.
fn inside((sw, sh): (u32, u32), w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (w.max(1), h.max(1));
    if sw <= w && sh <= h { return (sw, sh); }
    if sw as u64 * h as u64 > sh as u64 * w as u64 { (w, ((sh as u64 * w as u64 / sw as u64) as u32).clamp(1, h)) }
    else { (((sw as u64 * h as u64 / sh as u64) as u32).clamp(1, w), h) }
}

/// All of a picture for an area.
pub struct Whole { pub px: Vec<u32>, pub w: u32, pub h: u32, /** How large it is in the file, as it is seen. */ pub of: (u32, u32), /** Part of the file could not be read. */ pub damaged: bool }

/// All of the picture, 0x00RRGGBB, in at most `w` x `h` pixels.
pub fn whole<S: Source>(src: S, w: u32, h: u32) -> Result<Whole, Why> {
    if w == 0 || h == 0 || w as u64 * h as u64 > PIXELS_MAX { return Err(Why::TooLarge); }
    let mut job = Job::new(src, BEHIND, |i| {
        let (tw, th) = inside(i.turn.size(i.w, i.h), w, h);
        let (to_w, to_h) = i.turn.size(tw, th);
        Want { x: 0, y: 0, w: i.w, h: i.h, to_w, to_h }
    })?;
    while !job.step()? {}
    let (i, want, damaged) = (job.info, job.want, job.damaged());
    let (w, h) = i.turn.size(want.to_w, want.to_h);
    let mut px = room(w as usize * h as usize, 0u32)?;
    stretch(&job.take(), (want.to_w, want.to_h), i.turn, w, h, &mut px);
    Ok(Whole { px, w, h, of: i.turn.size(i.w, i.h), damaged })
}

/// The place of the middle of pixel `i` of `n` among `m`, in 256ths, counted from the middle of the first one: the two it is
/// between, and how far it is on the way.
pub(crate) fn between(i: u32, n: u32, m: u32) -> (u32, u32, u32) {
    let v = ((2 * i as u64 + 1) * m as u64 * 128 / n as u64).saturating_sub(128).min((m as u64 - 1) * 256);
    ((v >> 8) as u32, ((v >> 8) as u32 + 1).min(m - 1), (v & 255) as u32)
}

/// `px` (three bytes a pixel, stored `size`) as it is seen, made `w` x `h`: between two pixels it is a mix of both.
fn stretch(px: &[u8], size: (u32, u32), turn: Turn, w: u32, h: u32, out: &mut [u32]) {
    let (sw, sh) = turn.size(size.0, size.1);
    if px.len() != size.0 as usize * size.1 as usize * 3 || px.is_empty() { return; }
    let at = |x: u32, y: u32| { let (sx, sy) = turn.stored(x, y, size.0, size.1); let i = (sy as usize * size.0 as usize + sx as usize) * 3; [px[i] as u32, px[i + 1] as u32, px[i + 2] as u32] };
    let across: Vec<(u32, u32, u32)> = (0..w).map(|x| between(x, w, sw)).collect();
    for (y, row) in out.chunks_exact_mut(w as usize).enumerate() {
        let (y0, y1, fy) = between(y as u32, h, sh);
        for (o, &(x0, x1, fx)) in row.iter_mut().zip(&across) {
            *o = if fx == 0 && fy == 0 { let c = at(x0, y0); c[0] << 16 | c[1] << 8 | c[2] } else {
                let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
                (0..3).fold(0, |v, k| v << 8 | (((a[k] * (256 - fx) + b[k] * fx) * (256 - fy) + (c[k] * (256 - fx) + d[k] * fx) * fy + (1 << 15)) >> 16).min(255))
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;
    use alloc::vec;

    #[test]
    fn the_part_has_the_shape_of_the_area() {
        for (w, h) in [(1u32, 1u32), (4000, 3000), (3000, 4000), (640, 20), (20, 640), (100_000, 90_000), (1, 5000)] {
            for n in 1..=8 {
                let i = Info { format: Format::Jpeg, w, h, turn: Turn::from_exif(n) };
                for (aw, ah) in [(1280, 800), (1024, 768), (800, 1280), (3840, 2160), (7680, 1), (1, 1)] {
                    let t = part(&i, aw, ah);
                    assert!(t.w > 0 && t.h > 0 && t.x + t.w <= w && t.y + t.h <= h, "{i:?} {t:?}");
                    assert!(t.to_w > 0 && t.to_h > 0 && t.to_w <= t.w && t.to_h <= t.h && t.to_w as u64 * t.to_h as u64 <= PIXELS_MAX, "{i:?} {t:?}");
                    let ((pw, ph), (sw, sh)) = (i.turn.size(t.w, t.h), i.turn.size(w, h));
                    // It reaches from edge to edge one way, and is in the middle the other way.
                    assert!(pw == sw || ph == sh, "{i:?} {t:?}");
                    assert!((2 * t.x + t.w).abs_diff(w) <= 1 && (2 * t.y + t.h).abs_diff(h) <= 1, "{i:?} {t:?}");
                }
            }
        }
    }

    #[test]
    fn all_of_it_keeps_its_shape_and_is_never_enlarged() {
        for (w, h) in [(1u32, 1u32), (16, 16), (4000, 3000), (3000, 4000), (640, 20), (20, 640), (100_000, 90_000), (1, 5000), (100_000, 1)] {
            for (aw, ah) in [(728, 448), (448, 728), (1, 1), (1456, 896)] {
                let (tw, th) = inside((w, h), aw, ah);
                assert!(tw > 0 && th > 0 && tw <= aw.min(w) && th <= ah.min(h), "{w}x{h} in {aw}x{ah}: {tw}x{th}");
                // It is as large as it is, or reaches from edge to edge one way.
                assert!((tw, th) == (w, h) || tw == aw || th == ah, "{w}x{h} in {aw}x{ah}: {tw}x{th}");
                // The other way it is less than a pixel off.
                let off = (tw as i64 * h as i64 - th as i64 * w as i64).unsigned_abs();
                assert!(off < w.max(h) as u64 || tw == 1 || th == 1, "{w}x{h} in {aw}x{ah}: {tw}x{th}");
            }
        }
    }

    #[test]
    fn pixels_as_they_are_and_in_between() {
        // Two rows of three, stored turned to the right.
        let px: Vec<u8> = (1..=6u8).flat_map(|n| [n * 10, 0, n]).collect();
        let red = |out: &[u32]| -> Vec<u32> { out.iter().map(|p| p >> 16).collect() };
        let mut out = vec![0u32; 6];
        stretch(&px, (3, 2), Turn::NONE, 3, 2, &mut out);
        assert_eq!(red(&out), [10, 20, 30, 40, 50, 60]);
        assert_eq!(out[5], 60 << 16 | 6);
        stretch(&px, (3, 2), Turn::from_exif(6), 2, 3, &mut out);
        assert_eq!(red(&out), [40, 10, 50, 20, 60, 30]);
        let mut wide = vec![0u32; 12];
        stretch(&px[..6], (2, 1), Turn::NONE, 6, 2, &mut wide);
        assert_eq!(red(&wide), [10, 10, 13, 17, 20, 20, 10, 10, 13, 17, 20, 20]);
    }
}
