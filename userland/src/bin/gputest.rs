//! Test of GPU workers (`gpu::Gpu`, abi/gpuipc.rs), as any program would use them. The same with a GPU and without: what a shader
//! leaves is compared with what the interpreter in this process makes of it.
//! `gputest hold`: computes until the device is lost under it, which must not take longer than the driver's limit, then starts
//! again with another worker.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::gpu::{Buffer, Error, Gpu, Group, Kind};
use aurora_userland::*;
use gfx::agx::abilities::{self, Abilities};
use gfx::agx::compute::{self, wire, Limits, Nowhere, With, Worker};
use gfx::agx::pipeline::*;
use gfx::agx::render::{Area, ColorSpace, Filter};
use gfx::agx::venus::device::{Holds, Use};
use gfx::agx::{halves, level_size, levels, Format};
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
const HEAP_BYTES: usize = 12 << 20;

static FLOW: &[u8] = include_bytes!("../../../gfx/shaders/flow.comp.o.spv");
static COUNTS: &[u8] = include_bytes!("../../../gfx/shaders/counts.comp.o.spv");
static UNTIL: &[u8] = include_bytes!("../../../gfx/shaders/until.comp.o.spv");
static PLAIN: [&[u8]; 2] = [include_bytes!("../../../gfx/shaders/plain.vert.o.spv"), include_bytes!("../../../gfx/shaders/plain.frag.o.spv")];
static PAIR: &[u8] = include_bytes!("../../../gfx/shaders/pair.frag.o.spv");
static FITTING: &[u8] = include_bytes!("../../../gfx/shaders/fitting.frag.o.spv");
static SHOW: &[u8] = include_bytes!("../../../gfx/shaders/show.frag.o.spv");
const NUMBERS: usize = 8 * 16 * 8;
const GROUPS: [u32; 3] = [16, 8, 1];

