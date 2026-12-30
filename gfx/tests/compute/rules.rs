//! What a program may count on when it draws, whether a device does the work or the processor: asked of a [`Worker`] of either
//! kind, and answered by both in the same way.
use crate::{jobs::{floats, spirv, words}, run::{all, filled, pixels}};
use aurora_gfx::agx::{abilities::Abilities, halves, level_size, compute::{Draw, Error, Limits, Pass, With, Worker}, pipeline::*, render::{Area, ColorSpace, Filter}, venus::device::{Holds, Host, Use}, Format};
use std::fmt::Debug;

const RGBA: Holds = Holds::Color(Format::Rgba8);
const BGRA: Holds = Holds::Color(Format::Bgra8);
const HALVES: Holds = Holds::Color(Format::Rgba16F);
/// The size of every picture here, and less than all of one.
const SIZE: (u32, u32) = (16, 12);
const NEAREST: Sampler = Sampler::new(Filter::Nearest, Wrap::Edge);
fn part(l: usize, t: usize, r: usize, b: usize) -> Area { Area::new(l, t, r - l, b - t).unwrap() }
/// The colour at a place.
fn at(p: &[u8], x: u32, y: u32) -> [u8; 4] { p[((y * SIZE.0 + x) * 4) as usize..][..4].try_into().unwrap() }

struct Seen { wrong: Vec<String> }
impl Seen {
    fn is<T: PartialEq + Debug>(&mut self, what: &str, got: T, want: T) { if got != want { self.wrong.push(format!("{what}: {got:?}, not {want:?}")); } }
}
/// Corners of two triangles that cover this part of the picture at this depth, in one colour.
fn block((l, t, r, b): (u32, u32, u32, u32), z: f32, color: [f32; 4]) -> Vec<u8> {
    let place = |x: u32, y: u32| [x as f32 * 2.0 / SIZE.0 as f32 - 1.0, y as f32 * 2.0 / SIZE.1 as f32 - 1.0, z, 1.0];
    [(l, t), (r, t), (l, b), (l, b), (r, t), (r, b)].iter().flat_map(|c| floats(&[place(c.0, c.1), color].concat())).collect()
}
fn drawing(depth: Option<Depth>, format: Format, space: ColorSpace) -> Drawing {
    let corner = VertexBuffer { stride: 32, per_copy: false, attributes: [0, 1].map(|n| Attribute { location: n, offset: 16 * n, format: VertexFormat::Float(4) }).to_vec() };
    Drawing { buffers: vec![corner], depth, space, ..Drawing::new(format) }
}
fn pipeline<H: Host>(w: &mut Worker<H>, fragment: &str, how: Drawing) -> Result<u32, Error> { w.render((spirv("plain.vert.o"), "main"), (spirv(fragment), "main"), how) }
fn draw(pipeline: u32, group: Option<u32>, push: Vec<u8>, corners: u32) -> Draw {
    Draw { pipeline, group, push, vertices: vec![(corners, 0)], indices: None, range: 0..6, copies: 0..1, base_vertex: 0, viewport: Viewport::whole(SIZE.0, SIZE.1), scissor: None, mark: 0, counts: None }
}
fn pass(target: u32, depth_image: Option<u32>, color: Load<[f32; 4]>, draws: Vec<Draw>) -> Pass {
    Pass { target, depth_image, area: all(SIZE), color, space: ColorSpace::Encoded, others: vec![], depth: if depth_image.is_some() { Load::Clear(1.0) } else { Load::Keep }, stencil: Load::Keep, draws }
}
const BLACK: Load<[f32; 4]> = Load::Clear([0.0, 0.0, 0.0, 1.0]);

/// What went otherwise than it should. Nothing of it is left behind.
pub fn broken<H: Host>(w: &mut Worker<H>) -> Vec<String> {
    let mut s = Seen { wrong: Vec::new() };
    type Part<H> = fn(&mut Worker<H>, &mut Seen) -> Result<(), Error>;
    let parts: [(&str, Part<H>); 14] = [("abilities", abilities), ("images", images), ("order", order), ("depths", depths), ("stencils", stencils), ("samples", samples), ("targets", targets), ("textures", textures), ("levels", levels), ("floating", floating), ("copies", copies), ("counted", counted), ("marks", marks), ("refusals", refusals)];
    for (name, part) in parts {
        let from = w.last();
        part(w, &mut s).unwrap_or_else(|e| s.wrong.push(format!("{name}: {e:?}")));
        for id in from + 1..=w.last() { let _ = w.drop(id); }
    }
    s.is("what is left", (w.used(), w.used_images()), (0, 0));
    s.wrong
}

/// What it says it can do it can, and no more.
fn abilities<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let (a, all) = (w.abilities(), Abilities::all(w.limits().bytes));
    s.is("no more than AGX lets through, and no less than everywhere", (all.covers(&a), a.covers(&Abilities::BASE)), (true, true));
    if w.device().is_none() { s.is("the processor can do all", a, all); }
    // Images as long as can be, both ways, and one more.
    for (x, y) in [(a.side, 1), (1, a.side)] {
        let i = w.image(x, y, RGBA)?;
        w.drop(i)?;
        let more = |v: u32| if v > 1 { v + 1 } else { v };
        s.is("an image that is too long", w.image(more(x), more(y), RGBA), Err(Error::Limit));
    }
    for (what, most) in [(Use::Uniform, a.uniform_bytes), (Use::Storage, a.storage_bytes)] {
        let b = w.buffer(most.into(), what)?;
        w.drop(b)?;
        s.is("a buffer that is too long", w.buffer(u64::from(most) + 4, what), Err(Error::Limit));
    }
    match w.image(4, 4, Holds::DepthStencil) { Ok(i) => { w.drop(i)?; s.is("marks", a.marks, true) } Err(e) => s.is("no marks", (a.marks, e), (false, Error::Unsupported)) }
    // A shader that asks where its draw begins.
    let p = w.render((spirv("places.vert"), "main"), (spirv("places.frag"), "main"), Drawing::new(Format::Rgba8));
    s.is("where a draw begins", p.map(|p| w.drop(p)), if a.draw_places { Ok(Ok(())) } else { Err(Error::Unsupported) });
    // A texture in as many sizes as it says, of every format.
    let long = 1u32 << (a.sizes - 1).min(11);
    for format in [Format::Rgba8, Format::Bgra8, Format::Rgba16F] {
        let i = w.texture(long, 1, format, a.sizes.min(12))?;
        w.drop(i)?;
    }
    Ok(())
}

/// Images begin clear, and take and give what is put into any part of them.
fn images<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    for holds in [RGBA, BGRA] {
        let i = w.image(SIZE.0, SIZE.1, holds)?;
        s.is("a new image", pixels(w, i, SIZE)? == vec![0; 768], true);
        let data: Vec<u8> = (0..7 * 5 * 4).map(|n| n as u8 + 1).collect();
        w.upload(i, part(9, 3, 16, 8), &data)?;
        let mut back = vec![0; data.len()];
        w.download(i, part(9, 3, 16, 8), &mut back)?;
        s.is("a part of an image", &back, &data);
        let p = pixels(w, i, SIZE)?;
        s.is("beside that part", (at(&p, 8, 3), at(&p, 9, 2), at(&p, 0, 4), at(&p, 9, 3), at(&p, 15, 7), at(&p, 15, 8)), ([0; 4], [0; 4], [0; 4], [1, 2, 3, 4], [137, 138, 139, 140], [0; 4]));
        for (area, n) in [(part(9, 3, 17, 8), 160), (part(0, 0, 1, 13), 52), (part(0, 0, 2, 2), 12)] {
            s.is("beyond an image", (w.upload(i, area, &vec![1; n]), w.download(i, area, &mut vec![1; n])), (Err(Error::Range), Err(Error::Range)));
        }
    }
    let z = w.image(SIZE.0, SIZE.1, Holds::Depth)?;
    s.is("a new depth image", pixels(w, z, SIZE)? == floats(&[1.0; 192]), true);
    s.is("depths put into an image", w.upload(z, part(0, 0, 1, 1), &[0; 4]), Err(Error::Unsupported));
    let b = w.buffer(64, Use::Storage)?;
    s.is("a buffer as an image", w.download(b, part(0, 0, 1, 1), &mut [0; 4]), Err(Error::Unknown));
    s.is("an image as a buffer", w.read(z, 0, &mut [0; 4]), Err(Error::Unknown));
    for (x, y) in [(0, 4), (4, 0), (MAX_SIDE + 1, 1), (1, MAX_SIDE + 1), (MAX_SIDE, MAX_SIDE)] { s.is("an image of no such size", w.image(x, y, RGBA), Err(Error::Limit)); }
    Ok(())
}

