//! Work for shaders, described once: to be done by the interpreter here, and written down for tools/agx-vulkan/shade.cpp to do
//! on a Vulkan device.
use aurora_gfx::agx::{
    buffers::{BufferDesc, BufferPool, Usage}, pipeline::*, render::{Area, ColorSpace, Filter}, resources::{ImageHandle, ImagePool}, shader::Shader, spirv::{Module, Stage},
    halves, level_size, most_levels, state::{ImageBarrier, ImageState}, Capabilities, Format, ImageDesc, SoftwareQueue,
};
use std::{fmt::Write, sync::Arc};

pub enum Res {
    Buffer { at: (u32, u32), uniform: bool, data: Vec<u8> },
    /// `data`: all pixels of its own size, and after them those of each smaller one there is.
    Texture { at: (u32, u32), size: (u32, u32), format: Format, data: Vec<u8>, space: ColorSpace, sampler: Option<Sampler> },
    Sampler { at: (u32, u32), sampler: Sampler },
    Image { at: (u32, u32), size: (u32, u32), format: Format, data: Vec<u8> },
}
pub struct Vertices { pub stride: u32, pub per_copy: bool, pub attributes: Vec<(u32, u32, VertexFormat)>, pub data: Vec<u8> }
pub struct Picture {
    pub shaders: [&'static str; 2], pub size: (u32, u32), pub clear: [f32; 4], pub depth: Option<Depth>, /** With the mark of the draw, and the marks at first. */ pub stencil: Option<(Stencil, u8, u8)>, pub vertices: Vec<Vertices>, pub indices: Option<(IndexFormat, Vec<u8>)>,
    pub count: u32, pub copies: u32, pub first: u32, pub base: i32, pub first_copy: u32, pub topology: Topology, pub cull: Cull, pub front: Front, pub blend: ColorBlend, pub space: ColorSpace,
    pub viewport: Option<Viewport>, pub scissor: Option<(u32, u32, u32, u32)>, pub samples: Samples, pub format: Format,
    /// The images beside the first, and what they are cleared to.
    pub others: Vec<(Format, ColorSpace, [f32; 4])>,
}
impl Default for Picture {
    fn default() -> Self {
        Self { shaders: ["world.vert", "world.frag"], size: (96, 72), clear: [0.0, 0.0, 0.0, 1.0], depth: None, stencil: None, vertices: Vec::new(), indices: None, count: 0, copies: 1, first: 0, base: 0, first_copy: 0, topology: Topology::Triangles,
            cull: Cull::None, front: Front::CounterClockwise, blend: ColorBlend::Replace, space: ColorSpace::Encoded, viewport: None, scissor: None, samples: Samples::One, format: Format::Rgba8, others: Vec::new() }
    }
}
pub enum Work { Compute(&'static str, [u32; 3]), Draw(Box<Picture>) }
/// How near an output must be to that of another device.
#[derive(Clone, Copy, Debug)]
pub enum Near { Exact, Float(f32), /** Bytes may differ by the first, but for so many pixels in a thousand. */ Pixels(u8, usize), /** The same for depths, by the first. */ Depths(f32, usize),
    /** Numbers of 16 bits may differ by the first of what they are, but for so many pixels in a thousand; bytes by two. */ Halves(f32, usize) }
pub struct Job { pub name: &'static str, pub push: Vec<u8>, pub res: Vec<Res>, pub work: Work, pub near: Near }

pub fn bytes<T: Copy, const N: usize>(v: impl IntoIterator<Item = T>, f: impl Fn(T) -> [u8; N]) -> Vec<u8> { v.into_iter().flat_map(f).collect() }
pub fn floats(v: &[f32]) -> Vec<u8> { bytes(v.iter().copied(), f32::to_le_bytes) }
pub fn words(v: &[u32]) -> Vec<u8> { bytes(v.iter().copied(), u32::to_le_bytes) }

pub fn spirv(name: &str) -> &'static [u8] {
    macro_rules! all { ($($n:literal)*) => { match name { $($n => include_bytes!(concat!("../../shaders/", $n, ".spv")), concat!($n, ".o") => include_bytes!(concat!("../../shaders/", $n, ".o.spv")),)* _ => panic!("no {name}") } } }
    all!("floats.comp" "ints.comp" "flow.comp" "memory.comp" "group.comp" "picture.comp" "world.vert" "world.frag" "plain.vert" "plain.frag" "marks.frag" "show.frag" "slopes.frag" "edges.frag" "levels.frag" "split.frag" "bright.frag" "halves.comp" "pair.frag" "fitting.frag" "counts.comp" "rows.comp" "places.vert" "places.frag" "blur.comp" "lit.vert" "lit.frag")
}
pub fn shader(name: &str, stage: Stage) -> Arc<Shader> {
    let m = Module::parse(spirv(name)).unwrap();
    Arc::new(Shader::new(&m, stage, "main").unwrap_or_else(|e| panic!("{name}: {e:?}")))
}

fn wrap(w: Wrap) -> u32 { match w { Wrap::Edge => 0, Wrap::Repeat => 1, Wrap::Mirror => 2, Wrap::Border => 3 } }
fn sampling(s: &Sampler) -> String { format!("{} {} {} {}", u32::from(s.filter == Filter::Linear), wrap(s.wrap[0]), wrap(s.wrap[1]), u32::from(s.between == Filter::Linear)) }

/// The pixels of a texture's sizes, one after the other.
pub fn sizes(size: (u32, u32), format: Format, data: &[u8]) -> Vec<&[u8]> {
    let (mut left, mut all) = (data, Vec::new());
    while !left.is_empty() { let (w, h) = level_size(size, all.len() as u32); let (this, more) = left.split_at((w * h) as usize * format.bytes()); all.push(this); left = more; }
    all
}

/// How shade.cpp knows a format, and the last part of a file's name that has such pixels.
fn known(f: Format) -> u32 { match f { Format::Rgba8 => 0, Format::Bgra8 => 1, Format::Rgba16F => 2 } }
pub fn last(f: Format, otherwise: &str) -> String { if f == Format::Rgba16F { "half".into() } else { otherwise.into() } }

/// A job with all it needs, to be submitted once or more often.
pub struct Ready { pub images: ImagePool, pub buffers: BufferPool, pub queue: SoftwareQueue, name: &'static str, bound: Vec<((u32, u32), Bound)>, what: What }
enum What { Compute(Dispatch), Draw(Pass, ImageHandle, /** None: the pass has its own, and what is in it at the end nobody learns. */ Option<DepthImage>) }
impl Ready {
    pub fn submit(&mut self) -> Result<u64, RunError> {
        match &mut self.what {
            What::Compute(d) => self.queue.submit_dispatch(d, &mut self.images, &mut self.buffers),
            What::Draw(pass, target, depth) => self.queue.submit_shaded_pass(pass, &mut self.images, &mut self.buffers, *target, depth.as_mut()),
        }
    }
    /// The same as four passes, each on a part of the image that meets the others at `x`, `y`. False: it does not draw.
    pub fn submit_in_parts(&mut self, x: usize, y: usize) -> Result<bool, RunError> {
        let What::Draw(pass, target, depth) = &mut self.what else { return Ok(false) };
        let (_, _, w, h) = pass.area.bounds();
        for (l, t, r, b) in [(x, 0, w, y), (0, y, x, h), (0, 0, x, y), (x, y, w, h)] {
            let part = Pass { area: Area::new(l, t, r - l, b - t).unwrap(), ..pass.clone() };
            self.queue.submit_shaded_pass(&part, &mut self.images, &mut self.buffers, *target, depth.as_mut())?;
        }
        Ok(true)
    }
    /// What is in the images and buffers that the job may write to, by the names of the files shade.cpp writes.
    pub fn left(&mut self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut pixels = |i, before| {
            self.images.barrier(i, ImageBarrier { before, after: ImageState::TransferSrc }).unwrap();
            let v = (self.images.bytes(i).unwrap().to_vec(), self.images.descriptor(i).unwrap().format);
            self.images.barrier(i, ImageBarrier { before: ImageState::TransferSrc, after: before }).unwrap();
            v
        };
        if let What::Draw(pass, target, depth) = &self.what {
            for (k, i) in std::iter::once(*target).chain(pass.others.iter().map(|o| o.image)).enumerate() {
                let (v, f) = pixels(i, ImageState::ColorAttachment);
                out.push((format!("{}.{}{}", self.name, last(f, "color"), if k == 0 { String::new() } else { k.to_string() }), v));
            }
            if let Some(depth) = depth { out.push((format!("{}.depth", self.name), floats(depth.values()))); }
            if let Some(marks) = depth.as_ref().and_then(|d| d.marks()) { out.push((format!("{}.stencil", self.name), marks.to_vec())); }
        }
        for (at, b) in &self.bound {
            let name = format!("{}.{}.{}.out", self.name, at.0, at.1);
            match *b {
                Bound::Buffer { buffer, .. } if self.buffers.descriptor(buffer).unwrap().usage.has(Usage::STORAGE) => { let n = self.buffers.descriptor(buffer).unwrap().bytes; let mut to = vec![0; n]; self.buffers.read(buffer, 0, &mut to).unwrap(); out.push((name, to)); }
                Bound::Image(i) => { let (v, f) = pixels(i, ImageState::Storage); out.push((format!("{}.{}.{}.{}", self.name, at.0, at.1, last(f, "out")), v)); }
                _ => {}
            }
        }
        out
    }
}

impl Job {
    /// The job as shade.cpp reads it, and its files.
    pub fn written(&self) -> (String, Vec<(String, Vec<u8>)>) {
        let (mut t, mut files, n) = (String::new(), Vec::new(), self.name);
        if !self.push.is_empty() { writeln!(t, "push {n}.push").unwrap(); files.push((format!("{n}.push"), self.push.clone())); }
        for r in &self.res {
            let ((s, b), data) = match r { Res::Buffer { at, data, .. } | Res::Texture { at, data, .. } | Res::Image { at, data, .. } => (*at, data.clone()), Res::Sampler { at, .. } => (*at, Vec::new()) };
            let (file, out) = (format!("{n}.{s}.{b}.in"), format!("{n}.{s}.{b}.{}", if let Res::Image { format, .. } = r { last(*format, "out") } else { "out".into() }));
            match r {
                Res::Buffer { uniform, .. } => writeln!(t, "buffer {s} {b} {} {file} {}", u32::from(*uniform), if *uniform { "-" } else { &out }),
                Res::Texture { size, format, space, sampler, .. } => writeln!(t, "texture {s} {b} {} {} {file} {} {} {}", size.0, size.1, known(*format), u32::from(*space == ColorSpace::Srgb), sampler.as_ref().map_or("0".into(), |s| format!("1 {}", sampling(s)))),
                Res::Sampler { sampler, .. } => writeln!(t, "sampler {s} {b} {}", sampling(sampler)),
                Res::Image { size, format, .. } => writeln!(t, "image {s} {b} {} {} {file} {} {out}", size.0, size.1, known(*format)),
            }.unwrap();
            files.push((file, data));
        }
        match &self.work {
            Work::Compute(s, g) => { writeln!(t, "compute {s}.spv {} {} {}", g[0], g[1], g[2]).unwrap(); files.push((format!("{s}.spv"), spirv(s).to_vec())); }
            Work::Draw(p) => {
                writeln!(t, "render {}.spv {}.spv {} {} {n}.{} {n}.depth", p.shaders[0], p.shaders[1], p.size.0, p.size.1, last(p.format, "color")).unwrap();
                for s in p.shaders { files.push((format!("{s}.spv"), spirv(s).to_vec())); }
                writeln!(t, "clear {} {} {} {} 1", p.clear[0], p.clear[1], p.clear[2], p.clear[3]).unwrap();
                for (k, v) in p.vertices.iter().enumerate() {
                    writeln!(t, "vertices {} {} {n}.vertices{k}", v.stride, u32::from(v.per_copy)).unwrap();
                    files.push((format!("{n}.vertices{k}"), v.data.clone()));
                    for (location, offset, f) in &v.attributes { writeln!(t, "attribute {location} {k} {} {offset}", vulkan(*f)).unwrap(); }
                }
                if let Some((f, data)) = &p.indices { writeln!(t, "indices {} {n}.indices", if *f == IndexFormat::U16 { 16 } else { 32 }).unwrap(); files.push((format!("{n}.indices"), data.clone())); }
                writeln!(t, "draw {} {} {} {} {}", p.count, p.copies, p.first, p.base, p.first_copy).unwrap();
                let how = |c| match c { Compare::Never => 0, Compare::Less => 1, Compare::Equal => 2, Compare::LessEqual => 3, Compare::Greater => 4, Compare::NotEqual => 5, Compare::GreaterEqual => 6, Compare::Always => 7 };
                let compare = p.depth.map_or(-1, |d| how(d.compare));
                if let Some((s, mark, first)) = &p.stencil {
                    let op = |o| match o { StencilOp::Keep => 0, StencilOp::Zero => 1, StencilOp::Replace => 2, StencilOp::IncrementClamp => 3, StencilOp::DecrementClamp => 4, StencilOp::Invert => 5, StencilOp::IncrementWrap => 6, StencilOp::DecrementWrap => 7 };
                    let [front, back] = [s.front, s.back].map(|f| format!("{} {} {} {}", op(f.fail), op(f.pass), op(f.depth_fail), how(f.compare)));
                    writeln!(t, "stencil {n}.stencil {first} {mark} {} {} {front} {back}", s.read, s.write).unwrap();
                }
                writeln!(t, "state {} {} {} {compare} {} {}", u32::from(p.topology == Topology::Strip), match p.cull { Cull::None => 0, Cull::Front => 1, Cull::Back => 2 }, u32::from(p.front == Front::Clockwise), u32::from(p.depth.is_some_and(|d| d.write)),
                    match p.blend { ColorBlend::Replace => 0, ColorBlend::Over => 1, ColorBlend::Premultiplied => 2, ColorBlend::Add => 3 }).unwrap();
                if p.samples != Samples::One { writeln!(t, "samples {}", p.samples.count()).unwrap(); }
                writeln!(t, "format {} {}", known(p.format), u32::from(p.space == ColorSpace::Srgb)).unwrap();
                for (k, (f, s, c)) in p.others.iter().enumerate() { writeln!(t, "other {} {} {} {} {} {} {n}.{}{}", known(*f), u32::from(*s == ColorSpace::Srgb), c[0], c[1], c[2], c[3], last(*f, "color"), k + 1).unwrap(); }
                if let Some(v) = p.viewport { writeln!(t, "viewport {} {} {} {} {} {}", v.x, v.y, v.width, v.height, v.near, v.far).unwrap(); }
                if let Some(s) = p.scissor { writeln!(t, "scissor {} {} {} {}", s.0, s.1, s.2, s.3).unwrap(); }
            }
        }
        (t, files)
    }

    /// What the job leaves, by the names of the files shade.cpp writes. `optimized`: by the same shaders after spirv-opt.
    pub fn run(&self, optimized: bool) -> Result<Vec<(String, Vec<u8>)>, RunError> { let mut r = self.ready(optimized); r.submit()?; Ok(r.left()) }
    pub fn ready(&self, optimized: bool) -> Ready {
        let (mut buffers, mut images) = (BufferPool::new(1 << 24), ImagePool::new(Capabilities::software(1 << 24), 1 << 24));
        let mut buffer = |usage, data: &[u8]| { let b = buffers.create(BufferDesc { bytes: data.len(), usage: Usage::TRANSFER_DST.with(Usage::TRANSFER_SRC).with(usage) }).unwrap(); buffers.write(b, 0, data).unwrap(); b };
        let mut image = |size: (u32, u32), format, data: &[u8], last| {
            let all = sizes(size, format, data);
            let i = images.create_with_levels(ImageDesc::new(size.0, size.1, format), all.len() as u32).unwrap();
            images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
            for (n, data) in all.into_iter().enumerate() { images.upload_level(i, n as u32, data).unwrap(); }
            images.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: last }).unwrap();
            i
        };
        let bound: Vec<_> = self.res.iter().map(|r| match r {
            Res::Buffer { at, uniform, data } => (*at, Bound::Buffer { buffer: buffer(if *uniform { Usage::UNIFORM } else { Usage::STORAGE }, data), offset: 0, bytes: None }),
            Res::Texture { at, size, format, data, space, sampler } => { let i = image(*size, *format, data, ImageState::ShaderRead); (*at, sampler.map_or(Bound::Texture(i, *space), |s| Bound::TextureAndSampler(i, *space, s))) }
            Res::Sampler { at, sampler } => (*at, Bound::Sampler(*sampler)),
            Res::Image { at, size, format, data } => (*at, Bound::Image(image(*size, *format, data, ImageState::Storage))),
        }).collect();
        let named = |s: &str| if optimized { format!("{s}.o") } else { s.to_string() };
        let groups = |layout: &Layout, buffers: &BufferPool| -> Vec<Arc<Group>> {
            let mut sets: Vec<u32> = layout.slots().iter().map(|s| s.set).collect();
            sets.dedup();
            sets.into_iter().map(|set| { let of: Vec<_> = bound.iter().filter(|b| b.0.0 == set).map(|b| (b.0.1, b.1)).collect(); Arc::new(Group::new(layout, set, &of, buffers).unwrap()) }).collect()
        };
        let what = match &self.work {
            Work::Compute(s, count) => {
                let shader = shader(&named(s), Stage::Compute);
                let layout = Arc::new(Layout::of(&[&shader]).unwrap());
                What::Compute(Dispatch { groups: groups(&layout, &buffers), pipeline: Arc::new(ComputePipeline::new(layout, shader).unwrap()), push: self.push.clone(), count: *count })
            }
            Work::Draw(p) => {
                let (vs, fs) = (shader(&named(p.shaders[0]), Stage::Vertex), shader(&named(p.shaders[1]), Stage::Fragment));
                let layout = Arc::new(Layout::of(&[&vs, &fs]).unwrap());
                let how = Drawing {
                    buffers: p.vertices.iter().map(|v| VertexBuffer { stride: v.stride, per_copy: v.per_copy, attributes: v.attributes.iter().map(|&(location, offset, format)| Attribute { location, offset, format }).collect() }).collect(),
                    topology: p.topology, cull: p.cull, front: p.front, depth: p.depth, stencil: p.stencil.map(|s| s.0), blend: p.blend, space: p.space, format: p.format, others: p.others.iter().map(|o| (o.0, o.1)).collect(), samples: p.samples,
                };
                let vertex_buffers = p.vertices.iter().map(|v| (buffer(Usage::VERTEX, &v.data), 0)).collect();
                let indices = p.indices.as_ref().map(|(f, data)| (buffer(Usage::INDEX, data), 0, *f));
                let d = Draw {
                    groups: groups(&layout, &buffers), pipeline: Arc::new(RenderPipeline::new(layout, vs, fs, how).unwrap()), push: self.push.clone(), vertex_buffers, indices, range: p.first..p.first + p.count, copies: p.first_copy..p.first_copy + p.copies, base_vertex: p.base,
                    viewport: p.viewport.unwrap_or(Viewport::whole(p.size.0, p.size.1)), scissor: p.scissor.map(|s| Area::new(s.0 as usize, s.1 as usize, s.2 as usize, s.3 as usize).unwrap()), mark: p.stencil.map_or(0, |s| s.1),
                };
                let mut on = |format| {
                    let i = images.create(ImageDesc::new(p.size.0, p.size.1, format)).unwrap();
                    images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
                    i
                };
                let target = on(p.format);
                let others = p.others.iter().map(|&(format, space, color)| Other { image: on(format), color: Load::Clear(color), space }).collect();
                let depth = (p.samples == Samples::One).then(|| if p.stencil.is_some() { DepthImage::with_marks(p.size.0, p.size.1) } else { DepthImage::new(p.size.0, p.size.1) }.unwrap());
                let pass = Pass { area: Area::new(0, 0, p.size.0 as usize, p.size.1 as usize).unwrap(), color: Load::Clear(p.clear), space: p.space, others, depth: Load::Clear(1.0), stencil: p.stencil.map_or(Load::Keep, |s| Load::Clear(s.2)), draws: vec![d] };
                What::Draw(pass, target, depth)
            }
        };
        Ready { images, buffers, queue: SoftwareQueue::default(), name: self.name, bound, what }
    }
}

impl Near {
    /// What is wrong with `got`, if it is not near enough.
    pub fn check(self, name: &str, got: &[u8], want: &[u8]) -> Result<(), String> {
        if got.len() != want.len() { return Err(format!("{name}: {} bytes, not {}", got.len(), want.len())); }
        let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        // Marks are as good as the depths they depend on: each the same, but for a few pixels.
        if name.ends_with(".stencil") {
            let (off, few) = (got.iter().zip(want).filter(|(a, b)| a != b).count(), match self { Near::Pixels(_, n) | Near::Halves(_, n) => n, _ => 0 });
            return if off * 1000 > few * got.len() { Err(format!("{name}: {off} of {} marks differ", got.len())) } else { Ok(()) };
        }
        if let (Near::Halves(most, few), true) = (self, name.contains(".half")) {
            let all = |b: &[u8]| b.as_chunks::<8>().0.iter().map(halves::numbers).collect::<Vec<_>>();
            let (got, want) = (all(got), all(want));
            // (What is more than there are numbers for may become infinite or the greatest one.)
            let near = |g: f32, w: f32| g == w || g.abs() >= 65504.0 && w.abs() >= 65504.0 && g.signum() == w.signum() || g.is_nan() && w.is_nan() || (g - w).abs() <= most * w.abs().max(6.2e-5);
            let off: Vec<_> = got.iter().zip(&want).enumerate().filter(|(_, (g, w))| !g.iter().zip(*w).all(|(g, w)| near(*g, *w))).collect();
            return if off.len() * 1000 > few * got.len() { Err(format!("{name}: {} of {} pixels differ, first {} ({:?}, not {:?})", off.len(), got.len(), off[0].0, off[0].1.0, off[0].1.1)) } else { Ok(()) };
        }
        let how = if let Near::Halves(_, few) = self { Near::Pixels(2, few) } else { self };
        let pairs = got.chunks_exact(4).zip(want.chunks_exact(4)).enumerate();
        match if name.ends_with(".depth") { Near::Depths(2.0e-5, match how { Near::Pixels(_, n) => n, _ => 0 }) } else { how } {
            Near::Exact => for (i, (g, w)) in pairs { if g != w { return Err(format!("{name}: word {i} is {:#x}, not {:#x}", word(g), word(w))); } },
            Near::Float(most) => for (i, (g, w)) in pairs {
                let (g, w) = (f32::from_bits(word(g)), f32::from_bits(word(w)));
                if g.is_nan() && w.is_nan() || g == w { continue; }
                if (g - w).abs() > most * w.abs().max(1.0) || g.is_nan() || w.is_nan() { return Err(format!("{name}: number {i} ({}.{}) is {g}, not {w}", i / 4 % 32, i % 4)); }
            },
            Near::Pixels(most, few) => {
                let off: Vec<_> = pairs.filter(|(_, (g, w))| g.iter().zip(*w).any(|(a, b)| a.abs_diff(*b) > most)).collect();
                if off.len() * 1000 > few * got.len() / 4 { return Err(format!("{name}: {} of {} pixels differ, first {} ({:?}, not {:?})", off.len(), got.len() / 4, off[0].0, off[0].1.0, off[0].1.1)); }
            }
            Near::Depths(most, few) => {
                let off: Vec<_> = pairs.map(|(i, (g, w))| (i, f32::from_bits(word(g)), f32::from_bits(word(w)))).filter(|(_, g, w)| (g - w).abs() > most).collect();
                if off.len() * 1000 > few * got.len() / 4 { return Err(format!("{name}: {} of {} depths differ, first {:?}", off.len(), got.len() / 4, off[0])); }
            }
            Near::Halves(..) => {}
        }
        Ok(())
    }
}

fn vulkan(f: VertexFormat) -> u32 {
    match f {
        VertexFormat::Uint(n) => 98 + 3 * (u32::from(n) - 1), VertexFormat::Int(n) => 99 + 3 * (u32::from(n) - 1), VertexFormat::Float(n) => 100 + 3 * (u32::from(n) - 1),
        VertexFormat::Unorm8x4 => 37, VertexFormat::Snorm8x4 => 38, VertexFormat::Uint8x4 => 41, VertexFormat::Unorm16x2 => 77, VertexFormat::Snorm16x2 => 78, VertexFormat::Float16x2 => 83,
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 16) as u32 }
    fn float(&mut self, most: f32) -> f32 { (self.next() as f32 / u32::MAX as f32 * 2.0 - 1.0) * most }
}
fn texture(w: u32, h: u32, r: &mut Rng) -> Vec<u8> {
    (0..w * h).flat_map(|i| { let (x, y) = (i % w, i / w); let c = if (x / 2 + y / 2) % 2 == 0 { 230 } else { 60 }; [c, (x * 255 / w) as u8, (y * 255 / h) as u8, 200 + (r.next() % 56) as u8] }).collect()
}

/// Column after column: what is seen from the front of a box from -1 to 1 that is turned.
fn view(turn: f32, tilt: f32, near: f32, back: f32) -> [f32; 16] {
    let (s, c, u, v) = (turn.sin(), turn.cos(), tilt.sin(), tilt.cos());
    let (far, f) = (12.0, 1.6);
    let (a, b) = (far / (far - near), -near * far / (far - near));
    // Turned about y, then about x, then away from the viewer.
    let m = [[c, u * s, -v * s], [0.0, v, u], [s, -u * c, v * c]];
    let mut out = [0.0; 16];
    for (k, col) in m.iter().enumerate() { out[4 * k..4 * k + 4].copy_from_slice(&[f * 0.75 * col[0], -f * col[1], a * col[2], col[2]]); }
    out[12..].copy_from_slice(&[0.0, 0.0, a * back + b, back]);
    out
}

fn cube() -> (Vec<u8>, Vec<u32>) {
    let (mut v, mut i) = (Vec::new(), Vec::new());
    for side in 0..6u32 {
        let (axis, sign) = ((side / 2) as usize, if side % 2 == 0 { 1.0 } else { -1.0f32 });
        for (k, (a, b)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0f32)].into_iter().enumerate() {
            let (mut p, mut n) = ([0.0; 3], [0.0; 3]);
            (p[axis], p[(axis + 1) % 3], p[(axis + 2) % 3], n[axis]) = (sign, a * sign, b, sign);
            v.extend(floats(&p)); v.extend(floats(&n));
            v.extend([if k == 1 || k == 2 { 65535u16 } else { 0 }, if k > 1 { 65535 } else { 0 }].into_iter().flat_map(u16::to_le_bytes));
        }
        i.extend([0, 1, 2, 2, 3, 0].map(|k| 4 * side + k));
    }
    (v, i)
}

