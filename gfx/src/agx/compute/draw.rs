//! Pictures of a [`Worker`]: images, pipelines that draw, and passes, on a device or on the processor.
use super::*;
use crate::agx::{pipeline::{Drawing, IndexFormat, Load, Other, RenderPipeline, Sampler, Samples, Viewport, MAX_SIDE}, render::{Area, ColorSpace}, resources::ImageHandle, state::{ImageBarrier, ImageState}, venus::device::{Given, Holds}, level_pixels, level_size, most_levels, Format, ImageDesc};
use core::ops::Range;

/// Something for a binding, by the numbers of buffers and images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum With { Buffer(u32), Texture(u32, ColorSpace), Sampler(Sampler), TextureAndSampler(u32, ColorSpace, Sampler),
    /// Of the format the shader says, [`Format::Rgba8`] or [`Format::Rgba16F`]; of one of the two if it says none.
    Image(u32) }

/// One draw of a pass. (See [`pipeline::Draw`].)
#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    pub pipeline: u32, pub group: Option<u32>, pub push: Vec<u8>,
    /// A buffer and offset for every [`pipeline::VertexBuffer`] of the pipeline.
    pub vertices: Vec<(u32, u32)>,
    pub indices: Option<(u32, u32, IndexFormat)>,
    /// Of the indices if there are any, else of the vertices.
    pub range: Range<u32>, pub copies: Range<u32>, pub base_vertex: i32,
    pub viewport: Viewport, pub scissor: Option<Area>, pub mark: u8,
    /// Where `range`, `copies` and `base_vertex` are instead: from this byte of a storage buffer on, in the words that Vulkan has for this. How many
    /// indices, how many copies, the first index, what is added to each, the first copy; without indices how many vertices, copies, the first of each.
    /// Last, for how many draws, one after the other, which are alike in everything else.
    pub counts: Option<(u32, u32, u32)>,
}
impl Draw {
    fn counted(&mut self, w: &[u32]) -> Result<(), Error> {
        let range = |first: u32, n: u32| Some(first..first.checked_add(n)?);
        let (r, c, base) = match (self.indices, w) {
            (Some(_), &[n, copies, first, base, from]) => (range(first, n), range(from, copies), base as i32),
            (None, &[n, copies, first, from, ..]) => (range(first, n), range(from, copies), 0),
            _ => (None, None, 0),
        };
        (self.range, self.copies, self.base_vertex) = (r.ok_or(Error::Range)?, c.ok_or(Error::Range)?, base);
        Ok(())
    }
}
/// Draws on an image, inside `area`, and on the `others` beside it. (See [`pipeline::Pass`].)
#[derive(Clone, Debug, PartialEq)]
pub struct Pass { pub target: u32, pub depth_image: Option<u32>, pub area: Area, pub color: Load<[f32; 4]>, pub space: ColorSpace, pub others: Vec<Other<u32>>, pub depth: Load<f32>, pub stencil: Load<u8>, pub draws: Vec<Draw> }

/// An image of the processor's.
pub(super) struct Seen { pixels: Pixels, size: (u32, u32), holds: Holds, levels: u32 }
#[derive(Clone, Copy)]
enum Pixels { Color(ImageHandle), Depth(u32) }
#[derive(Clone)]
pub(super) enum Image { There(device::Image), Here(Arc<Seen>) }
impl Image {
    fn size(&self) -> (u32, u32) { match self { Image::There(i) => i.size(), Image::Here(i) => i.size } }
    fn levels(&self) -> u32 { match self { Image::There(i) => i.levels(), Image::Here(i) => i.levels } }
    fn holds(&self) -> Holds { match self { Image::There(i) => i.holds(), Image::Here(i) => i.holds } }
}
/// Images that work needs, and the state they must be in.
pub(super) type Needed = Vec<(Arc<Seen>, ImageState)>;
fn need(all: &mut Needed, i: &Arc<Seen>, state: ImageState) -> Result<(), Error> {
    match all.iter().find(|o| Arc::ptr_eq(&o.0, i)) { None => all.push((i.clone(), state)), Some(o) if o.1 == state => {} Some(_) => return Err(Error::Aliased) }
    Ok(())
}