fn ok(what: &str, good: bool) { Line::new().s("gputest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn noise(seed: &mut u32) -> u32 { *seed ^= *seed << 13; *seed ^= *seed >> 17; *seed ^= *seed << 5; *seed }

/// A pipeline of flow.comp with its buffers.
struct Flow { from: Buffer, to: Buffer, group: Group }
impl Flow {
    fn new(g: &mut Gpu) -> Result<Flow, Error> {
        let p = g.compute(FLOW, "main")?;
        let (from, to) = (g.buffer(NUMBERS as u32 * 4, Kind::Storage)?, g.buffer(NUMBERS as u32 * 32, Kind::Storage)?);
        let group = g.group(p, &[(0, 0, from), (0, 1, to)])?;
        // The group keeps the pipeline.
        g.drop_pipeline(p)?;
        Ok(Flow { from, to, group })
    }
    /// One run with other numbers: they, and what came of them.
    fn run(&self, g: &mut Gpu, seed: &mut u32, rounds: u32) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let numbers: Vec<u8> = (0..NUMBERS).flat_map(|_| noise(seed).to_le_bytes()).collect();
        g.write(self.from, 0, &numbers)?;
        g.write(self.to, 0, &alloc::vec![0; NUMBERS * 32])?;
        g.run(self.group, &push(rounds), GROUPS)?;
        let mut out = alloc::vec![0; NUMBERS * 32];
        g.read(self.to, 0, &mut out)?;
        Ok((numbers, out))
    }
}
fn push(rounds: u32) -> [u8; 8] { let mut p = [0; 8]; p[..4].copy_from_slice(&rounds.to_le_bytes()); p[4..].copy_from_slice(&(-1000i32).to_le_bytes()); p }

/// The same work done here.
fn here(numbers: &[u8], rounds: u32) -> Option<Vec<u8>> {
    let mut w = Worker::<Nowhere>::on_processor(Limits::default());
    let p = w.pipeline(FLOW, "main").ok()?;
    let (from, to) = (w.buffer(numbers.len() as u64, Use::Storage).ok()?, w.buffer(NUMBERS as u64 * 32, Use::Storage).ok()?);
    let g = w.group(p, &[(0, 0, With::Buffer(from)), (0, 1, With::Buffer(to))]).ok()?;
    w.write(from, 0, numbers).ok()?;
    w.run(g, &push(rounds), GROUPS).ok()?;
    let mut out = alloc::vec![0; NUMBERS * 32];
    w.read(to, 0, &mut out).ok()?;
    Some(out)
}

fn computes(g: &mut Gpu) -> Result<bool, Error> {
    let f = Flow::new(g)?;
    let (mut seed, mut same, mut ms) = (0x9E37_79B9, true, 0);
    for round in 0..8 {
        let t0 = uptime_ms();
        let (numbers, out) = f.run(g, &mut seed, 9 + round)?;
        ms += uptime_ms() - t0;
        same &= here(&numbers, 9 + round).is_some_and(|h| h == out);
    }
    Line::new().s("gputest: 8 runs of 1024 invocations in ").u(ms).s(" ms").say();
    for b in [f.from, f.to] { g.drop_buffer(b)?; }
    g.drop_group(f.group)?;
    Ok(same)
}

const WIDE: u32 = 320;
const HIGH: u32 = 200;
/// What is drawn: 40 blocks, near and far, on one picture with depths, which mark where they are; one more over all that where the
/// marks are odd; and that picture turned over on another. By the numbers that the things of it have: the pictures, the depths, the
/// corners, the three pipelines, the group of the last.
fn picture([first, second, depths, corners, blocks, odd, show, group]: [u32; 8]) -> [compute::Pass; 2] {
    let area = Area::new(0, 0, WIDE as usize, HIGH as usize).unwrap_or_else(|_| exit(1));
    let draw = |pipeline, group, push: Vec<u8>, range| compute::Draw { pipeline, group, push, vertices: alloc::vec![(corners, 0)], indices: None, range, copies: 0..1, base_vertex: 0, viewport: Viewport::whole(WIDE, HIGH), scissor: None, mark: 1, counts: None };
    let by = [1.0 / WIDE as f32, -1.0 / HIGH as f32, 0.0, -(HIGH as f32)].iter().flat_map(|f| f.to_le_bytes()).collect();
    let pass = |target, depth_image, depth, stencil, draws| compute::Pass { target, depth_image, area, color: Load::Clear([0.0, 0.2, 0.4, 1.0]), space: ColorSpace::Encoded, others: Vec::new(), depth, stencil, draws };
    let two = alloc::vec![draw(blocks, None, alloc::vec![0; 4], 6..246), draw(odd, None, alloc::vec![0; 4], 0..6)];
    [pass(first, Some(depths), Load::Clear(1.0), Load::Clear(4), two), pass(second, None, Load::Keep, Load::Keep, alloc::vec![draw(show, Some(group), by, 0..6)])]
}
/// The blocks once more, half a pixel to the right and a quarter down, with four samples for each pixel and depths and marks of the pass's own.
fn smooth([target, corners, blocks]: [u32; 3]) -> compute::Pass {
    let [mut p, _] = picture([target, 0, 0, corners, blocks, blocks, 0, 0]);
    p.depth_image = None;
    for d in &mut p.draws { (d.viewport.x, d.viewport.y) = (0.5, 0.25); }
    p
}
/// Whether two pictures are the same but for the last bit of a mean.
fn alike(a: &[u8], b: &[u8]) -> bool { a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1) }
/// How the pipelines of the first picture draw: every block one more, or the other way round where it is behind another.
fn blocks() -> Drawing {
    let how = StencilFace { pass: StencilOp::IncrementWrap, depth_fail: StencilOp::Invert, ..StencilFace::NONE };
    Drawing { depth: Some(Depth { compare: Compare::Less, write: true }), stencil: Some(Stencil::both(how)), ..drawing(Format::Rgba8) }
}
fn odd() -> Drawing { Drawing { stencil: Some(Stencil { read: 1, ..Stencil::both(StencilFace { compare: Compare::Equal, ..StencilFace::NONE }) }), ..drawing(Format::Rgba8) } }
fn drawing(format: Format) -> Drawing {
    let corner = VertexBuffer { stride: 32, per_copy: false, attributes: [0, 1].map(|n| Attribute { location: n, offset: 16 * n, format: VertexFormat::Float(4) }).to_vec() };
    Drawing { buffers: alloc::vec![corner], ..Drawing::new(format) }
}
fn looks(first: u32) -> Vec<(u32, u32, With)> { alloc::vec![(0, 0, With::TextureAndSampler(first, ColorSpace::Encoded, Sampler::new(Filter::Nearest, Wrap::Edge)))] }
/// The corners of a block that is all of the picture, then of the others; each in one colour.
fn corners() -> Vec<u8> {
    let mut seed = 0x1234_5678;
    let mut all = Vec::new();
    for n in 0..41 {
        let mut some = |most: u32| noise(&mut seed) % most;
        let (l, t) = (some(WIDE - 20), some(HIGH - 20));
        let (r, b) = (l + 1 + some(WIDE - l), t + 1 + some(HIGH - t));
        let (l, t, r, b) = if n == 0 { (0, 0, WIDE, HIGH) } else { (l, t, r.min(WIDE), b.min(HIGH)) };
        let (z, color) = (some(256) as f32 / 256.0, [some(256), some(256), some(256), 255].map(|c| c as f32 / 255.0));
        for (x, y) in [(l, t), (r, t), (l, b), (l, b), (r, t), (r, b)] {
            for v in [x as f32 * 2.0 / WIDE as f32 - 1.0, y as f32 * 2.0 / HIGH as f32 - 1.0, z, 1.0].iter().chain(&color) { all.extend_from_slice(&v.to_le_bytes()); }
        }
    }
    all
}
/// The second picture and the smooth one as the interpreter in this process draws them.
fn drawn_here(corners: &[u8]) -> Result<[Vec<u8>; 2], compute::Error> {
    let mut w = Worker::<Nowhere>::on_processor(Limits { images: 5 << 20, ..Limits::default() });
    let (first, second, depths) = (w.image(WIDE, HIGH, Holds::Color(Format::Rgba8))?, w.image(WIDE, HIGH, Holds::Color(Format::Bgra8))?, w.image(WIDE, HIGH, Holds::DepthStencil)?);
    let b = w.buffer(corners.len() as u64, Use::Vertex)?;
    w.write(b, 0, corners)?;
    let [blocks, odd] = [blocks(), odd()].map(|how| w.render((PLAIN[0], "main"), (PLAIN[1], "main"), how));
    let show = w.render((PLAIN[0], "main"), (SHOW, "main"), drawing(Format::Bgra8))?;
    let group = w.group(show, &looks(first))?;
    for p in picture([first, second, depths, b, blocks?, odd?, show, group]) { w.pass(&p)?; }
    let mut out = [0; 2].map(|_: u8| alloc::vec![0; (WIDE * HIGH * 4) as usize]);
    let area = Area::new(0, 0, WIDE as usize, HIGH as usize).map_err(|_| compute::Error::Range)?;
    w.download(second, area, &mut out[0])?;
    let four = w.render((PLAIN[0], "main"), (PLAIN[1], "main"), Drawing { samples: Samples::Four, ..self::blocks() })?;
    w.pass(&smooth([first, b, four]))?;
    w.download(first, area, &mut out[1])?;
    Ok(out)
}
fn draws(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::{BGRA, DEPTH_MARKS, RGBA};
    let data = corners();
    let t0 = uptime_ms();
    let (first, second, depths) = (g.image(WIDE, HIGH, RGBA)?, g.image(WIDE, HIGH, BGRA)?, g.image(WIDE, HIGH, DEPTH_MARKS)?);
    let b = g.buffer(data.len() as u32, Kind::Vertex)?;
    g.write(b, 0, &data)?;
    let (blocks, odd) = (g.render(PLAIN[0], PLAIN[1], &wire::drawing(&blocks()))?, g.render(PLAIN[0], PLAIN[1], &wire::drawing(&odd()))?);
    let show = g.render(PLAIN[0], SHOW, &wire::drawing(&drawing(Format::Bgra8)))?;
    let group = g.group_of(show, &wire::group(&looks(first.0)))?;
    let passes = picture([first.0, second.0, depths.0, b.0, blocks.0, odd.0, show.0, group.0]).map(|p| wire::pass(&p));
    let t1 = uptime_ms();
    for _ in 0..8 { for p in &passes { g.pass(p)?; } }
    let mut out = alloc::vec![0; (WIDE * HIGH * 4) as usize];
    g.download(second, (0, 0), (WIDE, HIGH), &mut out)?;
    Line::new().s("gputest: 8 times two pictures of 320x200 in ").u(uptime_ms() - t1).s(" ms, made ready in ").u(t1 - t0).s(" ms").say();
    let four = g.render(PLAIN[0], PLAIN[1], &wire::drawing(&Drawing { samples: Samples::Four, ..self::blocks() }))?;
    let t2 = uptime_ms();
    for _ in 0..8 { g.pass(&wire::pass(&smooth([first.0, b.0, four.0])))?; }
    let mut fine = alloc::vec![0; out.len()];
    g.download(first, (0, 0), (WIDE, HIGH), &mut fine)?;
    Line::new().s("gputest: 8 times one with four samples for each pixel in ").u(uptime_ms() - t2).s(" ms").say();
    let mut good = drawn_here(&data).is_ok_and(|h| h[0] == out && alike(&h[1], &fine));
    good &= g.pass(&wire::pass(&compute::Pass { depth_image: Some(depths.0), ..smooth([first.0, b.0, four.0]) })) == Err(Error::Wrong);
    // A picture on itself, a pass that is cut off, corners that are not there: refused, and nothing else.
    let mut wrong = wire::pass(&picture([second.0, first.0, depths.0, b.0, blocks.0, odd.0, show.0, group.0])[1]);
    good &= g.pass(&wrong) == Err(Error::Wrong);
    wrong.truncate(wrong.len() - 4);
    good &= g.pass(&wrong) == Err(Error::Wrong);
    good &= g.pass(&wire::pass(&picture([first.0, second.0, depths.0, depths.0, blocks.0, odd.0, show.0, group.0])[0])) == Err(Error::Wrong);
    good &= g.render(PLAIN[1], PLAIN[0], &wire::drawing(&drawing(Format::Rgba8))).is_err() && g.image(20000, 1, RGBA) == Err(Error::Limit);
    for i in [first, second, depths] { g.drop_image(i)?; }
    for p in [blocks, odd, show, four] { g.drop_pipeline(p)?; }
    g.drop_buffer(b)?;
    g.drop_group(group)?;
    Ok(good)
}

