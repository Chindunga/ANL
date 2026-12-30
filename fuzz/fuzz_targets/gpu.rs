#![no_main]
//! Programs that compute and draw on the GPU, from both sides: a program that asks its worker for anything at all (`gpud`), and an app
//! whose worker answers with anything at all (the SDK's `gpu`).
use appkit::gpu::{Area, Bound, Buffer, Draw, Format, Gone, Kind, Load, Pass, Pixels, Queue, Said, Viewport, Wire, PART};
use aurora_gfx::agx::{compute::{self, serve::{ipc, serve, Shared}, wire, Limits, Nowhere, With, Worker}, pipeline::*, render::{ColorSpace, Filter}};
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeSet;
use std::rc::Rc;

#[path = "../../gfx/tests/shaders/any.rs"]
#[allow(dead_code)]
mod any;

macro_rules! ours { ($($n:literal)*) => { [$(include_bytes!(concat!("../../gfx/shaders/", $n, ".spv")), include_bytes!(concat!("../../gfx/shaders/", $n, ".o.spv")),)*] } }
static OURS: [&[u8]; 22] = ours!("floats.comp" "ints.comp" "flow.comp" "memory.comp" "group.comp" "picture.comp" "until.comp" "halves.comp" "counts.comp" "rows.comp" "blur.comp");
static VERTEX: [&[u8]; 8] = ours!("plain.vert" "world.vert" "places.vert" "lit.vert");
static FRAGMENT: [&[u8]; 26] = ours!("plain.frag" "world.frag" "marks.frag" "show.frag" "slopes.frag" "edges.frag" "levels.frag" "fitting.frag" "split.frag" "pair.frag" "bright.frag" "places.frag" "lit.frag");
const LIMITS: Limits = Limits { bytes: 1 << 20, images: 1 << 20, objects: 24, steps: 200_000 };

/// The input, byte by byte; zeros after its end.
struct From<'a>(&'a [u8]);
impl From<'_> {
    fn byte(&mut self) -> u8 { let Some((b, rest)) = self.0.split_first() else { return 0 }; self.0 = rest; *b }
    fn word(&mut self) -> u32 { u32::from_le_bytes([self.byte(), self.byte(), self.byte(), self.byte()]) }
    /// Mostly a small number, sometimes a large one or any.
    fn some(&mut self) -> u32 {
        match self.byte() { b @ 0..=199 => (b % 40).into(), b @ 200..=229 => u32::from(b - 199) * 4096 / 4, b @ 230..=247 => [255, 256, 257, 65536, PART as u32 - 4, PART as u32, PART as u32 + 4, 1 << 20, 1 << 31, u32::MAX, u32::MAX - 3, 0][b as usize % 12], _ => self.word() }
    }
}