impl Processor {
    pub(super) fn sweep_images(&mut self) {
        while let Some(i) = self.seen.iter().position(|s| Arc::strong_count(s) == 1) {
            match self.seen.swap_remove(i).pixels { Pixels::Color(h) => { let _ = self.images.destroy(h); } Pixels::Depth(n) => { self.depths.remove(&n); } }
        }
    }
    pub(super) fn image_bytes(&self) -> u64 { self.seen.iter().map(|s| level_pixels(s.size, s.levels) * s.holds.pixel()).sum() }
    fn image(&mut self, width: u32, height: u32, holds: Holds, levels: u32) -> Result<Arc<Seen>, Error> {
        let pixels = match holds {
            Holds::Color(f) => {
                let h = self.images.create_with_levels(ImageDesc::new(width, height, f), levels).map_err(|_| Error::Limit)?;
                let _ = self.images.barrier(h, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst });
                Pixels::Color(h)
            }
            Holds::Depth | Holds::DepthStencil => {
                self.last_depth = self.last_depth.checked_add(1).ok_or(Error::Limit)?;
                let new = if holds == Holds::Depth { pipeline::DepthImage::new(width, height) } else { pipeline::DepthImage::with_marks(width, height) };
                self.depths.insert(self.last_depth, new.map_err(|_| Error::Limit)?);
                Pixels::Depth(self.last_depth)
            }
        };
        let s = Arc::new(Seen { pixels, size: (width, height), holds, levels });
        self.seen.push(s.clone());
        Ok(s)
    }
    /// What is needed of images is so from now on.
    pub(super) fn arrange(&mut self, all: &Needed) -> Result<(), Error> {
        for (i, after) in all {
            let Pixels::Color(h) = i.pixels else { continue };
            let before = self.images.state(h).map_err(|_| Error::Unknown)?;
            self.images.barrier(h, ImageBarrier { before, after: *after }).map_err(|_| Error::Unsupported)?;
        }
        Ok(())
    }
    /// For each row of the area its bytes in the image, and in the bytes of its pixels alone, `pixel` for each.
    fn rows(width: u32, area: Area, pixel: usize) -> impl Iterator<Item = (Range<usize>, Range<usize>)> {
        let ((l, t, r, b), w) = (area.bounds(), width as usize);
        let row = (r - l) * pixel;
        (t..b).enumerate().map(move |(k, y)| ((y * w + l) * pixel..(y * w + l) * pixel + row, k * row..(k + 1) * row))
    }
}

impl<H: Host> Worker<H> {
    fn an_image(&self, id: u32) -> Result<&Image, Error> { match self.things.get(&id) { Some(Thing::Image(i)) => Ok(i), _ => Err(Error::Unknown) } }