/// Two pictures at once: what one has of a colour the other has not, also where only a part of a pixel is covered.
fn several(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::{BGRA, RGBA};
    let data = corners();
    let b = g.buffer(data.len() as u32, Kind::Vertex)?;
    g.write(b, 0, &data)?;
    let (one, two) = (g.image(WIDE, HIGH, RGBA)?, g.image(WIDE, HIGH, BGRA)?);
    let mut good = true;
    let mut out = [0; 2].map(|_: u8| alloc::vec![0; (WIDE * HIGH * 4) as usize]);
    for samples in [Samples::One, Samples::Four] {
        let p = g.render(PLAIN[0], PAIR, &wire::drawing(&Drawing { samples, others: alloc::vec![(Format::Bgra8, ColorSpace::Encoded)], ..drawing(Format::Rgba8) }))?;
        let mut pass = smooth([one.0, b.0, p.0]);
        (pass.depth, pass.stencil) = (Load::Keep, Load::Keep);
        for d in &mut pass.draws { d.push.clear(); }
        pass.others = alloc::vec![Other { image: two.0, color: Load::Clear([1.0, 0.8, 0.6, 1.0]), space: ColorSpace::Encoded }];
        g.pass(&wire::pass(&pass))?;
        for (i, to) in [one, two].into_iter().zip(&mut out) { g.download(i, (0, 0), (WIDE, HIGH), to)?; }
        // (A half may be rounded either way in each, and a mean once more.)
        let rest = |a: &[u8], b: &[u8]| (0..3).all(|i| (254..=256).contains(&(u32::from(a[i]) + u32::from(b[2 - i])))) && a[3] == 255 && b[3] == 255;
        good &= out[0].chunks_exact(4).zip(out[1].chunks_exact(4)).all(|(a, b)| rest(a, b));
        // (Something is there at all.)
        good &= out[0].chunks_exact(4).any(|a| a != [0, 51, 102, 255]);
        pass.others[0].image = one.0;
        good &= g.pass(&wire::pass(&pass)) == Err(Error::Wrong);
        g.drop_pipeline(p)?;
    }
    for i in [one, two] { g.drop_image(i)?; }
    g.drop_buffer(b)?;
    Ok(good)
}

