//! Pictures on the device: images, pipelines that draw triangles, and passes of draws.
//!
//! It draws what [`crate::agx::pipeline`] says, and takes the same pipelines. Two things a GPU does its own way: an index
//! that names a vertex beyond its buffer gives a vertex of zeros or of that buffer (here all of the pass is refused), and
//! edges and mixed colours may differ in the last bit.
use super::{call::{self, Arranged, Fixed, Rearranged}, *};
use crate::agx::{pipeline::{self, ColorBlend, Compare, Cull, Drawing, Front, IndexFormat, Load, RenderPipeline, Samples, StencilFace, StencilOp, Topology, VertexFormat, Viewport, Wrap}, render::{Area, Filter}, level_pixels, level_size, most_levels, Format};
use alloc::vec;
use core::{ops::Range, sync::atomic::{AtomicI32, AtomicU64, Ordering::Relaxed}};

/// What an image holds: colours, or how near its pixels are, as numbers from 0 to 1, alone or with a mark of 8 bits for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds { Color(Format), Depth, DepthStencil }
impl Holds {
    /// Bytes a pixel takes, as limits count them.
    pub fn pixel(self) -> u64 { match self { Holds::Color(f) => f.bytes() as u64, Holds::Depth => 4, Holds::DepthStencil => 8 } }
    /// Those of a pixel that is copied in or out: of depths only the depth.
    pub fn copied_bytes(self) -> usize { if let Holds::Color(f) = self { f.bytes() } else { 4 } }
    /// Whether an image of it can be what a shader reads and writes pixel by pixel.
    pub fn fits(self, k: Kind) -> bool { matches!((self, k), (Holds::Color(f), Kind::Image(want)) if f != Format::Bgra8 && want.is_none_or(|w| w == f)) }
    fn parts(self) -> u32 { match self { Holds::Color(_) => call::COLORS, Holds::Depth => call::DEPTHS, Holds::DepthStencil => call::DEPTHS | call::MARKS } }
    /// What is copied out of it.
    fn copied(self) -> u32 { if matches!(self, Holds::Color(_)) { call::COLORS } else { call::DEPTHS } }
}
/// All there is.
pub(super) const HOLDS: [Holds; 5] = [Holds::Color(Format::Rgba8), Holds::Color(Format::Bgra8), Holds::Color(Format::Rgba16F), Holds::Depth, Holds::DepthStencil];
pub(super) const DEPTH_FORMAT: u32 = 126;
pub(super) const MARKS_FORMAT: u32 = 130;
fn depth_format(holds: Holds) -> u32 { if holds == Holds::DepthStencil { MARKS_FORMAT } else { DEPTH_FORMAT } }
/// (Images with more than one sample are only drawn on.)
/// With several `levels` they are only textures.
pub(super) fn kind(holds: Holds, samples: Samples, levels: u32) -> call::Kind {
    if let (Holds::Color(f), 2..) = (holds, levels) { return call::Kind { format: formats(f)[0], usage: call::IMAGE_COPY | call::IMAGE_SAMPLED, flags: twice(f), samples: 1 }; }
    let more = if samples != Samples::One { call::IMAGE_PASSING } else if matches!(holds, Holds::Color(Format::Rgba8 | Format::Rgba16F)) { call::IMAGE_COPY | call::IMAGE_SAMPLED | call::IMAGE_STORAGE } else if matches!(holds, Holds::Color(_)) { call::IMAGE_COPY | call::IMAGE_SAMPLED } else { call::IMAGE_COPY };
    let samples = samples.count() as u32;
    match holds {
        Holds::Color(f) => call::Kind { format: formats(f)[0], usage: call::IMAGE_COLOR | more, flags: twice(f), samples },
        Holds::Depth | Holds::DepthStencil => call::Kind { format: depth_format(holds), usage: call::IMAGE_DEPTH | more, flags: 0, samples },
    }
}
/// As its numbers are, and as the light they stand for.
fn formats(f: Format) -> [u32; 2] { match f { Format::Rgba8 => [37, 43], Format::Bgra8 => [44, 50], Format::Rgba16F => [97, 97] } }
/// One that is seen in both ways says so when it is made.
fn twice(f: Format) -> u32 { let [a, b] = formats(f); if a == b { 0 } else { call::IMAGE_MUTABLE } }
fn format_of(f: Format, space: ColorSpace) -> u32 { formats(f)[(space == ColorSpace::Srgb) as usize] }

