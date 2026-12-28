//! AuroraOS: colour profiles (ICC.1 versions 2 and 4) by code of its own, in place of `moxcms`, which needs the standard library.
//!
//! What a PDF has them for is one direction only: from the document's grey, RGB, CMYK or Lab to sRGB on a screen, eight bits a
//! component. So a profile is read once into a small table: for grey one of 256 bytes; for RGB with curves and a matrix the curves
//! and the matrix; for all others the corners of the profile's own grid, already in sRGB, between which it goes in straight lines.
use super::{ToLuma, ToRgb};
#[allow(unused_imports)]
use crate::math::Real;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::fmt::{Debug, Formatter};

/// From linear light, 0 to 4095, to an sRGB byte.
static ENCODED: spin::Lazy<Box<[u8; 4096]>> = spin::Lazy::new(|| {
    let mut t = Box::new([0; 4096]);
    for (i, b) in t.iter_mut().enumerate() {
        let v = i as f32 / 4095.0;
        *b = ((if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0 + 0.5) as u8;
    }
    t
});
fn encode(v: f32) -> u8 { ENCODED[(v.clamp(0.0, 1.0) * 4095.0 + 0.5) as usize & 4095] }

/// The white all profiles meet at (D50).
const WHITE: [f32; 3] = [0.9642, 1.0, 0.8249];
/// From XYZ with that white to linear sRGB.
const TO_SRGB: [[f32; 3]; 3] = [[3.133_856, -1.616_866_7, -0.490_614_6], [-0.978_768_4, 1.916_141_5, 0.033_454], [0.071_945_3, -0.228_991_4, 1.405_242_7]];
fn times(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] { [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2]) }
fn from_xyz(xyz: [f32; 3]) -> [u8; 3] { times(&TO_SRGB, xyz).map(encode) }
pub(super) fn from_lab(l: f32, a: f32, b: f32) -> [u8; 3] {
    let y = (l + 16.0) / 116.0;
    let f = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (t - 16.0 / 116.0) * (108.0 / 841.0) };
    from_xyz([WHITE[0] * f(y + a / 500.0), WHITE[1] * f(y), WHITE[2] * f(y - b / 200.0)])
}

/// A curve of a profile: what 0 to 1 becomes.
enum Curve { Same, Table(Vec<u16>), Formula { g: f32, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32 } }
impl Curve {
    fn at(&self, x: f32) -> f32 {
        match self {
            Curve::Same => x,
            Curve::Table(t) => between(x, t.len(), |i| t[i] as f32 / 65535.0),
            Curve::Formula { g, a, b, c, d, e, f } => if x >= *d { (a * x + b).max(0.0).powf(*g) + e } else { c * x + f },
        }
    }
}
/// The value at `x` (0 to 1) of a table with `n` of them, at least 2.
fn between(x: f32, n: usize, v: impl Fn(usize) -> f32) -> f32 {
    let p = x.clamp(0.0, 1.0) * (n - 1) as f32;
    let i = (p as usize).min(n - 2);
    let t = p - i as f32;
    v(i) + (v(i + 1) - v(i)) * t
}