    /// An image: clear, or as far as can be.
    pub fn image(&mut self, width: u32, height: u32, holds: Holds) -> Result<u32, Error> { self.image_of(width, height, holds, 1) }
    /// An image that is only a texture, in so many sizes, `levels` with its own, each half as large as the one before.
    pub fn texture(&mut self, width: u32, height: u32, format: Format, levels: u32) -> Result<u32, Error> { self.image_of(width, height, Holds::Color(format), levels) }
    fn image_of(&mut self, width: u32, height: u32, holds: Holds, levels: u32) -> Result<u32, Error> {
        self.room()?;
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || levels == 0 || levels > most_levels((width, height)) { return Err(Error::Limit); }
        let bytes = level_pixels((width, height), levels) * holds.pixel();
        let i = match &mut self.place {
            Place::Device(d) => {
                d.sweep();
                if bytes > self.limits.images.saturating_sub(d.asked_images()) { return Err(if d.is_lost() { Error::Lost } else { Error::Limit }); }
                Image::There(match holds { Holds::Color(f) if levels > 1 => d.texture(width, height, f, levels)?, _ => d.image(width, height, holds)? })
            }
            Place::Processor(p) => {
                p.sweep();
                if bytes > self.limits.images.saturating_sub(p.image_bytes()) { return Err(Error::Limit); }
                Image::Here(p.image(width, height, holds, levels)?)
            }
        };
        self.keep(Thing::Image(i))
    }
    /// Bytes of a pixel of an image, as they are put there and read.
    pub fn pixel(&self, id: u32) -> Result<usize, Error> { Ok(self.an_image(id)?.holds().copied_bytes()) }
    fn part_of(&self, id: u32, level: u32, area: Area, n: usize) -> Result<Image, Error> {
        let i = self.an_image(id)?.clone();
        if level >= i.levels() { return Err(Error::Range); }
        let ((l, t, r, b), (w, h)) = (area.bounds(), level_size(i.size(), level));
        if r > w as usize || b > h as usize || n != (r - l) * (b - t) * i.holds().copied_bytes() { return Err(Error::Range); }
        Ok(i)
    }
    /// Pixels into a part of an image of colours, row after row.
    pub fn upload(&mut self, id: u32, area: Area, data: &[u8]) -> Result<(), Error> { self.upload_level(id, 0, area, data) }
    /// The same for one of its sizes: 0 is its own.
    pub fn upload_level(&mut self, id: u32, level: u32, area: Area, data: &[u8]) -> Result<(), Error> {
        match (self.part_of(id, level, area, data.len())?, &mut self.place) {
            (Image::There(i), Place::Device(d)) => Ok(d.upload(&i, level, area, data)?),
            (Image::Here(i), Place::Processor(p)) => {
                let Pixels::Color(h) = i.pixels else { return Err(Error::Unsupported) };
                let to = p.images.level_mut(h, level).ok_or(Error::Unknown)?;
                for (there, here) in Processor::rows(level_size(i.size, level).0, area, i.holds.copied_bytes()) { to[there].copy_from_slice(&data[here]); }
                Ok(())
            }
            _ => Err(Error::Unknown),
        }
    }
    /// The pixels of a part of an image; those of a depth image are floats.
    pub fn download(&mut self, id: u32, area: Area, out: &mut [u8]) -> Result<(), Error> { self.download_level(id, 0, area, out) }
    pub fn download_level(&mut self, id: u32, level: u32, area: Area, out: &mut [u8]) -> Result<(), Error> {
        match (self.part_of(id, level, area, out.len())?, &mut self.place) {
            (Image::There(i), Place::Device(d)) => Ok(d.download(&i, level, area, out)?),
            (Image::Here(i), Place::Processor(p)) => {
                match i.pixels {
                    Pixels::Color(h) => { let from = p.images.level(h, level).ok_or(Error::Unknown)?; for (there, here) in Processor::rows(level_size(i.size, level).0, area, i.holds.copied_bytes()) { out[here].copy_from_slice(&from[there]); } }
                    Pixels::Depth(n) => {
                        let from = p.depths.get(&n).ok_or(Error::Unknown)?.values();
                        for (there, here) in Processor::rows(i.size.0, area, 4) { for (to, z) in out[here].chunks_exact_mut(4).zip(&from[there.start / 4..there.end / 4]) { to.copy_from_slice(&z.to_le_bytes()); } }
                    }
                }
                Ok(())
            }
            _ => Err(Error::Unknown),
        }
    }