pub(super) struct Picture { of: Arc<()>, image: call::Image, memory: call::Memory, views: [call::View; 2], size: (u32, u32), levels: u32, holds: Holds, samples: Samples, whole: u64,
    /// The [`Arranged`] it was left as.
    how: AtomicI32 }
/// An image in memory of the device's own.
#[derive(Clone)]
pub struct Image(pub(super) Arc<Picture>);
impl Image {
    pub fn size(&self) -> (u32, u32) { self.0.size }
    /// How many sizes it has, with its own.
    pub fn levels(&self) -> u32 { self.0.levels }
    pub fn holds(&self) -> Holds { self.0.holds }
    pub fn bytes(&self) -> u64 { self.0.asked() }
    pub(super) fn is_of(&self, d: &Arc<()>) -> bool { Arc::ptr_eq(&self.0.of, d) }
    pub(super) fn id(&self) -> u64 { self.0.image.raw() }
    pub(super) fn view(&self, space: ColorSpace) -> call::View { self.0.views[(space == ColorSpace::Srgb) as usize] }
}
impl Picture {
    pub(super) fn asked(&self) -> u64 { level_pixels(self.size, self.levels) * self.holds.pixel() * self.samples.count() as u64 }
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
struct Fixing { buffers: Vec<(u32, bool)>, attributes: Vec<(u32, u32, u32, u32)>, colors: Vec<bool> }
impl Draws {
    fn fixed(&self, modules: &[call::Module], with_depth: bool) -> Option<Fixed<'_>> {
        let h = &self.how;
        let &[vertex, fragment] = modules else { return None };
        Some(Fixed {
            stages: [(vertex, &self.names[0]), (fragment, &self.names[1])], buffers: &self.fixed.buffers, attributes: &self.fixed.attributes, strip: h.topology == Topology::Strip,
            cull: match h.cull { Cull::None => 0, Cull::Front => 1, Cull::Back => 2 }, clockwise: h.front == Front::Clockwise, with_depth, colors: &self.fixed.colors,
            depth: h.depth.map(|d| (compare(d.compare), d.write)), stencil: h.stencil.map(|s| ([marking(s.front), marking(s.back)], s.read.into(), s.write.into())), samples: h.samples.count() as u32,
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

/// The formats of the images of colours; 0: there is none more.
type Formats = [u32; pipeline::MAX_TARGETS];
fn listed(all: impl Iterator<Item = u32>) -> Formats { let mut out = Formats::default(); for (to, f) in out.iter_mut().zip(all) { *to = f; } out }
/// As a pipeline draws on them.
fn drawn_as(how: &Drawing) -> Formats { listed(core::iter::once((how.format, how.space)).chain(how.others.iter().copied()).map(|(f, s)| format_of(f, s))) }
/// A kind of pass: the formats drawn in, and whether each one's colours are cleared first; if there is a depth image, what it holds, and whether its
/// depths and its marks are. `kept`: whether samples are still needed after it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Way { formats: Formats, clear: [bool; pipeline::MAX_TARGETS], depth: Option<(Holds, bool, bool)>, samples: Samples, kept: bool }
impl Way { fn clears(&self) -> bool { self.clear.contains(&true) || self.depth.is_some_and(|d| d.1 || d.2) } }
/// Things made once and used again.
#[derive(Default)]
pub(super) struct Ready { staging: Option<Buffer>, samplers: Vec<(Sampler, call::Sampler)>, passes: Vec<(Way, call::RenderPass)>, frames: Vec<Framed>,
    /// What passes with more than one sample draw on: colours, and depths if they look at them.
    own: Vec<Image> }
/// A frame is known by the views of all its images.
struct Framed { frame: call::Frame, on: Vec<call::View> }
const MOST_FRAMES: usize = 64;
/// Images are copied in pieces of so many bytes.
const STAGING: u64 = 8 << 20;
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
/// Draws on an image, inside `area`, and on the `others` beside it. (See [`pipeline::Pass`].)
#[derive(Clone)]
pub struct Pass<'a> { pub area: Area, pub color: Load<[f32; 4]>, pub space: ColorSpace, pub others: Vec<pipeline::Other<&'a Image>>, pub depth: Load<f32>, pub stencil: Load<u8>, pub draws: Vec<Draw<'a>> }

/// Draws that can be one pass of the device: all in one format, and none needs what another writes.
struct Run { draws: Range<usize>, way: Way }

fn rect((l, t, r, b): (usize, usize, usize, usize)) -> call::Rect { (l as u32, t as u32, r.saturating_sub(l) as u32, b.saturating_sub(t) as u32) }

impl<H: Host> Device<H> {
    /// An image: clear, or as far as can be.
    pub fn image(&mut self, width: u32, height: u32, holds: Holds) -> Result<Image, Error> { self.clear_image(width, height, holds, 1) }
    /// An image that is only a texture, in so many sizes, `levels` with its own, each half as large as the one before. (Where images must be
    /// shared and the device cannot share such, it is [`Error::Limit`].)
    pub fn texture(&mut self, width: u32, height: u32, format: Format, levels: u32) -> Result<Image, Error> { self.clear_image(width, height, Holds::Color(format), levels) }
    fn clear_image(&mut self, width: u32, height: u32, holds: Holds, levels: u32) -> Result<Image, Error> {
        let i = match self.image_of(width, height, holds, Samples::One, levels) {
            // (What is only kept for the next pass makes room.)
            Err(Error::Limit) if !self.ready.own.is_empty() => { self.ready.own.clear(); self.sweep(); self.image_of(width, height, holds, Samples::One, levels) }
            r => r,
        }?;
        let image = i.0.image;
        self.work(&vec![(i.0.clone(), Arranged::To)], |s, c| match holds { Holds::Color(_) => call::clear_color(s, c, image, [0.0; 4]), Holds::Depth | Holds::DepthStencil => call::clear_depth(s, c, image, 1.0, holds.parts()) })?;
        Ok(i)
    }
    /// Images for a pass with more than one sample, as large as the one it draws on: colours, and with them depths and marks if it wants them.
    /// (In the order they are asked for.)
    fn own(&mut self, size: (u32, u32), wants: &[Holds], samples: Samples) -> Result<Vec<Image>, Error> {
        let mut there = self.ready.own.clone();
        let mut found: Vec<Option<Image>> = wants.iter().map(|h| there.iter().position(|i| (i.0.size, i.0.holds, i.0.samples) == (size, *h, samples)).map(|n| there.swap_remove(n))).collect();
        if found.iter().any(Option::is_none) {
            // (One set of them is enough: whoever draws two pictures in turn mostly has them of one size.)
            self.ready.own = found.iter().flatten().cloned().collect();
            drop(there);
            self.sweep();
            for (to, h) in found.iter_mut().zip(wants).filter(|(to, _)| to.is_none()) { let i = self.image_of(size.0, size.1, *h, samples, 1)?; self.ready.own.push(i.clone()); *to = Some(i); }
        }
        Ok(found.into_iter().flatten().collect())
    }
    /// Whether it is only there for passes with more than one sample.
    pub(super) fn passing(&self, i: &Arc<Picture>) -> bool { self.ready.own.iter().any(|o| Arc::ptr_eq(&o.0, i)) }
    fn image_of(&mut self, width: u32, height: u32, holds: Holds, samples: Samples, levels: u32) -> Result<Image, Error> {
        self.room()?;
        let p = &self.adapter.properties;
        let most = p.image.min(pipeline::MAX_SIDE);
        if width == 0 || height == 0 || width > most || height > most || levels == 0 || levels > most_levels((width, height)) { return Err(Error::Limit); }
        if holds == Holds::Depth && !self.adapter.draws || holds == Holds::DepthStencil && !self.adapter.marks { return Err(Error::Unsupported); }
        // The least it can take, before the device says how much it is.
        if level_pixels((width, height), levels) * holds.copied_bytes() as u64 * samples.count() as u64 > self.limits.images - self.used_images { return Err(Error::Limit); }
        let (d, image, memory) = (self.device, call::Image(self.name()), call::Memory(self.name()));
        let k = kind(holds, samples, levels);
        let way = HOLDS.iter().position(|h| *h == holds).and_then(|i| self.adapter.image_ways[(samples != Samples::One) as usize][i]);
        if way.is_some_and(|w| levels > w.1) { return Err(Error::Limit); }
        self.done(Until::Called, |s| call::create_image(s, d, (width, height), levels, k, way.map(|w| w.0), image), call::create_image_answer)?;
        let mut views = Vec::new();
        let made = self.image_memory(image, memory).and_then(|whole| {
            let of = match holds { Holds::Color(f) if formats(f)[0] == formats(f)[1] => vec![(k.format, k.usage & !call::IMAGE_COPY)], Holds::Color(f) => vec![(k.format, k.usage & !call::IMAGE_COPY), (formats(f)[1], k.usage & (call::IMAGE_SAMPLED | call::IMAGE_COLOR | call::IMAGE_PASSING))], Holds::Depth | Holds::DepthStencil => vec![(k.format, k.usage & !call::IMAGE_COPY)] };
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
        let i = Arc::new(Picture { of: self.of.clone(), image, memory, views: [views[0], views[views.len() - 1]], size: (width, height), levels, holds, samples, whole, how: AtomicI32::new(Arranged::Undefined as i32) });
        self.images.push(i.clone());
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
        frames.retain(|f| { let of = i.views.iter().any(|v| f.on.contains(v)); if of { gone.push(f.frame); } !of });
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

    fn copies(&mut self, i: &Image, level: u32, area: Area, n: usize) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        if !i.is_of(&self.of) { return Err(Error::Foreign); }
        let (l, t, r, b) = area.bounds();
        let size = level_size(i.0.size, level);
        if level >= i.0.levels || r > size.0 as usize || b > size.1 as usize || n != (r - l) * (b - t) * i.0.holds.copied_bytes() { return Err(Error::Range); }
        Ok(())
    }
    /// The buffer images are copied through, and how many rows of so many bytes it takes.
    fn staging(&mut self, row: u64, rows: u64) -> Result<(Buffer, u64), Error> {
        let want = (row * rows).min(STAGING).max(LEAST_STAGING);
        if self.ready.staging.as_ref().is_none_or(|b| b.bytes() < want) {
            self.ready.staging = None;
            // (Where there is no room for one, half as large.)
            let mut n = want;
            self.ready.staging = Some(loop { match self.buffer(n, Use::Copy) { Err(Error::Limit) if n > LEAST_STAGING.max(row) => n = (n / 2).next_multiple_of(4096).max(LEAST_STAGING).max(row), r => break r? } });
        }
        let b = self.ready.staging.clone().ok_or(Error::Limit)?;
        let n = b.bytes() / row;
        Ok((b, n))
    }
    /// Puts pixels into a part of an image of colours, in one of its levels, row after row.
    pub fn upload(&mut self, i: &Image, level: u32, area: Area, data: &[u8]) -> Result<(), Error> {
        self.copies(i, level, area, data.len())?;
        if !matches!(i.0.holds, Holds::Color(_)) { return Err(Error::Unsupported); }
        let (l, t, w, h) = rect(area.bounds());
        let row = u64::from(w) * i.0.holds.copied_bytes() as u64;
        let (b, rows) = self.staging(row, h.into())?;
        let mut top = t;
        for part in data.chunks((rows * row) as usize) {
            self.write(&b, 0, part)?;
            let to = (l, top, w, (part.len() as u64 / row) as u32);
            self.work(&vec![(i.0.clone(), Arranged::To)], |s, c| call::copy_in(s, c, b.0.buffer, 0, i.0.image, to, call::COLORS, level))?;
            top += to.3;
        }
        Ok(())
    }
    /// The pixels of a part of an image, in one of its levels; those of a depth image are floats.
    pub fn download(&mut self, i: &Image, level: u32, area: Area, out: &mut [u8]) -> Result<(), Error> {
        self.copies(i, level, area, out.len())?;
        let (l, t, w, h) = rect(area.bounds());
        let row = u64::from(w) * i.0.holds.copied_bytes() as u64;
        let (b, rows) = self.staging(row, h.into())?;
        let mut top = t;
        for part in out.chunks_mut((rows * row) as usize) {
            let from = (l, top, w, (part.len() as u64 / row) as u32);
            self.work(&vec![(i.0.clone(), Arranged::From)], |s, c| call::copy_out(s, c, i.0.image, from, b.0.buffer, 0, i.0.holds.copied(), level))?;
            self.read(&b, 0, part)?;
            top += from.3;
        }
        Ok(())
    }

    /// Colours from a part of one image, in one of its levels, to a place in one of another image, which holds the same.
    pub fn copy(&mut self, from: &Image, level: u32, area: Area, to: &Image, to_level: u32, at: (u32, u32)) -> Result<(), Error> {
        let (l, t, w, h) = rect(area.bounds());
        let there = Area::new(at.0 as usize, at.1 as usize, w as usize, h as usize).map_err(|_| Error::Range)?;
        let n = w as usize * h as usize * from.0.holds.copied_bytes();
        self.copies(from, level, area, n)?;
        if to.0.holds != from.0.holds || !matches!(from.0.holds, Holds::Color(_)) { return Err(Error::Target); }
        self.copies(to, to_level, there, n)?;
        if Arc::ptr_eq(&from.0, &to.0) { return Err(Error::Aliased); }
        self.work(&vec![(from.0.clone(), Arranged::From), (to.0.clone(), Arranged::To)], |s, c| call::copy(s, c, (from.0.image, level), (l, t, w, h), (to.0.image, to_level), at))
    }

    pub(super) fn sampler(&mut self, x: Sampler) -> Result<call::Sampler, Error> {
        if let Some(s) = self.ready.samplers.iter().find(|s| s.0 == x) { return Ok(s.1); }
        let (d, id) = (self.device, call::Sampler(self.name()));
        let wrap = x.wrap.map(|w| match w { Wrap::Repeat => 0, Wrap::Mirror => 1, Wrap::Edge => 2, Wrap::Border => 3 });
        self.done(Until::Called, |s| call::create_sampler(s, d, [x.filter, x.between].map(|f| f == Filter::Linear), wrap, id), call::create_sampler_answer)?;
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
            buffers: how.buffers.iter().map(|b| (b.stride, b.per_copy)).collect(), colors: (0..=how.others.len() as u32).map(|n| fs.outputs().iter().any(|o| o.location == n)).collect(),
            attributes: how.buffers.iter().enumerate().flat_map(|(k, b)| b.attributes.iter().map(move |a| (a.location, k as u32, vertex_format(a.format), a.offset))).collect(),
        };
        let writes = fs.outputs().len() + fs.bindings().iter().filter(|b| matches!(b.resource, Resource::Storage { .. } | Resource::Image { .. })).count();
        if writes > p.fragment_gives as usize { return Err(Error::Limit); }
        // (Not every device can leave one image alone while it draws on another.)
        let alike = fixed.colors.iter().all(|c| *c == fixed.colors[0]);
        if how.stencil.is_some() && !self.adapter.marks || !alike && self.adapter.features >> call::EACH_ITS_OWN & 1 == 0 { return Err(Error::Unsupported); }
        let deep = deep(&how);
        let way = Way { formats: drawn_as(&how), clear: Default::default(), depth: deep.map(|h| (h, false, false)), samples: how.samples, kept: true };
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
        let colors: Vec<_> = way.formats.into_iter().zip(way.clear).filter(|c| c.0 != 0).collect();
        self.done(Until::Called, |s| call::create_render_pass(s, d, &colors, way.depth.map(|(h, z, m)| (depth_format(h), z, (h == Holds::DepthStencil).then_some(m))), way.samples.count() as u32, way.kept, id), call::create_render_pass_answer)?;
        self.ready.passes.push((way, id));
        Ok(id)
    }
    /// (Whatever a pass clears, the images are the same to it.) `on`: a view of each image, in the order the pass names them.
    fn frame(&mut self, pass: call::RenderPass, on: Vec<call::View>, size: (u32, u32)) -> Result<call::Frame, Error> {
        if let Some(f) = self.ready.frames.iter().find(|f| f.on == on) { return Ok(f.frame); }
        let (d, id) = (self.device, call::Frame(self.name()));
        if self.ready.frames.len() >= MOST_FRAMES { let old = core::mem::take(&mut self.ready.frames); self.tell(|s| for f in old { call::destroy_frame(s, d, f.frame) }); }
        self.done(Until::Called, |s| call::create_frame(s, d, pass, &on, size, id), call::create_frame_answer)?;
        self.ready.frames.push(Framed { frame: id, on });
        Ok(id)
    }

    /// Draws a pass on an image of colours, with a depth image of the same size where a pipeline asks for one, and returns
    /// when it is done. It is checked whole before anything is drawn.
    pub fn pass(&mut self, pass: &Pass, target: &Image, depth: Option<&Image>) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        // The images of colours, the first and those beside it: each with what it begins with, and how that is said.
        let targets: Vec<_> = core::iter::once((target, pass.color, pass.space)).chain(pass.others.iter().map(|o| (o.image, o.color, o.space))).collect();
        if targets.iter().any(|t| !t.0.is_of(&self.of)) || depth.is_some_and(|d| !d.is_of(&self.of)) { return Err(Error::Foreign); }
        let (size, frame, mut needs, mut formats) = (target.0.size, self.adapter.properties.frame, Needed::new(), Vec::new());
        if targets.len() > pipeline::MAX_TARGETS { return Err(Error::Target); }
        for (n, (i, ..)) in targets.iter().enumerate() {
            if targets[..n].iter().any(|t| Arc::ptr_eq(&t.0.0, &i.0)) { return Err(Error::Aliased); }
            let (Holds::Color(f), 1, true) = (i.0.holds, i.0.levels, i.0.size == size) else { return Err(Error::Target) };
            formats.push(f);
            needs.push((i.0.clone(), Arranged::Color));
        }
        let samples = pass.draws.first().and_then(|d| Some(d.pipeline.drawing()?.samples)).unwrap_or_default();
        let one = samples == Samples::One;
        if depth.is_some_and(|d| matches!(d.0.holds, Holds::Color(_)) || d.0.size != size) || depth.is_none() && pass.depth != Load::Keep && one { return Err(Error::Target); }
        // (A pass with more than one sample has depths and marks of its own, if it says what they begin with.)
        let has = if one { depth.map(|d| d.0.holds) } else if depth.is_some() || targets.iter().any(|t| t.1 == Load::Keep) { return Err(Error::Target) } else if pass.stencil != Load::Keep { Some(Holds::DepthStencil) } else { (pass.depth != Load::Keep).then_some(Holds::Depth) };
        if pass.stencil != Load::Keep && has != Some(Holds::DepthStencil) { return Err(Error::Target); }
        if size.0 > frame[0] || size.1 > frame[1] || !self.adapter.draws { return Err(Error::Unsupported); }
        let area = pass.area.bounds();
        if area.2 > size.0 as usize || area.3 > size.1 as usize { return Err(Error::Range); }
        if pass.draws.len() > pipeline::MAX_DRAWS || matches!(pass.depth, Load::Clear(z) if !(0.0..=1.0).contains(&z)) { return Err(Error::Range); }
        let own_way = listed(formats.iter().zip(&targets).map(|(f, t)| format_of(*f, t.2)));
        let mut clear = [false; pipeline::MAX_TARGETS];
        for (c, t) in clear.iter_mut().zip(&targets) { *c = t.1 != Load::Keep; }
        let clears = |formats, first: bool| Way { formats, clear: clear.map(|c| first && c), depth: has.map(|h| (h, first && (!one || pass.depth != Load::Keep), first && pass.stencil != Load::Keep)), samples, kept: true };
        let (mut runs, mut stored) = (vec![Run { draws: 0..0, way: clears(own_way, true) }], Vec::<(u64, bool)>::new());
        for (n, d) in pass.draws.iter().enumerate() {
            let (b, how) = self.checked(d, &formats, samples, has, pass)?;
            let theirs = d.group.map_or(&[][..], |g| &g.0.stored);
            if let Some(g) = d.group { for (i, how) in &g.0.images { need(&mut needs, i, *how)?; } }
            let own = drawn_as(how);
            let Some(run) = runs.last_mut() else { continue };
            let waits = theirs.iter().any(|(i, w)| stored.iter().any(|(j, v)| i == j && (*w || *v)));
            if waits || run.way.formats != own {
                if n == 0 && !run.way.clears() { run.way.formats = own; } else { runs.push(Run { draws: n..n, way: clears(own, false) }); stored.clear(); }
            }
            stored.extend_from_slice(theirs);
            if let Some(r) = runs.last_mut() { r.draws.end = n + 1; }
            if let Some(h) = has.filter(|_| has != deep(how)) { self.beside(b, h)?; }
        }
        let mut depth = depth.cloned();
        let mut own = Vec::new();
        if !one {
            // The mean is that of the pass's own spaces, and after the last of them nothing is left.
            if runs.last().is_some_and(|r| r.way.formats != own_way) { let n = pass.draws.len(); runs.push(Run { draws: n..n, way: clears(own_way, false) }); }
            if let Some(r) = runs.last_mut() { r.way.kept = false; }
            let wants: Vec<_> = formats.iter().map(|f| Holds::Color(*f)).chain(has).collect();
            own = self.own(size, &wants, samples)?;
            depth = own.get(formats.len()).cloned();
            own.truncate(formats.len());
            for i in &own { needs.push((i.0.clone(), Arranged::Color)); }
        }
        if let Some(d) = &depth { needs.push((d.0.clone(), Arranged::Depth)); }
        let mut ways = Vec::new();
        for r in &runs {
            let p = self.render_pass(r.way)?;
            let seen = |i: &Image, n: usize| i.view(if r.way.formats[n] == format_of(formats[n], ColorSpace::Srgb) { ColorSpace::Srgb } else { ColorSpace::Encoded });
            let on = targets.iter().enumerate().map(|(n, t)| seen(own.get(n).unwrap_or(t.0), n));
            // (What has samples of its own leaves their mean in the images themselves.)
            let mean = targets.iter().enumerate().filter(|_| !own.is_empty()).map(|(n, t)| seen(t.0, n));
            let on = on.chain(depth.iter().map(|d| d.view(ColorSpace::Encoded))).chain(mean).collect();
            ways.push((p, self.frame(p, on, size)?));
        }
        let colors: Vec<_> = targets.iter().zip(&formats).map(|(t, f)| match t.1 { Load::Clear(v) if *f == Format::Rgba16F => v, Load::Clear(v) => v.map(|v| v.max(0.0).min(1.0)), Load::Keep => [0.0; 4] }).collect();
        let first = has.map(|_| (match pass.depth { Load::Clear(z) => z, Load::Keep => 1.0 }, match pass.stencil { Load::Clear(m) => m, Load::Keep => 0 }));
        self.work(&needs, |s, c| {
            let mut bound = (0, 0);
            for (k, (r, (p, f))) in runs.iter().zip(&ways).enumerate() {
                if k > 0 { let all = (call::PIPELINE_ALL, call::ACCESS_ANY); call::barrier(s, c, all, all); }
                call::begin_pass(s, c, *p, *f, rect(area), &colors, first);
                for d in &pass.draws[r.draws.clone()] { drawn(s, c, d, area, has, &mut bound); }
                call::end_pass(s, c);
            }
        })
    }

    /// Everything a draw asks for is there.
    fn checked<'d>(&self, d: &'d Draw, formats: &[Format], samples: Samples, has: Option<Holds>, pass: &Pass) -> Result<(&'d Arc<Built>, &'d Drawing), Error> {
        let b = &d.pipeline.0;
        let Some(x) = &b.draws else { return Err(Error::Unsupported) };
        let mine = |of: &Arc<()>| Arc::ptr_eq(of, &self.of);
        if !mine(&b.of) || d.group.is_some_and(|g| !mine(&g.0.of)) || d.vertices.iter().map(|v| v.0).chain(d.indices.map(|i| i.0)).any(|b| !mine(&b.0.of)) { return Err(Error::Foreign); }
        if !core::iter::once(x.how.format).chain(x.how.others.iter().map(|o| o.0)).eq(formats.iter().copied()) || x.how.samples != samples || x.how.depth.is_some() && (has.is_none() || samples != Samples::One && pass.depth == Load::Keep) || x.how.stencil.is_some() && has != Some(Holds::DepthStencil) { return Err(Error::Target); }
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
        let id = self.graphics(&f, b.layout, Way { formats: drawn_as(&x.how), clear: Default::default(), depth: Some((has, false, false)), samples: x.how.samples, kept: true })?;
        x.others[of].store(id.raw(), Relaxed);
        Ok(())
    }

    /// Gives back what is only kept for the next time.
    pub fn rest(&mut self) {
        self.ready.staging = None;
        self.ready.own.clear();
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
impl Pipeline {
    /// What it draws, if it does.
    pub fn drawing(&self) -> Option<&Drawing> { self.0.draws.as_ref().map(|d| &d.how) }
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
