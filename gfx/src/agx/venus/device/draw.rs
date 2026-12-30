//! Pictures on the device: images, pipelines that draw triangles, and passes of draws.
//!
//! It draws what [`crate::agx::pipeline`] says, and takes the same pipelines. Two things a GPU does its own way: an index
//! that names a vertex beyond its buffer gives a vertex of zeros or of that buffer (here all of the pass is refused), and
//! edges and mixed colours may differ in the last bit.
use super::{call::{self, Arranged, Fixed, Rearranged}, *};
use crate::agx::{pipeline::{self, ColorBlend, Compare, Cull, Drawing, Front, IndexFormat, Load, StencilFace, RenderPipeline, StencilOp, Topology, VertexFormat, Viewport, Wrap}, render::{Area, Filter}, Format};
use alloc::vec;
use core::{ops::Range, sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed}};

/// What an image holds: colours, or how near its pixels are, as numbers from 0 to 1, alone or with a mark of 8 bits for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds { Color(Format), Depth, DepthStencil }
impl Holds {
    /// Bytes a pixel takes, as limits count them.
    pub fn pixel(self) -> u64 { if self == Holds::DepthStencil { 8 } else { 4 } }
    fn parts(self) -> u32 { match self { Holds::Color(_) => call::COLORS, Holds::Depth => call::DEPTHS, Holds::DepthStencil => call::DEPTHS | call::MARKS } }
    /// What is copied out of it.
    fn copied(self) -> u32 { if matches!(self, Holds::Color(_)) { call::COLORS } else { call::DEPTHS } }
}
/// All there is.
pub(super) const HOLDS: [Holds; 4] = [Holds::Color(Format::Rgba8), Holds::Color(Format::Bgra8), Holds::Depth, Holds::DepthStencil];
pub(super) const DEPTH_FORMAT: u32 = 126;
pub(super) const MARKS_FORMAT: u32 = 130;
fn depth_format(holds: Holds) -> u32 { if holds == Holds::DepthStencil { MARKS_FORMAT } else { DEPTH_FORMAT } }
pub(super) fn kind(holds: Holds) -> call::Kind {
    match holds {
        Holds::Color(f) => call::Kind { format: formats(f)[0], usage: call::IMAGE_COPY | call::IMAGE_SAMPLED | call::IMAGE_COLOR | if f == Format::Rgba8 { call::IMAGE_STORAGE } else { 0 }, flags: call::IMAGE_MUTABLE },
        Holds::Depth | Holds::DepthStencil => call::Kind { format: depth_format(holds), usage: call::IMAGE_COPY | call::IMAGE_DEPTH, flags: 0 },
    }
}
/// As its numbers are, and as the light they stand for.
fn formats(f: Format) -> [u32; 2] { match f { Format::Rgba8 => [37, 43], Format::Bgra8 => [44, 50] } }
fn format_of(f: Format, space: ColorSpace) -> u32 { formats(f)[(space == ColorSpace::Srgb) as usize] }

pub(super) struct Picture { of: Arc<()>, image: call::Image, memory: call::Memory, views: [call::View; 2], size: (u32, u32), holds: Holds, whole: u64,
    /// The [`Arranged`] it was left as.
    how: AtomicI32 }
/// An image in memory of the device's own.
#[derive(Clone)]
pub struct Image(pub(super) Arc<Picture>);
impl Image {
    pub fn size(&self) -> (u32, u32) { self.0.size }
    pub fn holds(&self) -> Holds { self.0.holds }
    pub fn bytes(&self) -> u64 { self.0.asked() }
    pub(super) fn is_of(&self, d: &Arc<()>) -> bool { Arc::ptr_eq(&self.0.of, d) }
    pub(super) fn id(&self) -> u64 { self.0.image.raw() }
    pub(super) fn view(&self, space: ColorSpace) -> call::View { self.0.views[(space == ColorSpace::Srgb) as usize] }
}
impl Picture {
    pub(super) fn asked(&self) -> u64 { u64::from(self.size.0) * u64::from(self.size.1) * self.holds.pixel() }
    fn is(&self) -> Arranged {
        [Arranged::General, Arranged::Color, Arranged::Depth, Arranged::Read, Arranged::From, Arranged::To].into_iter().find(|a| *a as i32 == self.how.load(Relaxed)).unwrap_or(Arranged::Undefined)
    }
}
/// Images that work needs, and how they must be arranged for it.
pub(super) type Needed = Vec<(Arc<Picture>, Arranged)>;
pub(super) fn need(all: &mut Needed, i: &Arc<Picture>, how: Arranged) -> Result<(), Error> {
    match all.iter().find(|o| Arc::ptr_eq(&o.0, i)) { None => all.push((i.clone(), how)), Some(o) if o.1 == how => {} Some(_) => return Err(Error::Aliased) }
    Ok(())
}
pub(super) fn rearranged(all: &Needed) -> Vec<Rearranged> { all.iter().map(|(i, how)| (i.image, i.holds.parts(), i.is(), *how)).collect() }
pub(super) fn left(all: &Needed) { for (i, how) in all { i.how.store(*how as i32, Relaxed); } }