/// A picture of floats: added up beyond what a byte can say, it is all there; and on one of bytes it ends at white and at black.
fn bright(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::{HALVES, RGBA};
    let data = corners();
    let b = g.buffer(data.len() as u32, Kind::Vertex)?;
    g.write(b, 0, &data)?;
    let (light, seen) = (g.image(WIDE, HIGH, HALVES)?, g.image(WIDE, HIGH, RGBA)?);
    let adds = g.render(PLAIN[0], PLAIN[1], &wire::drawing(&Drawing { blend: ColorBlend::Add, ..drawing(Format::Rgba16F) }))?;
    let show = g.render(PLAIN[0], SHOW, &wire::drawing(&drawing(Format::Rgba8)))?;
    let group = g.group_of(show, &wire::group(&looks(light.0)))?;
    let [mut first, second] = picture([light.0, seen.0, 0, b.0, adds.0, adds.0, show.0, group.0]);
    // (The first block covers the picture.)
    for d in &mut first.draws { d.range = 0..6; }
    let begin = [2.0, -5.0, 1.0e-4, 0.5];
    (first.depth_image, first.depth, first.stencil, first.color) = (None, Load::Keep, Load::Keep, Load::Clear(begin));
    for p in [&first, &second] { g.pass(&wire::pass(p))?; }
    let color: [f32; 4] = core::array::from_fn(|i| f32::from_le_bytes(core::array::from_fn(|k| data[16 + 4 * i + k])));
    let want: [f32; 4] = core::array::from_fn(|i| begin[i] + 2.0 * color[i]);
    let (mut all, mut shown) = (alloc::vec![0; (WIDE * HIGH * 8) as usize], alloc::vec![0; (WIDE * HIGH * 4) as usize]);
    g.download(light, (0, 0), (WIDE, HIGH), &mut all)?;
    g.download(seen, (0, 0), (WIDE, HIGH), &mut shown)?;
    let mut good = all.as_chunks::<8>().0.iter().all(|p| halves::numbers(p).iter().zip(&want).all(|(a, b)| (a - b).abs() <= 0.004 * b.abs()));
    good &= shown.chunks_exact(4).all(|p| p[0] == 255 && p[1] == 0 && p[2].abs_diff((want[2].min(1.0) * 255.0) as u8) <= 2 && p[3] == 255);
    // Each kind of image has its own pipelines.
    first.target = seen.0;
    good &= g.pass(&wire::pass(&first)) == Err(Error::Wrong);
    for p in [adds, show] { g.drop_pipeline(p)?; }
    for i in [light, seen] { g.drop_image(i)?; }
    g.drop_buffer(b)?;
    g.drop_group(group)?;
    Ok(good)
}