/// Clearing and keeping, formats and encodings, the area and the scissor, and that the later draw is over the earlier.
fn order<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let red = filled(w, &block((2, 2, 10, 9), 0.5, [1.0, 0.0, 0.2, 1.0]), Use::Vertex)?;
    let green = filled(w, &block((6, 4, 16, 12), 0.5, [0.0, 0.6, 0.0, 0.4]), Use::Vertex)?;
    for (holds, format) in [(RGBA, Format::Rgba8), (BGRA, Format::Bgra8)] {
        let turned = |c: [u8; 4]| if format == Format::Bgra8 { [c[2], c[1], c[0], c[3]] } else { c };
        let t = w.image(SIZE.0, SIZE.1, holds)?;
        let p = pipeline(w, "plain.frag.o", drawing(None, format, ColorSpace::Encoded))?;
        let light = pipeline(w, "plain.frag.o", drawing(None, format, ColorSpace::Srgb))?;
        let one = |p, v| draw(p, None, words(&[1]), v);
        w.pass(&pass(t, None, Load::Clear([0.2, 0.4, 0.6, 0.8]), vec![one(p, red), one(p, green)]))?;
        let got = pixels(w, t, SIZE)?;
        s.is("two blocks", [(0, 0), (2, 2), (9, 3), (6, 4), (9, 8), (15, 11), (10, 3)].map(|(x, y)| at(&got, x, y)), [[51, 102, 153, 204], [255, 0, 51, 255], [255, 0, 51, 255], [0, 153, 0, 102], [0, 153, 0, 102], [0, 153, 0, 102], [51, 102, 153, 204]].map(turned));
        // Colours as light, in a pass that begins in the other way, and only inside the scissor.
        let mut d = one(light, red);
        d.scissor = Some(part(0, 0, 4, 12));
        w.pass(&pass(t, None, Load::Keep, vec![d, one(p, green)]))?;
        let got = pixels(w, t, SIZE)?;
        s.is("kept, and drawn on as light", [(0, 0), (3, 3), (4, 3), (7, 5)].map(|(x, y)| at(&got, x, y)), [[51, 102, 153, 204], [255, 0, 124, 255], [255, 0, 51, 255], [0, 153, 0, 102]].map(turned));
        // Clearing is for the area only; nothing is drawn outside it.
        w.pass(&Pass { area: part(1, 1, 7, 5), space: ColorSpace::Srgb, ..pass(t, None, Load::Clear([0.2, 0.0, 1.0, 1.0]), vec![one(p, green)]) })?;
        let got = pixels(w, t, SIZE)?;
        s.is("a part of it", [(0, 0), (1, 1), (6, 3), (6, 4), (7, 5), (7, 4)].map(|(x, y)| at(&got, x, y)), [[51, 102, 153, 204], [124, 0, 255, 255], [124, 0, 255, 255], [0, 153, 0, 102], [0, 153, 0, 102], [0, 153, 0, 102]].map(turned));
    }
    Ok(())
}

/// Depths are looked at and written as a pipeline says; one without them draws over everything and leaves them.
fn depths<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let (t, z) = (w.image(SIZE.0, SIZE.1, RGBA)?, w.image(SIZE.0, SIZE.1, Holds::Depth)?);
    let mut all = Vec::new();
    for (depth, block) in [
        (Some(Depth { compare: Compare::Less, write: true }), block((0, 0, 8, 8), 0.5, [1.0, 0.0, 0.0, 1.0])),
        (Some(Depth { compare: Compare::Less, write: true }), block((4, 0, 12, 8), 0.75, [0.0, 1.0, 0.0, 1.0])),
        (None, block((0, 4, 16, 6), 0.25, [0.0, 0.0, 1.0, 1.0])),
        (Some(Depth { compare: Compare::Greater, write: false }), block((0, 0, 16, 5), 0.6, [1.0, 1.0, 1.0, 1.0])),
    ] {
        let p = pipeline(w, "plain.frag", drawing(depth, Format::Rgba8, ColorSpace::Encoded))?;
        all.push(draw(p, None, words(&[0]), filled(w, &block, Use::Vertex)?));
    }
    w.pass(&pass(t, Some(z), BLACK, all.clone()))?;
    let (got, deep) = (pixels(w, t, SIZE)?, pixels(w, z, SIZE)?);
    s.is("the nearest", [(1, 1), (6, 1), (10, 1), (14, 1), (1, 5), (10, 4), (10, 7), (6, 7)].map(|(x, y)| at(&got, x, y)),
        [[255; 4], [255; 4], [0, 255, 0, 255], [0, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255]]);
    s.is("their depths", [(1, 1), (6, 1), (10, 1), (14, 1), (1, 5), (14, 5)].map(|(x, y)| f32::from_le_bytes(at(&deep, x, y))), [0.5, 0.5, 0.75, 1.0, 0.5, 1.0]);
    // Kept for the next pass.
    w.pass(&Pass { depth: Load::Keep, ..pass(t, Some(z), Load::Keep, all[1..2].to_vec()) })?;
    s.is("nothing new", pixels(w, t, SIZE)? == got && pixels(w, z, SIZE)? == deep, true);
    let other = w.image(SIZE.0, SIZE.1 + 1, Holds::Depth)?;
    s.is("depths of another size", w.pass(&pass(t, Some(other), BLACK, vec![])), Err(Error::Target));
    s.is("colours for depths", w.pass(&pass(t, Some(t), BLACK, vec![])), Err(Error::Target));
    s.is("depths for colours", w.pass(&pass(z, None, BLACK, vec![])), Err(Error::Target));
    s.is("no depths", w.pass(&pass(t, None, BLACK, all[..1].to_vec())), Err(Error::Target));
    s.is("depths to clear that are not there", w.pass(&Pass { depth: Load::Clear(1.0), ..pass(t, None, BLACK, vec![]) }), Err(Error::Target));
    s.is("no such depth", w.pass(&Pass { depth: Load::Clear(1.5), ..pass(t, Some(z), BLACK, vec![]) }), Err(Error::Range));
    s.is("after what was refused", pixels(w, t, SIZE)? == got, true);
    Ok(())
}

