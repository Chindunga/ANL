//! Pixels, and how one colour goes over another. A pixel is red, green, blue and alpha, the colours already multiplied by alpha.
use crate::raster::Area;
use alloc::vec;
use alloc::vec::Vec;
use hayro_interpret::BlendMode;

pub type Px = [u8; 4];

/// A picture of an area of the page. `used`: what of it was drawn on.
pub struct Layer { pub area: Area, pub px: Vec<Px>, pub used: Area }

/// What a shape is filled with: one colour, or a picture that has a pixel for each of its own.
pub enum Ink { One(Px), Each(Layer) }

impl Layer {
    pub fn new(area: Area, fill: Px) -> Self { Layer { area, px: vec![fill; area.pixels()], used: Area::default() } }
    /// The pixels of row `y` from `x` on, `n` of them, as far as they are inside; and how many are missing in front.
    pub fn row(&self, y: i32, x: i32, n: usize) -> Option<(usize, &[Px])> {
        let (at, skip, n) = place(self.area, y, x, n)?;
        Some((skip, &self.px[at..at + n]))
    }
    /// Puts ink where the coverage says, in the row `y` from `x` on.
    pub fn paint(&mut self, y: i32, x: i32, cover: &[u8], ink: &Ink, mode: BlendMode) {
        let Some((at, skip, n)) = place(self.area, y, x, cover.len()) else { return };
        let (x, cover, to) = (x + skip as i32, &cover[skip..skip + n], &mut self.px[at..at + n]);
        match ink {
            Ink::One(c) if mode == BlendMode::Normal => one(to, cover, *c),
            Ink::One(c) => for (d, &a) in to.iter_mut().zip(cover) { if a > 0 { *d = blend(*d, thin(*c, a), mode); } },
            Ink::Each(l) => {
                let Some((skip, from)) = l.row(y, x, n) else { return };
                let it = to[skip..].iter_mut().zip(from).zip(&cover[skip..]);
                match mode {
                    BlendMode::Normal => for ((d, s), &a) in it { if a > 0 { *d = over(*d, thin(*s, a)); } },
                    _ => for ((d, s), &a) in it { if a > 0 { *d = blend(*d, thin(*s, a), mode); } },
                }
            }
        }
    }
    pub fn touch(&mut self, a: Area) { self.used = self.used.around(a.both(self.area)); }
}

/// Where `n` pixels of row `y` from `x` on are in an area: the index of the first, how many before it are outside, how many there are.
fn place(a: Area, y: i32, x: i32, n: usize) -> Option<(usize, usize, usize)> {
    if y < a.y0 || y >= a.y1 { return None; }
    let (l, r) = (x.max(a.x0), (x as i64 + n as i64).min(a.x1 as i64) as i32);
    if l >= r { return None; }
    Some(((y - a.y0) as usize * a.width() + (l - a.x0) as usize, (l - x) as usize, (r - l) as usize))
}