/// A picture as large as a screen comes at once into memory of the program's own, and is the same as in pieces.
fn shown(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::{BGRA, HALVES, LENT, LENT_BYTES};
    let (wide, high, rows) = (1920usize, 1080usize, 120);
    let i = g.image(wide as u32, high as u32, BGRA)?;
    let color = |n: usize| (n as u32).wrapping_mul(0x9E37_79B1).to_le_bytes();
    let mut part = alloc::vec![0; wide * rows * 4];
    for y in (0..high).step_by(rows) {
        for (n, p) in part.chunks_exact_mut(4).enumerate() { p.copy_from_slice(&color(y * wide + n)); }
        g.upload(i, (0, y as u32), (wide as u32, rows as u32), &part)?;
    }
    let (to, memory) = g.lend(wide * high * 4)?;
    let mut good = memory.bytes() >= wide * high * 4 && !memory.copy(memory.bytes() - 3, &mut [0; 4]);
    let t0 = uptime_ms();
    g.show(i, (wide as u32, high as u32), to)?;
    let t1 = uptime_ms();
    for y in (0..high).step_by(rows) {
        good &= memory.copy(y * wide * 4, &mut part) && part.chunks_exact(4).enumerate().all(|(n, p)| p == color(y * wide + n));
    }
    let t2 = uptime_ms();
    for y in (0..high).step_by(rows) { g.download(i, (0, y as u32), (wide as u32, rows as u32), &mut part)?; }
    Line::new().s("gputest: a picture of ").u(wide as u64).s("x").u(high as u64).s(" at once in ").u(t1 - t0).s(" ms, in pieces in ").u(uptime_ms() - t2).s(" ms").say();
    // A smaller part, from the beginning on; the rest stays.
    g.show(i, (2, 2), to)?;
    good &= memory.copy(0, &mut part[..20]) && [0, 1, wide, wide + 1, 4].iter().zip(part.chunks_exact(4)).all(|(n, p)| p == color(*n));
    // Not more than there is, no other number, nothing that is not between this program and this worker.
    let small = g.lend(4096)?;
    let light = g.image(4, 4, HALVES)?;
    good &= g.show(i, (33, 32), small.0) == Err(Error::Wrong) && g.show(i, (32, 32), small.0) == Ok(()) && g.show(light, (4, 4), small.0) == Ok(());
    good &= g.show(i, (32, 32), 9999) == Err(Error::Wrong) && g.show(i, (32, 32), i.0) == Err(Error::Wrong) && g.show(i, (wide as u32 + 1, 1), to) == Err(Error::Wrong);
    good &= g.lend_as(0xFFFF_0000, 4096) == Err(Error::Limit) && g.lend_as(memory.number(), 0) == Err(Error::Wrong) && g.lend_as(memory.number(), LENT_BYTES as u32 + 1) == Err(Error::Wrong);
    good &= g.lend_as(small.1.number(), 8192) == Err(Error::Limit);
    let mut other = Gpu::start()?;
    good &= other.lend_as(memory.number(), 4096) == Err(Error::Limit);
    drop(other);
    good &= matches!(g.lend(0), Err(Error::Wrong)) && matches!(g.lend(LENT_BYTES + 1), Err(Error::Wrong));
    // So many, and no more; when they are let go of there is room again. What was shown stays as long as somebody looks at it.
    let more: [_; LENT - 2] = core::array::from_fn(|_| g.lend(4096));
    good &= more.iter().all(|m| m.is_ok()) && matches!(g.lend(4096), Err(Error::Limit));
    for (n, _) in more.into_iter().flatten() { g.take_back(n)?; }
    g.take_back(to)?;
    good &= memory.copy(0, &mut part[..4]) && part[..4] == color(0) && g.show(i, (1, 1), to) == Err(Error::Wrong) && g.take_back(to) == Err(Error::Wrong);
    drop(memory);
    let again = g.lend(wide * high * 4)?;
    g.show(i, (wide as u32, 1), again.0)?;
    for n in [again.0, small.0] { g.take_back(n)?; }
    for x in [i, light] { g.drop_image(x)?; }
    Ok(good)
}

/// A texture of noise in seven sizes: seen from nearer and further away the right one is there, pixel for pixel.
fn sizes(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::RGBA;
    const TEXTURE: (u32, u32) = (64, 32);
    let mut seed = 77;
    let first: Vec<u8> = (0..TEXTURE.0 * TEXTURE.1).flat_map(|_| noise(&mut seed).to_le_bytes()).collect();
    let mut all = levels::all_smaller(TEXTURE, Format::Rgba8, &first, ColorSpace::Srgb);
    all.insert(0, first);
    let t = g.texture(TEXTURE.0, TEXTURE.1, RGBA, all.len() as u32)?;
    for (n, data) in all.iter().enumerate() { g.upload_level(t, n as u32, level_size(TEXTURE, n as u32), data)?; }
    let (picture, corners) = (g.image(WIDE, HIGH, RGBA)?, &corners()[..6 * 32]);
    let b = g.buffer(corners.len() as u32, Kind::Vertex)?;
    g.write(b, 0, corners)?;
    let p = g.render(PLAIN[0], FITTING, &wire::drawing(&drawing(Format::Rgba8)))?;
    let near = Sampler::new(Filter::Nearest, Wrap::Repeat);
    let group = g.group_of(p, &wire::group(&[(0, 0, With::TextureAndSampler(t.0, ColorSpace::Encoded, near))]))?;
    let mut good = all.len() == 7;
    let mut out = alloc::vec![0; (WIDE * HIGH * 4) as usize];
    for (n, level) in all.iter().enumerate() {
        let (scale, size) = ((1 << n) as f32, level_size(TEXTURE, n as u32));
        let push = [scale / TEXTURE.0 as f32, scale / TEXTURE.1 as f32, 0.0, 0.0].iter().flat_map(|f: &f32| f.to_le_bytes()).collect();
        let area = Area::new(0, 0, WIDE as usize, HIGH as usize).map_err(|_| Error::Wrong)?;
        let draw = compute::Draw { pipeline: p.0, group: Some(group.0), push, vertices: alloc::vec![(b.0, 0)], indices: None, range: 0..6, copies: 0..1, base_vertex: 0, viewport: Viewport::whole(WIDE, HIGH), scissor: None, mark: 0, counts: None };
        g.pass(&wire::pass(&compute::Pass { target: picture.0, depth_image: None, area, color: Load::Clear([0.0; 4]), space: ColorSpace::Encoded, others: Vec::new(), depth: Load::Keep, stencil: Load::Keep, draws: alloc::vec![draw] }))?;
        g.download(picture, (0, 0), (WIDE, HIGH), &mut out)?;
        // (The last ones have a single row, and every place is on it.)
        good &= out.chunks_exact(4).enumerate().all(|(i, c)| {
            let (x, y) = (i as u32 % WIDE, i as u32 / WIDE);
            let y = if size.1 << n == TEXTURE.1 { y } else { 0 };
            let at = ((y % size.1 * size.0 + x % size.0) * 4) as usize;
            level.get(at..at + 4) == Some(c)
        });
    }
    good &= g.texture(TEXTURE.0, TEXTURE.1, RGBA, 8) == Err(Error::Limit) && g.upload_level(t, 7, (1, 1), &[0; 4]) == Err(Error::Wrong);
    for i in [t, picture] { g.drop_image(i)?; }
    g.drop_buffer(b)?;
    g.drop_group(group)?;
    g.drop_pipeline(p)?;
    Ok(good)
}