/// The parts of a pipeline that draws.
pub(super) struct Draws { how: Drawing, fixed: Fixing, names: [String; 2],
    /// The same pipeline for passes with a depth image that holds more than it looks at: without marks, and with them. 0: nobody asked for it yet.
    others: [AtomicU64; 2] }
/// The depth image a pipeline looks at, by what it holds.
fn deep(how: &Drawing) -> Option<Holds> { if how.stencil.is_some() { Some(Holds::DepthStencil) } else { how.depth.map(|_| Holds::Depth) } }
fn compare(c: Compare) -> u32 {
    match c { Compare::Never => 0, Compare::Less => 1, Compare::Equal => 2, Compare::LessEqual => 3, Compare::Greater => 4, Compare::NotEqual => 5, Compare::GreaterEqual => 6, Compare::Always => 7 }
}
fn marking(m: StencilFace) -> [u32; 4] {
    let op = |o| match o {
        StencilOp::Keep => 0, StencilOp::Zero => 1, StencilOp::Replace => 2, StencilOp::IncrementClamp => 3, StencilOp::DecrementClamp => 4, StencilOp::Invert => 5, StencilOp::IncrementWrap => 6, StencilOp::DecrementWrap => 7,
    };
    [op(m.fail), op(m.pass), op(m.depth_fail), compare(m.compare)]
}
struct Fixing { buffers: Vec<(u32, bool)>, attributes: Vec<(u32, u32, u32, u32)>, color: bool }
impl Draws {
    fn fixed(&self, modules: &[call::Module], with_depth: bool) -> Option<Fixed<'_>> {
        let h = &self.how;
        let &[vertex, fragment] = modules else { return None };
        Some(Fixed {
            stages: [(vertex, &self.names[0]), (fragment, &self.names[1])], buffers: &self.fixed.buffers, attributes: &self.fixed.attributes, strip: h.topology == Topology::Strip,
            cull: match h.cull { Cull::None => 0, Cull::Front => 1, Cull::Back => 2 }, clockwise: h.front == Front::Clockwise, with_depth, color: self.fixed.color,
            depth: h.depth.map(|d| (compare(d.compare), d.write)), stencil: h.stencil.map(|s| ([marking(s.front), marking(s.back)], s.read.into(), s.write.into())),
            // 0: nothing of it, 1: all, 6: as much as the new alpha says, 7: the rest of that.
            blend: match h.blend { ColorBlend::Replace => None, ColorBlend::Over => Some([6, 7, 1, 7]), ColorBlend::Premultiplied => Some([1, 7, 1, 7]), ColorBlend::Add => Some([1, 1, 1, 1]) },
        })
    }
}
fn vertex_format(f: VertexFormat) -> u32 {
    match f {
        VertexFormat::Uint(n) => 95 + 3 * u32::from(n), VertexFormat::Int(n) => 96 + 3 * u32::from(n), VertexFormat::Float(n) => 97 + 3 * u32::from(n),
        VertexFormat::Unorm8x4 => 37, VertexFormat::Snorm8x4 => 38, VertexFormat::Uint8x4 => 41, VertexFormat::Unorm16x2 => 77, VertexFormat::Snorm16x2 => 78, VertexFormat::Float16x2 => 83,
    }
}