/// `a` * `b` / 255, rounded.
pub fn mul(a: u8, b: u8) -> u8 { let v = a as u32 * b as u32 + 128; ((v + (v >> 8)) >> 8) as u8 }
pub fn thin(c: Px, a: u8) -> Px { if a == 255 { c } else { [mul(c[0], a), mul(c[1], a), mul(c[2], a), mul(c[3], a)] } }
/// A colour from numbers between 0 and 1 that are not yet multiplied by alpha.
pub fn colour(c: [f32; 4]) -> Px {
    let a = c[3].clamp(0.0, 1.0);
    let f = |v: f32| (v.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
    [f(c[0]), f(c[1]), f(c[2]), (a * 255.0 + 0.5) as u8]
}

fn over(d: Px, s: Px) -> Px {
    if s[3] == 255 { return s; }
    let k = 255 - s[3];
    [s[0].saturating_add(mul(d[0], k)), s[1].saturating_add(mul(d[1], k)), s[2].saturating_add(mul(d[2], k)), s[3].saturating_add(mul(d[3], k))]
}
fn one(to: &mut [Px], cover: &[u8], c: Px) {
    let full = c[3] == 255;
    for (d, &a) in to.iter_mut().zip(cover) {
        match a {
            0 => {}
            255 if full => *d = c,
            _ => *d = over(*d, thin(c, a)),
        }
    }
}

/// The other ways to mix two colours (PDF 11.3.5), with the general rule for see-through ones (11.3.6).
fn blend(d: Px, s: Px, mode: BlendMode) -> Px {
    if mode == BlendMode::Normal || d[3] == 0 { return over(d, s); }
    if s[3] == 0 { return d; }
    let f = |p: Px| { let k = 1.0 / p[3] as f32; [p[0] as f32 * k, p[1] as f32 * k, p[2] as f32 * k].map(|v| v.min(1.0)) };
    let (cb, cs, ab, a) = (f(d), f(s), d[3] as f32 / 255.0, s[3] as f32 / 255.0);
    let m = mix(cb, cs, mode);
    let mut out = [0; 4];
    for i in 0..3 { out[i] = (((1.0 - a) * ab * cb[i] + (1.0 - ab) * a * cs[i] + a * ab * m[i]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8; }
    out[3] = ((a + ab - a * ab) * 255.0 + 0.5) as u8;
    out
}
fn mix(b: [f32; 3], s: [f32; 3], mode: BlendMode) -> [f32; 3] {
    let hard = |b: f32, s: f32| if s <= 0.5 { b * 2.0 * s } else { let s = 2.0 * s - 1.0; b + s - b * s };
    let each = |f: &dyn Fn(f32, f32) -> f32| [f(b[0], s[0]), f(b[1], s[1]), f(b[2], s[2])];
    match mode {
        BlendMode::Normal => s,
        BlendMode::Multiply => each(&|b, s| b * s),
        BlendMode::Screen => each(&|b, s| b + s - b * s),
        BlendMode::Overlay => each(&|b, s| hard(s, b)),
        BlendMode::Darken => each(&f32::min),
        BlendMode::Lighten => each(&f32::max),
        BlendMode::ColorDodge => each(&|b, s| if b <= 0.0 { 0.0 } else if s >= 1.0 { 1.0 } else { (b / (1.0 - s)).min(1.0) }),
        BlendMode::ColorBurn => each(&|b, s| if b >= 1.0 { 1.0 } else if s <= 0.0 { 0.0 } else { 1.0 - ((1.0 - b) / s).min(1.0) }),
        BlendMode::HardLight => each(&hard),
        BlendMode::SoftLight => each(&|b, s| if s <= 0.5 { b - (1.0 - 2.0 * s) * b * (1.0 - b) } else {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { libm::sqrtf(b) };
            b + (2.0 * s - 1.0) * (d - b)
        }),
        BlendMode::Difference => each(&|b, s| (b - s).abs()),
        BlendMode::Exclusion => each(&|b, s| b + s - 2.0 * b * s),
        BlendMode::Hue => light(range(s, span(b)), lum(b)),
        BlendMode::Saturation => light(range(b, span(s)), lum(b)),
        BlendMode::Color => light(s, lum(b)),
        BlendMode::Luminosity => light(b, lum(s)),
    }
}
fn lum(c: [f32; 3]) -> f32 { 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2] }
fn ends(c: [f32; 3]) -> (f32, f32) { (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2])) }
fn span(c: [f32; 3]) -> f32 { let (l, h) = ends(c); h - l }
/// The same hue, as bright as `l`.
fn light(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let (l, (lo, hi)) = (lum(c), ends(c));
    let c = if lo < 0.0 { c.map(|v| l + (v - l) * l / (l - lo)) } else { c };
    if hi > 1.0 { c.map(|v| l + (v - l) * (1.0 - l) / (hi - l)) } else { c }
}
/// The same hue, as strong as `s`.
fn range(c: [f32; 3], s: f32) -> [f32; 3] { let (lo, hi) = ends(c); if hi > lo { c.map(|v| (v - lo) * s / (hi - lo)) } else { [0.0; 3] } }

/// How much of each pixel of an area may be drawn on; nothing outside of it.
pub struct Mask { pub area: Area, pub px: Vec<u8> }
impl Mask {
    /// Thins the coverage of row `y` from `x` on.
    pub fn thin(&self, y: i32, x: i32, cover: &mut [u8]) {
        let Some((at, skip, n)) = place(self.area, y, x, cover.len()) else { cover.fill(0); return };
        cover[..skip].fill(0);
        cover[skip + n..].fill(0);
        for (c, &m) in cover[skip..skip + n].iter_mut().zip(&self.px[at..at + n]) { *c = mul(*c, m); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn a_row_is_cut_at_the_sides() {
        let mut l = Layer::new(Area::new(2, 1, 5, 3), [255; 4]);
        l.paint(1, 0, &[255; 9], &Ink::One([1, 2, 3, 255]), BlendMode::Normal);
        l.paint(0, 0, &[255; 9], &Ink::One([9, 9, 9, 255]), BlendMode::Normal);
        l.paint(2, 4, &[255; 9], &Ink::One([4, 5, 6, 255]), BlendMode::Normal);
        assert_eq!(l.px, [[1, 2, 3, 255], [1, 2, 3, 255], [1, 2, 3, 255], [255; 4], [255; 4], [4, 5, 6, 255]]);
        let mut c = [255u8; 6];
        Mask { area: Area::new(2, 0, 4, 1), px: alloc::vec![255, 128] }.thin(0, 0, &mut c);
        assert_eq!(c, [0, 0, 255, 128, 0, 0]);
    }

    #[test] fn colours_mix_as_the_format_says() {
        let (b, s): (Px, Px) = ([200, 100, 50, 255], [100, 200, 50, 255]);
        let near = |a: Px, b: [i32; 3]| (0..3).all(|i| (a[i] as i32 - b[i]).abs() <= 1);
        assert!(near(blend(b, s, BlendMode::Multiply), [78, 78, 10]));
        assert!(near(blend(b, s, BlendMode::Screen), [222, 222, 90]));
        assert!(near(blend(b, s, BlendMode::Darken), [100, 100, 50]));
        assert!(near(blend(b, s, BlendMode::Difference), [100, 100, 0]));
        // Half of it: half way between.
        let half = blend(b, thin(s, 128), BlendMode::Multiply);
        assert!(near(half, [139, 89, 30]), "{half:?}");
        // Over nothing there is nothing to mix with.
        assert_eq!(blend([0; 4], s, BlendMode::Multiply), s);
        for m in [BlendMode::Hue, BlendMode::Saturation, BlendMode::Color, BlendMode::Luminosity] {
            let g = blend([90, 90, 90, 255], [90, 90, 90, 255], m);
            assert!(near(g, [90, 90, 90]), "{m:?} {g:?}");
        }
    }
}