/// A shader says how much is drawn, and the picture goes into a texture and out of it again; nothing of both comes here before the end.
fn handed(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::RGBA;
    let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let corners = corners();
    let (b, asked, counts) = (g.buffer(corners.len() as u32, Kind::Vertex)?, g.buffer(32, Kind::Storage)?, g.buffer(32, Kind::Storage)?);
    g.write(b, 0, &corners)?;
    g.write(asked, 0, &words(&[0, 1, 0, 0]))?;
    g.write(counts, 0, &words(&[0, 1, 0, 0, 0, 0, 1, 1]))?;
    let (count, p) = (g.compute(COUNTS, "main")?, g.render(PLAIN[0], PLAIN[1], &wire::drawing(&drawing(Format::Rgba8)))?);
    let group = g.group(count, &[(0, 0, asked), (0, 1, counts)])?;
    g.run(group, &[], [1, 1, 1])?;
    let area = Area::new(0, 0, WIDE as usize, HIGH as usize).map_err(|_| Error::Wrong)?;
    let draw = compute::Draw { pipeline: p.0, group: None, push: 1u32.to_le_bytes().into(), vertices: alloc::vec![(b.0, 0)], indices: None, range: 0..0, copies: 0..0, base_vertex: 0, viewport: Viewport::whole(WIDE, HIGH), scissor: None, mark: 0, counts: Some((counts.0, 0, 2)) };
    let mut pass = compute::Pass { target: 0, depth_image: None, area, color: Load::Clear([0.0, 0.0, 0.0, 1.0]), space: ColorSpace::Encoded, others: Vec::new(), depth: Load::Keep, stencil: Load::Keep, draws: alloc::vec![draw] };
    let (first, second, t) = (g.image(WIDE, HIGH, RGBA)?, g.image(WIDE, HIGH, RGBA)?, g.texture(WIDE * 2, HIGH * 2, RGBA, 3)?);
    pass.target = first.0;
    // (Two draws are asked for: the shader's, and behind it one that has no corners.)
    g.pass(&wire::pass(&pass))?;
    // The same, said here.
    (pass.target, pass.draws[0].range, pass.draws[0].copies, pass.draws[0].counts) = (second.0, 0..6, 0..1, None);
    g.pass(&wire::pass(&pass))?;
    let mut all = [alloc::vec![1; (WIDE * HIGH * 4) as usize], alloc::vec![2; (WIDE * HIGH * 4) as usize]];
    g.download(second, (0, 0), (WIDE, HIGH), &mut all[1])?;
    let some = all[1].chunks_exact(4).any(|c| c != [0, 0, 0, 255]);
    g.copy((first, 0), (0, 0), (WIDE, HIGH), (t, 1), (0, 0))?;
    g.copy((t, 1), (0, 0), (WIDE, HIGH), (second, 0), (0, 0))?;
    g.download(second, (0, 0), (WIDE, HIGH), &mut all[0])?;
    let mut good = some && all[0] == all[1] && g.copy((t, 2), (0, 0), (WIDE, HIGH), (second, 0), (0, 0)) == Err(Error::Wrong);
    g.write(counts, 0, &words(&[600]))?;
    pass.draws[0].counts = Some((counts.0, 0, 1));
    good &= g.pass(&wire::pass(&pass)) == Err(Error::Wrong) && g.run_counted(group, &[], counts, 20).is_ok() && g.run_counted(group, &[], counts, 24) == Err(Error::Wrong);
    for i in [first, second, t] { g.drop_image(i)?; }
    for b in [b, asked, counts] { g.drop_buffer(b)?; }
    for p in [count, p] { g.drop_pipeline(p)?; }
    g.drop_group(group)?;
    Ok(good)
}

/// More than fits the shared memory at once goes there and comes back.
fn carries(g: &mut Gpu) -> Result<bool, Error> {
    let mut seed = 7;
    let there: Vec<u8> = (0..(5 << 19) / 4).flat_map(|_| noise(&mut seed).to_le_bytes()).collect();
    let b = g.buffer(there.len() as u32 + 8, Kind::Storage)?;
    g.write(b, 4, &there)?;
    let mut back = alloc::vec![1; there.len() + 8];
    g.read(b, 0, &mut back)?;
    g.drop_buffer(b)?;
    Ok(back[..4] == [0; 4] && back[4..there.len() + 4] == there[..] && back[there.len() + 4..] == [0; 4])
}

fn refuses(g: &mut Gpu) -> Result<bool, Error> {
    let f = Flow::new(g)?;
    let u = g.buffer(64, Kind::Uniform)?;
    let p = g.compute(FLOW, "main")?;
    let mut b = [0u8; 8];
    let bytes = NUMBERS as u32 * 4;
    let mut good = g.read(f.from, bytes - 4, &mut b) == Err(Error::Wrong) && g.write(f.from, 2, &b) == Err(Error::Wrong) && g.write(f.from, u32::MAX - 3, &b) == Err(Error::Wrong);
    good &= g.group(p, &[(0, 0, f.from)]) == Err(Error::Binding { set: 0, binding: 1 });
    good &= g.group(p, &[(0, 0, f.from), (0, 1, u)]) == Err(Error::Binding { set: 0, binding: 1 });
    good &= g.run(f.group, &[0; 4], GROUPS) == Err(Error::Limit);
    g.drop_buffer(u)?;
    good &= g.read(u, 0, &mut b) == Err(Error::Wrong) && g.drop_buffer(u) == Err(Error::Wrong);
    // The buffers of a group stay as long as it does.
    for b in [f.from, f.to] { g.drop_buffer(b)?; }
    good &= g.run(f.group, &push(9), GROUPS).is_ok();
    g.drop_group(f.group)?;
    g.drop_pipeline(p)?;
    Ok(good)
}