/// A kind of pass: the format drawn in, and whether the colours are cleared first; if there is a depth image, what it holds, and whether its
/// depths and its marks are.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Way { format: u32, clear: bool, depth: Option<(Holds, bool, bool)> }
impl Way { fn clears(&self) -> bool { self.clear || self.depth.is_some_and(|d| d.1 || d.2) } }
/// Things made once and used again.
#[derive(Default)]
pub(super) struct Ready { staging: Option<Buffer>, samplers: Vec<(Sampler, call::Sampler)>, passes: Vec<(Way, call::RenderPass)>, frames: Vec<Framed> }
struct Framed { frame: call::Frame, color: call::Image, format: u32, depth: Option<call::Image> }
const MOST_FRAMES: usize = 64;
/// Images are copied in pieces of so many bytes.
const STAGING: u64 = 4 << 20;
const LEAST_STAGING: u64 = 1 << 16;

/// One draw of a pass. (See [`pipeline::Draw`].)
#[derive(Clone)]
pub struct Draw<'a> {
    pub pipeline: &'a Pipeline, pub group: Option<&'a Group>, pub push: &'a [u8],
    /// A buffer and offset for every [`pipeline::VertexBuffer`] of the pipeline.
    pub vertices: Vec<(&'a Buffer, u64)>,
    pub indices: Option<(&'a Buffer, u64, IndexFormat)>,
    /// Of the indices if there are any, else of the vertices.
    pub range: Range<u32>, pub copies: Range<u32>, pub base_vertex: i32,
    pub viewport: Viewport, pub scissor: Option<Area>, pub mark: u8,
}
impl<'a> Draw<'a> {
    pub fn new(pipeline: &'a Pipeline, viewport: Viewport, vertices: Range<u32>) -> Self {
        Self { pipeline, group: None, push: &[], vertices: Vec::new(), indices: None, range: vertices, copies: 0..1, base_vertex: 0, viewport, scissor: None, mark: 0 }
    }
}
/// Draws on an image, inside `area`. (See [`pipeline::Pass`].)
#[derive(Clone)]
pub struct Pass<'a> { pub area: Area, pub color: Load<[f32; 4]>, pub space: ColorSpace, pub depth: Load<f32>, pub stencil: Load<u8>, pub draws: Vec<Draw<'a>> }

/// Draws that can be one pass of the device: all in one format, and none needs what another writes.
struct Run { draws: Range<usize>, way: Way }

fn rect((l, t, r, b): (usize, usize, usize, usize)) -> call::Rect { (l as u32, t as u32, r.saturating_sub(l) as u32, b.saturating_sub(t) as u32) }