/// Marks: every way to compare and to change them, by the sides that triangles show, and beside depths.
fn stencils<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let (t, z) = (w.image(SIZE.0, SIZE.1, RGBA)?, w.image(SIZE.0, SIZE.1, Holds::DepthStencil)?);
    s.is("the depths of a new one", pixels(w, z, SIZE)? == floats(&[1.0; 192]), true);
    let (all, left) = (filled(w, &block((0, 0, 16, 12), 0.5, [1.0; 4]), Use::Vertex)?, filled(w, &block((0, 0, 8, 12), 0.5, [0.0, 1.0, 0.0, 1.0]), Use::Vertex)?);
    let near = filled(w, &block((0, 0, 16, 6), 0.25, [0.0, 0.0, 1.0, 1.0]), Use::Vertex)?;
    let with = |w: &mut Worker<H>, stencil: Stencil, depth: Option<Depth>| pipeline(w, "plain.frag.o", Drawing { stencil: Some(stencil), ..drawing(depth, Format::Rgba8, ColorSpace::Encoded) });
    let equal = with(w, Stencil::both(StencilFace { compare: Compare::Equal, ..StencilFace::NONE }), None)?;
    let one = |p, v, mark| Draw { mark, ..draw(p, None, words(&[0]), v) };
    // Where the marks are this one, by what is drawn there and changes none.
    let there = |w: &mut Worker<H>, mark: u8| -> Result<Vec<bool>, Error> {
        w.pass(&Pass { depth: Load::Keep, ..pass(t, Some(z), BLACK, vec![one(equal, all, mark)]) })?;
        Ok(pixels(w, t, SIZE)?.chunks(4).map(|p| p[0] == 255).collect())
    };
    s.is("new marks", there(w, 0)? == vec![true; 192], true);
    let ops: [(StencilOp, fn(u8) -> u8); 8] = [(StencilOp::Keep, |m| m), (StencilOp::Zero, |_| 0), (StencilOp::Replace, |_| 0x5A), (StencilOp::IncrementClamp, |m| m.saturating_add(1)), (StencilOp::DecrementClamp, |m| m.saturating_sub(1)),
        (StencilOp::Invert, |m| !m), (StencilOp::IncrementWrap, |m| m.wrapping_add(1)), (StencilOp::DecrementWrap, |m| m.wrapping_sub(1))];
    let halves = |f: &dyn Fn(bool) -> bool| (0..192).map(|i| f(i % 16 < 8)).collect::<Vec<_>>();
    for (op, does) in ops {
        for write in [255u8, 0x3C] {
            let p = with(w, Stencil { write, ..Stencil::both(StencilFace { pass: op, ..StencilFace::NONE }) }, None)?;
            for m in [0u8, 1, 0x5A, 254, 255] {
                w.pass(&Pass { stencil: Load::Clear(m), ..pass(t, Some(z), BLACK, vec![one(p, left, 0x5A)]) })?;
                let new = m & !write | does(m) & write;
                s.is(&format!("{op:?} of {m} with {write:#x}"), there(w, new)? == halves(&|l| l || m == new), true);
            }
        }
    }
    let compares: [(Compare, fn(u8, u8) -> bool); 8] = [(Compare::Never, |_, _| false), (Compare::Less, |a, b| a < b), (Compare::Equal, |a, b| a == b), (Compare::LessEqual, |a, b| a <= b),
        (Compare::Greater, |a, b| a > b), (Compare::NotEqual, |a, b| a != b), (Compare::GreaterEqual, |a, b| a >= b), (Compare::Always, |_, _| true)];
    for (compare, yes) in compares {
        // (Only the lower half of a mark counts here. What is not drawn is marked, too.)
        let p = with(w, Stencil { read: 15, ..Stencil::both(StencilFace { compare, fail: StencilOp::Zero, ..StencilFace::NONE }) }, None)?;
        for m in [0x12u8, 0x13, 0x74] {
            w.pass(&Pass { stencil: Load::Clear(m), ..pass(t, Some(z), BLACK, vec![one(p, left, 0x53)]) })?;
            let drawn = yes(3, m & 15);
            s.is(&format!("{compare:?} with {m:#x}"), pixels(w, t, SIZE)?.chunks(4).map(|p| p[1] == 255).collect::<Vec<_>>() == halves(&|l| l && drawn), true);
            s.is(&format!("{compare:?} with {m:#x}, after it"), there(w, 0)? == halves(&|l| l && !drawn), true);
        }
    }
    // By side, by depth, and only in the area; and for the pass after it.
    let (front, back) = (StencilFace { depth_fail: StencilOp::Invert, pass: StencilOp::IncrementWrap, ..StencilFace::NONE }, StencilFace { depth_fail: StencilOp::Zero, ..StencilFace::NONE });
    let depth = Some(Depth { compare: Compare::Less, write: true });
    let sides = pipeline(w, "plain.frag.o", Drawing { front: Front::Clockwise, stencil: Some(Stencil { front, back, read: 255, write: 255 }), ..drawing(depth, Format::Rgba8, ColorSpace::Encoded) })?;
    let mut turned = one(sides, left, 0);
    (turned.viewport.y, turned.viewport.height) = (12.0, -12.0);
    let first = pass(t, Some(z), BLACK, vec![one(sides, near, 0), one(sides, all, 0), turned]);
    w.pass(&Pass { stencil: Load::Clear(8), ..first.clone() })?;
    let show = |w: &mut Worker<H>, m| there(w, m).map(|v| [(1, 1), (14, 1), (1, 10), (14, 10)].map(|(x, y)| v[y * 16 + x]));
    // The blue one passes (9), and the white one behind it does not, but passes below (9). The green one, on the left, shows its other side and
    // is behind the blue and not before the white.
    let sides_of = [246, 9, 0].map(|m| show(w, m));
    s.is("by side and depth", sides_of, [Ok([false, true, false, false]), Ok([false, false, false, true]), Ok([true, false, true, false])]);
    let plain = pipeline(w, "plain.frag.o", drawing(depth, Format::Rgba8, ColorSpace::Encoded))?;
    let over = pipeline(w, "plain.frag.o", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    w.pass(&Pass { area: part(0, 0, 4, 12), stencil: Load::Clear(3), ..pass(t, Some(z), Load::Keep, vec![one(plain, near, 0), one(over, all, 9)]) })?;
    s.is("pipelines that leave them", [there(w, 3)?.iter().filter(|m| **m).count(), there(w, 9)?.iter().filter(|m| **m).count()], [48, 48]);
    let no = w.image(SIZE.0, SIZE.1, Holds::Depth)?;
    s.is("no marks", w.pass(&pass(t, Some(no), BLACK, vec![one(equal, all, 0)])), Err(Error::Target));
    s.is("no depths and no marks", w.pass(&pass(t, None, BLACK, vec![one(equal, all, 0)])), Err(Error::Target));
    s.is("marks to clear that are not there", w.pass(&Pass { stencil: Load::Clear(0), ..pass(t, Some(no), BLACK, vec![]) }), Err(Error::Target));
    Ok(())
}

/// Four samples for each pixel: what is covered in part has as much of the colour as of its places are inside, and depths and marks are asked at
/// each of them.
fn samples<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let t = w.image(SIZE.0, SIZE.1, RGBA)?;
    let mut shape = |b, z, c| filled(w, &block(b, z, c), Use::Vertex);
    let (left, near, whole) = (shape((0, 0, 8, 12), 0.5, [1.0, 0.0, 0.0, 1.0])?, shape((0, 0, 16, 6), 0.25, [0.0, 0.0, 1.0, 1.0])?, shape((0, 0, 16, 12), 0.5, [0.0, 1.0, 0.0, 1.0])?);
    let mut with = |f: &dyn Fn(&mut Drawing)| { let mut d = Drawing { samples: Samples::Four, ..drawing(None, Format::Rgba8, ColorSpace::Encoded) }; f(&mut d); pipeline(w, "plain.frag.o", d) };
    let (plain, light) = (with(&|_| {})?, with(&|d| d.space = ColorSpace::Srgb)?);
    let deep = with(&|d| d.depth = Some(Depth { compare: Compare::Less, write: true }))?;
    let (sets, asks) = (with(&|d| d.stencil = Some(Stencil::both(StencilFace { pass: StencilOp::Replace, ..StencilFace::NONE })))?, with(&|d| d.stencil = Some(Stencil::both(StencilFace { compare: Compare::Equal, ..StencilFace::NONE })))?);
    let mixed = with(&|d| d.blend = ColorBlend::Add)?;
    let one = pipeline(w, "plain.frag.o", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    // Moved by a part of a pixel.
    let moved = |p, v, x: f32, y: f32| { let mut d = draw(p, None, words(&[0]), v); (d.viewport.x, d.viewport.y) = (x, y); d };
    let own = |draws| Pass { depth: Load::Clear(1.0), stencil: Load::Clear(0), ..pass(t, None, BLACK, draws) };
    let mut like = |what: &str, got: Vec<[u8; 4]>, want: &[[u8; 4]]| {
        let near = got.len() == want.len() && got.iter().flatten().zip(want.iter().flatten()).all(|(a, b)| a.abs_diff(*b) <= 1);
        s.is(what, if near { Ok(()) } else { Err(got) }, Ok(()));
    };
    let see = |w: &mut Worker<H>, places: &[(u32, u32)]| pixels(w, t, SIZE).map(|p| places.iter().map(|&(x, y)| at(&p, x, y)).collect::<Vec<_>>());
    let red = |v: u8| [v, 0, 0, 255];
    // At 2, 6, 10 and 14 of 16 there is one place each, across and down.
    for (by, first, last) in [(0.0, 4, 0), (0.1, 4, 0), (0.25, 3, 1), (0.5, 2, 2), (0.75, 1, 3), (0.9, 0, 4)] {
        for (space, p, shades) in [(ColorSpace::Encoded, plain, [0, 64, 128, 191, 255]), (ColorSpace::Srgb, light, [0, 137, 188, 225, 255])] {
            w.pass(&Pass { space, ..pass(t, None, BLACK, vec![moved(p, left, by, 0.0)]) })?;
            like(&format!("{by} to the right, {space:?}"), see(w, &[(0, 5), (1, 5), (7, 5), (8, 5), (9, 5)])?, &[red(shades[first]), red(255), red(255), red(shades[last]), red(0)]);
        }
        w.pass(&pass(t, None, BLACK, vec![moved(plain, near, 0.0, by)]))?;
        let blue = |n: usize| [0, 0, [0, 64, 128, 191, 255][n], 255];
        like(&format!("{by} down"), see(w, &[(3, 0), (3, 1), (3, 6), (3, 7)])?, &[blue(first), blue(4), blue(last), blue(0)]);
    }
    // The mean is taken as the pass says, whoever drew last.
    w.pass(&pass(t, None, BLACK, vec![moved(light, left, 0.5, 0.0)]))?;
    like("the mean of numbers", see(w, &[(0, 3), (4, 3)])?, &[red(128), red(255)]);
    w.pass(&Pass { space: ColorSpace::Srgb, ..pass(t, None, BLACK, vec![moved(light, near, 0.0, 0.5), moved(plain, left, 0.5, 0.0)]) })?;
    like("the mean of light", see(w, &[(0, 9), (0, 0), (4, 3), (12, 0), (12, 6)])?, &[red(188), [188, 0, 137, 255], red(255), [0, 0, 188, 255], [0, 0, 188, 255]]);
    // What is behind is seen where the front one leaves places free, and what is marked is there for the next draw; both are gone after the pass.
    for again in 0..2 {
        w.pass(&own(vec![moved(deep, near, 0.0, 0.5), moved(deep, whole, 0.0, 0.0)]))?;
        like(&format!("depths, {again}"), see(w, &[(5, 0), (5, 3), (5, 6), (5, 7)])?, &[[0, 128, 128, 255], [0, 0, 255, 255], [0, 128, 128, 255], [0, 255, 0, 255]]);
        w.pass(&own(vec![Draw { mark: 1, ..moved(sets, left, 0.5, 0.0) }, Draw { mark: 1, ..moved(asks, whole, 0.0, 0.0) }]))?;
        like(&format!("marks, {again}"), see(w, &[(0, 2), (4, 2), (8, 2), (9, 2)])?, &[[0, 128, 0, 255], [0, 255, 0, 255], [0, 128, 0, 255], red(0)]);
    }
    // Mixed at each place, inside the area, in as many triangles as there are.
    w.pass(&Pass { area: part(0, 0, 4, 12), ..pass(t, None, Load::Clear([0.0, 0.0, 0.2, 1.0]), vec![moved(mixed, left, 0.25, 0.0), moved(mixed, whole, 0.25, 0.0)]) })?;
    like("added", see(w, &[(0, 8), (2, 8), (4, 2), (9, 2)])?, &[[191, 191, 51, 255], [255, 255, 51, 255], [0, 255, 0, 255], red(0)]);
    // Refused, and nothing of it drawn.
    let before = pixels(w, t, SIZE)?;
    let (d, m) = (w.image(SIZE.0, SIZE.1, Holds::Depth)?, w.image(SIZE.0, SIZE.1, Holds::DepthStencil)?);
    let good = moved(plain, whole, 0.0, 0.0);
    for (what, p) in [
        ("four and one", pass(t, None, BLACK, vec![good.clone(), moved(one, whole, 0.0, 0.0)])), ("one and four", pass(t, None, BLACK, vec![moved(one, whole, 0.0, 0.0), good.clone()])),
        ("a depth image", pass(t, Some(d), BLACK, vec![good.clone()])), ("marks as well", Pass { stencil: Load::Clear(0), ..pass(t, Some(m), BLACK, vec![good.clone()]) }), ("colours from before", pass(t, None, Load::Keep, vec![good])),
        ("no depths at first", Pass { depth: Load::Keep, ..own(vec![moved(deep, whole, 0.0, 0.0)]) }), ("no marks at first", Pass { stencil: Load::Keep, ..own(vec![moved(asks, whole, 0.0, 0.0)]) }),
    ] { s.is(what, w.pass(&p), Err(Error::Target)); }
    s.is("after what was refused", pixels(w, t, SIZE)? == before, true);
    Ok(())
}

