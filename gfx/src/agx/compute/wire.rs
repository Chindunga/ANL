//! How pipelines that draw, passes and groups are written down between a program and its worker (`abi/gpuipc.rs`): in words, one
//! after the other. What is read comes from the other side: whatever it is, it becomes something or `None`, and takes no more
//! memory than some times its length.
use super::{Draw, Pass, With};
use crate::agx::{pipeline::*, render::{Area, ColorSpace, Filter}, Format};
use alloc::vec::Vec;
use core::ops::Range;

struct Out(Vec<u8>);
impl Out {
    fn u(&mut self, v: u32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn f(&mut self, v: f32) { self.u(v.to_bits()); }
    fn area(&mut self, a: Area) { let (l, t, r, b) = a.bounds(); for v in [l, t, r - l, b - t] { self.u(u32::try_from(v).unwrap_or(u32::MAX)); } }
    fn range(&mut self, r: &Range<u32>) { self.u(r.start); self.u(r.end); }
}
struct In<'a>(&'a [u8]);
impl In<'_> {
    fn u(&mut self) -> Option<u32> { let (w, rest) = self.0.split_first_chunk()?; self.0 = rest; Some(u32::from_le_bytes(*w)) }
    fn f(&mut self) -> Option<f32> { self.u().map(f32::from_bits) }
    fn area(&mut self) -> Option<Area> { Area::new(self.u()? as usize, self.u()? as usize, self.u()? as usize, self.u()? as usize).ok() }
    fn range(&mut self) -> Option<Range<u32>> { Some(self.u()?..self.u()?) }
    fn byte(&mut self) -> Option<u8> { self.u()?.try_into().ok() }
    fn yes(&mut self) -> Option<bool> { match self.u()? { 0 => Some(false), 1 => Some(true), _ => None } }
    /// So many of something that takes `words` at least.
    fn many(&mut self, words: usize) -> Option<usize> { let n = self.u()? as usize; (n <= self.0.len() / 4 / words).then_some(n) }
    fn list<T>(&mut self, words: usize, one: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> { let n = self.many(words)?; (0..n).map(|_| one(self)).collect() }
    fn end<T>(self, v: T) -> Option<T> { self.0.is_empty().then_some(v) }
}
/// The place of `v` in a list of all there are, and back.
fn place<T: PartialEq, const N: usize>(all: [T; N], v: T) -> u32 { all.iter().position(|a| *a == v).unwrap_or(0) as u32 }
fn at<T: Copy, const N: usize>(all: [T; N], n: u32) -> Option<T> { all.get(n as usize).copied() }

const FORMATS: [Format; 3] = [Format::Rgba8, Format::Bgra8, Format::Rgba16F];
const SPACES: [ColorSpace; 2] = [ColorSpace::Encoded, ColorSpace::Srgb];
const TOPOLOGIES: [Topology; 2] = [Topology::Triangles, Topology::Strip];
const CULLS: [Cull; 3] = [Cull::None, Cull::Front, Cull::Back];
const FRONTS: [Front; 2] = [Front::CounterClockwise, Front::Clockwise];
const BLENDS: [ColorBlend; 4] = [ColorBlend::Replace, ColorBlend::Over, ColorBlend::Premultiplied, ColorBlend::Add];
const COMPARES: [Compare; 8] = [Compare::Never, Compare::Less, Compare::Equal, Compare::LessEqual, Compare::Greater, Compare::NotEqual, Compare::GreaterEqual, Compare::Always];
const OPS: [StencilOp; 8] = [StencilOp::Keep, StencilOp::Zero, StencilOp::Replace, StencilOp::IncrementClamp, StencilOp::DecrementClamp, StencilOp::Invert, StencilOp::IncrementWrap, StencilOp::DecrementWrap];
const NUMBERS: [VertexFormat; 18] = {
    use VertexFormat::*;
    [Float(1), Float(2), Float(3), Float(4), Int(1), Int(2), Int(3), Int(4), Uint(1), Uint(2), Uint(3), Uint(4), Unorm8x4, Snorm8x4, Uint8x4, Unorm16x2, Snorm16x2, Float16x2]
};
const FILTERS: [Filter; 2] = [Filter::Nearest, Filter::Linear];
const WRAPS: [Wrap; 4] = [Wrap::Edge, Wrap::Repeat, Wrap::Mirror, Wrap::Border];

const STENCIL: u32 = 1;
const SAMPLES: u32 = 2;
const OTHERS: u32 = 3;