    /// Colours from a part of one image, in one of its sizes, to a place in one of another image that holds the same.
    pub fn copy(&mut self, from: (u32, u32), area: Area, to: (u32, u32), at: (u32, u32)) -> Result<(), Error> {
        let (l, t, r, b) = area.bounds();
        let there = Area::new(at.0 as usize, at.1 as usize, r - l, b - t).map_err(|_| Error::Range)?;
        let part = |w: &Self, (id, level), area| { let n = (r - l).checked_mul(b - t).and_then(|n| n.checked_mul(w.pixel(id).ok()?)).ok_or(if w.an_image(id).is_ok() { Error::Range } else { Error::Unknown })?; w.part_of(id, level, area, n) };
        let (f, i) = (part(self, from, area)?, part(self, to, there)?);
        if f.holds() != i.holds() { return Err(Error::Target); }
        if from.0 == to.0 { return Err(Error::Aliased); }
        match (f, i, &mut self.place) {
            (Image::There(f), Image::There(i), Place::Device(d)) => Ok(d.copy(&f, from.1, area, &i, to.1, at)?),
            (Image::Here(f), Image::Here(i), Place::Processor(p)) => {
                let (Pixels::Color(source), Pixels::Color(target)) = (f.pixels, i.pixels) else { return Err(Error::Target) };
                let pixel = f.holds.copied_bytes();
                let (w, tw) = (level_size(f.size, from.1).0, level_size(i.size, to.1).0);
                let (from, to) = p.images.two_levels((source, from.1), (target, to.1)).ok_or(Error::Unknown)?;
                for ((a, _), (b, _)) in Processor::rows(w, area, pixel).zip(Processor::rows(tw, there, pixel)) { to[b].copy_from_slice(&from[a]); }
                Ok(())
            }
            _ => Err(Error::Unknown),
        }
    }

    /// A pipeline that draws, from the entry points of two SPIR-V modules.
    pub fn render(&mut self, vertex: (&[u8], &str), fragment: (&[u8], &str), how: Drawing) -> Result<u32, Error> {
        self.room()?;
        let module = |b| Module::parse(b).map_err(|e| Error::Shader(e.into()));
        let (vm, fm) = (module(vertex.0)?, module(fragment.0)?);
        let p = match &mut self.place {
            Place::Device(d) => Pipeline::There(d.render((&vm, vertex.1), (&fm, fragment.1), how)?),
            Place::Processor(_) => {
                let shader = |m, stage, entry| Shader::new(m, stage, entry).map(Arc::new).map_err(Error::Shader);
                let (vs, fs) = (shader(&vm, Stage::Vertex, vertex.1)?, shader(&fm, Stage::Fragment, fragment.1)?);
                let layout = Arc::new(Layout::of(&[&vs, &fs]).map_err(Error::Pipeline)?);
                Pipeline::Draws(Arc::new(RenderPipeline::new(layout, vs, fs, how).map_err(Error::Pipeline)?))
            }
        };
        self.keep(Thing::Pipeline(p))
    }

