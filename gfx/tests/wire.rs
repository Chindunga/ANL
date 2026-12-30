//! What is written down for a GPU worker (`agx::compute::wire`) is read as it was, and anything else harms nothing.
use aurora_gfx::agx::{compute::{wire, Draw, Pass, With}, pipeline::*, render::{Area, ColorSpace, Filter}, Format};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 16) as u32 }
    fn of<T: Copy>(&mut self, all: &[T]) -> T { all[self.next() as usize % all.len()] }
    fn list<T>(&mut self, most: u32, f: impl Fn(&mut Self) -> T) -> Vec<T> { (0..self.next() % (most + 1)).map(|_| f(self)).collect() }
    fn yes(&mut self) -> bool { self.next() % 2 == 0 }
    fn maybe<T>(&mut self, f: impl Fn(&mut Self) -> T) -> Option<T> { if self.yes() { Some(f(self)) } else { None } }
    fn f(&mut self) -> f32 { self.next() as i32 as f32 / 1000.0 }
    fn id(&mut self) -> u32 { self.next() % 300 + 1 }
    fn space(&mut self) -> ColorSpace { self.of(&[ColorSpace::Encoded, ColorSpace::Srgb]) }
    fn area(&mut self) -> Area { Area::new(self.next() as usize % 900, self.next() as usize % 900, self.next() as usize % 900 + 1, self.next() as usize % 900 + 1).unwrap() }
    fn sampler(&mut self) -> Sampler { let w = [Wrap::Edge, Wrap::Repeat, Wrap::Mirror, Wrap::Border]; Sampler { filter: self.of(&[Filter::Nearest, Filter::Linear]), wrap: [self.of(&w), self.of(&w)], between: self.of(&[Filter::Nearest, Filter::Linear]) } }
}
const COMPARES: [Compare; 8] = [Compare::Never, Compare::Less, Compare::Equal, Compare::LessEqual, Compare::Greater, Compare::NotEqual, Compare::GreaterEqual, Compare::Always];
fn face(r: &mut Rng) -> StencilFace {
    let ops = [StencilOp::Keep, StencilOp::Zero, StencilOp::Replace, StencilOp::IncrementClamp, StencilOp::DecrementClamp, StencilOp::Invert, StencilOp::IncrementWrap, StencilOp::DecrementWrap];
    StencilFace { compare: r.of(&COMPARES), fail: r.of(&ops), depth_fail: r.of(&ops), pass: r.of(&ops) }
}
fn drawing(r: &mut Rng) -> Drawing {
    use VertexFormat::*;
    let formats = [Float(1), Float(4), Int(2), Uint(3), Uint(1), Unorm8x4, Snorm8x4, Uint8x4, Unorm16x2, Snorm16x2, Float16x2];
    Drawing {
        buffers: r.list(3, |r| VertexBuffer { stride: r.next(), per_copy: r.yes(), attributes: r.list(4, |r| Attribute { location: r.next(), offset: r.next(), format: r.of(&formats) }) }),
        topology: r.of(&[Topology::Triangles, Topology::Strip]), cull: r.of(&[Cull::None, Cull::Front, Cull::Back]), front: r.of(&[Front::CounterClockwise, Front::Clockwise]),
        depth: r.maybe(|r| Depth { compare: r.of(&COMPARES), write: r.yes() }), stencil: r.maybe(|r| Stencil { front: face(r), back: face(r), read: r.next() as u8, write: r.next() as u8 }), blend: r.of(&[ColorBlend::Replace, ColorBlend::Over, ColorBlend::Premultiplied, ColorBlend::Add]),
        space: r.space(), format: r.of(&[Format::Rgba8, Format::Bgra8, Format::Rgba16F]), samples: r.of(&[Samples::One, Samples::Four]),
        others: if r.yes() { r.list(3, |r| (r.of(&[Format::Rgba8, Format::Bgra8, Format::Rgba16F]), r.space())) } else { vec![] },
    }
}
fn pass(r: &mut Rng) -> Pass {
    // (Some have no marks at all.)
    let marks = if r.yes() { 255 } else { 0 };
    let draw = move |r: &mut Rng| Draw {
        pipeline: r.id(), group: r.maybe(Rng::id), push: r.list(40, |r| r.next() as u8), vertices: r.list(3, |r| (r.id(), r.next())), indices: r.maybe(|r| (r.id(), r.next(), r.of(&[IndexFormat::U16, IndexFormat::U32]))),
        range: r.next()..r.next(), copies: r.next()..r.next(), base_vertex: r.next() as i32, viewport: Viewport { x: r.f(), y: r.f(), width: r.f(), height: r.f(), near: r.f(), far: r.f() }, scissor: r.maybe(Rng::area), mark: r.next() as u8 & marks, counts: if marks > 0 && r.next().is_multiple_of(4) { Some((r.id(), r.next(), r.next())) } else { None },
    };
    let color = |r: &mut Rng| if r.yes() { Load::Clear([r.f(), r.f(), r.f(), r.f()]) } else { Load::Keep };
    let others = if r.yes() { r.list(4, |r| Other { image: r.id(), color: color(r), space: r.space() }) } else { vec![] };
    Pass { target: r.id(), depth_image: r.maybe(Rng::id), area: r.area(), color: color(r), space: r.space(), others,
        depth: if r.yes() { Load::Clear(r.f()) } else { Load::Keep }, stencil: if marks > 0 && r.yes() { Load::Clear(r.next() as u8) } else { Load::Keep }, draws: r.list(5, draw) }
}
fn group(r: &mut Rng) -> Vec<(u32, u32, With)> {
    r.list(12, |r| (r.next(), r.next(), match r.next() % 5 { 0 => With::Buffer(r.id()), 1 => With::Texture(r.id(), r.space()), 2 => With::Sampler(r.sampler()), 3 => With::TextureAndSampler(r.id(), r.space(), r.sampler()), _ => With::Image(r.id()) }))
}