impl<H: Host> Device<H> {
    /// An image: clear, or as far as can be.
    pub fn image(&mut self, width: u32, height: u32, holds: Holds) -> Result<Image, Error> {
        self.room()?;
        let p = &self.adapter.properties;
        let most = p.image.min(pipeline::MAX_SIDE);
        if width == 0 || height == 0 || width > most || height > most { return Err(Error::Limit); }
        if holds == Holds::Depth && !self.adapter.draws || holds == Holds::DepthStencil && !self.adapter.marks { return Err(Error::Unsupported); }
        // The least it can take, before the device says how much it is.
        if u64::from(width) * u64::from(height) * 4 > self.limits.images - self.used_images { return Err(Error::Limit); }
        let (d, image, memory) = (self.device, call::Image(self.name()), call::Memory(self.name()));
        let k = kind(holds);
        let way = HOLDS.iter().position(|h| *h == holds).and_then(|i| self.adapter.image_ways[i]);
        self.done(Until::Called, |s| call::create_image(s, d, (width, height), k, way, image), call::create_image_answer)?;
        let mut views = Vec::new();
        let made = self.image_memory(image, memory).and_then(|whole| {
            let of = match holds { Holds::Color(f) => vec![(k.format, k.usage & !call::IMAGE_COPY), (formats(f)[1], call::IMAGE_SAMPLED | call::IMAGE_COLOR)], Holds::Depth | Holds::DepthStencil => vec![(k.format, call::IMAGE_DEPTH)] };
            for (format, usage) in of {
                let v = call::View(self.name());
                let r = self.done(Until::Called, |s| call::create_view(s, d, image, format, usage, holds.parts(), v), call::create_view_answer);
                if let Err(e) = r { self.tell(|s| call::free(s, d, memory)); return Err(e); }
                views.push(v);
            }
            Ok(whole)
        });
        let whole = match made { Ok(w) => w, Err(e) => { self.tell(|s| { for v in &views { call::destroy_view(s, d, *v); } call::destroy_image(s, d, image) }); return Err(e); } };
        self.used_images += whole;
        let i = Arc::new(Picture { of: self.of.clone(), image, memory, views: [views[0], views[views.len() - 1]], size: (width, height), holds, whole, how: AtomicI32::new(Arranged::Undefined as i32) });
        self.images.push(i.clone());
        self.work(&vec![(i.clone(), Arranged::To)], |s, c| match holds { Holds::Color(_) => call::clear_color(s, c, image, [0.0; 4]), Holds::Depth | Holds::DepthStencil => call::clear_depth(s, c, image, 1.0, holds.parts()) })?;
        Ok(Image(i))
    }
    fn image_memory(&mut self, image: call::Image, memory: call::Memory) -> Result<u64, Error> {
        let d = self.device;
        let (whole, _, kinds) = self.ask(Until::Called, |s| call::image_requirements(s, d, image), call::image_requirements_answer)?;
        if whole == 0 || whole > self.limits.images - self.used_images { return Err(Error::Limit); }
        // Memory this side cannot see, if there is such: the other side would share what it can.
        let kind = self.memory_kind(kinds, &[(call::MEMORY_DEVICE, call::MEMORY_VISIBLE), (call::MEMORY_DEVICE, 0), (0, 0)])?;
        self.done(Until::Called, |s| call::allocate(s, d, whole, kind, memory), call::allocate_answer)?;
        let bound = self.done(Until::Called, |s| call::bind_image(s, d, image, memory, 0), call::bind_image_answer);
        if let Err(e) = bound { self.tell(|s| call::free(s, d, memory)); return Err(e); }
        Ok(whole)
    }
    /// Gives an image nobody holds any more back.
    pub(super) fn forget(&mut self, i: &Picture) {
        let d = self.device;
        let (mut frames, mut gone) = (core::mem::take(&mut self.ready.frames), Vec::new());
        frames.retain(|f| { let of = f.color == i.image || f.depth == Some(i.image); if of { gone.push(f.frame); } !of });
        self.ready.frames = frames;
        self.tell(|s| {
            for f in gone { call::destroy_frame(s, d, f); }
            call::destroy_view(s, d, i.views[0]);
            if i.views[1] != i.views[0] { call::destroy_view(s, d, i.views[1]); }
            call::destroy_image(s, d, i.image);
            call::free(s, d, i.memory);
        });
        self.used_images -= i.whole;
    }