    pub(super) fn group_there(&mut self, p: &device::Pipeline, with: &[(u32, u32, With)]) -> Result<Thing, Error> {
        enum Own { Buffer(device::Buffer), Image(device::Image), Nothing }
        let mut own = Vec::new();
        for w in with {
            own.push(match w.2 {
                With::Buffer(id) => match self.a_buffer(id)? { Buffer::There(b) => Own::Buffer(b.clone()), Buffer::Here(_) => return Err(Error::Unknown) },
                With::Texture(id, _) | With::TextureAndSampler(id, ..) | With::Image(id) => match self.an_image(id)? { Image::There(i) => Own::Image(i.clone()), Image::Here(_) => return Err(Error::Unknown) },
                With::Sampler(_) => Own::Nothing,
            });
        }
        let them: Vec<_> = with.iter().zip(&own).filter_map(|(&(set, binding, w), o)| Some((set, binding, match (w, o) {
            (With::Buffer(_), Own::Buffer(b)) => Given::Buffer(b), (With::Texture(_, s), Own::Image(i)) => Given::Texture(i, s), (With::TextureAndSampler(_, s, x), Own::Image(i)) => Given::TextureAndSampler(i, s, x),
            (With::Image(_), Own::Image(i)) => Given::Image(i), (With::Sampler(x), _) => Given::Sampler(x), _ => return None,
        }))).collect();
        let Place::Device(d) = &mut self.place else { return Err(Error::Unknown) };
        Ok(Thing::There(d.group(p, &them)?))
    }
    pub(super) fn group_here(&mut self, p: Pipeline, with: &[(u32, u32, With)]) -> Result<Thing, Error> {
        let layout = match &p { Pipeline::Here(p) => p.layout().clone(), Pipeline::Draws(p) => p.layout().clone(), Pipeline::There(_) => return Err(Error::Unknown) };
        let (mut sets, mut held, mut images) = (BTreeMap::<u32, Vec<(u32, Bound)>>::new(), Vec::new(), Needed::new());
        for slot in layout.slots() { sets.entry(slot.set).or_default(); }
        for &(set, binding, w) in with {
            let wrong = Error::Binding { set, binding };
            let slot = layout.slots().iter().find(|s| (s.set, s.binding) == (set, binding));
            // An image as it is needed, and its handle.
            let mut seen = |id, state| -> Result<ImageHandle, Error> {
                let Image::Here(i) = self.an_image(id)? else { return Err(Error::Unknown) };
                let (Pixels::Color(h), true) = (i.pixels, state != ImageState::Storage || i.levels == 1 && slot.is_some_and(|s| i.holds.fits(s.kind))) else { return Err(wrong) };
                need(&mut images, i, state)?;
                Ok(h)
            };
            let bound = match w {
                With::Buffer(id) => {
                    let Buffer::Here(b) = self.a_buffer(id)? else { return Err(Error::Unknown) };
                    if slot.is_none_or(|s| b.what != if s.kind == Kind::Uniform { Use::Uniform } else { Use::Storage }) { return Err(wrong); }
                    held.push(b.clone());
                    Bound::Buffer { buffer: b.handle, offset: 0, bytes: None }
                }
                With::Texture(id, space) => Bound::Texture(seen(id, ImageState::ShaderRead)?, space),
                With::TextureAndSampler(id, space, x) => Bound::TextureAndSampler(seen(id, ImageState::ShaderRead)?, space, x),
                With::Image(id) => Bound::Image(seen(id, ImageState::Storage)?),
                With::Sampler(x) => Bound::Sampler(x),
            };
            if slot.is_none() { return Err(wrong); }
            sets.entry(set).or_default().push((binding, bound));
        }
        let Place::Processor(at) = &mut self.place else { return Err(Error::Unknown) };
        let mut groups = Vec::new();
        for (set, bound) in sets {
            groups.push(Arc::new(pipeline::Group::new(&layout, set, &bound, &at.buffers).map_err(|e| match e { pipeline::Error::Group { set, binding } => Error::Binding { set, binding }, _ => Error::Limit })?));
        }
        Ok(Thing::Here { pipeline: p, groups, images, _buffers: held })
    }