fn checks(g: &mut Gpu) -> bool {
    let mut good = matches!(g.compute(&FLOW[..FLOW.len() / 2], "main"), Err(Error::Shader(_)));
    good &= matches!(g.compute(FLOW, "other"), Err(Error::Shader(_))) && matches!(g.compute(b"not a shader", "main"), Err(Error::Shader(_)));
    // Single words changed: each is refused, or is a shader that still means something. Nothing breaks.
    let mut seed = 1;
    for _ in 0..200 {
        let mut m = FLOW.to_vec();
        let at = noise(&mut seed) as usize % (m.len() / 4) * 4;
        m[at..at + 4].copy_from_slice(&(noise(&mut seed) % 400).to_le_bytes());
        match g.compute(&m, "main") { Ok(p) => good &= g.drop_pipeline(p).is_ok(), Err(Error::Shader(_) | Error::Limit) => {} Err(_) => good = false }
    }
    good
}

fn limits(g: &mut Gpu) -> Result<bool, Error> {
    let room = g.room();
    let mut good = room >= 16 << 20 && g.buffer(room + 4, Kind::Storage) == Err(Error::Limit) && g.buffer(0, Kind::Storage) == Err(Error::Limit) && g.buffer(6, Kind::Storage) == Err(Error::Limit);
    let half = g.buffer(room / 2, Kind::Storage)?;
    good &= g.buffer(room / 2 + 4, Kind::Storage) == Err(Error::Limit);
    g.drop_buffer(half)?;
    let whole = g.buffer(room / 4 * 3, Kind::Storage)?;
    g.drop_buffer(whole)?;
    // In pieces, so that there may be no room left in one: that is refused, and nothing else is lost.
    let part = room / 16;
    let a = g.buffer(part * 5, Kind::Storage)?;
    let b = g.buffer(part, Kind::Storage)?;
    let c = g.buffer(part * 5, Kind::Storage)?;
    let d = g.buffer(part, Kind::Storage)?;
    g.write(d, part - 4, &[3; 4])?;
    g.drop_buffer(a)?;
    g.drop_buffer(c)?;
    match g.buffer(part * 12, Kind::Storage) { Ok(e) => g.drop_buffer(e)?, Err(Error::Limit) => {} Err(e) => return Err(e) }
    let mut x = [0; 4];
    g.read(d, part - 4, &mut x)?;
    good &= x == [3; 4];
    for x in [b, d] { g.drop_buffer(x)?; }
    Ok(good)
}

/// What it says it can do it can, and no more.
fn able(g: &mut Gpu) -> Result<bool, Error> {
    use aurora_userland::gpuipc::{DEPTH_MARKS, RGBA};
    let (words, n) = g.abilities::<{ abilities::WORDS }>()?;
    let Some(a) = Abilities::from_words(&words[..n]) else { return Ok(false) };
    Line::new().s("gputest: images of ").u(a.side as u64).s(" pixels a side, ").u(a.uniform_bytes as u64).s(" bytes of uniforms, ").u(a.push_bytes as u64).s(" of push constants, groups of ").u(a.group_invocations as u64)
        .s(if a.marks { ", marks" } else { "" }).s(if a.fragment_writes { ", pixels write" } else { "" }).s(if a.some_images { ", some images alone" } else { "" }).say();
    let all = Abilities::all(g.room() as u64);
    let mut good = all.covers(&a) && a.covers(&Abilities::BASE) && (g.on_device() || a == all);
    for (kind, most) in [(Kind::Uniform, a.uniform_bytes), (Kind::Storage, a.storage_bytes)] {
        good &= g.buffer(most.saturating_add(4) & !3, kind) == Err(Error::Limit);
        if most <= g.room() / 2 { let b = g.buffer(most, kind)?; g.drop_buffer(b)?; }
    }
    let i = g.image(a.side, 1, RGBA)?;
    good &= g.image(a.side + 1, 1, RGBA) == Err(Error::Limit);
    g.drop_image(i)?;
    let marks = g.image(8, 8, DEPTH_MARKS);
    good &= marks.is_ok() == a.marks;
    if let Ok(i) = marks { g.drop_image(i)?; }
    Ok(good)
}

/// Two at once, each with its own things; a third is one too many for one program.
fn apart(g: &mut Gpu) -> Result<bool, Error> {
    let mut other = Gpu::start()?;
    let (a, b) = (g.buffer(64, Kind::Storage)?, other.buffer(64, Kind::Storage)?);
    g.write(a, 0, &[1; 64])?;
    other.write(b, 0, &[2; 64])?;
    let (mut x, mut y) = ([0; 64], [0; 64]);
    g.read(a, 0, &mut x)?;
    other.read(b, 0, &mut y)?;
    let good = x == [1; 64] && y == [2; 64] && matches!(Gpu::start(), Err(Error::Busy)) && other.on_device() == g.on_device();
    g.drop_buffer(a)?;
    Ok(good)
}