/// Several images of one pass, each with what its place in the shader gives.
fn targets<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let (a, b, c) = (w.image(SIZE.0, SIZE.1, RGBA)?, w.image(SIZE.0, SIZE.1, BGRA)?, w.image(SIZE.0, SIZE.1, RGBA)?);
    let (left, whole) = (filled(w, &block((0, 0, 8, 12), 0.5, [1.0, 0.0, 0.25, 1.0]), Use::Vertex)?, filled(w, &block((0, 0, 16, 12), 0.5, [0.0, 0.25, 0.0, 1.0]), Use::Vertex)?);
    let (numbers, light) = (ColorSpace::Encoded, ColorSpace::Srgb);
    let mut with = |fragment, others: &[(Format, ColorSpace)], f: &dyn Fn(&mut Drawing)| { let mut d = Drawing { others: others.to_vec(), ..drawing(None, Format::Rgba8, numbers) }; f(&mut d); pipeline(w, fragment, d) };
    let (two, lit, sum) = (with("pair.frag.o", &[(Format::Bgra8, numbers)], &|_| {})?, with("pair.frag", &[(Format::Bgra8, light)], &|_| {})?, with("pair.frag.o", &[(Format::Bgra8, numbers)], &|d| d.blend = ColorBlend::Add)?);
    let (first, four) = (with("plain.frag.o", &[(Format::Bgra8, numbers)], &|_| {})?, with("pair.frag.o", &[(Format::Bgra8, light)], &|d| d.samples = Samples::Four)?);
    let three = with("pair.frag.o", &[(Format::Bgra8, light), (Format::Rgba8, numbers)], &|_| {})?;
    s.is("a place without an image", with("pair.frag.o", &[], &|_| {}), Err(Error::Pipeline(aurora_gfx::agx::pipeline::Error::Output { location: 1 })));
    s.is("five images", with("pair.frag.o", &[(Format::Rgba8, numbers); 4], &|_| {}), Err(Error::Pipeline(aurora_gfx::agx::pipeline::Error::Limit)));
    let on = |image, color, space| Other { image, color, space };
    let some = |others, draws| Pass { others, ..pass(a, None, BLACK, draws) };
    let one = |p, v| draw(p, None, words(&[0]), v);
    let push = |mut d: Draw, n: usize| { d.push.truncate(n); d };
    let put = |p, v| push(one(p, v), 0);
    // (Red and blue are the other way round in the second.)
    let see = |w: &mut Worker<H>, x| Ok::<_, Error>((at(&pixels(w, a, SIZE)?, x, 5), at(&pixels(w, b, SIZE)?, x, 5)));
    let grey = Load::Clear([0.0, 0.4, 0.25, 1.0]);
    w.pass(&some(vec![on(b, grey, numbers)], vec![put(two, left)]))?;
    s.is("two images", (see(w, 3)?, see(w, 12)?), (([255, 0, 64, 255], [191, 255, 0, 255]), ([0, 0, 0, 255], [64, 102, 0, 255])));
    w.pass(&Pass { color: Load::Keep, ..some(vec![on(b, Load::Keep, numbers)], vec![put(sum, whole)]) })?;
    s.is("added to both", (see(w, 3)?, see(w, 12)?), (([255, 64, 64, 255], [255, 255, 255, 255]), ([0, 64, 0, 255], [255, 255, 255, 255])));
    // One is only cleared, or only kept, and the area is that of all of them.
    w.pass(&Pass { area: part(0, 0, 8, 12), ..some(vec![on(b, grey, numbers)], vec![one(first, whole)]) })?;
    s.is("one without a colour", (see(w, 3)?, see(w, 12)?), (([0, 64, 0, 255], [64, 102, 0, 255]), ([0, 64, 0, 255], [255, 255, 255, 255])));
    // Each has its own space, for what it is cleared to and for every draw.
    w.pass(&Pass { space: light, ..some(vec![on(b, grey, light)], vec![put(two, left)]) })?;
    s.is("cleared to light", (see(w, 3)?, see(w, 12)?), (([255, 0, 64, 255], [191, 255, 0, 255]), ([0, 0, 0, 255], [137, 170, 0, 255])));
    w.pass(&some(vec![on(b, grey, numbers)], vec![put(two, whole), put(lit, left)]))?;
    s.is("one draw of light", (see(w, 3)?, see(w, 12)?), (([255, 0, 64, 255], [225, 255, 0, 255]), ([0, 64, 0, 255], [255, 191, 255, 255])));
    w.pass(&some(vec![on(b, grey, numbers), on(c, Load::Clear([0.2, 0.4, 0.6, 0.8]), numbers)], vec![put(three, left)]))?;
    s.is("three images", (see(w, 3)?, at(&pixels(w, c, SIZE)?, 3, 3)), (([255, 0, 64, 255], [225, 255, 0, 255]), [51, 102, 153, 204]));
    // Four samples: the first one's mean is that of numbers, the second one's that of light.
    let mut half = put(four, left);
    half.viewport.x = 0.5;
    w.pass(&some(vec![on(b, Load::Clear([0.0, 0.0, 0.0, 1.0]), light)], vec![half.clone()]))?;
    let (x, y) = see(w, 0)?;
    let near = |v: u8, to: u8| v.abs_diff(to) <= 1;
    s.is("four samples", (near(x[0], 128) && x[1] == 0 && near(x[2], 32), y[2] == 0 && near(y[1], 188) && near(y[0], 165), see(w, 4)?), (true, true, ([255, 0, 64, 255], [225, 255, 0, 255])));

    // Refused, and nothing of it drawn.
    let before = (pixels(w, a, SIZE)?, pixels(w, b, SIZE)?);
    let (d, small) = (w.image(SIZE.0, SIZE.1, Holds::Depth)?, w.image(SIZE.0, SIZE.1 - 1, BGRA)?);
    let (white, several) = (Load::Clear([1.0; 4]), w.texture(SIZE.0, SIZE.1, Format::Bgra8, 2)?);
    let show = w.render((spirv("plain.vert.o"), "main"), (spirv("show.frag"), "main"), Drawing { others: vec![(Format::Bgra8, numbers)], ..drawing(None, Format::Rgba8, numbers) })?;
    let group = w.group(show, &[(0, 0, With::TextureAndSampler(c, numbers, Sampler::new(Filter::Nearest, Wrap::Edge)))])?;
    let itself = Draw { group: Some(group), ..draw(show, None, floats(&[0.0; 4]), whole) };
    for (what, p, e) in [
        ("one image for two", some(vec![], vec![put(two, whole)]), Error::Target), ("two images for one", some(vec![on(b, white, numbers), on(c, white, numbers)], vec![put(two, whole)]), Error::Target),
        ("another format", some(vec![on(c, white, numbers)], vec![put(two, whole)]), Error::Target), ("another size", some(vec![on(small, white, numbers)], vec![put(two, whole)]), Error::Target),
        ("depths for colours", some(vec![on(d, white, numbers)], vec![put(two, whole)]), Error::Target), ("one of several sizes", some(vec![on(several, white, numbers)], vec![put(two, whole)]), Error::Target),
        ("the first one twice", some(vec![on(a, white, numbers)], vec![]), Error::Aliased), ("another one twice", some(vec![on(b, white, numbers), on(b, white, numbers)], vec![]), Error::Aliased),
        ("no such image", some(vec![on(whole, white, numbers)], vec![]), Error::Unknown), ("kept with four samples", some(vec![on(b, Load::Keep, numbers)], vec![half]), Error::Target),
        ("a texture it draws on", Pass { target: c, ..some(vec![on(b, white, numbers)], vec![itself]) }, Error::Aliased),
    ] { s.is(what, w.pass(&p), Err(e)); }
    s.is("after what was refused", (pixels(w, a, SIZE)?, pixels(w, b, SIZE)?) == before, true);
    Ok(())
}