/// `screen`: how much of the colour is the place on the screen, which goes from corner to corner without regard to depth.
fn world(name: &'static str, r: &mut Rng, push: [f32; 4], sight: [f32; 16], screen: f32, space: ColorSpace, change: impl FnOnce(&mut Picture)) -> Job {
    let (v, i) = cube();
    let offsets: Vec<f32> = [[0.0, 0.0, 0.0, 1.0], [1.4, -0.9, -1.2, 0.6], [-1.5, 1.0, 0.8, 0.5], [0.4, 1.3, -1.6, 0.4]].concat();
    let mut p = Picture {
        depth: Some(Depth { compare: Compare::Less, write: true }), cull: Cull::Back, front: Front::CounterClockwise, copies: 4, count: 36, space,
        vertices: vec![Vertices { stride: 28, per_copy: false, attributes: vec![(0, 0, VertexFormat::Float(3)), (1, 12, VertexFormat::Float(3)), (2, 24, VertexFormat::Unorm16x2)], data: v }, Vertices { stride: 16, per_copy: true, attributes: vec![(3, 0, VertexFormat::Float(4))], data: floats(&offsets) }],
        indices: Some((IndexFormat::U16, i.iter().flat_map(|&i| (i as u16).to_le_bytes()).collect())), ..Picture::default()
    };
    change(&mut p);
    let mut uniform = sight.to_vec();
    uniform.extend([0.48, 0.6, -0.64, screen]);
    Job { name, push: floats(&push), near: Near::Pixels(3, 6), work: Work::Draw(Box::new(p)), res: vec![
        Res::Buffer { at: (0, 0), uniform: true, data: floats(&uniform) },
        Res::Texture { at: (1, 0), size: (16, 16), format: Format::Rgba8, data: texture(16, 16, r), space, sampler: Some(Sampler::new(Filter::Linear, Wrap::Repeat)) },
    ] }
}