/// Work without an end: given up, with the device if it is on one. Something else is computed afterwards.
fn ends(mut g: Gpu) -> Result<bool, Error> {
    let p = g.compute(UNTIL, "main")?;
    let b = g.buffer(8, Kind::Storage)?;
    let group = g.group(p, &[(0, 0, b)])?;
    g.write(b, 0, &1000u32.to_le_bytes())?;
    g.run(group, &[], [1, 1, 1])?;
    let mut got = [0; 8];
    g.read(b, 0, &mut got)?;
    let mut good = got[4..] == 1000u32.to_le_bytes();
    g.write(b, 0, &[0; 8])?;
    let t0 = uptime_ms();
    let r = g.run(group, &[], [1, 1, 1]);
    Line::new().s("gputest: endless work given up after ").u(uptime_ms() - t0).s(" ms").say();
    if g.on_device() {
        good &= r == Err(Error::Lost) && g.buffer(4, Kind::Storage) == Err(Error::Lost);
        drop(g);
        // Its place on the GPU is free again soon.
        sleep(500);
        let mut g = Gpu::start()?;
        good &= computes(&mut g)?;
        Line::new().s("gputest: the next worker computes on ").s(if g.on_device() { "the GPU" } else { "the processor" }).say();
    } else {
        good &= r == Err(Error::Endless) && computes(&mut g)?;
        g.read(b, 0, &mut got)?;
        good &= got == [0; 8];
    }
    Ok(good)
}

fn hold() -> Result<(), Error> {
    let mut g = Gpu::start()?;
    let f = Flow::new(&mut g)?;
    let (mut seed, mut runs) = (3, 0);
    Line::new().s("gputest hold: computes on ").s(if g.on_device() { "the GPU" } else { "the processor" }).say();
    let t0 = uptime_ms();
    while uptime_ms() - t0 < 60_000 {
        let t = uptime_ms();
        match f.run(&mut g, &mut seed, 9) {
            Ok((n, out)) => { runs += 1; if runs % 16 == 1 && here(&n, 9).is_none_or(|h| h != out) { say("gputest hold: a wrong result BAD\n"); } }
            Err(e) => {
                Line::new().s("gputest hold: lost after ").u(runs).s(" runs, heard of in ").u(uptime_ms() - t).s(" ms").s(if e == Error::Lost { " ok" } else { " BAD" }).say();
                drop(g);
                // (A driver that has ended is started again within that.)
                sleep(5000);
                let mut g = Gpu::start()?;
                let same = computes(&mut g)?;
                Line::new().s("gputest hold: goes on with ").s(if g.on_device() { "the GPU" } else { "the processor" }).s(if same { " ok" } else { " BAD" }).say();
                return Ok(());
            }
        }
        sleep(20);
    }
    Line::new().s("gputest hold: ").u(runs).s(" runs, nothing was lost").say();
    Ok(())
}

fn main() -> i32 {
    let Ok(m) = mmap_anon(HEAP_BYTES, true, false) else { say("gputest: no memory\n"); return 1 };
    unsafe { ALLOC.init(m, HEAP_BYTES) };
    let mut block = [0u8; 64];
    let hold_on = arg_block(args_into(&mut block)).0.any(|a| a == "hold");
    if hold_on { if let Err(e) = hold() { Line::new().s("gputest hold: ").s(name(e)).s(" BAD").say(); } say("gputest: done\n"); return 0; }
    let t0 = uptime_ms();
    let mut g = match Gpu::start() { Ok(g) => g, Err(e) => { Line::new().s("gputest: no worker: ").s(name(e)).s(" BAD").say(); return 1; } };
    Line::new().s("gputest: computes on ").s(if g.on_device() { "the GPU" } else { "the processor" }).s(", ").u(g.room() as u64 >> 20).s(" MiB for buffers, started in ").u(uptime_ms() - t0).s(" ms").say();
    let each = |what: &str, r: Result<bool, Error>| { if let Err(e) = r { Line::new().s("gputest: ").s(name(e)).say(); } ok(what, r == Ok(true)); };
    each("a shader leaves what the interpreter makes of it", computes(&mut g));
    each("it draws what the interpreter draws", draws(&mut g));
    each("two pictures come of one pass", several(&mut g));
    each("light brighter than white is kept", bright(&mut g));
    each("a texture is seen in the size that fits", sizes(&mut g));
    each("what a shader counted is drawn, and copied into a texture", handed(&mut g));
    each("a picture as large as a screen comes at once", shown(&mut g));
    each("large buffers go there and come back", carries(&mut g));
    each("what is not there or does not fit is refused", refuses(&mut g));
    each("broken shaders are refused", Ok(checks(&mut g)));
    each("nobody gets more than the limits", limits(&mut g));
    each("what it says it can do it can, and no more", able(&mut g));
    each("two workers do not see each other", apart(&mut g));
    each("work without an end is given up", ends(g));
    say("gputest: done\n");
    0
}

fn name(e: Error) -> &'static str {
    match e { Error::Busy => "busy", Error::Wrong => "wrong", Error::Limit => "limit", Error::Shader(_) => "shader", Error::Binding { .. } => "binding", Error::Endless => "endless", Error::Parts => "parts", Error::Lost => "lost" }
}