/// What was drawn is a texture for the next picture, and what a shader computed, too.
fn textures<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let (a, b) = (w.image(SIZE.0, SIZE.1, RGBA)?, w.image(SIZE.0, SIZE.1, BGRA)?);
    let whole = filled(w, &block((0, 0, 16, 12), 0.5, [0.0; 4]), Use::Vertex)?;
    let left = filled(w, &block((0, 0, 8, 12), 0.5, [0.2, 0.4, 1.0, 0.6]), Use::Vertex)?;
    let plain = pipeline(w, "plain.frag", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    w.pass(&pass(a, None, BLACK, vec![draw(plain, None, words(&[2]), left)]))?;
    let show = pipeline(w, "show.frag.o", drawing(None, Format::Bgra8, ColorSpace::Encoded))?;
    let group = w.group(show, &[(0, 0, With::TextureAndSampler(a, ColorSpace::Encoded, NEAREST))])?;
    let by = |x: f32| floats(&[1.0 / SIZE.0 as f32, 1.0 / SIZE.1 as f32, x, 0.0]);
    w.pass(&pass(b, None, BLACK, vec![draw(show, Some(group), by(4.0), whole)]))?;
    let got = pixels(w, b, SIZE)?;
    s.is("a picture in a picture", [(0, 0), (3, 11), (4, 0), (15, 11)].map(|(x, y)| at(&got, x, y)), [[255, 102, 51, 153], [255, 102, 51, 153], [0, 0, 0, 255], [0, 0, 0, 255]]);
    // As light, and with nothing beyond the edge. What a group needs stays, though its numbers are gone.
    let border = w.group(show, &[(0, 0, With::TextureAndSampler(a, ColorSpace::Srgb, Sampler::new(Filter::Nearest, Wrap::Border)))])?;
    s.is("a picture on itself", { let back = pipeline(w, "show.frag", drawing(None, Format::Rgba8, ColorSpace::Encoded))?; let g = w.group(back, &[(0, 0, With::TextureAndSampler(a, ColorSpace::Encoded, NEAREST))])?; w.pass(&pass(a, None, BLACK, vec![draw(back, Some(g), by(0.0), whole)])) }, Err(Error::Aliased));
    w.drop(a)?;
    w.pass(&pass(b, None, BLACK, vec![draw(show, Some(border), by(-4.0), whole)]))?;
    let got = pixels(w, b, SIZE)?;
    s.is("from beyond the edge", [(0, 0), (4, 0), (11, 11), (12, 0)].map(|(x, y)| at(&got, x, y)), [[0; 4], [255, 34, 8, 153], [255, 34, 8, 153], [0, 0, 0, 255]]);
    // The same as a shader that computes writes it.
    let (made, turned) = (w.image(8, 8, RGBA)?, w.image(8, 8, BGRA)?);
    let p = w.pipeline(spirv("picture.comp"), "main")?;
    let soft = With::TextureAndSampler(b, ColorSpace::Encoded, NEAREST);
    let all = |t, x| [(0, 0, soft), (0, 1, With::Texture(t, ColorSpace::Encoded)), (0, 2, With::Sampler(NEAREST)), (0, 3, With::Image(x))];
    s.is("read and written at once", w.group(p, &all(made, made)), Err(Error::Aliased));
    s.is("written in another order", w.group(p, &all(made, turned)), Err(Error::Binding { set: 0, binding: 3 }));
    s.is("a texture that is none", w.group(p, &all(whole, made)), Err(Error::Unknown));
    let z = w.image(8, 8, Holds::Depth)?;
    s.is("depths as a texture", w.group(p, &all(z, made)), Err(Error::Binding { set: 0, binding: 1 }));
    // Written by a shader that computes, and shown by one that draws.
    let (from, small) = (w.image(8, 8, RGBA)?, filled(w, &block((0, 0, 8, 8), 0.5, [0.0; 4]), Use::Vertex)?);
    w.upload(from, part(0, 0, 8, 8), &[200; 256])?;
    let g = w.group(p, &all(from, made))?;
    w.run(g, &[], [2, 2, 1])?;
    let now = w.group(show, &[(0, 0, With::TextureAndSampler(made, ColorSpace::Encoded, NEAREST))])?;
    let one = floats(&[0.125, 0.125, 0.0, 0.0]);
    w.pass(&pass(b, None, BLACK, vec![draw(show, Some(now), one, small)]))?;
    let (got, mut want) = (pixels(w, b, SIZE)?, vec![0; 256]);
    w.download(made, part(0, 0, 8, 8), &mut want)?;
    let same = (0..64).all(|n| { let (g, i) = (at(&got, n % 8, n / 8), n as usize * 4); [g[2], g[1], g[0], g[3]] == want[i..i + 4] });
    s.is("what was computed, shown", (same, want.iter().any(|b| *b != 0)), (true, true));
    s.is("a sampler for a texture", w.group(show, &[(0, 0, With::Sampler(NEAREST))]), Err(Error::Binding { set: 0, binding: 0 }));
    Ok(())
}