#[test]
fn what_is_written_is_read_as_it_was() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..2000 {
        let (d, p, g) = (drawing(&mut r), pass(&mut r), group(&mut r));
        assert_eq!(wire::read_drawing(&wire::drawing(&d)), Some(d));
        assert_eq!(wire::read_pass(&wire::pass(&p)), Some(p));
        assert_eq!(wire::group(&g).len(), g.len() * wire::WITH);
        assert_eq!(wire::read_group(&wire::group(&g)), Some(g));
    }
}

/// Programs built before there were marks, samples and several images (SDK 1.25) say nothing of them, and are heard; what says nothing of them is as it was then.
#[test]
fn without_marks_it_is_as_before_there_were_any() {
    let mut r = Rng(11);
    for _ in 0..500 {
        let (d, p) = (drawing(&mut r), pass(&mut r));
        let (old, before) = (Drawing { stencil: None, samples: Samples::One, others: vec![], ..d.clone() }, Pass { stencil: Load::Keep, others: vec![], draws: p.draws.iter().map(|d| Draw { mark: 0, counts: None, ..d.clone() }).collect(), ..p.clone() });
        let (all, said) = (wire::drawing(&d), wire::drawing(&old));
        assert_eq!(all[..said.len()], said);
        assert_eq!(all.len() - said.len(), if d.stencil.is_some() { 44 } else { 0 } + if d.samples == Samples::Four { 8 } else { 0 } + if d.others.is_empty() { 0 } else { 8 + 8 * d.others.len() });
        assert_eq!(wire::read_drawing(&said), Some(old));
        let (all, said) = (wire::pass(&p), wire::pass(&before));
        assert_eq!(all[..said.len()], said);
        assert_eq!(all.len() > said.len(), p != before);
        assert_eq!(wire::read_pass(&said), Some(before));
    }
}

#[test]
fn whatever_comes_is_something_or_nothing() {
    let mut r = Rng(7);
    let (mut some, mut none) = (0, 0);
    for _ in 0..4000 {
        for (mut b, read) in [
            (wire::drawing(&drawing(&mut r)), (|b| wire::read_drawing(b).map(|d| wire::drawing(&d))) as fn(&[u8]) -> Option<Vec<u8>>),
            (wire::pass(&pass(&mut r)), |b| wire::read_pass(b).map(|p| wire::pass(&p))),
            (wire::group(&group(&mut r)), |b| wire::read_group(b).map(|g| wire::group(&g))),
        ] {
            // Cut off or with more behind it, it is nothing. (A shorter group is another group.)
            if b.len() > 4 { let _ = read(&b[..b.len() - 4]); let _ = read(&b[..r.next() as usize % b.len()]); }
            for _ in 0..1 + r.next() % 3 { if b.is_empty() { break; } let at = r.next() as usize % b.len(); b[at] = if r.yes() { r.next() as u8 } else { b[at] ^ 1 }; }
            match read(&b) { Some(again) => { some += 1; assert!(again.len() <= b.len()); } None => none += 1 }
        }
    }
    assert!(some > 1000 && none > 1000, "{some} were something, {none} nothing");
    // A great number of draws that are not there takes no memory.
    let mut b = wire::pass(&Pass { draws: vec![], stencil: Load::Keep, others: vec![], ..pass(&mut r) });
    let n = b.len();
    b[n - 4..].fill(0xFF);
    assert_eq!(wire::read_pass(&b), None);
}
