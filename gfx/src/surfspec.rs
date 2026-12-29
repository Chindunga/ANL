//! The app-surface contract (`CALL_SURFACE`, ABI 1.21): what a surface is, which submissions it takes, and which
//! bytes a submission copies. Pure, so the kernel's checks are tested on the host.
//!
//! - **Identity**: a surface id, unique while the surface lives, and a *generation* that starts at 1 and goes
//!   up on every resize and with every scale. A submission names the generation it was drawn for; one for another generation is
//!   refused (`Stale`), so a picture drawn at the old size never lands in the new buffer.
//! - **Geometry and format**: `w` x `h` points, 1 to `SURF_MAX_SIDE` a side, `SURF_FMT_XRGB8888`, with a pixel for each, or
//!   as many more as the surface's scale says (`SURF_SCALE`, ABI 1.45; [`Desc::pixels`]). The desktop's buffer is packed (4 bytes
//!   for each pixel of a row). The caller's buffer has its own stride: at least that, a multiple of 4, at most `SURF_STRIDE_MAX`.
//! - **Ownership**: acquire, submit, release. The caller owns its buffer except during a submission, which
//!   reads only the rows of the changed rectangles and returns with the buffer released. The desktop owns its
//!   copy. Nothing is shared, so neither side can see a half-written picture.
//! - **Damage**: at most `SURF_RECTS_MAX` rectangles in pixels, clipped to the surface; none, or none left after
//!   clipping, means all of it. The copy and the desktop's damage are exactly these rectangles.
//! - **Sequence**: each accepted submission gets the next number. The desktop reports the latest number on
//!   the screen after each presented frame (`SURF_EV_PRESENTED`), which lets a program pace itself to the
//!   display instead of drawing frames nobody sees.
use crate::sysabi::{SURF_FMT_XRGB8888, SURF_MAX_SIDE, SURF_RECTS_MAX, SURF_STRIDE_MAX};
use crate::scale::Scale;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Desc { pub id: u32, pub generation: u32, pub w: u32, pub h: u32, pub format: u8, pub scale: Scale }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// Size out of range.
    Size,
    /// Too many rectangles.
    Rects,
    /// Stride too small, not a multiple of 4, or too large.
    Stride,
    /// A format the surface does not take.
    Format,
    /// Drawn for another generation (the surface was resized).
    Stale,
}

impl Refusal {
    pub fn why(self) -> &'static str {
        match self {
            Refusal::Size => "a surface is 1 to 1024 pixels a side",
            Refusal::Rects => "at most 16 rectangles",
            Refusal::Stride => "the stride must be at least 4 bytes for each pixel of a row, a multiple of 4, at most 16384",
            Refusal::Format => "the only format is XRGB8888",
            Refusal::Stale => "the surface was resized: describe it and draw at the new size",
        }
    }
}

pub fn size_ok(w: u32, h: u32) -> bool { (1..=SURF_MAX_SIDE).contains(&w) && (1..=SURF_MAX_SIDE).contains(&h) }

impl Desc {
    pub fn new(id: u32, w: u32, h: u32) -> Result<Desc, Refusal> {
        if !size_ok(w, h) { return Err(Refusal::Size); }
        Ok(Desc { id, generation: 1, w, h, format: SURF_FMT_XRGB8888, scale: Scale::ONE })
    }
    /// How many pixels the buffer has across and down.
    pub fn pixels(&self) -> (u32, u32) { (self.scale.px(self.w as usize) as u32, self.scale.px(self.h as usize) as u32) }
    pub fn min_stride(&self) -> u32 { self.pixels().0 * 4 }
    /// Bytes from the first pixel to the last of a buffer with this stride.
    pub fn bytes(&self, stride: u32) -> u64 { u64::from(stride) * u64::from(self.pixels().1) }
    /// Another scale (or the same again): a new generation.
    pub fn rescale(&mut self, scale: Scale) -> u32 {
        self.scale = scale;
        self.generation = self.generation.wrapping_add(1).max(1);
        self.generation
    }
    /// A new size: a new generation.
    pub fn resize(&mut self, w: u32, h: u32) -> Result<u32, Refusal> {
        if !size_ok(w, h) { return Err(Refusal::Size); }
        self.w = w; self.h = h;
        self.generation = self.generation.wrapping_add(1).max(1);
        Ok(self.generation)
    }