/// A texture in several sizes: each is there, clear at first, and a shader sees the one that fits.
fn levels<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let before = w.used_images();
    // 16 x 8, 8 x 4, 4 x 2, 2 x 1 and 1 x 1: a colour for each.
    let t = w.texture(16, 8, Format::Rgba8, 5)?;
    s.is("what sizes take", w.used_images() - before, (128 + 32 + 8 + 2 + 1) * 4);
    for n in 0..5 {
        let size = level_size((16, 8), n);
        let (all, bytes) = (all(size), (size.0 * size.1 * 4) as usize);
        let mut back = vec![1; bytes];
        w.download_level(t, n, all, &mut back)?;
        s.is("a new size", back == vec![0; bytes], true);
        w.upload_level(t, n, all, &[n as u8 * 40, 255, 7, 255].repeat(bytes / 4))?;
        s.is("beyond a size", w.upload_level(t, n, part(0, 0, size.0 as usize + 1, 1), &vec![0; size.0 as usize * 4 + 4]), Err(Error::Range));
    }
    w.upload_level(t, 1, part(3, 2, 4, 3), &[1, 2, 3, 4])?;
    let mut back = vec![0; 8];
    w.download_level(t, 1, part(3, 2, 5, 3), &mut back)?;
    s.is("a part of a size", &back[..], &[1, 2, 3, 4, 40, 255, 7, 255]);
    w.upload_level(t, 1, part(3, 2, 4, 3), &[40, 255, 7, 255])?;
    s.is("a size that is not there", (w.upload_level(t, 5, part(0, 0, 1, 1), &[0; 4]), w.download_level(t, u32::MAX, part(0, 0, 1, 1), &mut [0; 4])), (Err(Error::Range), Err(Error::Range)));
    for n in [0, 6, u32::MAX] { s.is("so many sizes", w.texture(16, 8, Format::Bgra8, n), Err(Error::Limit)); }
    // It is only read.
    let (target, whole) = (w.image(SIZE.0, SIZE.1, RGBA)?, filled(w, &block((0, 0, 16, 12), 0.5, [0.0; 4]), Use::Vertex)?);
    s.is("drawn on", w.pass(&pass(t, None, BLACK, vec![])), Err(Error::Target));
    let p = w.pipeline(spirv("picture.comp"), "main")?;
    let soft = With::TextureAndSampler(t, ColorSpace::Encoded, NEAREST);
    s.is("written by a shader", w.group(p, &[(0, 0, soft), (0, 1, With::Texture(t, ColorSpace::Encoded)), (0, 2, With::Sampler(NEAREST)), (0, 3, With::Image(t))]), Err(Error::Binding { set: 0, binding: 3 }));
    // So many of its pixels are one of the picture: the size is the logarithm of that, of the longer way if they differ.
    let fitting = pipeline(w, "fitting.frag.o", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    for filter in [Filter::Nearest, Filter::Linear] {
        let g = w.group(fitting, &[(0, 0, With::TextureAndSampler(t, ColorSpace::Encoded, Sampler::new(filter, Wrap::Repeat)))])?;
        for (x, y, n) in [(1.0, 1.0, 0), (0.25, 0.5, 0), (2.0, 2.0, 1), (4.0, 1.0, 2), (0.0, 4.0, 2), (0.5, 8.0, 3), (-16.0, 2.0, 4), (900.0, 900.0, 4)] {
            w.pass(&pass(target, None, BLACK, vec![draw(fitting, Some(g), floats(&[x / 16.0, y / 8.0, 0.0, 0.0]), whole)]))?;
            s.is(&format!("{x} x {y} pixels in one, {filter:?}"), pixels(w, target, SIZE)? == [n * 40, 255, 7, 255].repeat(192), true);
        }
    }
    Ok(())
}

/// Images of floats keep what is brighter than white and darker than black, exactly, whoever writes and reads them.
fn floating<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let t = w.image(SIZE.0, SIZE.1, HALVES)?;
    let told = |p: &[u8]| p.as_chunks::<8>().0.iter().map(halves::numbers).collect::<Vec<_>>();
    let all_of = |c: [f32; 4]| vec![c; 192];
    s.is("bytes of a pixel", (w.pixel(t)?, w.used_images() >= 192 * 8), (8, true));
    // What is sent comes back, also a part of it, whatever it says; and it takes twice the bytes.
    let any: Vec<u8> = (0..192 * 4u32).flat_map(|i| (if i % 7 == 0 { 0x7C00 } else { (i * 331 % 0x7C00) as u16 | (i as u16 & 1) << 15 }).to_le_bytes()).collect();
    w.upload(t, all(SIZE), &any)?;
    s.is("sent and back", pixels(w, t, SIZE)? == any, true);
    w.upload(t, part(15, 11, 16, 12), &halves::pixel([-7.0, 1e-7, 65504.0, 0.1]))?;
    let mut two = [0; 16];
    w.download(t, part(14, 11, 16, 12), &mut two)?;
    s.is("a part", (&two[..8] == &any[190 * 8..191 * 8], halves::numbers(two[8..].try_into().unwrap())), (true, [-7.0, 1.1920929e-7, 65504.0, 0.099975586]));
    s.is("half of the bytes", (w.upload(t, all(SIZE), &vec![0; 192 * 4]), w.download(t, all(SIZE), &mut vec![0; 192 * 4])), (Err(Error::Range), Err(Error::Range)));
    // Cleared to what no byte can say, drawn over, added to: nothing is cut off before the sum, nor after it.
    let whole = filled(w, &block((0, 0, 16, 12), 0.5, [4.0, -2.0, 0.25, 0.5]), Use::Vertex)?;
    for (space, blend, want) in [(ColorSpace::Encoded, ColorBlend::Replace, [4.0, -2.0, 0.25, 0.5]), (ColorSpace::Srgb, ColorBlend::Add, [104.0, -3.5, 0.75, 1.5]), (ColorSpace::Srgb, ColorBlend::Over, [52.0, -1.75, 0.375, 1.0])] {
        let p = pipeline(w, "plain.frag", Drawing { blend, ..drawing(None, Format::Rgba16F, space) })?;
        w.pass(&Pass { space, ..pass(t, None, Load::Clear([100.0, -1.5, 0.5, 1.0]), vec![draw(p, None, words(&[0]), whole)]) })?;
        s.is(&format!("drawn, {blend:?}"), told(&pixels(w, t, SIZE)?), all_of(want));
        w.pass(&Pass { space, ..pass(t, None, Load::Keep, vec![]) })?;
        s.is(&format!("kept, {blend:?}"), told(&pixels(w, t, SIZE)?), all_of(want));
    }
    // Each format has its own pipelines.
    let (bytes, for_bytes) = (w.image(SIZE.0, SIZE.1, RGBA)?, pipeline(w, "plain.frag", drawing(None, Format::Rgba8, ColorSpace::Encoded))?);
    let for_halves = pipeline(w, "plain.frag", drawing(None, Format::Rgba16F, ColorSpace::Encoded))?;
    for (on, by) in [(t, for_bytes), (bytes, for_halves)] { s.is("the other's pipeline", w.pass(&pass(on, None, BLACK, vec![draw(by, None, words(&[0]), whole)])), Err(Error::Target)); }
    // A shader names the numbers it writes, and gets no others.
    let p = w.pipeline(spirv("halves.comp"), "main")?;
    let (from, out) = (w.texture(4, 4, Format::Rgba16F, 3)?, w.buffer(192 * 16, Use::Storage)?);
    let mut with = |both, seen| w.group(p, &[(0, 0, With::TextureAndSampler(from, ColorSpace::Srgb, NEAREST)), (0, 1, With::Image(both)), (0, 2, With::Image(seen)), (0, 3, With::Buffer(out))]);
    s.is("bytes for halves", with(bytes, bytes), Err(Error::Binding { set: 0, binding: 1 }));
    s.is("halves for bytes", with(t, t), Err(Error::Binding { set: 0, binding: 2 }));
    let g = with(t, bytes)?;
    for n in 0..3 { let side = 4u32 >> n; w.upload_level(from, n, all((side, side)), &halves::pixel([0.5, 1.0, 1.5, 3.0]).repeat((side * side) as usize))?; }
    w.run(g, &[], [4, 3, 1])?;
    s.is("by a shader", told(&pixels(w, t, SIZE)?), all_of([78.5, -1.625, 2.0625, 2.0]));
    Ok(())
}

/// Colours go from one image to another without coming here, also into the smaller sizes of a texture and out of them.
fn copies<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    for f in [Format::Rgba8, Format::Bgra8, Format::Rgba16F] {
        let holds = Holds::Color(f);
        let (from, to, t) = (w.image(SIZE.0, SIZE.1, holds)?, w.image(9, 20, holds)?, w.texture(16, 12, f, 4)?);
        let pixel = w.pixel(from)?;
        let data: Vec<u8> = (0..192 * pixel).map(|i| (i * 7 % 120) as u8).collect();
        w.upload(from, all(SIZE), &data)?;
        // A part of one to another place, and nothing beside it.
        w.copy((from, 0), part(3, 2, 10, 11), (to, 0), (2, 11))?;
        let mut want = vec![0; 180 * pixel];
        for y in 0..9 { want[((y + 11) * 9 + 2) * pixel..][..7 * pixel].copy_from_slice(&data[((y + 2) * 16 + 3) * pixel..][..7 * pixel]); }
        s.is(&format!("{f:?}, a part"), pixels(w, to, (9, 20))? == want, true);
        // Into a size of a texture, from there to another texture, and back to an image.
        w.copy((from, 0), part(4, 5, 12, 11), (t, 1), (0, 0))?;
        let again = w.texture(8, 6, f, 2)?;
        w.copy((t, 1), part(1, 0, 8, 6), (again, 0), (1, 0))?;
        w.copy((again, 0), part(1, 1, 8, 6), (to, 0), (0, 0))?;
        let mut back = vec![0; 35 * pixel];
        w.download(to, part(0, 0, 7, 5), &mut back)?;
        let taken: Vec<u8> = (6..11).flat_map(|y| data[(y * 16 + 5) * pixel..][..7 * pixel].to_vec()).collect();
        s.is(&format!("{f:?}, by a texture"), back == taken, true);
        // It is seen by what samples it, and the other sizes are as they were.
        let mut other = vec![1; 192 * pixel];
        w.download_level(t, 0, all(SIZE), &mut other)?;
        s.is("the other sizes", other == vec![0; 192 * pixel], true);
        // What is not there, does not fit or is another kind.
        for (what, a, r, b, at, want) in [
            ("a part beyond the first", (from, 0), part(3, 2, 17, 4), (to, 0), (0, 0), Error::Range), ("a place beyond the second", (from, 0), part(0, 0, 9, 9), (to, 0), (0, 12), Error::Range),
            ("a place far beyond it", (from, 0), part(0, 0, 9, 9), (to, 0), (u32::MAX, 0), Error::Range), ("a size that is not there", (t, 4), part(0, 0, 1, 1), (to, 0), (0, 0), Error::Range),
            ("nor there", (from, 0), part(0, 0, 1, 1), (t, 4), (0, 0), Error::Range), ("a smaller size than that", (from, 0), part(0, 0, 9, 2), (t, 1), (0, 0), Error::Range),
            ("onto itself", (from, 0), part(0, 0, 2, 2), (from, 0), (4, 4), Error::Aliased), ("nothing", (0, 0), part(0, 0, 2, 2), (to, 0), (0, 0), Error::Unknown),
        ] { s.is(what, w.copy(a, r, b, at), Err(want)); }
        let (buffer, depth, another) = (w.buffer(64, Use::Storage)?, w.image(SIZE.0, SIZE.1, Holds::Depth)?, w.image(SIZE.0, SIZE.1, if f == Format::Rgba8 { BGRA } else { RGBA })?);
        s.is("a buffer", w.copy((from, 0), part(0, 0, 1, 1), (buffer, 0), (0, 0)), Err(Error::Unknown));
        s.is("another format", w.copy((from, 0), part(0, 0, 1, 1), (another, 0), (0, 0)), Err(Error::Target));
        s.is("depths for colours", w.copy((depth, 0), part(0, 0, 1, 1), (from, 0), (0, 0)), Err(Error::Target));
        let deep = w.image(SIZE.0, SIZE.1, Holds::Depth)?;
        s.is("depths", w.copy((depth, 0), part(0, 0, 1, 1), (deep, 0), (0, 0)), Err(Error::Target));
        s.is("what is still there", pixels(w, from, SIZE)? == data, true);
    }
    Ok(())
}