struct Bytes<'a>(&'a [u8]);
impl<'a> Bytes<'a> {
    fn u8(&self, at: usize) -> Option<usize> { self.0.get(at).map(|b| *b as usize) }
    fn u16(&self, at: usize) -> Option<u16> { Some(u16::from_be_bytes(self.0.get(at..at.checked_add(2)?)?.try_into().ok()?)) }
    fn u32(&self, at: usize) -> Option<usize> { Some(u32::from_be_bytes(self.0.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize) }
    fn fixed(&self, at: usize) -> Option<f32> { Some(self.u32(at)? as u32 as i32 as f32 / 65536.0) }
    fn xyz(&self, at: usize) -> Option<[f32; 3]> { Some([self.fixed(at)?, self.fixed(at + 4)?, self.fixed(at + 8)?]) }
    fn from(&self, at: usize) -> Option<Bytes<'a>> { Some(Bytes(self.0.get(at..)?)) }
    fn tag(&self, name: &[u8; 4]) -> Option<Bytes<'a>> {
        let n = self.u32(128)?.min(100);
        let at = (0..n).map(|i| 132 + i * 12).find(|at| self.0.get(*at..*at + 4) == Some(name))?;
        let (from, len) = (self.u32(at + 4)?, self.u32(at + 8)?);
        Some(Bytes(self.0.get(from..from.checked_add(len)?)?))
    }
    /// A curve, and how many bytes it has.
    fn curve(&self) -> Option<(Curve, usize)> {
        match self.0.get(..4)? {
            b"curv" => {
                let n = self.u32(8)?;
                if n > 65536 { return None; }
                Some((match n {
                    0 => Curve::Same,
                    1 => Curve::Formula { g: self.u16(12)? as f32 / 256.0, a: 1.0, b: 0.0, c: 0.0, d: 0.0, e: 0.0, f: 0.0 },
                    _ => Curve::Table(self.table16(12, n)?),
                }, 12 + 2 * n))
            }
            b"para" => {
                let p = |i: usize| self.fixed(12 + 4 * i);
                let (kind, g) = (self.u16(8)?, p(0)?);
                let (mut a, mut b, mut c, mut d, mut e, mut f) = (1.0, 0.0, 0.0, 0.0, 0.0, 0.0);
                if kind >= 1 { (a, b) = (p(1)?, p(2)?); if a == 0.0 { return None; } d = -b / a; }
                if kind == 2 { (e, f) = (p(3)?, p(3)?); }
                if kind >= 3 { (c, d) = (p(3)?, p(4)?); }
                if kind == 4 { (e, f) = (p(5)?, p(6)?); }
                let n = [1, 3, 4, 5, 7].get(kind as usize)?;
                Some((Curve::Formula { g, a, b, c, d, e, f }, 12 + 4 * n))
            }
            _ => None,
        }
    }
    /// `n` curves, one after the other, each from a place that divides by four.
    fn curves(&self, n: usize) -> Option<Vec<Curve>> {
        let mut at = 0;
        (0..n).map(|_| { let (c, len) = self.from(at)?.curve()?; at += len.next_multiple_of(4); Some(c) }).collect()
    }
    fn table16(&self, at: usize, n: usize) -> Option<Vec<u16>> { Some(self.0.get(at..at + 2 * n)?.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect()) }
    fn table8(&self, at: usize, n: usize) -> Option<Vec<u16>> { Some(self.0.get(at..at + n)?.iter().map(|b| *b as u16 * 257).collect()) }
}