/// What a pipeline draws. (A number of a vertex that there is not, like `Float(5)`, is not said as it is, but refused either way.)
pub fn drawing(d: &Drawing) -> Vec<u8> {
    let mut o = Out(Vec::new());
    for v in [place(FORMATS, d.format), place(SPACES, d.space), place(TOPOLOGIES, d.topology), place(CULLS, d.cull), place(FRONTS, d.front), place(BLENDS, d.blend)] { o.u(v); }
    match d.depth { None => o.u(0), Some(z) => { o.u(1); o.u(place(COMPARES, z.compare)); o.u(z.write.into()); } }
    o.u(d.buffers.len() as u32);
    for b in &d.buffers {
        o.u(b.stride); o.u(b.per_copy.into()); o.u(b.attributes.len() as u32);
        for a in &b.attributes { o.u(a.location); o.u(a.offset); o.u(NUMBERS.iter().position(|n| *n == a.format).map_or(u32::MAX, |n| n as u32)); }
    }
    // (What there was not from the beginning comes at the end, and only if it is there: which it is, and then what.)
    if let Some(s) = d.stencil {
        o.u(STENCIL);
        for m in [s.front, s.back] { o.u(place(COMPARES, m.compare)); for op in [m.fail, m.depth_fail, m.pass] { o.u(place(OPS, op)); } }
        o.u(s.read.into()); o.u(s.write.into());
    }
    if d.samples != Samples::One { o.u(SAMPLES); o.u(d.samples.count() as u32); }
    if !d.others.is_empty() {
        o.u(OTHERS); o.u(d.others.len() as u32);
        for (f, s) in &d.others { o.u(place(FORMATS, *f)); o.u(place(SPACES, *s)); }
    }
    o.0
}
pub fn read_drawing(b: &[u8]) -> Option<Drawing> {
    let mut i = In(b);
    let (format, space, topology, cull, front, blend) = (at(FORMATS, i.u()?)?, at(SPACES, i.u()?)?, at(TOPOLOGIES, i.u()?)?, at(CULLS, i.u()?)?, at(FRONTS, i.u()?)?, at(BLENDS, i.u()?)?);
    let depth = if i.yes()? { Some(Depth { compare: at(COMPARES, i.u()?)?, write: i.yes()? }) } else { None };
    let buffers = i.list(3, |i| Some(VertexBuffer { stride: i.u()?, per_copy: i.yes()?, attributes: i.list(3, |i| Some(Attribute { location: i.u()?, offset: i.u()?, format: at(NUMBERS, i.u()?)? }))? }))?;
    let marking = |i: &mut In| Some(StencilFace { compare: at(COMPARES, i.u()?)?, fail: at(OPS, i.u()?)?, depth_fail: at(OPS, i.u()?)?, pass: at(OPS, i.u()?)? });
    let (mut stencil, mut samples, mut others) = (None, Samples::One, Vec::new());
    while !i.0.is_empty() {
        match i.u()? {
            STENCIL if stencil.is_none() => stencil = Some(Stencil { front: marking(&mut i)?, back: marking(&mut i)?, read: i.byte()?, write: i.byte()? }),
            SAMPLES if samples == Samples::One && i.u()? == 4 => samples = Samples::Four,
            OTHERS if others.is_empty() => others = i.list(2, |i| Some((at(FORMATS, i.u()?)?, at(SPACES, i.u()?)?)))?,
            _ => return None,
        }
    }
    Some(Drawing { buffers, topology, cull, front, depth, stencil, blend, space, format, others, samples })
}