/// Something that fits the shaders for corners, mostly.
fn drawing(f: &mut From) -> Drawing {
    let space = if f.byte() % 2 == 0 { ColorSpace::Encoded } else { ColorSpace::Srgb };
    let format = |b: u8| match b % 8 { 0 => VertexFormat::Float(b >> 3 & 7), 1 => VertexFormat::Unorm8x4, 2 => VertexFormat::Int(2), 3 => VertexFormat::Float16x2, _ => VertexFormat::Float(4) };
    let corner = VertexBuffer { stride: u32::from(f.byte()) & !3, per_copy: f.byte() > 200, attributes: (0..4).map(|n| Attribute { location: n, offset: u32::from(f.byte() % 20) * 4 % 64, format: format(f.byte()) }).collect() };
    Drawing {
        buffers: vec![corner], topology: if f.byte() < 128 { Topology::Triangles } else { Topology::Strip }, cull: [Cull::None, Cull::Front, Cull::Back][f.byte() as usize % 3], front: Front::Clockwise,
        depth: (f.byte() > 128).then_some(Depth { compare: [Compare::Less, Compare::Always, Compare::GreaterEqual][f.byte() as usize % 3], write: true }),
        stencil: (f.byte() > 160).then(|| Stencil { read: f.byte(), write: f.byte(), ..Stencil::both(StencilFace { compare: [Compare::Less, Compare::Always, Compare::NotEqual][f.byte() as usize % 3],
            fail: [StencilOp::Zero, StencilOp::Replace, StencilOp::DecrementClamp][f.byte() as usize % 3], depth_fail: StencilOp::Invert, pass: [StencilOp::IncrementWrap, StencilOp::IncrementClamp, StencilOp::DecrementWrap][f.byte() as usize % 3] }) }),
        blend: [ColorBlend::Replace, ColorBlend::Over, ColorBlend::Add][f.byte() as usize % 3], space, format: match f.byte() { 0..150 => Format::Rgba8, 150..200 => Format::Rgba16F, _ => Format::Bgra8 },
        samples: if f.byte() < 170 { Samples::One } else { Samples::Four },
        others: (0..f.byte() as usize % 9 / 2).map(|n| ([Format::Rgba8, Format::Bgra8, Format::Rgba16F, Format::Rgba8][n], space)).collect(),
    }
}
fn viewport(f: &mut From) -> Viewport { let mut v = || f32::from(f.byte()) - 64.0; Viewport { x: v(), y: v(), width: v(), height: v(), near: 0.0, far: 1.0 } }

struct Memory(Vec<u8>, Vec<(u32, Vec<u8>)>);
impl Shared for Memory {
    fn take(&self, n: usize) -> Vec<u8> { self.0[..n].to_vec() }
    fn give(&mut self, b: &[u8]) { self.0[..b.len()].copy_from_slice(b); }
    fn lend(&mut self, id: u32, nr: u32, bytes: usize) -> bool {
        assert!((1..=ipc::LENT_BYTES).contains(&bytes));
        // (As the kernel would: what it does not know, or is not so long, cannot be mapped.)
        let good = self.1.len() < ipc::LENT && nr % 4 != 0 && bytes <= 1 << 16;
        if good { self.1.push((id, vec![0; bytes])); }
        good
    }
    fn lent(&mut self, id: u32) -> Option<&mut [u8]> { self.1.iter_mut().find(|l| l.0 == id).map(|l| &mut l.1[..]) }
    fn unlend(&mut self, id: u32) -> bool { let n = self.1.len(); self.1.retain(|l| l.0 != id); self.1.len() < n }
}