/// Corners of a grid: how many there are along each component, and their colours. Where a component's byte is on it.
struct Grid { n: usize, side: [usize; 4], place: Vec<[f32; 256]>, node: Vec<[u8; 3]> }
impl Grid {
    /// `lut8` and `lut16`, as most profiles for printing have them, and `lutAToB` of version 4.
    fn read(t: Bytes<'_>, n: usize, lab: bool) -> Option<Grid> {
        let sizes = |side: &[usize]| side.iter().try_fold(1usize, |a, s| if *s < 2 { None } else { a.checked_mul(*s) }).filter(|n| *n <= 4_000_000);
        if (t.u8(8)?, t.u8(9)?) != (n, 3) { return None; }
        let mut side = [1; 4];
        let kind = t.0.get(..4)?;
        let (input, clut, output, mid, legacy): (Vec<Curve>, Vec<u16>, Vec<Curve>, Option<(Vec<Curve>, [[f32; 3]; 3], [f32; 3])>, bool);
        match kind {
            b"mft1" | b"mft2" => {
                side[..n].fill(t.u8(10)?);
                let wide = kind == b"mft2";
                let (ins, outs, mut at) = if wide { (t.u16(48)? as usize, t.u16(50)? as usize, 52) } else { (256, 256, 48) };
                if !(2..=4096).contains(&ins) || !(2..=4096).contains(&outs) { return None; }
                let mut take = |k: usize| { let v = if wide { t.table16(at, k) } else { t.table8(at, k) }; at += if wide { 2 * k } else { k }; v };
                let i = take(n * ins)?;
                input = i.chunks(ins).map(|c| Curve::Table(c.to_vec())).collect();
                clut = take(sizes(&side[..n])? * 3)?;
                let o = take(3 * outs)?;
                output = o.chunks(outs).map(|c| Curve::Table(c.to_vec())).collect();
                (mid, legacy) = (None, wide);
            }
            b"mAB " => {
                let at = |k: usize| t.u32(k).filter(|o| *o != 0).and_then(|o| t.from(o));
                output = at(12)?.curves(3)?;
                mid = match (at(16), at(20)) {
                    (Some(m), Some(c)) => { let r = |i: usize| m.xyz(12 * i); Some((c.curves(3)?, [r(0)?, r(1)?, r(2)?], r(3)?)) }
                    _ => None,
                };
                let c = at(24)?;
                for (i, s) in side[..n].iter_mut().enumerate() { *s = c.u8(i)?; }
                let k = sizes(&side[..n])? * 3;
                clut = match c.u8(16)? { 1 => c.table8(20, k)?, 2 => c.table16(20, k)?, _ => return None };
                input = at(28)?.curves(n)?;
                legacy = false;
            }
            _ => return None,
        }
        let node = clut.chunks_exact(3).map(|c| {
            let mut v = [0, 1, 2].map(|i| c[i] as f32 / 65535.0);
            if let Some((curves, m, add)) = &mid { v = times(m, [0, 1, 2].map(|i| curves[i].at(v[i]))); for i in 0..3 { v[i] += add[i]; } }
            let v = [0, 1, 2].map(|i| output[i].at(v[i]));
            if !lab { return from_xyz(v.map(|v| v * (65535.0 / 32768.0))); }
            // Sixteen bits of `lut16` have 100 and 127 where the upper byte is full; all others where all bits are set.
            let v = if legacy { v.map(|v| v * (65535.0 / 65280.0)) } else { v };
            from_lab(v[0] * 100.0, v[1] * 255.0 - 128.0, v[2] * 255.0 - 128.0)
        }).collect();
        let place = (0..n).map(|i| core::array::from_fn(|b| input[i].at(b as f32 / 255.0).clamp(0.0, 1.0) * (side[i] - 1) as f32)).collect();
        Some(Grid { n, side, place, node })
    }
    fn at(&self, c: &[u8]) -> [u8; 3] {
        // The corners around it, with how much each counts.
        let mut around = [(0usize, 1.0f32); 16];
        let mut k = 1;
        for i in 0..self.n {
            let p = self.place[i][c[i] as usize];
            let low = (p as usize).min(self.side[i] - 2);
            let t = p - low as f32;
            for j in 0..k { let (at, w) = around[j]; let at = at * self.side[i] + low; around[j] = (at, w * (1.0 - t)); around[j + k] = (at + 1, w * t); }
            k *= 2;
        }
        let mut sum = [0.5f32; 3];
        for (at, w) in &around[..k] { if *w > 0.0 { let n = self.node[*at]; for i in 0..3 { sum[i] += n[i] as f32 * w; } } }
        sum.map(|v| v as u8)
    }
}

enum Kind {
    Gray(Box<[u8; 256]>),
    /// What each byte is in linear light, and from there to linear sRGB.
    Matrix([Box<[f32; 256]>; 3], [[f32; 3]; 3]),
    Grid(Grid),
    Lab,
}
struct Profile { n: usize, is_srgb: bool, is_lab: bool, kind: Kind }

/// A colour profile.
#[derive(Clone)]
pub(crate) struct ICCProfile(Rc<Profile>);
impl Debug for ICCProfile { fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result { f.write_str("ICCColor {..}") } }