    fn copies(&mut self, i: &Image, area: Area, n: usize) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        if !i.is_of(&self.of) { return Err(Error::Foreign); }
        let (l, t, r, b) = area.bounds();
        if r > i.0.size.0 as usize || b > i.0.size.1 as usize || n != (r - l) * (b - t) * 4 { return Err(Error::Range); }
        Ok(())
    }
    /// The buffer images are copied through, and how many rows of so many bytes it takes.
    fn staging(&mut self, row: u64, rows: u64) -> Result<(Buffer, u64), Error> {
        let want = (row * rows).min(STAGING).max(LEAST_STAGING);
        if self.ready.staging.as_ref().is_none_or(|b| b.bytes() < want) {
            self.ready.staging = None;
            let b = match self.buffer(want, Use::Copy) { Err(Error::Limit) => self.buffer(LEAST_STAGING, Use::Copy)?, r => r? };
            self.ready.staging = Some(b);
        }
        let b = self.ready.staging.clone().ok_or(Error::Limit)?;
        let n = b.bytes() / row;
        Ok((b, n))
    }
    /// Puts pixels into a part of an image of colours, row after row.
    pub fn upload(&mut self, i: &Image, area: Area, data: &[u8]) -> Result<(), Error> {
        self.copies(i, area, data.len())?;
        if !matches!(i.0.holds, Holds::Color(_)) { return Err(Error::Unsupported); }
        let (l, t, w, h) = rect(area.bounds());
        let row = u64::from(w) * 4;
        let (b, rows) = self.staging(row, h.into())?;
        let mut top = t;
        for part in data.chunks((rows * row) as usize) {
            self.write(&b, 0, part)?;
            let to = (l, top, w, (part.len() as u64 / row) as u32);
            self.work(&vec![(i.0.clone(), Arranged::To)], |s, c| call::copy_in(s, c, b.0.buffer, 0, i.0.image, to, call::COLORS))?;
            top += to.3;
        }
        Ok(())
    }
    /// The pixels of a part of an image; those of a depth image are floats.
    pub fn download(&mut self, i: &Image, area: Area, out: &mut [u8]) -> Result<(), Error> {
        self.copies(i, area, out.len())?;
        let (l, t, w, h) = rect(area.bounds());
        let row = u64::from(w) * 4;
        let (b, rows) = self.staging(row, h.into())?;
        let mut top = t;
        for part in out.chunks_mut((rows * row) as usize) {
            let from = (l, top, w, (part.len() as u64 / row) as u32);
            self.work(&vec![(i.0.clone(), Arranged::From)], |s, c| call::copy_out(s, c, i.0.image, from, b.0.buffer, 0, i.0.holds.copied()))?;
            self.read(&b, 0, part)?;
            top += from.3;
        }
        Ok(())
    }

    pub(super) fn sampler(&mut self, x: Sampler) -> Result<call::Sampler, Error> {
        if let Some(s) = self.ready.samplers.iter().find(|s| s.0 == x) { return Ok(s.1); }
        let (d, id) = (self.device, call::Sampler(self.name()));
        let wrap = x.wrap.map(|w| match w { Wrap::Repeat => 0, Wrap::Mirror => 1, Wrap::Edge => 2, Wrap::Border => 3 });
        self.done(Until::Called, |s| call::create_sampler(s, d, x.filter == Filter::Linear, wrap, id), call::create_sampler_answer)?;
        self.ready.samplers.push((x, id));
        Ok(id)
    }

    /// A pipeline that draws, from the entry points of two modules.
    pub fn render(&mut self, vertex: (&Module, &str), fragment: (&Module, &str), how: Drawing) -> Result<Pipeline, Error> {
        self.room()?;
        if !self.adapter.draws { return Err(Error::Unsupported); }
        let vs = Arc::new(Shader::new(vertex.0, Stage::Vertex, vertex.1).map_err(Error::Shader)?);
        let fs = Arc::new(Shader::new(fragment.0, Stage::Fragment, fragment.1).map_err(Error::Shader)?);
        let wants = Layout::of(&[&vs, &fs]).map_err(Error::Pipeline)?;
        let checked = RenderPipeline::new(Arc::new(wants.clone()), vs.clone(), fs.clone(), how).map_err(Error::Pipeline)?;
        let (how, p) = (checked.drawing().clone(), &self.adapter.properties);
        let numbers = |ports: &[Port]| ports.iter().map(|p| 4 * (p.location + 1)).max().unwrap_or(0);
        if numbers(vs.inputs()) > 4 * p.attributes || how.buffers.len() > p.vertex_buffers as usize || numbers(vs.outputs()) > p.vertex_gives || numbers(fs.inputs()) > p.fragment_takes { return Err(Error::Limit); }
        if how.buffers.iter().flat_map(|b| &b.attributes).any(|a| a.location >= p.attributes) { return Err(Error::Limit); }
        // Vulkan wants what goes from shader to shader to begin at the same place, and before 1.3 to be as much, too.
        let fits = |i: &Port| vs.outputs().iter().any(|o| (o.location, o.component) == (i.location, i.component) && (o.count == i.count || o.count > i.count && self.adapter.version >= VERSION_1_3));
        if !fs.inputs().iter().all(fits) { return Err(Error::Unsupported); }
        let fixed = Fixing {
            buffers: how.buffers.iter().map(|b| (b.stride, b.per_copy)).collect(), color: !fs.outputs().is_empty(),
            attributes: how.buffers.iter().enumerate().flat_map(|(k, b)| b.attributes.iter().map(move |a| (a.location, k as u32, vertex_format(a.format), a.offset))).collect(),
        };
        if how.stencil.is_some() && !self.adapter.marks { return Err(Error::Unsupported); }
        let deep = deep(&how);
        let way = Way { format: format_of(how.format, how.space), clear: false, depth: deep.map(|h| (h, false, false)) };
        let draws = Draws { how, fixed, names: [vertex.1.into(), fragment.1.into()], others: Default::default() };
        self.build(&[(vertex.0, &vs), (fragment.0, &fs)], call::STAGES_DRAW, wants, Some(draws), |d, modules, layout, draws| {
            let f = draws.and_then(|x| x.fixed(modules, deep.is_some())).ok_or(Error::Unsupported)?;
            d.graphics(&f, layout, way)
        })
    }
    fn graphics(&mut self, f: &Fixed, layout: call::PipelineLayout, way: Way) -> Result<call::Pipeline, Error> {
        let pass = self.render_pass(way)?;
        let (d, id) = (self.device, call::Pipeline(self.name()));
        self.done(Until::Called, |s| call::create_graphics(s, d, f, layout, pass, id), call::create_graphics_answer)?;
        Ok(id)
    }
    fn render_pass(&mut self, way: Way) -> Result<call::RenderPass, Error> {
        if let Some(p) = self.ready.passes.iter().find(|p| p.0 == way) { return Ok(p.1); }
        let (d, id) = (self.device, call::RenderPass(self.name()));
        self.done(Until::Called, |s| call::create_render_pass(s, d, (way.format, way.clear), way.depth.map(|(h, z, m)| (depth_format(h), z, (h == Holds::DepthStencil).then_some(m))), id), call::create_render_pass_answer)?;
        self.ready.passes.push((way, id));
        Ok(id)
    }
    /// (Whatever a pass clears, the images are the same to it.)
    fn frame(&mut self, pass: call::RenderPass, target: &Image, space: ColorSpace, depth: Option<&Image>) -> Result<call::Frame, Error> {
        let Holds::Color(f) = target.0.holds else { return Err(Error::Target) };
        let (format, deep) = (format_of(f, space), depth.map(|d| d.0.image));
        if let Some(f) = self.ready.frames.iter().find(|f| (f.color, f.format, f.depth) == (target.0.image, format, deep)) { return Ok(f.frame); }
        let (d, id) = (self.device, call::Frame(self.name()));
        if self.ready.frames.len() >= MOST_FRAMES { let old = core::mem::take(&mut self.ready.frames); self.tell(|s| for f in old { call::destroy_frame(s, d, f.frame) }); }
        let mut views = vec![target.view(space)];
        views.extend(depth.map(|d| d.view(ColorSpace::Encoded)));
        self.done(Until::Called, |s| call::create_frame(s, d, pass, &views, target.0.size, id), call::create_frame_answer)?;
        self.ready.frames.push(Framed { frame: id, color: target.0.image, format, depth: deep });
        Ok(id)
    }

    /// Draws a pass on an image of colours, with a depth image of the same size where a pipeline asks for one, and returns
    /// when it is done. It is checked whole before anything is drawn.
    pub fn pass(&mut self, pass: &Pass, target: &Image, depth: Option<&Image>) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        if !target.is_of(&self.of) || depth.is_some_and(|d| !d.is_of(&self.of)) { return Err(Error::Foreign); }
        let Holds::Color(format) = target.0.holds else { return Err(Error::Target) };
        let (size, frame) = (target.0.size, self.adapter.properties.frame);
        if depth.is_some_and(|d| matches!(d.0.holds, Holds::Color(_)) || d.0.size != size) || depth.is_none() && pass.depth != Load::Keep { return Err(Error::Target); }
        let has = depth.map(|d| d.0.holds);
        if pass.stencil != Load::Keep && has != Some(Holds::DepthStencil) { return Err(Error::Target); }
        if size.0 > frame[0] || size.1 > frame[1] || !self.adapter.draws { return Err(Error::Unsupported); }
        let area = pass.area.bounds();
        if area.2 > size.0 as usize || area.3 > size.1 as usize { return Err(Error::Range); }
        if pass.draws.len() > pipeline::MAX_DRAWS || matches!(pass.depth, Load::Clear(z) if !(0.0..=1.0).contains(&z)) { return Err(Error::Range); }
        let mut needs = vec![(target.0.clone(), Arranged::Color)];
        if let Some(d) = depth { needs.push((d.0.clone(), Arranged::Depth)); }
        let clears = |space, first: bool| Way { format: format_of(format, space), clear: first && pass.color != Load::Keep, depth: has.map(|h| (h, first && pass.depth != Load::Keep, first && pass.stencil != Load::Keep)) };
        let (mut runs, mut stored) = (vec![Run { draws: 0..0, way: clears(pass.space, true) }], Vec::<(u64, bool)>::new());
        for (n, d) in pass.draws.iter().enumerate() {
            let (b, how) = self.checked(d, format, has)?;
            let theirs = d.group.map_or(&[][..], |g| &g.0.stored);
            if let Some(g) = d.group { for (i, how) in &g.0.images { need(&mut needs, i, *how)?; } }
            let own = format_of(format, how.space);
            let Some(run) = runs.last_mut() else { continue };
            let waits = theirs.iter().any(|(i, w)| stored.iter().any(|(j, v)| i == j && (*w || *v)));
            if waits || run.way.format != own {
                if n == 0 && !run.way.clears() { run.way.format = own; } else { runs.push(Run { draws: n..n, way: clears(how.space, false) }); stored.clear(); }
            }
            stored.extend_from_slice(theirs);
            if let Some(r) = runs.last_mut() { r.draws.end = n + 1; }
            if let Some(h) = has.filter(|_| has != deep(how)) { self.beside(b, h)?; }
        }
        let mut ways = Vec::new();
        for r in &runs {
            let p = self.render_pass(r.way)?;
            let space = if r.way.format == format_of(format, ColorSpace::Srgb) { ColorSpace::Srgb } else { ColorSpace::Encoded };
            ways.push((p, self.frame(p, target, space, depth)?));
        }
        let color = match pass.color { Load::Clear(v) => v.map(|v| v.max(0.0).min(1.0)), Load::Keep => [0.0; 4] };
        let first = has.map(|_| (match pass.depth { Load::Clear(z) => z, Load::Keep => 1.0 }, match pass.stencil { Load::Clear(m) => m, Load::Keep => 0 }));
        self.work(&needs, |s, c| {
            let mut bound = (0, 0);
            for (k, (r, (p, f))) in runs.iter().zip(&ways).enumerate() {
                if k > 0 { let all = (call::PIPELINE_ALL, call::ACCESS_ANY); call::barrier(s, c, all, all); }
                call::begin_pass(s, c, *p, *f, rect(area), color, first);
                for d in &pass.draws[r.draws.clone()] { drawn(s, c, d, area, has, &mut bound); }
                call::end_pass(s, c);
            }
        })
    }

    /// Everything a draw asks for is there.
    fn checked<'d>(&self, d: &'d Draw, format: Format, has: Option<Holds>) -> Result<(&'d Arc<Built>, &'d Drawing), Error> {
        let b = &d.pipeline.0;
        let Some(x) = &b.draws else { return Err(Error::Unsupported) };
        let mine = |of: &Arc<()>| Arc::ptr_eq(of, &self.of);
        if !mine(&b.of) || d.group.is_some_and(|g| !mine(&g.0.of)) || d.vertices.iter().map(|v| v.0).chain(d.indices.map(|i| i.0)).any(|b| !mine(&b.0.of)) { return Err(Error::Foreign); }
        if x.how.format != format || x.how.depth.is_some() && has.is_none() || x.how.stencil.is_some() && has != Some(Holds::DepthStencil) { return Err(Error::Target); }
        match d.group {
            // (Sets go with every pipeline whose layout is the same.)
            Some(g) => if g.0.with.wants != b.wants || g.0.with.draws.is_none() { return Err(Error::Foreign); },
            None => if let Some(s) = b.wants.slots().first() { return Err(Error::Binding { set: s.set, binding: s.binding }); },
        }
        let (v, most) = (&d.viewport, self.adapter.properties.viewport);
        if d.push.len() != b.wants.push_bytes() as usize || !v.valid() || v.width > most[0] as f32 || v.height.abs() > most[1] as f32 { return Err(Error::Range); }
        if d.range.start > d.range.end || d.copies.start > d.copies.end || d.range.len() as u64 * d.copies.len().max(1) as u64 > u64::from(pipeline::MAX_VERTICES) { return Err(Error::Range); }
        if d.vertices.len() != x.how.buffers.len() { return Err(Error::Range); }
        if d.range.is_empty() || d.copies.is_empty() { return Ok((b, &x.how)); }
        let last = match d.indices {
            Some((i, at, f)) => {
                let size = if f == IndexFormat::U16 { 2 } else { 4 };
                if i.0.what != Use::Index || !at.is_multiple_of(size) || at.checked_add(u64::from(d.range.end) * size).is_none_or(|end| end > i.0.bytes) { return Err(Error::Range); }
                None
            }
            None => {
                let (from, to) = (i64::from(d.range.start) + i64::from(d.base_vertex), i64::from(d.range.end - 1) + i64::from(d.base_vertex));
                if from < 0 || to > i64::from(u32::MAX) { return Err(Error::Range); }
                Some(to as u64)
            }
        };
        for (h, &(v, at)) in x.how.buffers.iter().zip(&d.vertices) {
            let need = h.attributes.iter().filter_map(|a| Some(u64::from(a.offset + a.format.bytes()?))).max().unwrap_or(0);
            // Which vertices indices name only the device sees; it stays inside the buffer.
            let last = if h.per_copy { u64::from(d.copies.end - 1) } else { last.unwrap_or(0) };
            if v.0.what != Use::Vertex || !at.is_multiple_of(4) || at >= v.0.bytes || last * u64::from(h.stride) + need > v.0.bytes - at { return Err(Error::Range); }
        }
        Ok((b, &x.how))
    }
    /// Makes the same pipeline for a pass whose depth image `has` this.
    fn beside(&mut self, b: &Built, has: Holds) -> Result<(), Error> {
        let of = (has == Holds::DepthStencil) as usize;
        let Some(x) = b.draws.as_ref().filter(|x| x.others[of].load(Relaxed) == 0) else { return Ok(()) };
        let f = x.fixed(&b.modules, true).ok_or(Error::Unsupported)?;
        let id = self.graphics(&f, b.layout, Way { format: format_of(x.how.format, x.how.space), clear: false, depth: Some((has, false, false)) })?;
        x.others[of].store(id.raw(), Relaxed);
        Ok(())
    }

    /// Gives back what is only kept for the next time.
    pub fn rest(&mut self) {
        self.ready.staging = None;
        self.sweep();
        let (d, passes, frames) = (self.device, core::mem::take(&mut self.ready.passes), core::mem::take(&mut self.ready.frames));
        if !passes.is_empty() { self.tell(|s| { for f in frames { call::destroy_frame(s, d, f.frame); } for p in passes { call::destroy_render_pass(s, d, p.1); } }); }
    }
    /// The same, and the samplers: nothing is drawn or computed any more.
    pub(super) fn done_with_it(&mut self) {
        self.rest();
        let (d, samplers) = (self.device, core::mem::take(&mut self.ready.samplers));
        if !samplers.is_empty() { self.tell(|s| for x in samplers { call::destroy_sampler(s, d, x.1) }); }
    }
}
impl Built {
    pub(super) fn others(&self) -> [Option<call::Pipeline>; 2] {
        [0, 1].map(|i| self.draws.as_ref().map(|d| d.others[i].load(Relaxed)).filter(|p| *p != 0).map(call::Pipeline))
    }
}