/// How much a pass draws and how many workgroups run, a shader has said before, in a buffer.
fn counted<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let blocks = [(0, 0, 4, 12), (4, 0, 9, 12), (9, 0, 16, 12)];
    let colors = [[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
    let corners: Vec<u8> = blocks.iter().zip(colors).flat_map(|(b, c)| block(*b, 0.5, c)).collect();
    let (corners, order) = (filled(w, &corners, Use::Vertex)?, filled(w, &(0..18u16).flat_map(u16::to_le_bytes).collect::<Vec<u8>>(), Use::Index)?);
    let (asked, counts) = (filled(w, &words(&[1, 0, 0, 0, 0, 7, 0, 0]), Use::Storage)?, filled(w, &words(&[0, 1, 0, 0, 0, 0, 1, 1]), Use::Storage)?);
    let c = w.pipeline(spirv("counts.comp"), "main")?;
    let g = w.group(c, &[(0, 0, With::Buffer(asked)), (0, 1, With::Buffer(counts))])?;
    let t = w.image(SIZE.0, SIZE.1, RGBA)?;
    let p = pipeline(w, "plain.frag.o", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    // (What is said in the draw itself does not count then.)
    let many = |(b, at): (u32, u32), draws, indices| Draw { counts: Some((b, at, draws)), indices, range: 3..99, copies: 7..9, base_vertex: -5, ..draw(p, None, words(&[1]), corners) };
    let of = |counts, indices| many(counts, 1, indices);
    let seen = |w: &mut Worker<H>, draws: Vec<Draw>| -> Result<[[u8; 4]; 3], Error> {
        w.pass(&pass(t, None, BLACK, draws))?;
        let got = pixels(w, t, SIZE)?;
        Ok([(2, 5), (6, 5), (12, 5)].map(|(x, y)| at(&got, x, y)))
    };
    let (red, green, blue, none) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [0, 0, 0, 255]);
    s.is("nothing is asked for yet", seen(w, vec![of((counts, 0), None)])?, [none; 3]);
    w.run(g, &[], [1, 1, 1])?;
    s.is("one of the first four", seen(w, vec![of((counts, 0), None)])?, [red, none, none]);
    // As many groups as it counted (one) look at the first four once more, and those (two) at all.
    w.run_counted(g, &[], (counts, 20))?;
    s.is("two", seen(w, vec![of((counts, 0), None)])?, [red, green, none]);
    w.run_counted(g, &[], (counts, 20))?;
    s.is("four are more than there are", seen(w, vec![of((counts, 0), None)]), Err(Error::Range));
    let mut now = [0; 32];
    w.read(counts, 0, &mut now)?;
    s.is("what was counted", &now[..], &words(&[24, 1, 0, 0, 0, 4, 1, 1])[..]);
    // With indices, from another place of the buffer, beside a draw that says it itself.
    let some = filled(w, &words(&[0, 6, 1, 6, 6, 0, 6, 1, 6, 0, 0, 6, 0, 0, 0, 0]), Use::Storage)?;
    let indexed = Some((order, 0, aurora_gfx::agx::pipeline::IndexFormat::U16));
    s.is("the third by its indices", seen(w, vec![of((some, 4), indexed)])?, [none, none, blue]);
    s.is("the second, and the first as always", seen(w, vec![of((some, 24), indexed), draw(p, None, words(&[1]), corners)])?, [red, green, none]);
    // Several draws, one after the other: what comes later is above, and one of nothing is none.
    let several = filled(w, &words(&[6, 1, 0, 0, 6, 1, 12, 0, 0, 1, 0, 0, 6, 0, 6, 0, 6, 1, 6, 0]), Use::Storage)?;
    s.is("two of the draws", seen(w, vec![many((several, 0), 2, None)])?, [red, none, blue]);
    s.is("all but the last", seen(w, vec![many((several, 0), 4, None)])?, [red, none, blue]);
    s.is("all, and others around them", seen(w, vec![many((several, 64), 1, None), many((several, 0), 3, None)])?, [red, green, blue]);
    s.is("none", seen(w, vec![many((several, 0), 0, None)])?, [none; 3]);
    let threes = filled(w, &words(&[6, 1, 6, 0, 0, 6, 1, 0, 6, 0, 6, 1, 0, 12, 0]), Use::Storage)?;
    s.is("by indices", (seen(w, vec![many((threes, 0), 2, indexed)])?, seen(w, vec![many((threes, 20), 2, indexed)])?), ([none, green, none], [none, green, blue]));
    s.is("more than the buffer has", [6, 1 << 12, 1 << 30, u32::MAX].map(|n| seen(w, vec![many((several, 0), n, None)])), [Err(Error::Range); 4]);
    s.is("more than a pass takes", { let one = draw(p, None, words(&[1]), corners); let mut all = vec![one; 4095]; all.push(many((several, 0), 2, None)); seen(w, all) }, Err(Error::Range));
    s.is("none, of a pipeline that is none", seen(w, vec![Draw { pipeline: corners, ..many((several, 0), 0, None) }]), Err(Error::Unknown));
    s.is("no copy of it", seen(w, vec![of((some, 44), None)])?, [none; 3]);
    w.write(some, 0, &words(&[u32::MAX, 1, 2, 0, 6, u32::MAX, 0, 0, 0, 1 << 20, 1 << 20, 1 << 20]))?;
    for (what, counts, indices, want) in [
        ("more than all", (some, 0), None, Error::Range), ("copies without end", (some, 16), None, Error::Range), ("the same by indices", (some, 0), indexed, Error::Range),
        ("words that begin beyond the buffer", (some, 64), None, Error::Range), ("words that end there", (some, 52), None, Error::Range), ("one that ends there with indices", (some, 48), indexed, Error::Range),
        ("no whole word", (some, 2), None, Error::Range), ("far beyond", (some, u32::MAX - 3), None, Error::Range), ("a buffer for corners", (corners, 0), None, Error::Range), ("an image", (t, 0), None, Error::Unknown),
    ] { s.is(what, seen(w, vec![draw(p, None, words(&[1]), corners), of(counts, indices)]), Err(want)); }
    s.is("nothing of all that is drawn", at(&pixels(w, t, SIZE)?, 2, 5), none);
    for (what, counts, want) in [("groups without end", (some, 36), Err(Error::Limit)), ("no groups", (some, 24), Ok(())), ("groups beyond the buffer", (some, 56), Err(Error::Range)), ("groups in a buffer for indices", (order, 0), Err(Error::Range))] {
        s.is(what, w.run_counted(g, &[], counts), want);
    }
    Ok(())
}

/// A shader for pixels that writes to memory: draw after draw, each sees what those before it wrote.
fn marks<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let t = w.image(SIZE.0, SIZE.1, RGBA)?;
    let p = match pipeline(w, "marks.frag.o", drawing(None, Format::Rgba8, ColorSpace::Encoded)) { Err(Error::Unsupported) => return Ok(()), p => p? };
    let marks = w.buffer(192 * 4, Use::Storage)?;
    let group = w.group(p, &[(0, 0, With::Buffer(marks))])?;
    let (whole, some) = (filled(w, &block((0, 0, 16, 12), 0.5, [0.0; 4]), Use::Vertex)?, filled(w, &block((3, 3, 9, 9), 0.5, [0.0; 4]), Use::Vertex)?);
    let mark = |step, v| draw(p, Some(group), words(&[SIZE.0, step]), v);
    w.pass(&pass(t, None, BLACK, vec![mark(5, whole), mark(7, some), mark(1, some)]))?;
    let (got, mut now) = (pixels(w, t, SIZE)?, vec![0; 192 * 4]);
    w.read(marks, 0, &mut now)?;
    let marked = |x: u32, y: u32| u32::from_le_bytes(at(&now, x, y));
    s.is("marks", [(0, 0), (3, 3), (8, 8), (9, 9), (15, 11)].map(|(x, y)| (marked(x, y), at(&got, x, y))), [(5, [0, 5, 0, 255]), (67, [22, 1, 3, 255]), (67, [22, 1, 8, 255]), (5, [0, 5, 9, 255]), (5, [0, 5, 15, 255])]);
    Ok(())
}