fn read(profile: &[u8], n: usize) -> Option<Kind> {
    let p = Bytes(profile);
    let (space, pcs) = (p.0.get(16..20)?, p.0.get(20..24)?);
    if space != match n { 1 => b"GRAY", 3 if space == b"Lab " => b"Lab ", 3 => b"RGB ", 4 => b"CMYK", _ => return None } { return None; }
    if space == b"Lab " { return Some(Kind::Lab); }
    let lab = match pcs { b"Lab " => true, b"XYZ " => false, _ => return None };
    if n == 1 {
        let c = p.tag(b"kTRC")?.curve()?.0;
        return Some(Kind::Gray(Box::new(core::array::from_fn(|i| {
            let v = c.at(i as f32 / 255.0);
            // With Lab in the middle the curve is of L.
            if lab { from_lab(v * 100.0, 0.0, 0.0)[1] } else { encode(v) }
        }))));
    }
    if let Some(g) = p.tag(b"A2B0").or_else(|| p.tag(b"A2B1")).and_then(|t| Grid::read(t, n, lab)) { return Some(Kind::Grid(g)); }
    if n != 3 || lab { return None; }
    let c = |t: &[u8; 4]| p.tag(t)?.xyz(8);
    let (r, g, b) = (c(b"rXYZ")?, c(b"gXYZ")?, c(b"bXYZ")?);
    let columns = [0, 1, 2].map(|i| [r[i], g[i], b[i]]);
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() { for (j, v) in row.iter_mut().enumerate() { *v = (0..3).map(|k| TO_SRGB[i][k] * columns[k][j]).sum(); } }
    let curve = |t: &[u8; 4]| -> Option<Box<[f32; 256]>> { let c = p.tag(t)?.curve()?.0; Some(Box::new(core::array::from_fn(|i| c.at(i as f32 / 255.0)))) };
    Some(Kind::Matrix([curve(b"rTRC")?, curve(b"gTRC")?, curve(b"bTRC")?], m))
}

impl ICCProfile {
    pub(super) fn new(profile: &[u8], number_components: usize) -> Option<Self> {
        let kind = read(profile, number_components)?;
        let is_lab = matches!(kind, Kind::Lab);
        Some(Self(Rc::new(Profile { n: number_components, is_srgb: profile.get(52..56) == Some(b"sRGB"), is_lab, kind })))
    }
    pub(super) fn number_components(&self) -> usize { self.0.n }
    pub(super) fn is_srgb(&self) -> bool { self.0.is_srgb }
    pub(super) fn is_lab(&self) -> bool { self.0.is_lab }
    fn one(&self, c: &[u8]) -> [u8; 3] { self.0.kind.one(c) }
}
impl Kind {
    fn one(&self, c: &[u8]) -> [u8; 3] {
        match self {
            Kind::Gray(t) => [t[c[0] as usize]; 3],
            Kind::Matrix(t, m) => times(m, [0, 1, 2].map(|i| t[i][c[i] as usize])).map(encode),
            Kind::Grid(g) => g.at(c),
            Kind::Lab => from_lab(c[0] as f32 * (100.0 / 255.0), c[1] as f32 - 128.0, c[2] as f32 - 128.0),
        }
    }
}

/// The colours of `input`, `n` bytes each. Neighbours are often the same.
pub(super) fn convert(n: usize, input: &[u8], output: &mut [u8], one: impl Fn(&[u8]) -> [u8; 3]) {
    let mut last: (&[u8], [u8; 3]) = (&[], [0; 3]);
    for (i, o) in input.chunks_exact(n).zip(output.chunks_exact_mut(3)) {
        if last.0 != i { last = (i, one(i)); }
        o.copy_from_slice(&last.1);
    }
}

impl ToRgb for ICCProfile {
    fn convert(&self, input: &[u8], output: &mut [u8]) -> Option<()> { convert(self.0.n, input, output, |c| self.one(c)); Some(()) }
    fn convert_in_place(&self, input: &mut [u8]) -> Option<()> {
        if self.0.n != 3 { return None; }
        if self.is_srgb() { return Some(()); }
        let mut last = ([0; 3], self.one(&[0; 3]));
        for c in input.chunks_exact_mut(3) {
            if last.0 != *c { last.0.copy_from_slice(c); last.1 = self.one(c); }
            c.copy_from_slice(&last.1);
        }
        Some(())
    }
}
impl ToLuma for ICCProfile {
    fn to_luma(&self, input: &mut [u8]) -> Option<()> {
        let Kind::Gray(t) = &self.0.kind else { return None };
        for v in input { *v = t[*v as usize]; }
        Some(())
    }
}

/// CMYK of no profile in particular: as the usual coated paper takes it.
pub(super) static CMYK: spin::Lazy<Option<CmykGrid>> = spin::Lazy::new(|| match read(include_bytes!("../../assets/CGATS001Compat-v2-micro.icc"), 4)? { Kind::Grid(g) => Some(CmykGrid(g)), _ => None });
pub(super) struct CmykGrid(Grid);
impl CmykGrid { pub(super) fn convert(&self, input: &[u8], output: &mut [u8]) { convert(4, input, output, |c| self.0.at(c)); } }