/// Requests to a worker on the processor.
fn asked(mut f: From) {
    let mut w: Worker<Nowhere> = Worker::on_processor(LIMITS);
    let mut m = Memory(vec![0; PART], Vec::new());
    let mut given = BTreeSet::new();
    for nr in 0..48 {
        if f.0.is_empty() { break; }
        let mut q = ipc::Ask { op: u32::from(f.byte()) % 19, nr, a: f.some(), b: f.some(), c: f.some(), d: 1 };
        let mut more = Vec::new();
        match q.op {
            ipc::BUFFER => q.b = 1 + q.b % 5,
            ipc::IMAGE => (q.c, q.d) = (1 + q.c % 5, u32::from(f.byte()) % 9),
            ipc::UPLOAD | ipc::DOWNLOAD => { (q.b, q.c, q.d) = (q.b % 64 | (q.b >> 6) << 16, q.c % 64 | (q.c >> 6) << 16, u32::from(f.byte()) % 8); m.0[0] = f.byte(); }
            ipc::WRITE => for i in 0..8 { m.0[i] = f.byte(); },
            ipc::COMPUTE => {
                let mut words: Vec<u32> = OURS[f.byte() as usize % OURS.len()].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                if f.byte() % 2 == 1 { any::change(&mut words, &mut || (0..3).fold(0, |n, _| n << 8 | u64::from(f.byte()))); }
                if q.a < 200 { q.a = words.len() as u32 * 4; }
                for (to, w) in m.0.chunks_exact_mut(4).zip(words) { to.copy_from_slice(&w.to_le_bytes()); }
                more = if f.byte() < 240 { b"main".to_vec() } else { (0..5).map(|_| f.byte()).collect() };
            }
            ipc::GROUP => {
                q.b = q.b.min(40);
                // Most often what is there: the last buffers, at the first bindings.
                for i in 0..q.b {
                    let b = f.byte();
                    let of = given.iter().rev().nth(b as usize % 8).copied().unwrap_or(b.into());
                    for (j, v) in [u32::from(b == 255), i, of].into_iter().enumerate() { m.0[(i * 12) as usize + j * 4..][..4].copy_from_slice(&v.to_le_bytes()); }
                }
            }
            ipc::RENDER => {
                let (v, p) = (VERTEX[f.byte() as usize % VERTEX.len()], FRAGMENT[f.byte() as usize % FRAGMENT.len()]);
                let how = wire::drawing(&drawing(&mut f));
                let mut all = [v, p, &how].concat();
                if f.byte() % 4 == 0 { let at = f.word() as usize % all.len(); all[at] = f.byte(); }
                m.0[..all.len()].copy_from_slice(&all);
                (q.a, q.b, q.c, more) = (v.len() as u32, p.len() as u32, how.len() as u32, b"main\0main".to_vec());
                if f.byte() == 255 { q.b = f.some(); }
            }
            ipc::GROUP_OF => {
                let mut of = |b: u8| given.iter().rev().nth(b as usize % 8).copied().unwrap_or(b.into());
                let sampler = Sampler::new(Filter::Linear, Wrap::Mirror);
                let with: Vec<_> = (0..q.b % 5).map(|n| { let (k, id) = (f.byte(), of(f.byte())); (u32::from(k > 200), n, match k % 5 { 0 => With::Buffer(id), 1 => With::Texture(id, ColorSpace::Srgb), 2 => With::Sampler(sampler), 3 => With::Image(id), _ => With::TextureAndSampler(id, ColorSpace::Encoded, sampler) }) }).collect();
                let b = wire::group(&with);
                m.0[..b.len()].copy_from_slice(&b);
                q.b = b.len() as u32;
            }
            ipc::PASS => {
                let of = |b: u8| given.iter().rev().nth(b as usize % 16).copied().unwrap_or(b.into());
                let draw = |f: &mut From| compute::Draw {
                    pipeline: of(f.byte()), group: Some(f.byte()).filter(|b| *b < 160).map(of), push: vec![f.byte(); [4, 16, 8, 0][f.byte() as usize % 4]], vertices: vec![(of(f.byte()), u32::from(f.byte()) & !3)],
                    indices: Some(f.byte()).filter(|b| *b < 60).map(|b| (of(b), 0, IndexFormat::U16)), range: 0..f.byte().into(), copies: 0..1 + u32::from(f.byte() > 250), base_vertex: 0, viewport: viewport(f), scissor: None, mark: f.byte(), counts: Some(f.byte()).filter(|b| *b < 60).map(|b| (of(b), u32::from(b & 12), [1, 1, 3, u32::MAX][b as usize / 15])),
                };
                let (target, depth_image) = (of(f.byte()), Some(f.byte()).filter(|b| *b > 100).map(of));
                let area = Area::new(0, 0, 1 + f.byte() as usize % 32, 1 + f.byte() as usize % 32).unwrap();
                let others = (0..f.byte() % 7 / 2).map(|n| Other { image: of(f.byte()), color: if n == 2 { Load::Keep } else { Load::Clear([0.25; 4]) }, space: ColorSpace::Srgb }).collect();
                let draws = (0..f.byte() % 4).map(|_| draw(&mut f)).collect();
                let mut b = wire::pass(&compute::Pass { target, depth_image, area, color: Load::Clear([0.5; 4]), space: ColorSpace::Encoded, others, depth: if depth_image.is_some() != (f.byte() > 200) { Load::Clear(1.0) } else { Load::Keep }, stencil: if depth_image.is_some() && f.byte() > 128 || f.byte() > 230 { Load::Clear(3) } else { Load::Keep }, draws });
                if f.byte() % 4 == 0 { let at = f.word() as usize % b.len(); b[at] = f.byte(); }
                m.0[..b.len()].copy_from_slice(&b);
                q.a = b.len() as u32;
            }
            ipc::RUN_COUNTED => { (q.b, q.c) = (given.iter().rev().nth(q.b as usize % 16).copied().unwrap_or(q.b), q.c % 32); more = vec![0; [0, 4, 8, 16][f.byte() as usize % 4]]; }
            ipc::COPY => {
                q.b = given.iter().rev().nth(q.b as usize % 16).copied().unwrap_or(q.b);
                let mut small = || match f.byte() { b @ 0..250 => u32::from(b) % 20, _ => f.word() };
                more = [small() % 3, small(), small(), 1 + small(), 1 + small(), small() % 3, small(), small()].iter().flat_map(|w| w.to_le_bytes()).collect();
            }
            ipc::LEND => if q.b < 256 { q.b *= 257; },
            ipc::SHOW => { (q.b, q.c) = (q.b % 64 | (q.b >> 6) << 16, q.c % 64 | (q.c >> 6) << 16); q.d = m.1.get(f.byte() as usize % 5).map_or(q.d, |l| l.0); }
            ipc::RUN => { (q.b, q.c) = (q.b % 70000, q.c % 9); q.d = 1 + u32::from(f.byte() == 255); more = (0..f.byte() as usize).map(|i| i as u8).collect(); }
            _ => {}
        }
        // Many requests are about something there is.
        if matches!(q.op, ipc::DROP | ipc::WRITE | ipc::READ | ipc::GROUP | ipc::RUN | ipc::RUN_COUNTED | ipc::COPY | ipc::UPLOAD | ipc::DOWNLOAD | ipc::SHOW | ipc::GROUP_OF) { if let Some(id) = given.iter().rev().nth(q.a as usize % 16) { q.a = *id; } }
        let a = serve(&mut w, &q, &more, &mut m);
        assert_eq!(a.nr, nr);
        assert!(a.state <= ipc::ENDLESS || a.state == ipc::PARTS, "a worker on the processor was lost");
        assert!(w.used() <= LIMITS.bytes && w.used_images() <= LIMITS.images);
        if a.state == ipc::DONE && matches!(q.op, ipc::BUFFER | ipc::COMPUTE | ipc::GROUP | ipc::IMAGE | ipc::RENDER | ipc::GROUP_OF | ipc::LEND) { assert!(given.insert(a.a), "a number was given twice"); }
    }
}