pub fn all() -> Vec<Job> {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let read = |data| Res::Buffer { at: (0, 0), uniform: false, data };
    let write = |n: usize| Res::Buffer { at: (0, 1), uniform: false, data: vec![0; n] };
    let numbers: Vec<f32> = (0..16 * 8).map(|i| match i { 5 => 0.0, 6 => -0.5, 7 => 2.5, 8 => 1.0, 9 => -1.0, _ => r.float(6.0) }).collect();
    let whole: Vec<u32> = (0..16 * 8).map(|i| match i { 0 => 0, 1 => u32::MAX, 2 => 0x8000_0000, 3 => 0x7FFF_FFFF, 4 => 1, _ => r.next() >> (i % 5 * 5) }).collect();
    let mut some = |n: usize| -> Vec<u32> { (0..n).map(|_| r.next()).collect() };
    let (seeds, sums) = (some(96), some(48));
    // The uniforms of memory.comp, by the rules of std140: 4 columns of 16 bytes, 3 of 16, two structures of 112, two numbers and one.
    let block: Vec<f32> = (0..16 + 12 + 2 * 28 + 4).map(|_| (r.float(4.0) * 16.0).round() / 16.0).collect();
    let mut block = words(&block.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    let n = block.len();
    block[n - 8..n - 4].copy_from_slice(&1u32.to_le_bytes());
    let mut jobs = vec![
        Job { name: "floats", push: vec![], res: vec![read(floats(&numbers)), write(16 * 32 * 16)], work: Work::Compute("floats.comp", [2, 1, 1]), near: Near::Float(3.0e-4) },
        Job { name: "ints", push: vec![], res: vec![read(words(&whole)), write(16 * 32 * 16)], work: Work::Compute("ints.comp", [2, 1, 1]), near: Near::Exact },
        Job { name: "flow", push: [9u32.to_le_bytes(), (-1000i32).to_le_bytes()].concat(), res: vec![read(words(&seeds)), write(96 * 32)], work: Work::Compute("flow.comp", [4, 3, 1]), near: Near::Exact },
        Job { name: "memory", push: vec![], res: vec![Res::Buffer { at: (0, 0), uniform: true, data: block }, Res::Buffer { at: (1, 3), uniform: false, data: vec![0; 32 + 2 * 80 + 16 + 6 * 16 + 48] }], work: Work::Compute("memory.comp", [1, 1, 1]), near: Near::Float(1.0e-5) },
        Job { name: "group", push: vec![], res: vec![read(words(&sums)), Res::Buffer { at: (0, 1), uniform: false, data: words(&[&[0, u32::MAX, 0, 0, 0, 0][..], &[0; 48]].concat()) }], work: Work::Compute("group.comp", [3, 1, 1]), near: Near::Exact },
    ];
    jobs.push(Job { name: "picture", push: vec![], near: Near::Pixels(2, 10), work: Work::Compute("picture.comp", [8, 6, 1]), res: vec![
        Res::Texture { at: (0, 0), size: (8, 8), format: Format::Rgba8, data: texture(8, 8, &mut r), space: ColorSpace::Encoded, sampler: Some(Sampler { wrap: [Wrap::Mirror, Wrap::Border], ..Sampler::new(Filter::Linear, Wrap::Edge) }) },
        Res::Texture { at: (0, 1), size: (11, 7), format: Format::Rgba8, data: texture(11, 7, &mut r), space: ColorSpace::Srgb, sampler: None },
        Res::Sampler { at: (0, 2), sampler: Sampler { wrap: [Wrap::Repeat, Wrap::Edge], ..Sampler::new(Filter::Nearest, Wrap::Edge) } },
        Res::Image { at: (0, 3), size: (31, 23), format: Format::Rgba8, data: texture(31, 23, &mut r) },
    ] });
    jobs.push(world("solid", &mut r, [1.0, 0.9, 0.8, 1.0], view(0.7, 0.5, 0.5, 5.0), 0.05, ColorSpace::Encoded, |_| {}));
    // Through the middle of it: triangles behind the viewer and far outside the picture. (There devices do not agree about places
    // on the screen; a test of pipelines has them.)
    jobs.push(world("inside", &mut r, [0.7, 1.0, 0.9, 1.0], view(-0.4, 0.3, 0.1, 1.1), 0.0, ColorSpace::Srgb, |p| { p.cull = Cull::None; p.front = Front::Clockwise; }));
    jobs.push(world("blended", &mut r, [1.0, 0.6, 0.4, 0.6], view(2.4, -0.6, 0.5, 5.0), 0.05, ColorSpace::Encoded, |p| {
        (p.clear, p.depth, p.blend, p.cull) = ([0.1, 0.3, 0.5, 1.0], None, ColorBlend::Over, Cull::None);
        (p.viewport, p.scissor) = (Some(Viewport { x: 10.5, y: 60.0, width: 70.0, height: -50.0, near: 0.25, far: 0.75 }), Some((20, 5, 60, 50)));
    }));
    jobs.push(world("strip", &mut r, [0.4, 0.8, 1.0, 1.0], view(1.0, 0.2, 0.5, 4.0), 0.05, ColorSpace::Srgb, |p| {
        (p.blend, p.topology, p.first, p.count, p.base, p.copies, p.cull) = (ColorBlend::Add, Topology::Strip, 3, 21, 1, 1, Cull::Front);
        p.indices = Some((IndexFormat::U32, words(&(0..24).map(|i| (i * 7 + 3) % 23).collect::<Vec<_>>())));
    }));
    // How often something is there, in front of what was drawn before and behind it, by the sides that are seen; and only so often is drawn.
    let face = |compare, fail, depth_fail, pass| StencilFace { compare, fail, depth_fail, pass };
    jobs.push(world("counted", &mut r, [0.9, 0.7, 1.0, 1.0], view(0.4, -0.7, 0.5, 5.0), 0.05, ColorSpace::Encoded, |p| {
        let (front, back) = (face(Compare::Always, StencilOp::Keep, StencilOp::Invert, StencilOp::IncrementWrap), face(Compare::Always, StencilOp::Keep, StencilOp::DecrementWrap, StencilOp::IncrementClamp));
        (p.cull, p.stencil) = (Cull::None, Some((Stencil { front, back, read: 255, write: 0x7F }, 0, 0x81)));
    }));
    jobs.push(world("masked", &mut r, [0.8, 1.0, 0.5, 0.7], view(-1.1, 0.6, 0.5, 5.0), 0.05, ColorSpace::Srgb, |p| {
        let (front, back) = (face(Compare::Greater, StencilOp::DecrementClamp, StencilOp::Zero, StencilOp::IncrementClamp), face(Compare::NotEqual, StencilOp::Invert, StencilOp::Keep, StencilOp::Replace));
        (p.cull, p.depth, p.blend, p.stencil) = (Cull::None, None, ColorBlend::Over, Some((Stencil { front, back, read: 0x03, write: 0xFF }, 0x42, 0xF0)));
    }));
    // Four samples for each pixel: in numbers; in light, where every triangle's edge is seen, only so often as marks let it; and with triangles that
    // are cut off. (Of one block only: the third has a side in the same plane, and it is chance which is in front.)
    jobs.push(world("smoothed", &mut r, [1.0, 1.0, 1.0, 1.0], view(0.6, -0.4, 0.5, 5.0), 0.05, ColorSpace::Encoded, |p| p.samples = Samples::Four));
    jobs.push(world("smoothed_light", &mut r, [0.9, 0.8, 1.0, 0.6], view(-0.8, 0.5, 0.5, 5.0), 0.05, ColorSpace::Srgb, |p| {
        let face = face(Compare::Greater, StencilOp::Keep, StencilOp::Invert, StencilOp::IncrementClamp);
        (p.samples, p.clear, p.cull, p.depth, p.blend, p.stencil) = (Samples::Four, [0.2, 0.1, 0.4, 1.0], Cull::None, Some(Depth { compare: Compare::LessEqual, write: false }), ColorBlend::Over, Some((Stencil::both(face), 2, 0)));
        (p.viewport, p.scissor) = (Some(Viewport { x: 7.25, y: -3.5, width: 70.0, height: 90.0, near: 0.1, far: 0.9 }), Some((9, 5, 70, 60)));
    }));
    jobs.push(world("smoothed_near", &mut r, [1.0, 0.8, 0.7, 1.0], view(-0.4, 0.3, 0.1, 1.1), 0.0, ColorSpace::Srgb, |p| (p.samples, p.cull, p.copies) = (Samples::Four, Cull::None, 1)));
    jobs.push(world("slopes", &mut r, [0.9, 1.0, 0.8, 1.0], view(0.5, 0.7, 0.5, 5.0), 0.0, ColorSpace::Encoded, |p| p.shaders[1] = "slopes.frag"));
    jobs.push(world("slopes_smoothed", &mut r, [1.0, 0.7, 0.9, 0.7], view(-0.9, -0.5, 0.5, 4.5), 0.0, ColorSpace::Srgb, |p| {
        (p.shaders[1], p.samples, p.blend, p.cull) = ("slopes.frag", Samples::Four, ColorBlend::Over, Cull::None);
        (p.viewport, p.scissor) = (Some(Viewport { x: 3.25, y: 1.5, width: 91.0, height: 67.0, near: 0.0, far: 1.0 }), Some((5, 3, 80, 61)));
    }));
    // Triangles that meet, thin ones, and one behind another: each pixel counts once for each, also where its neighbours are not drawn.
    let corners: Vec<f32> = [[3, 5, 40], [90, 11, 40], [21, 66, 40], [21, 66, 40], [90, 11, 40], [93, 69, 40], [7, 9, 20], [71, 10, 20], [8, 12, 20], [2, 70, 90], [50, 3, 90], [95, 71, 90]].iter()
        .flat_map(|&[x, y, z]| [x as f32 / 48.0 - 1.0, y as f32 / 36.0 - 1.0, z as f32 / 100.0, 1.0, 0.2, 0.4, 0.8, 1.0]).collect();
    jobs.push(Job { name: "edges", push: words(&[96, 0]), near: Near::Exact, res: vec![Res::Buffer { at: (0, 0), uniform: false, data: vec![0; 4 * (1 + 96 * 72)] }], work: Work::Draw(Box::new(Picture {
        shaders: ["plain.vert", "edges.frag"], count: 12, depth: Some(Depth { compare: Compare::Less, write: true }),
        vertices: vec![Vertices { stride: 32, per_copy: false, attributes: vec![(0, 0, VertexFormat::Float(4)), (1, 16, VertexFormat::Float(4))], data: floats(&corners) }], ..Picture::default()
    })) });
    // A floor whose texture has several sizes, each of its own colours: a wrong one shows. Then one whose sizes are odd, as light, with other rules.
    let corners = floats(&[-1.0, -1.0, 0.5, 1.0, -1.0, 3.0, 0.5, 1.0, 3.0, -1.0, 0.5, 1.0]);
    let several = |size, r: &mut Rng| -> Vec<u8> { (0..most_levels(size)).flat_map(|n| { let (w, h) = level_size(size, n); let c = r.next(); texture(w, h, r).into_iter().zip(c.to_le_bytes().into_iter().cycle()).map(|(v, c)| v / 2 + c / 2).collect::<Vec<_>>() }).collect() };
    // (lavapipe only guesses the logarithm that says how far between two sizes a pixel is: by up to a twentieth.)
    for (name, size, space, more, near, samplers) in [
        ("levels", [(32, 32), (16, 32)], ColorSpace::Encoded, -1.5f32, 8, [Sampler::new(Filter::Linear, Wrap::Repeat), Sampler::new(Filter::Nearest, Wrap::Repeat)]),
        ("levels_odd", [(20, 13), (13, 7)], ColorSpace::Srgb, 0.75, 2, [Sampler { between: Filter::Nearest, ..Sampler::new(Filter::Linear, Wrap::Mirror) }, Sampler { between: Filter::Linear, ..Sampler::new(Filter::Nearest, Wrap::Border) }]),
    ] {
        jobs.push(Job { name, push: floats(&[more]), near: Near::Pixels(near, 10), res: vec![
            Res::Texture { at: (0, 0), size: size[0], format: Format::Rgba8, data: several(size[0], &mut r), space, sampler: Some(samplers[0]) },
            Res::Texture { at: (0, 1), size: size[1], format: Format::Rgba8, data: several(size[1], &mut r), space, sampler: None }, Res::Sampler { at: (0, 2), sampler: samplers[1] },
        ], work: Work::Draw(Box::new(Picture {
            shaders: ["plain.vert", "levels.frag"], count: 3, space,
            vertices: vec![Vertices { stride: 16, per_copy: false, attributes: vec![(0, 0, VertexFormat::Float(4)), (1, 0, VertexFormat::Float(4))], data: corners.clone() }], ..Picture::default()
        })) });
    }
    // Three pictures of the same thing at once, and a fourth that nothing is drawn on; then with four samples, each picture mixed in its own way.
    let beside = |s: [ColorSpace; 3]| vec![(Format::Bgra8, s[0], [0.1, 0.2, 0.3, 1.0]), (Format::Rgba8, s[1], [0.9, 0.5, 0.1, 0.5]), (Format::Rgba8, s[2], [0.0, 0.25, 0.5, 0.75])];
    jobs.push(world("split", &mut r, [0.8, 1.0, 0.9, 1.0], view(0.9, 0.4, 0.5, 5.0), 0.0, ColorSpace::Srgb, |p| {
        (p.shaders[1], p.others) = ("split.frag", beside([ColorSpace::Encoded, ColorSpace::Srgb, ColorSpace::Encoded]));
    }));
    jobs.push(world("split_smoothed", &mut r, [1.0, 0.9, 0.6, 0.6], view(-0.5, 0.8, 0.5, 4.5), 0.0, ColorSpace::Encoded, |p| {
        (p.shaders[1], p.others) = ("split.frag", beside([ColorSpace::Srgb, ColorSpace::Srgb, ColorSpace::Encoded]));
        (p.samples, p.blend, p.cull, p.scissor) = (Samples::Four, ColorBlend::Over, Cull::None, Some((6, 4, 80, 60)));
    }));
    // Images of floats: a thing with a texture brighter than white and as dark as can be told, added up on what is there, beside one for the eye;
    // and with four samples, whose mean is that of the light. Then by a shader that computes, with every kind of number there is.
    let shining = |size, r: &mut Rng| -> Vec<u8> {
        (0..most_levels(size)).flat_map(|n| { let (w, h) = level_size(size, n); (0..w * h).flat_map(|_| halves::pixel([r.float(6.0).abs(), r.float(1.0).abs(), r.float(0.002).abs(), r.float(2.0).abs()])).collect::<Vec<_>>() }).collect()
    };
    let bright = |mut j: Job, r: &mut Rng| {
        j.near = Near::Halves(0.004, 8);
        j.res[1] = Res::Texture { at: (1, 0), size: (12, 9), format: Format::Rgba16F, data: shining((12, 9), r), space: ColorSpace::Srgb, sampler: Some(Sampler::new(Filter::Linear, Wrap::Repeat)) };
        j
    };
    let j = world("bright", &mut r, [1.0, 2.5, 0.8, 1.0], view(0.6, 0.6, 0.5, 5.0), 0.0, ColorSpace::Srgb, |p| {
        (p.shaders[1], p.format, p.blend, p.clear) = ("bright.frag", Format::Rgba16F, ColorBlend::Add, [20.0, -0.5, 0.001, 0.25]);
        p.others = vec![(Format::Bgra8, ColorSpace::Srgb, [0.1, 0.0, 0.2, 1.0]), (Format::Rgba16F, ColorSpace::Encoded, [0.0, 1.0e-6, -1.0e-7, 2.0])];
    });
    jobs.push(bright(j, &mut r));
    let j = world("bright_smoothed", &mut r, [3.0, 0.5, 1.0, 0.6], view(-0.7, 0.4, 0.5, 4.5), 0.0, ColorSpace::Encoded, |p| {
        (p.shaders[1], p.format, p.blend, p.clear) = ("bright.frag", Format::Rgba16F, ColorBlend::Over, [0.0, 4.0, 0.5, 1.0]);
        p.others = vec![(Format::Rgba8, ColorSpace::Encoded, [0.4, 0.3, 0.2, 1.0]), (Format::Rgba16F, ColorSpace::Srgb, [1.0e-3, 0.0, 0.0, 0.0])];
        (p.samples, p.cull) = (Samples::Four, Cull::None);
    });
    jobs.push(bright(j, &mut r));
    let any: Vec<u8> = (0..17 * 13).flat_map(|i| match i { 0 => [65504.0, -65504.0, f32::INFINITY, f32::NEG_INFINITY], 1 => [6.0e-8, -6.0e-8, 6.1e-5, 0.0], _ => [r.float(9.0), r.float(1.0e-4), r.float(6.0e4), r.float(1.0)] }).flat_map(|v| halves::to_half(v).to_le_bytes()).collect();
    jobs.push(Job { name: "halves", push: vec![], near: Near::Halves(0.0011, 0), work: Work::Compute("halves.comp", [5, 4, 1]), res: vec![
        Res::Texture { at: (0, 0), size: (9, 14), format: Format::Rgba16F, data: shining((9, 14), &mut r), space: ColorSpace::Encoded, sampler: Some(Sampler { wrap: [Wrap::Mirror, Wrap::Border], ..Sampler::new(Filter::Linear, Wrap::Edge) }) },
        Res::Image { at: (0, 1), size: (17, 13), format: Format::Rgba16F, data: any },
        Res::Image { at: (0, 2), size: (17, 13), format: Format::Rgba8, data: vec![0; 17 * 13 * 4] },
        Res::Buffer { at: (0, 3), uniform: false, data: vec![0; 17 * 13 * 16] },
    ] });
    // Matrices that lie row by row.
    let block: Vec<f32> = (0..112).map(|_| (r.float(4.0) * 16.0).round() / 16.0).collect();
    jobs.push(Job { name: "rows", push: vec![], res: vec![Res::Buffer { at: (0, 0), uniform: true, data: floats(&block) }, write(32 + 8 * 96)], work: Work::Compute("rows.comp", [2, 1, 1]), near: Near::Float(3.0e-6) });
    // Where a draw begins, without and with a list of corners.
    let places = |name, change: fn(&mut Picture)| {
        let mut p = Picture { shaders: ["places.vert", "places.frag"], size: (72, 56), first: 6, count: 9, copies: 2, first_copy: 5, ..Picture::default() };
        change(&mut p);
        Job { name, push: words(&[72, 56]), near: Near::Exact, work: Work::Draw(Box::new(p)), res: vec![] }
    };
    jobs.push(places("places", |_| {}));
    jobs.push(places("places_listed", |p| (p.first, p.base, p.indices) = (3, 40, Some((IndexFormat::U16, bytes((0..12u16).map(|i| i.saturating_sub(3)), u16::to_le_bytes))))));
    // Written in Slang (*.slang): a function that takes any kind of weight, by each of the two; and a thing that is lit, with its copies numbered
    // from the first of the draw. (They do not touch: it would be chance whose side is seen where two lie in one plane.)
    for (name, bell) in [("blur", 1), ("tent", 0)] {
        jobs.push(Job { name, push: words(&[3, bell]), near: Near::Pixels(1, 4), work: Work::Compute("blur.comp", [3, 2, 1]), res: vec![
            Res::Texture { at: (0, 0), size: (21, 13), format: Format::Rgba8, data: texture(21, 13, &mut r), space: ColorSpace::Encoded, sampler: None },
            Res::Image { at: (0, 1), size: (21, 13), format: Format::Rgba8, data: vec![0; 21 * 13 * 4] },
            Res::Buffer { at: (0, 2), uniform: false, data: vec![0; 16] },
        ] });
    }
    for (name, which, space) in [("lit", 1u32, ColorSpace::Encoded), ("lit_slopes", 2, ColorSpace::Srgb)] {
        let mut j = world(name, &mut r, [0.0; 4], view(0.5, 0.6, 0.5, 7.0), 0.0, space, |p| {
            (p.shaders, p.copies, p.first_copy) = (["lit.vert", "lit.frag"], 3, 5);
            p.vertices.truncate(1);
            p.vertices[0].attributes = vec![(0, 0, VertexFormat::Float(3)), (1, 12, VertexFormat::Float(3)), (2, 24, VertexFormat::Unorm16x2)];
        });
        // (`mul(turn, v)` with the numbers of a matrix as they always lie here: Slang says of them that they are row by row, of its own matrix.)
        let all = [&view(0.5, 0.6, 0.5, 7.0)[..], &[0.48, 0.6, 0.64, 0.7, -0.6, 0.0, 0.8, 0.5], &[1.0, 0.9, 0.8, 1.0]].concat();
        j.push = [words(&[which]), floats(&[2.2])].concat();
        j.res[0] = Res::Buffer { at: (0, 0), uniform: true, data: floats(&all) };
        let Res::Texture { at, data, .. } = &mut j.res[1] else { unreachable!() };
        *at = (0, 1);
        data.iter_mut().skip(3).step_by(4).for_each(|a| *a |= 0xC0);
        jobs.push(j);
    }
    jobs
}