/// What does not go together, or is not there, is refused, and nothing is drawn.
fn refusals<H: Host>(w: &mut Worker<H>, s: &mut Seen) -> Result<(), Error> {
    let (t, other) = (w.image(SIZE.0, SIZE.1, RGBA)?, w.image(SIZE.0, SIZE.1, BGRA)?);
    let plain = pipeline(w, "plain.frag", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    let show = pipeline(w, "show.frag", drawing(None, Format::Rgba8, ColorSpace::Encoded))?;
    let counts = w.pipeline(spirv("flow.comp"), "main")?;
    let corners = filled(w, &block((0, 0, 16, 12), 0.5, [1.0; 4]), Use::Vertex)?;
    let (stored, indices) = (w.buffer(192, Use::Storage)?, filled(w, &words(&[0, 1, 2, 3]), Use::Index)?);
    let good = draw(plain, None, words(&[0]), corners);
    let mut no = |what: &str, target, f: &dyn Fn(&mut Draw), want: Error| { let mut d = good.clone(); f(&mut d); let got = w.pass(&pass(target, None, BLACK, vec![good.clone(), d])); s.is(what, got, Err(want)); };
    no("another format", other, &|_| {}, Error::Target);
    no("a pipeline that is none", t, &|d| d.pipeline = corners, Error::Unknown);
    no("a pipeline that computes", t, &|d| d.pipeline = counts, Error::Unsupported);
    no("no group", t, &|d| { d.pipeline = show; d.push = vec![0; 16]; }, Error::Binding { set: 0, binding: 0 });
    no("a group that is none", t, &|d| d.group = Some(t), Error::Unknown);
    no("no push constants", t, &|d| d.push.clear(), Error::Range);
    no("vertices that are not there", t, &|d| d.range = 3..9, Error::Range);
    no("vertices before the first", t, &|d| d.base_vertex = -1, Error::Range);
    no("vertices from the middle of a word", t, &|d| d.vertices[0].1 = 2, Error::Range);
    no("vertices after the end", t, &|d| d.vertices[0].1 = 192, Error::Range);
    no("no vertices", t, &|d| d.vertices.clear(), Error::Range);
    no("a buffer for something else", t, &|d| d.vertices[0].0 = stored, Error::Range);
    no("an image for vertices", t, &|d| d.vertices[0].0 = t, Error::Unknown);
    no("indices that are not there", t, &|d| d.indices = Some((indices, 0, IndexFormat::U32)), Error::Range);
    no("indices from the middle of one", t, &|d| { d.indices = Some((indices, 1, IndexFormat::U16)); d.range = 0..3; }, Error::Range);
    no("too many", t, &|d| d.copies = 0..u32::MAX, Error::Range);
    no("a range that goes back", t, &|d| d.copies = std::ops::Range { start: 2, end: 1 }, Error::Range);
    no("a viewport without an end", t, &|d| d.viewport.width = f32::INFINITY, Error::Range);
    s.is("a pass beyond the image", w.pass(&Pass { area: part(0, 0, 17, 12), ..pass(t, None, BLACK, vec![]) }), Err(Error::Range));
    s.is("a target that is none", w.pass(&pass(corners, None, BLACK, vec![])), Err(Error::Unknown));
    s.is("after what was refused", pixels(w, t, SIZE)? == vec![0; 768], true);
    // Nothing to draw is no mistake.
    let nothing = [Draw { range: 4..4, ..good.clone() }, Draw { copies: 1..1, ..good.clone() }, Draw { scissor: Some(part(16, 3, 40, 9)), ..good.clone() }];
    w.pass(&pass(t, None, Load::Clear([0.0, 1.0, 0.0, 1.0]), nothing.to_vec()))?;
    s.is("nothing drawn", pixels(w, t, SIZE)? == [0, 255, 0, 255].repeat(192), true);
    // Indices that are there, by two ways.
    w.pass(&pass(t, None, BLACK, vec![Draw { indices: Some((indices, 4, IndexFormat::U32)), range: 0..3, base_vertex: -1, ..good.clone() }]))?;
    let got = pixels(w, t, SIZE)?;
    s.is("one half", [(0, 0), (15, 11)].map(|(x, y)| at(&got, x, y)), [[255; 4], [0, 0, 0, 255]]);
    // Shaders that do not go together.
    let mut how = drawing(None, Format::Rgba8, ColorSpace::Encoded);
    s.is("the wrong stage", w.render((spirv("plain.frag"), "main"), (spirv("plain.frag"), "main"), how.clone()).is_err(), true);
    s.is("what nobody gives", w.render((spirv("plain.vert"), "main"), (spirv("world.frag"), "main"), how.clone()).map_err(|e| matches!(e, Error::Pipeline(_))), Err(true));
    how.buffers[0].attributes.pop();
    s.is("a corner without colour", w.render((spirv("plain.vert"), "main"), (spirv("plain.frag"), "main"), how), Err(Error::Pipeline(aurora_gfx::agx::pipeline::Error::Input { location: 1 })));
    s.is("computing with a pipeline that draws", { let g = w.group(plain, &[])?; w.run(g, &words(&[0]), [1; 3]) }, Err(Error::Unsupported));
    Ok(())
}

/// No more than the limits, for all images together; and there is room again when they are gone.
#[allow(dead_code)]
pub fn beyond<H: Host>(mut w: Worker<H>) {
    let Limits { images, .. } = w.limits();
    assert!(images < 4 * 4096 * 4096);
    let a = w.image(1024, (images / 4096) as u32 - 1, RGBA).unwrap();
    assert_eq!(w.image(1024, 2, RGBA), Err(Error::Limit));
    assert_eq!(w.image(1024, 2, Holds::Depth), Err(Error::Limit));
    let b = w.image(512, 2, Holds::Depth).unwrap();
    w.drop(a).unwrap();
    assert_eq!(w.used_images(), 4096);
    w.image(1024, 2, BGRA).unwrap();
    w.drop(b).unwrap();
    // What a pass has of its own is within them as well, and makes room for the next image.
    for id in 1..=w.last() { let _ = w.drop(id); }
    let four = pipeline(&mut w, "plain.frag", Drawing { samples: Samples::Four, ..drawing(Some(Depth { compare: Compare::Less, write: true }), Format::Rgba8, ColorSpace::Encoded) }).unwrap();
    let v = filled(&mut w, &block((0, 0, 16, 12), 0.5, [1.0; 4]), Use::Vertex).unwrap();
    let rows = |of: u64| (images / 4096 / of) as u32;
    let small = w.image(1024, rows(10), RGBA).unwrap();
    let mut p = Pass { depth: Load::Clear(1.0), ..pass(small, None, BLACK, vec![draw(four, None, words(&[0]), v)]) };
    w.pass(&p).unwrap();
    assert_eq!(w.used_images(), u64::from(rows(10)) * 4096);
    let more = w.image(1024, rows(2), BGRA).unwrap();
    assert_eq!(w.pass(&p), Err(Error::Limit));
    w.drop(more).unwrap();
    w.pass(&p).unwrap();
    w.drop(small).unwrap();
    p.target = w.image(1024, rows(8), RGBA).unwrap();
    assert_eq!(w.pass(&p), Err(Error::Limit));
    p.depth = Load::Keep;
    assert_eq!(w.pass(&p), Err(Error::Target));
}