/// A worker that says what the input says.
struct Any<'a> { f: From<'a>, nr: u32, open: bool, asked: usize }
impl Wire for Any<'_> {
    fn send(&mut self, b: &[u8]) -> Result<(), Gone> {
        assert!(self.open, "spoken to after it was gone");
        let q = ipc::Ask::from(b).expect("a whole request");
        assert!(b.len() - ipc::ASK <= ipc::MORE_MAX);
        (self.nr, self.asked) = (q.nr, self.asked + 1);
        if self.f.byte() == 255 { self.open = false; return Err(Gone); }
        Ok(())
    }
    fn hear(&mut self) -> Result<Option<[u8; ipc::ANSWER]>, Gone> {
        assert!(self.open, "listened to after it was gone");
        let a = match self.f.byte() {
            0..=199 => ipc::Answer { nr: self.nr, state: ipc::DONE, a: self.f.some(), b: self.f.some() },
            200..=239 => ipc::Answer { nr: self.nr, state: u32::from(self.f.byte() % 9), a: self.f.word(), b: self.f.word() },
            240..=249 => { self.open = false; ipc::Answer { nr: self.nr.wrapping_add(self.f.some() | 1 << 31), state: 0, a: 0, b: 0 } }
            _ => { self.open = false; return Err(Gone); }
        };
        if a.state == ipc::LOST || a.state > ipc::PARTS { self.open = false; }
        Ok(Some(a.bytes()))
    }
    fn put(&mut self, b: &[u8]) { assert!(b.len() <= PART); }
    fn take(&mut self, to: &mut [u8]) { assert!(to.len() <= PART); to.fill(self.f.byte()); }
    fn more(&mut self, bytes: usize) -> Option<(u32, Rc<dyn Pixels>)> {
        assert!(bytes <= ipc::LENT_BYTES);
        // (Or less than it should be.)
        match self.f.byte() { 0..=180 => Some((self.f.word(), Rc::new(Lent(bytes)))), 181..=190 => Some((1, Rc::new(Lent(bytes / 2)))), _ => None }
    }
}
struct Lent(usize);
impl Pixels for Lent {
    fn bytes(&self) -> usize { self.0 }
    fn copy(&self, at: usize, to: &mut [u8]) { assert!(at + to.len() <= self.0); to.fill(7); }
}
fn answered(mut f: From) {
    let what: Vec<[u8; 3]> = (0..f.byte() % 24).map(|_| [f.byte(), f.byte(), f.byte()]).collect();
    let mut q = Queue::new(Any { f, nr: 0, open: true, asked: 0 });
    let (mut buffers, mut pipelines, mut groups): (Vec<Buffer>, _, _) = (Vec::new(), Vec::new(), Vec::new());
    let (mut reads, mut lost, mut images, mut kept) = (Vec::new(), false, Vec::new(), Vec::new());
    for [op, a, b] in what {
        let (at, i) = (u32::from(b) * 4, a as usize);
        match op % 18 {
            0 => buffers.push(q.buffer(at, if a % 2 == 0 { Kind::Storage } else { Kind::Uniform })),
            1 => if let Some(to) = buffers.get(i % buffers.len().max(1)) { q.write(*to, at, vec![op; if a > 250 { PART + 4 } else { i }]); },
            2 => if let Some(of) = buffers.get(i % buffers.len().max(1)) { let n = if a > 250 { 2 * PART } else { b as usize }; reads.push((q.read(*of, at, n), n)); },
            3 => pipelines.push(q.pipeline(&vec![op; if a > 250 { PART + 1 } else { i }], if b > 250 { "a very long name, repeated: a very long name" } else { "main" })),
            4 => if let Some(p) = pipelines.get(i % pipelines.len().max(1)) { let with: Vec<_> = buffers.iter().map(|x| (0, a.into(), *x)).cycle().take(if buffers.is_empty() { 0 } else { b as usize % 40 }).collect(); groups.push(q.group(*p, &with)); },
            5 => if let Some(g) = groups.get(i % groups.len().max(1)) { q.run(*g, &vec![1; b as usize * 2], [a.into(), 1, 1]); },
            6 => if let Some(x) = buffers.get(i % buffers.len().max(1)) { q.drop_buffer(*x); },
            7 => if let Some(x) = groups.get(i % groups.len().max(1)) { q.drop_group(*x); },
            8 => images.push(if a < 60 { (q.image(a.into(), b.into(), Format::Rgba16F), 8) } else { (if a > 230 { q.depth_stencil_image(b.into(), 9) } else if a > 200 { q.depth_image(b.into(), 9) } else if a > 180 { q.texture_of(b.into(), 9, Format::Rgba8, vec![a; b as usize * 36 + usize::from(b == 7)], ColorSpace::Srgb) } else { q.image(a.into(), b.into(), Format::Bgra8) }, 4) }),
            9 => if let Some((to, pixel)) = images.get(i % images.len().max(1)) { let (w, h) = (1 + b as usize % 7 * 100, 1 + i); q.upload(*to, Area::new(0, 3, w, h).unwrap(), vec![op; if b == 255 { 3 } else { w * h * pixel }]); },
            10 => if let Some((of, pixel)) = images.get(i % images.len().max(1)) { let (w, h) = (if b == 255 { 70_000 } else { 1 + b as usize % 7 * 100 }, 1 + i); reads.push((q.download(*of, Area::new(1, 0, w, h).unwrap()), w * h * pixel)); },
            11 => pipelines.push(q.render((&vec![op; i * 8], "main"), (&vec![op; if a > 250 { PART } else { b as usize }], "main"), drawing(&mut From(&[a, b, op, a, b])))),
            12 => if let (Some(p), Some((x, _))) = (pipelines.get(i % pipelines.len().max(1)), images.get(b as usize % images.len().max(1))) { groups.push(q.group(*p, &[(0, 0, Bound::Image(*x)), (0, 1, Bound::Texture(*x, ColorSpace::Srgb))])); },
            13 => if let (Some(p), Some((x, _))) = (pipelines.get(i % pipelines.len().max(1)), images.get(b as usize % images.len().max(1))) {
                let d = Draw { group: groups.last().copied(), vertices: buffers.iter().map(|b| (*b, 0)).collect(), push: vec![op; i], ..Draw::new(*p, Viewport::whole(9, 9), 0..3) };
                let draws = vec![d; if a > 253 { 9000 } else { a as usize % 5 }];
                let others = images.iter().take(b as usize % 6 / 2).map(|(i, _)| Other { image: *i, color: Load::Keep, space: ColorSpace::Srgb }).collect();
                q.pass(Pass { others, depth_image: images.first().map(|i| i.0).filter(|_| b > 128), stencil: if b > 200 { Load::Clear(b) } else { Load::Keep }, draws, ..Pass::new(*x, Area::new(0, 0, 9, 9).unwrap()) });
            },
            14 => if let (Some((x, _)), Some((y, _))) = (images.get(i % images.len().max(1)), images.get(b as usize % images.len().max(1))) { q.copy(*x, Area::new(i, 0, if b == 255 { 70_000 } else { 4 }, 3).unwrap(), *y, op.into(), (a.into(), b.into())); },
            15 => if let (Some(g), Some(x)) = (groups.get(i % groups.len().max(1)), buffers.get(b as usize % buffers.len().max(1))) { q.run_counted(*g, &vec![1; i], (*x, at)); },
            16 => if let Some((of, _)) = images.get(i % images.len().max(1)) { let (w, h) = (if b == 255 { 70_000 } else { 1 + b as usize % 7 * 100 }, 1 + i * 4); reads.push((q.frame(*of, Area::new(0, 1, w, h).unwrap()), w * h * 4)); },
            _ => for _ in 0..a % 4 { if let Some(s) = q.step() { heard(s, &mut reads, &mut kept, &mut lost); } },
        }
    }
    let mut n = 0;
    while let Some(s) = q.step() { heard(s, &mut reads, &mut kept, &mut lost); n += 1; assert!(n < 1000); }
    assert!(!q.busy(), "it waits for nothing");
    if !lost { assert!(reads.is_empty(), "nothing was said to a question"); }
}
fn heard(s: Said, reads: &mut Vec<(appkit::gpu::Reading, usize)>, kept: &mut Vec<appkit::gpu::Frame>, lost: &mut bool) {
    assert!(!*lost, "something came after the end");
    match s {
        Said::Data(r, d) => { let i = reads.iter().position(|x| x.0 == r).expect("not asked for, or twice"); assert_eq!(d.len(), reads.remove(i).1); }
        Said::Frame(r, p) => {
            let (i, (w, h)) = (reads.iter().position(|x| x.0 == r).expect("not asked for, or twice"), p.size());
            assert_eq!(w * h * 4, reads.remove(i).1);
            p.row(0, h - 1, &mut vec![0; w]);
            // Some are looked at for longer.
            if h % 8 > 4 { kept.push(p); } else if h % 8 == 1 { kept.clear(); }
        }
        Said::Refused(appkit::gpu::What::Read(r), _) => { let i = reads.iter().position(|x| x.0 == r).expect("not asked for, or twice"); reads.remove(i); }
        Said::Lost => *lost = true,
        _ => {}
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((which, rest)) = data.split_first() else { return };
    if which % 2 == 0 { asked(From(rest)) } else { answered(From(rest)) }
});
