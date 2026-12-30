//! Shaders' work for one program, computing and drawing: on a Vulkan device behind messages, or on the processor where there is none.
//!
//! The program names what it made by numbers, never by handles or addresses, and has no say in where the work runs. What it
//! may ask is the same on both, and so is what it gets: a shader that is refused here is refused there, buffers and images begin
//! with zeros, and nothing outside them can be reached. `gpud` holds one of these for each program (docs/AGX.md).
use super::{abilities::Abilities, buffers::{BufferDesc, BufferHandle, BufferPool, Usage}, pipeline::{self, Bound, ComputePipeline, Dispatch, Kind, Layout, RunError}, resources::ImagePool, shader::{self, Fault, Shader},
    spirv::{Module, Stage}, venus::{call::Memory, device::{self, Device, Host, Use}}, Capabilities, SoftwareQueue};
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
mod draw;
pub mod serve;
pub mod wire;
pub use draw::{Draw, Pass, With};

/// How much a program may have: bytes of buffers, bytes of images, and things in all.
#[derive(Clone, Copy, Debug)]
pub struct Limits { pub bytes: u64, pub images: u64, pub objects: usize,
    /// Steps the processor may take over one piece of work. (A device is given time instead, by its [`Host`].)
    pub steps: u64 }
impl Default for Limits { fn default() -> Self { Self { bytes: 48 << 20, images: 96 << 20, objects: 256, steps: pipeline::STEPS } } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is nothing of this number, or something else.
    Unknown,
    /// Outside the buffer or image, or not in whole words.
    Range,
    /// More than the program may have, or than the device can do.
    Limit,
    Shader(shader::Error),
    /// The shaders and the rest of a pipeline that draws do not go together.
    Pipeline(pipeline::Error),
    /// What only some devices can do, or none.
    Unsupported,
    /// What is to be here is missing, of another kind or too small, or the place is not the pipeline's.
    Binding { set: u32, binding: u32 },
    /// The pipeline draws on images of another format, or wants a depth image of the target's size.
    Target,
    /// The same image or buffer is used in two ways at once.
    Aliased,
    /// The work did not come to its end, and changed nothing.
    Endless,
    /// The device is gone, and with it what was on it.
    Lost,
}
impl From<device::Error> for Error {
    fn from(e: device::Error) -> Self {
        use device::Error as E;
        match e {
            // What the device says no to without being lost is memory, or a number beyond its own limits.
            E::Vulkan(_) | E::TooLong | E::Limit | E::NoDevice => Error::Limit,
            E::Lost => Error::Lost,
            E::Shader(e) => Error::Shader(e),
            E::Pipeline(e) => Error::Pipeline(e),
            E::Unsupported => Error::Unsupported,
            E::Target => Error::Target,
            E::Aliased => Error::Aliased,
            E::Binding { set, binding } => Error::Binding { set, binding },
            E::Foreign => Error::Unknown,
            E::Range => Error::Range,
        }
    }
}

struct Held { handle: BufferHandle, bytes: u64, what: Use }
struct Processor { queue: SoftwareQueue, images: ImagePool, buffers: BufferPool, held: Vec<Arc<Held>>, seen: Vec<Arc<draw::Seen>>, depths: BTreeMap<u32, pipeline::DepthImage>, last_depth: u32 }
#[allow(clippy::large_enum_variant)]
enum Place<H: Host> { Device(Device<H>), Processor(Processor) }

/// The way to a device where there is none: for a [`Worker`] that is always on the processor.
pub enum Nowhere {}
impl Host for Nowhere {
    fn send(&mut self, _: &[u8], _: device::Until, _: &mut [u8]) -> Result<(), device::Lost> { match *self {} }
    fn answers(&self) -> (u32, u64) { match *self {} }
    fn share(&mut self, _: Memory, _: u64) -> Result<Option<u32>, device::Lost> { match *self {} }
    fn unshare(&mut self, _: u32) { match *self {} }
    fn write(&mut self, _: u32, _: u64, _: &[u8]) -> Result<(), device::Lost> { match *self {} }
    fn read(&mut self, _: u32, _: u64, _: &mut [u8]) -> Result<(), device::Lost> { match *self {} }
}

/// Something a program made.
enum Thing {
    Buffer(Buffer), Image(draw::Image), Pipeline(Pipeline),
    There(device::Group),
    /// (The buffers are held as long as the group is.)
    Here { pipeline: Pipeline, groups: Vec<Arc<pipeline::Group>>, images: draw::Needed, _buffers: Vec<Arc<Held>> },
}
#[derive(Clone)]
enum Buffer { There(device::Buffer), Here(Arc<Held>) }
#[derive(Clone)]
enum Pipeline { There(device::Pipeline), Here(Arc<ComputePipeline>), Draws(Arc<pipeline::RenderPipeline>) }