/// `bound`: the pipeline and the sets that are bound already.
fn drawn(s: &mut Stream, c: call::Commands, d: &Draw, area: (usize, usize, usize, usize), has: Option<Holds>, bound: &mut (u64, u64)) {
    let mut a = area;
    if let Some(s) = d.scissor { let s = s.bounds(); a = (a.0.max(s.0), a.1.max(s.1), a.2.min(s.2), a.3.min(s.3)); }
    if a.0 >= a.2 || a.1 >= a.3 || d.range.is_empty() || d.copies.is_empty() { return; }
    let b = &d.pipeline.0;
    let how = b.draws.as_ref().map(|x| &x.how);
    let other = has.filter(|_| has != how.and_then(deep)).and_then(|h| b.others()[(h == Holds::DepthStencil) as usize]);
    let p = other.unwrap_or(b.pipeline);
    let sets = d.group.map_or(&[][..], |g| &g.0.sets);
    if bound.0 != p.raw() { call::bind(s, c, true, p); *bound = (p.raw(), 0); }
    if let Some(first) = sets.first().filter(|x| x.raw() != bound.1) { call::bind_sets(s, c, true, b.layout, sets); bound.1 = first.raw(); }
    if !d.push.is_empty() { call::push(s, c, b.layout, call::STAGES_DRAW, d.push); }
    let v = &d.viewport;
    call::viewport(s, c, [v.x, v.y, v.width, v.height, v.near, v.far]);
    call::scissor(s, c, rect(a));
    if how.is_some_and(|h| h.stencil.is_some()) { call::mark(s, c, d.mark); }
    if !d.vertices.is_empty() { call::bind_vertices(s, c, &d.vertices.iter().map(|v| (v.0.0.buffer, v.1)).collect::<Vec<_>>()); }
    let (n, copies) = (d.range.len() as u32, d.copies.len() as u32);
    match d.indices {
        Some((i, at, f)) => { call::bind_indices(s, c, i.0.buffer, at, f == IndexFormat::U32); call::draw_indexed(s, c, n, copies, d.range.start, d.base_vertex, d.copies.start); }
        None => call::draw(s, c, n, copies, d.range.start.wrapping_add_signed(d.base_vertex), d.copies.start),
    }
}