pub fn pass(p: &Pass) -> Vec<u8> {
    let mut o = Out(Vec::new());
    o.u(p.target); o.u(p.depth_image.unwrap_or(0)); o.area(p.area); o.u(place(SPACES, p.space));
    match p.color { Load::Keep => o.u(0), Load::Clear(c) => { o.u(1); for v in c { o.f(v); } } }
    match p.depth { Load::Keep => o.u(0), Load::Clear(z) => { o.u(1); o.f(z); } }
    o.u(p.draws.len() as u32);
    for d in &p.draws {
        o.u(d.pipeline); o.u(d.group.unwrap_or(0));
        let v = &d.viewport;
        for v in [v.x, v.y, v.width, v.height, v.near, v.far] { o.f(v); }
        match d.scissor { None => o.u(0), Some(s) => { o.u(1); o.area(s); } }
        o.range(&d.range); o.range(&d.copies); o.u(d.base_vertex as u32);
        match d.indices { None => o.u(0), Some((b, at, f)) => { o.u(b); o.u(at); o.u((f == IndexFormat::U32).into()); } }
        o.u(d.vertices.len() as u32);
        for v in &d.vertices { o.u(v.0); o.u(v.1); }
        o.u(d.push.len() as u32);
        o.0.extend_from_slice(&d.push);
        o.0.resize(o.0.len().next_multiple_of(4), 0);
    }
    // (Marks, then images beside the first, then where counts are: each only if there is something of it, or of what comes after.)
    let counted = p.draws.iter().any(|d| d.counts.is_some());
    if p.stencil != Load::Keep || p.draws.iter().any(|d| d.mark != 0) || !p.others.is_empty() || counted {
        match p.stencil { Load::Keep => o.u(0), Load::Clear(m) => { o.u(1); o.u(m.into()); } }
        for d in &p.draws { o.u(d.mark.into()); }
    }
    if !p.others.is_empty() || counted {
        o.u(p.others.len() as u32);
        for t in &p.others {
            o.u(t.image); o.u(place(SPACES, t.space));
            match t.color { Load::Keep => o.u(0), Load::Clear(c) => { o.u(1); for v in c { o.f(v); } } }
        }
    }
    if counted { for d in &p.draws { let (b, at, many) = d.counts.unwrap_or((0, 0, 0)); o.u(b); o.u(at); o.u(many); } }
    o.0
}
/// (0 is the number of nothing.)
fn some(id: u32) -> Option<u32> { (id != 0).then_some(id) }
pub fn read_pass(b: &[u8]) -> Option<Pass> {
    let mut i = In(b);
    let (target, depth_image, area, space) = (i.u()?, some(i.u()?), i.area()?, at(SPACES, i.u()?)?);
    let color = |i: &mut In| Some(if i.yes()? { Load::Clear([i.f()?, i.f()?, i.f()?, i.f()?]) } else { Load::Keep });
    let first = color(&mut i)?;
    let depth = if i.yes()? { Load::Clear(i.f()?) } else { Load::Keep };
    let mut draws = i.list(17, |i| {
        let (pipeline, group) = (i.u()?, some(i.u()?));
        let viewport = Viewport { x: i.f()?, y: i.f()?, width: i.f()?, height: i.f()?, near: i.f()?, far: i.f()? };
        let scissor = if i.yes()? { Some(i.area()?) } else { None };
        let (range, copies, base_vertex) = (i.range()?, i.range()?, i.u()? as i32);
        let indices = match some(i.u()?) { None => None, Some(b) => Some((b, i.u()?, if i.yes()? { IndexFormat::U32 } else { IndexFormat::U16 })) };
        let vertices = i.list(2, |i| Some((i.u()?, i.u()?)))?;
        let n = i.u()? as usize;
        let (push, rest) = i.0.split_at_checked(n.checked_next_multiple_of(4)?)?;
        i.0 = rest;
        Some(Draw { pipeline, group, push: push[..n].into(), vertices, indices, range, copies, base_vertex, viewport, scissor, mark: 0, counts: None })
    })?;
    let mut stencil = Load::Keep;
    if !i.0.is_empty() {
        if i.yes()? { stencil = Load::Clear(i.byte()?); }
        for d in &mut draws { d.mark = i.byte()?; }
    }
    let others = if i.0.is_empty() { Vec::new() } else { i.list(3, |i| Some(Other { image: i.u()?, space: at(SPACES, i.u()?)?, color: color(i)? }))? };
    if !i.0.is_empty() { for d in &mut draws { let (b, at, many) = (some(i.u()?), i.u()?, i.u()?); d.counts = b.map(|b| (b, at, many)); } }
    i.end(Pass { target, depth_image, area, color: first, space, others, depth, stencil, draws })
}

/// Bytes of one thing of a group.
pub const WITH: usize = 20;
/// The things for the bindings of a pipeline: for each its set, its binding, what it is, its number, and how it is read.
pub fn group(with: &[(u32, u32, With)]) -> Vec<u8> {
    let sampler = |s: Sampler| place(FILTERS, s.filter) << 1 | place(WRAPS, s.wrap[0]) << 2 | place(WRAPS, s.wrap[1]) << 4 | place(FILTERS, s.between) << 6;
    let mut o = Out(Vec::new());
    for &(set, binding, w) in with {
        let (what, id, how) = match w {
            With::Buffer(b) => (0, b, 0), With::Texture(i, s) => (1, i, place(SPACES, s)), With::Sampler(x) => (2, 0, sampler(x)),
            With::TextureAndSampler(i, s, x) => (3, i, place(SPACES, s) | sampler(x)), With::Image(i) => (4, i, 0),
        };
        for v in [set, binding, what, id, how] { o.u(v); }
    }
    o.0
}
pub fn read_group(b: &[u8]) -> Option<Vec<(u32, u32, With)>> {
    let mut i = In(b);
    let mut all = Vec::new();
    while !i.0.is_empty() {
        let (set, binding, what, id, how) = (i.u()?, i.u()?, i.u()?, i.u()?, i.u()?);
        let (space, sampler) = (at(SPACES, how & 1)?, Sampler { filter: at(FILTERS, how >> 1 & 1)?, wrap: [at(WRAPS, how >> 2 & 3)?, at(WRAPS, how >> 4 & 3)?], between: at(FILTERS, how >> 6)? });
        all.push((set, binding, match what { 0 => With::Buffer(id), 1 => With::Texture(id, space), 2 => With::Sampler(sampler), 3 => With::TextureAndSampler(id, space, sampler), 4 => With::Image(id), _ => return None }));
    }
    Some(all)
}