pub struct Worker<H: Host> { place: Place<H>, things: BTreeMap<u32, Thing>, last: u32, limits: Limits, steps: u64 }

impl<H: Host> Worker<H> {
    pub fn on_device(d: Device<H>, limits: Limits) -> Self { Self::new(Place::Device(d), limits) }
    pub fn on_processor(limits: Limits) -> Self {
        let bytes = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        let images = bytes(limits.images);
        Self::new(Place::Processor(Processor { queue: SoftwareQueue::default(), images: ImagePool::new(Capabilities { compute: true, ..Capabilities::software(images) }, images), buffers: BufferPool::new(bytes(limits.bytes)),
            held: Vec::new(), seen: Vec::new(), depths: BTreeMap::new(), last_depth: 0 }), limits)
    }
    fn new(place: Place<H>, limits: Limits) -> Self { Self { place, things: BTreeMap::new(), last: 0, limits, steps: limits.steps } }
    /// The device it runs on, if it is one.
    pub fn device(&mut self) -> Option<&mut Device<H>> { match &mut self.place { Place::Device(d) => Some(d), Place::Processor(_) => None } }
    pub fn into_device(self) -> Option<Device<H>> { match self.place { Place::Device(d) => Some(d), Place::Processor(_) => None } }
    pub fn limits(&self) -> Limits { self.limits }
    /// What can be asked of it.
    pub fn abilities(&self) -> Abilities {
        let all = Abilities::all(self.limits.bytes);
        match &self.place { Place::Device(d) => all.both(d.abilities()), Place::Processor(_) => all }
    }
    /// The last number given; the next thing gets the next.
    pub fn last(&self) -> u32 { self.last }
    /// Bytes of buffers there are, and of images.
    pub fn used(&self) -> u64 { match &self.place { Place::Device(d) => d.asked(), Place::Processor(p) => p.buffers.used_bytes() as u64 } }
    pub fn used_images(&self) -> u64 { match &self.place { Place::Device(d) => d.asked_images(), Place::Processor(p) => p.image_bytes() } }

    fn room(&mut self) -> Result<(), Error> { if self.things.len() >= self.limits.objects { Err(Error::Limit) } else { Ok(()) } }
    fn keep(&mut self, t: Thing) -> Result<u32, Error> {
        let nr = self.number()?;
        self.things.insert(nr, t);
        Ok(nr)
    }
    /// A number for something: none is given twice.
    pub(crate) fn number(&mut self) -> Result<u32, Error> {
        self.last = self.last.checked_add(1).ok_or(Error::Limit)?;
        Ok(self.last)
    }
    fn a_buffer(&self, id: u32) -> Result<&Buffer, Error> { match self.things.get(&id) { Some(Thing::Buffer(b)) => Ok(b), _ => Err(Error::Unknown) } }

    /// A buffer of zeros.
    pub fn buffer(&mut self, bytes: u64, what: Use) -> Result<u32, Error> {
        self.room()?;
        if bytes == 0 || !bytes.is_multiple_of(4) || bytes > self.limits.bytes { return Err(Error::Limit); }
        if what == Use::Copy { return Err(Error::Unsupported); }
        let b = match &mut self.place {
            Place::Device(d) => {
                d.sweep();
                if bytes > self.limits.bytes.saturating_sub(d.asked()) { return Err(if d.is_lost() { Error::Lost } else { Error::Limit }); }
                Buffer::There(d.buffer(bytes, what)?)
            }
            Place::Processor(p) => {
                p.sweep();
                let usage = match what { Use::Uniform => Usage::UNIFORM, Use::Storage => Usage::STORAGE, Use::Vertex => Usage::VERTEX, Use::Index => Usage::INDEX, Use::Copy => Usage::TRANSFER_SRC }.with(Usage::TRANSFER_SRC).with(Usage::TRANSFER_DST);
                let handle = p.buffers.create(BufferDesc { bytes: usize::try_from(bytes).map_err(|_| Error::Limit)?, usage }).map_err(|_| Error::Limit)?;
                let held = Arc::new(Held { handle, bytes, what });
                p.held.push(held.clone());
                Buffer::Here(held)
            }
        };
        self.keep(Thing::Buffer(b))
    }
    pub fn write(&mut self, id: u32, at: u64, data: &[u8]) -> Result<(), Error> {
        let b = self.a_buffer(id)?.clone();
        within(&b, at, data.len())?;
        match (&mut self.place, &b) {
            (Place::Device(d), Buffer::There(b)) => Ok(d.write(b, at, data)?),
            (Place::Processor(p), Buffer::Here(b)) => p.buffers.write(b.handle, at as usize, data).map_err(|_| Error::Range),
            _ => Err(Error::Unknown),
        }
    }
    pub fn read(&mut self, id: u32, at: u64, out: &mut [u8]) -> Result<(), Error> {
        let b = self.a_buffer(id)?.clone();
        within(&b, at, out.len())?;
        match (&mut self.place, &b) {
            (Place::Device(d), Buffer::There(b)) => Ok(d.read(b, at, out)?),
            (Place::Processor(p), Buffer::Here(b)) => p.buffers.read(b.handle, at as usize, out).map_err(|_| Error::Range),
            _ => Err(Error::Unknown),
        }
    }