    /// Draws a pass. When this returns it is done, all of it or nothing.
    ///
    /// Counts that are in buffers are those from before the pass, whatever its shaders write there. They are read first and then treated as any others:
    /// a device is only given what is within the buffers of the draw.
    pub fn pass(&mut self, pass: &Pass) -> Result<(), Error> {
        if pass.draws.iter().all(|d| d.counts.is_none()) { return self.pass_of(pass); }
        let mut draws: Vec<Draw> = Vec::new();
        for d in &pass.draws {
            let Some((b, at, many)) = d.counts else { draws.push(d.clone()); continue };
            // (What is refused below anyway is not written down so many times before.)
            let much = draws.len() + many as usize > pipeline::MAX_DRAWS || d.push.len() > shader::MAX_PUSH as usize || d.vertices.len() > shader::MAX_LOCATIONS as usize;
            if much { return Err(Error::Range); }
            let words = if d.indices.is_some() { 5 } else { 4 };
            let mut all = alloc::vec![0; many as usize * words];
            self.counts(b, at, &mut all)?;
            let one = Draw { counts: None, ..d.clone() };
            // Of no draws one of nothing is left, which is checked like others.
            if many == 0 { draws.push(Draw { range: 0..0, copies: 0..0, ..one.clone() }); }
            for w in all.chunks_exact(words) { let mut d = one.clone(); d.counted(w)?; draws.push(d); }
        }
        self.pass_of(&Pass { draws, ..pass.clone() })
    }
    fn pass_of(&mut self, pass: &Pass) -> Result<(), Error> {
        let (target, depth) = (self.an_image(pass.target)?.clone(), pass.depth_image.map(|d| self.an_image(d).cloned()).transpose()?);
        // What a pass with more than one sample has of its own is memory of images as well, while it lasts.
        let samples = pass.draws.first().map_or(Samples::One, |d| match self.things.get(&d.pipeline) { Some(Thing::Pipeline(Pipeline::There(p))) => p.drawing().map_or(Samples::One, |d| d.samples), Some(Thing::Pipeline(Pipeline::Draws(p))) => p.drawing().samples, _ => Samples::One });
        if samples != Samples::One {
            let colors = pass.others.iter().map(|o| Ok(self.an_image(o.image)?.holds().pixel())).sum::<Result<u64, Error>>()?;
            let ((w, h), pixel) = (target.size(), target.holds().pixel() + colors + if pass.stencil != Load::Keep { 8 } else if pass.depth != Load::Keep { 4 } else { 0 });
            if u64::from(w) * u64::from(h) * pixel * samples.count() as u64 > self.limits.images.saturating_sub(self.used_images()) { return Err(Error::Limit); }
        }
        match (target, depth) {
            (Image::There(t), None) => self.pass_there(pass, &t, None),
            (Image::There(t), Some(Image::There(d))) => self.pass_there(pass, &t, Some(&d)),
            (Image::Here(t), None) => self.pass_here(pass, &t, None),
            (Image::Here(t), Some(Image::Here(d))) => self.pass_here(pass, &t, Some(&d)),
            _ => Err(Error::Unknown),
        }
    }
    fn pass_there(&mut self, pass: &Pass, target: &device::Image, depth: Option<&device::Image>) -> Result<(), Error> {
        let Place::Device(device) = &mut self.place else { return Err(Error::Unknown) };
        let things = &self.things;
        let buffer = |id: u32| match things.get(&id) { Some(Thing::Buffer(Buffer::There(b))) => Ok(b), _ => Err(Error::Unknown) };
        let mut others = Vec::new();
        for o in &pass.others { others.push(Other { image: match things.get(&o.image) { Some(Thing::Image(Image::There(i))) => i, _ => return Err(Error::Unknown) }, color: o.color, space: o.space }); }
        let mut draws = Vec::new();
        for d in &pass.draws {
            let Some(Thing::Pipeline(Pipeline::There(pipeline))) = things.get(&d.pipeline) else { return Err(Error::Unknown) };
            let group = match d.group { None => None, Some(g) => match things.get(&g) { Some(Thing::There(g)) => Some(g), _ => return Err(Error::Unknown) } };
            let mut vertices = Vec::new();
            for v in &d.vertices { vertices.push((buffer(v.0)?, u64::from(v.1))); }
            let indices = match d.indices { None => None, Some((b, at, f)) => Some((buffer(b)?, u64::from(at), f)) };
            draws.push(device::Draw { pipeline, group, push: &d.push, vertices, indices, range: d.range.clone(), copies: d.copies.clone(), base_vertex: d.base_vertex, viewport: d.viewport, scissor: d.scissor, mark: d.mark });
        }
        Ok(device.pass(&device::Pass { area: pass.area, color: pass.color, space: pass.space, others, depth: pass.depth, stencil: pass.stencil, draws }, target, depth)?)
    }
    fn pass_here(&mut self, pass: &Pass, target: &Arc<Seen>, depth: Option<&Arc<Seen>>) -> Result<(), Error> {
        let Place::Processor(p) = &mut self.place else { return Err(Error::Unknown) };
        let things = &self.things;
        let buffer = |id: u32, what| match things.get(&id) { Some(Thing::Buffer(Buffer::Here(b))) if b.what == what => Ok(b.handle), Some(Thing::Buffer(_)) => Err(Error::Range), _ => Err(Error::Unknown) };
        let (Pixels::Color(to), 1, mut needs) = (target.pixels, target.levels, Needed::new()) else { return Err(Error::Target) };
        need(&mut needs, target, ImageState::ColorAttachment)?;
        let mut others = Vec::new();
        for o in &pass.others {
            let Some(Thing::Image(Image::Here(i))) = things.get(&o.image) else { return Err(Error::Unknown) };
            let (Pixels::Color(image), 1) = (i.pixels, i.levels) else { return Err(Error::Target) };
            need(&mut needs, i, ImageState::ColorAttachment)?;
            others.push(Other { image, color: o.color, space: o.space });
        }
        let deep = match depth.map(|d| d.pixels) { None => None, Some(Pixels::Depth(n)) => Some(n), Some(Pixels::Color(_)) => return Err(Error::Target) };
        let mut draws = Vec::new();
        for d in &pass.draws {
            let Some(Thing::Pipeline(pipeline)) = things.get(&d.pipeline) else { return Err(Error::Unknown) };
            let Pipeline::Draws(pipeline) = pipeline else { return Err(Error::Unsupported) };
            let groups = match d.group {
                None => match pipeline.layout().slots().first() { Some(s) => return Err(Error::Binding { set: s.set, binding: s.binding }), None => Vec::new() },
                Some(g) => {
                    let Some(Thing::Here { groups, images, .. }) = things.get(&g) else { return Err(Error::Unknown) };
                    for (i, state) in images { need(&mut needs, i, *state)?; }
                    groups.clone()
                }
            };
            let mut vertex_buffers = Vec::new();
            for v in &d.vertices { vertex_buffers.push((buffer(v.0, Use::Vertex)?, v.1 as usize)); }
            let indices = match d.indices { None => None, Some((b, at, f)) => Some((buffer(b, Use::Index)?, at as usize, f)) };
            draws.push(pipeline::Draw { pipeline: pipeline.clone(), groups, push: d.push.clone(), vertex_buffers, indices, range: d.range.clone(), copies: d.copies.clone(), base_vertex: d.base_vertex, viewport: d.viewport, scissor: d.scissor, mark: d.mark });
        }
        p.arrange(&needs)?;
        p.queue.limit_steps(self.steps);
        let pass = pipeline::Pass { area: pass.area, color: pass.color, space: pass.space, others, depth: pass.depth, stencil: pass.stencil, draws };
        let deep = match deep { None => None, Some(n) => Some(p.depths.get_mut(&n).ok_or(Error::Unknown)?) };
        p.queue.submit_shaded_pass(&pass, &mut p.images, &mut p.buffers, to, deep).map(|_| ()).map_err(run_error)
    }
}
/// What the processor's queue says no to, in the words of a worker.
pub(super) fn run_error(e: RunError) -> Error {
    match e {
        RunError::Shader { fault: Fault::Fuel | Fault::Unreachable | Fault::Barrier, .. } => Error::Endless,
        RunError::Aliased { .. } => Error::Aliased,
        RunError::Target { .. } => Error::Target,
        RunError::Range { .. } | RunError::Submit { .. } => Error::Range,
        RunError::NoGroup { .. } => Error::Unknown,
        _ => Error::Limit,
    }
}