    /// Checks a submission and returns its rectangles, clipped, with all of the surface for none.
    pub fn check(&self, generation: u32, stride: u32, format: u8, rects: &[(u32, u32, u32, u32)]) -> Result<Vec<(u32, u32, u32, u32)>, Refusal> {
        if generation != self.generation { return Err(Refusal::Stale); }
        if format != self.format { return Err(Refusal::Format); }
        if stride < self.min_stride() || stride % 4 != 0 || stride > SURF_STRIDE_MAX { return Err(Refusal::Stride); }
        if rects.len() > SURF_RECTS_MAX { return Err(Refusal::Rects); }
        let (w, h) = self.pixels();
        let mut out: Vec<(u32, u32, u32, u32)> = rects.iter().filter_map(|&(x0, y0, x1, y1)| {
            let (x1, y1) = (x1.min(w), y1.min(h));
            (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
        }).collect();
        if out.is_empty() { out.push((0, 0, w, h)); }
        Ok(out)
    }

    /// The copies a checked submission makes, one per row of each rectangle: (offset in the caller's buffer,
    /// offset in the desktop's, bytes).
    pub fn spans<'a>(&'a self, stride: u32, rects: &'a [(u32, u32, u32, u32)]) -> impl Iterator<Item = (u64, u64, usize)> + 'a {
        let w = u64::from(self.pixels().0);
        rects.iter().flat_map(move |&(x0, y0, x1, y1)| (y0..y1).map(move |y| {
            (y as u64 * stride as u64 + x0 as u64 * 4, (y as u64 * w + x0 as u64) * 4, ((x1 - x0) * 4) as usize)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_generations() {
        assert_eq!(Desc::new(1, 0, 10), Err(Refusal::Size));
        assert_eq!(Desc::new(1, 1025, 10), Err(Refusal::Size));
        let mut d = Desc::new(7, 320, 200).unwrap();
        assert_eq!((d.generation, d.min_stride()), (1, 1280));
        assert_eq!(d.resize(640, 400), Ok(2));
        assert_eq!(d.resize(2000, 1), Err(Refusal::Size));
        assert_eq!((d.w, d.h, d.generation), (640, 400, 2), "a refused resize changes nothing");
    }

    #[test]
    fn a_scale_makes_the_buffer_larger_and_nothing_else() {
        let mut d = Desc::new(1, 101, 50).unwrap();
        assert_eq!(d.rescale(Scale::from_percent(150).unwrap()), 2);
        assert_eq!((d.w, d.h, d.pixels(), d.min_stride(), d.bytes(1024)), (101, 50, (152, 75), 608, 76800));
        assert_eq!(d.check(1, 608, SURF_FMT_XRGB8888, &[]), Err(Refusal::Stale));
        assert_eq!(d.check(2, 404, SURF_FMT_XRGB8888, &[]), Err(Refusal::Stride), "a row of points is too short");
        assert_eq!(d.check(2, 608, SURF_FMT_XRGB8888, &[]).unwrap(), [(0, 0, 152, 75)]);
        let part = d.check(2, 700, SURF_FMT_XRGB8888, &[(150, 74, 999, 999)]).unwrap();
        assert_eq!(part, [(150, 74, 152, 75)]);
        assert_eq!(d.spans(700, &part).collect::<Vec<_>>(), [(74 * 700 + 600, 74 * 608 + 600, 8)]);
        assert_eq!((d.resize(10, 10), d.pixels()), (Ok(3), (15, 15)), "a new size keeps it");
        // The largest there can be still has a stride that is taken.
        let mut most = Desc::new(1, SURF_MAX_SIDE, SURF_MAX_SIDE).unwrap();
        most.rescale(Scale::from_percent(300).unwrap());
        assert!(most.min_stride() <= SURF_STRIDE_MAX);
    }

    #[test]
    fn submissions_are_checked() {
        let d = Desc::new(1, 100, 50).unwrap();
        assert_eq!(d.check(2, 400, SURF_FMT_XRGB8888, &[]), Err(Refusal::Stale));
        assert_eq!(d.check(1, 400, 9, &[]), Err(Refusal::Format));
        assert_eq!(d.check(1, 396, SURF_FMT_XRGB8888, &[]), Err(Refusal::Stride), "under w * 4");
        assert_eq!(d.check(1, 402, SURF_FMT_XRGB8888, &[]), Err(Refusal::Stride), "not a multiple of 4");
        assert_eq!(d.check(1, SURF_STRIDE_MAX + 4, SURF_FMT_XRGB8888, &[]), Err(Refusal::Stride));
        assert_eq!(d.check(1, 400, SURF_FMT_XRGB8888, &[(0, 0, 1, 1); 17]), Err(Refusal::Rects));
        assert_eq!(d.check(1, 400, SURF_FMT_XRGB8888, &[]).unwrap(), [(0, 0, 100, 50)], "none: all of it");
        assert_eq!(d.check(1, 512, SURF_FMT_XRGB8888, &[(90, 40, 200, 200), (5, 5, 5, 9)]).unwrap(), [(90, 40, 100, 50)], "clipped; empty dropped");
        assert_eq!(d.check(1, 400, SURF_FMT_XRGB8888, &[(120, 0, 130, 10)]).unwrap(), [(0, 0, 100, 50)], "nothing left: all of it");
    }

    #[test]
    fn spans_follow_both_strides() {
        let d = Desc::new(1, 10, 4).unwrap();
        let rects = d.check(1, 64, SURF_FMT_XRGB8888, &[(2, 1, 5, 3)]).unwrap();
        let s: Vec<_> = d.spans(64, &rects).collect();
        assert_eq!(s, [(64 + 8, 40 + 8, 12), (128 + 8, 80 + 8, 12)]);
        // Every span stays inside both buffers.
        let all = d.check(1, 64, SURF_FMT_XRGB8888, &[]).unwrap();
        for (src, dst, n) in d.spans(64, &all) {
            assert!(src + n as u64 <= 64 * 4);
            assert!(dst + n as u64 <= 10 * 4 * 4);
        }
    }
}