    /// A pipeline that computes, from the entry point of a SPIR-V module.
    pub fn pipeline(&mut self, module: &[u8], entry: &str) -> Result<u32, Error> {
        self.room()?;
        let module = Module::parse(module).map_err(|e| Error::Shader(e.into()))?;
        let p = match &mut self.place {
            Place::Device(d) => Pipeline::There(d.compute(&module, entry)?),
            Place::Processor(_) => {
                let shader = Arc::new(Shader::new(&module, Stage::Compute, entry).map_err(Error::Shader)?);
                let layout = Arc::new(Layout::of(&[&shader]).map_err(|_| Error::Limit)?);
                Pipeline::Here(Arc::new(ComputePipeline::new(layout, shader).map_err(|_| Error::Limit)?))
            }
        };
        self.keep(Thing::Pipeline(p))
    }

    /// What a pipeline is to work with, one thing for each of its bindings: (set, binding, thing).
    pub fn group(&mut self, pipeline: u32, with: &[(u32, u32, With)]) -> Result<u32, Error> {
        self.room()?;
        let Some(Thing::Pipeline(p)) = self.things.get(&pipeline) else { return Err(Error::Unknown) };
        let g = match p.clone() { Pipeline::There(p) => self.group_there(&p, with)?, p => self.group_here(p, with)? };
        self.keep(g)
    }

    /// Runs the pipeline of a group for so many workgroups. When this returns the work is done, all of it or nothing.
    pub fn run(&mut self, group: u32, push: &[u8], count: [u32; 3]) -> Result<(), Error> {
        let Some(g) = self.things.get(&group) else { return Err(Error::Unknown) };
        match (&mut self.place, g) {
            (Place::Device(d), Thing::There(g)) => Ok(d.dispatch(g, push, count)?),
            (Place::Processor(p), Thing::Here { pipeline: Pipeline::Here(pipeline), groups, images, .. }) => {
                p.arrange(images)?;
                p.queue.limit_steps(self.steps);
                let d = Dispatch { pipeline: pipeline.clone(), groups: groups.clone(), push: push.to_vec(), count };
                p.queue.submit_dispatch(&d, &mut p.images, &mut p.buffers).map(|_| ()).map_err(|e| match draw::run_error(e) { Error::Range => Error::Limit, e => e })
            }
            (_, Thing::Here { .. }) => Err(Error::Unsupported),
            _ => Err(Error::Unknown),
        }
    }

    /// The same for as many workgroups as three words say, from byte `at` of a storage buffer on.
    pub fn run_counted(&mut self, group: u32, push: &[u8], (buffer, at): (u32, u32)) -> Result<(), Error> {
        let mut count = [0; 3];
        self.counts(buffer, at, &mut count)?;
        self.run(group, push, count)
    }
    /// Words of a storage buffer, as the work before left them.
    fn counts(&mut self, b: u32, at: u32, out: &mut [u32]) -> Result<(), Error> {
        let what = match self.a_buffer(b)? { Buffer::There(b) => b.what(), Buffer::Here(b) => b.what };
        if what != Use::Storage || !at.is_multiple_of(4) { return Err(Error::Range); }
        let mut bytes = alloc::vec![0; out.len() * 4];
        self.read(b, at.into(), &mut bytes)?;
        for (w, b) in out.iter_mut().zip(bytes.as_chunks::<4>().0) { *w = u32::from_le_bytes(*b); }
        Ok(())
    }

    /// Lets go of something. What still needs it keeps it until that is gone, too.
    pub fn drop(&mut self, id: u32) -> Result<(), Error> {
        self.things.remove(&id).ok_or(Error::Unknown)?;
        match &mut self.place { Place::Device(d) => { d.sweep(); if d.is_lost() { return Err(Error::Lost); } } Place::Processor(p) => p.sweep() }
        Ok(())
    }
}

fn within(b: &Buffer, at: u64, n: usize) -> Result<(), Error> {
    let bytes = match b { Buffer::There(b) => b.bytes(), Buffer::Here(b) => b.bytes };
    let fits = at.is_multiple_of(4) && n.is_multiple_of(4) && at.checked_add(n as u64).is_some_and(|end| end <= bytes);
    if fits { Ok(()) } else { Err(Error::Range) }
}
impl Processor {
    fn sweep(&mut self) {
        while let Some(i) = self.held.iter().position(|h| Arc::strong_count(h) == 1) { let h = self.held.swap_remove(i); let _ = self.buffers.destroy(h.handle); }
        self.sweep_images();
    }
}
