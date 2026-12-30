//! A Vulkan device on the other side: its memory, pipelines from checked shaders, and work done and waited for.
//!
//! What a caller holds ([`Buffer`], [`Image`], [`Pipeline`], [`Group`]) names things the device keeps until nobody holds them any more.
//! One piece of work runs at a time, and a call returns when it is done, so nothing is ever freed under the GPU's hands.
//! A device that stops answering, or answers nonsense, is lost: from then on every call says so, and nothing is sent.
use super::{call::{self, Arranged, Descriptor, Memories, Properties, Source, Write}, wire::{Garbled, Reply, Stream, TooLong}};
use crate::agx::{abilities::Abilities, pipeline::{Kind, Layout, Sampler, Samples}, render::ColorSpace, shader::{Port, Resource, Shader}, spirv::{Module, Stage}};
use alloc::{string::String, sync::Arc, vec::Vec};

mod draw;
pub use draw::{Draw, Holds, Image, Pass};

/// The way to the other side.
pub trait Host {
    /// Sends the calls and returns when they have been made, which the mark in the place for answers says ([`marked`]);
    /// with `Until::Done` when also the work of that timeline is done, which a fence says. The place for answers is all
    /// zeros before, and its start is copied to `answer` afterwards.
    fn send(&mut self, stream: &[u8], until: Until, answer: &mut [u8]) -> Result<(), Lost>;
    /// The resource answers go to, and its size: at least [`LEAST_ROOM`].
    fn answers(&self) -> (u32, u64);
    /// Maps device memory of so many bytes (whole pages) here. It is named by the number returned; None: there is no room for it.
    fn share(&mut self, memory: call::Memory, bytes: u64) -> Result<Option<u32>, Lost>;
    fn unshare(&mut self, window: u32);
    fn write(&mut self, window: u32, at: u64, data: &[u8]) -> Result<(), Lost>;
    fn read(&mut self, window: u32, at: u64, out: &mut [u8]) -> Result<(), Lost>;
}
/// The last bytes of the place for answers get the answer to one more call, after all others.
pub const MARK: u64 = 32;
pub const LEAST_ROOM: u64 = 4096;
/// Whether the mark is there: all calls have been made, and their answers are complete.
pub fn marked(mark: &[u8]) -> bool { call::instance_version_answer(&mut Reply::new(mark)).is_ok_and(|v| v.1 != 0) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until { Called, Done(u32) }
/// The other side does not answer, or said no to the message itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The device is gone. A new one has to be opened.
    Lost,
    /// Vulkan said no: a `VkResult`.
    Vulkan(i32),
    /// There is no device with Vulkan 1.1, a queue for compute and memory both sides see.
    NoDevice,
    /// The calls or the shader are too long for one message.
    TooLong,
    /// The shader is not one AGX takes.
    Shader(crate::agx::shader::Error),
    /// The shaders and the rest of a pipeline that draws do not go together.
    Pipeline(crate::agx::pipeline::Error),
    /// The device cannot do it: draw at all, or what these shaders want.
    Unsupported,
    /// More than the device's limits, or than this device may have.
    Limit,
    /// What is to be at this binding is missing, too small, or of the wrong kind.
    Binding { set: u32, binding: u32 },
    /// The pipeline draws on images of another format, or wants a depth image of the target's size.
    Target,
    /// The same image is used in two ways at once.
    Aliased,
    /// Something of another device.
    Foreign,
    /// Outside the buffer or image.
    Range,
}
impl From<Lost> for Error { fn from(_: Lost) -> Self { Error::Lost } }
impl From<Garbled> for Error { fn from(_: Garbled) -> Self { Error::Lost } }
impl From<TooLong> for Error { fn from(_: TooLong) -> Self { Error::TooLong } }

/// How much one device's holder may have.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Memory both sides see: buffers.
    pub bytes: u64,
    /// Memory of the device's own: images.
    pub images: u64,
    pub objects: usize, pub stream: usize,
}
impl Default for Limits { fn default() -> Self { Self { bytes: 64 << 20, images: 128 << 20, objects: 256, stream: 1 << 20 } } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use { Uniform, Storage, Vertex, Index,
    /// On the way to an image or from one.
    Copy }

struct Kept { of: Arc<()>, buffer: call::Buffer, memory: call::Memory, window: u32, bytes: u64, whole: u64, what: Use }
/// Memory the device and this side both see.
#[derive(Clone)]
pub struct Buffer(Arc<Kept>);
impl Buffer { pub fn bytes(&self) -> u64 { self.0.bytes } pub fn what(&self) -> Use { self.0.what } }

struct Built { of: Arc<()>, modules: Vec<call::Module>, sets: Vec<call::SetLayout>, layout: call::PipelineLayout, pipeline: call::Pipeline, wants: Layout, draws: Option<draw::Draws> }
/// A pipeline: one that computes, or one that draws.
#[derive(Clone)]
pub struct Pipeline(Arc<Built>);
impl Pipeline { pub fn layout(&self) -> &Layout { &self.0.wants } }

/// `stored`: the names of the buffers and images shaders may write to, and whether these do.
struct Bound { of: Arc<()>, pool: call::DescriptorPool, sets: Vec<call::Set>, with: Arc<Built>, images: draw::Needed, stored: Vec<(u64, bool)>, _buffers: Vec<Arc<Kept>> }
/// The resources for a pipeline.
#[derive(Clone)]
pub struct Group(Arc<Bound>);
/// One of them. (See [`crate::agx::pipeline::Bound`].)
#[derive(Clone, Copy)]
pub enum Given<'a> { Buffer(&'a Buffer), Texture(&'a Image, ColorSpace), Sampler(Sampler), TextureAndSampler(&'a Image, ColorSpace, Sampler),
    /// (See [`crate::agx::compute::With::Image`].)
    Image(&'a Image) }

pub struct Device<H: Host> {
    host: H,
    stream: Stream,
    next: u64,
    lost: bool,
    of: Arc<()>,
    limits: Limits,
    used: u64,
    used_images: u64,
    pub adapter: Adapter,
    device: call::Device,
    queue: call::Queue,
    instance: call::Instance,
    pool: call::CommandPool,
    commands: call::Commands,
    buffers: Vec<Arc<Kept>>,
    images: Vec<Arc<draw::Picture>>,
    ready: draw::Ready,
    pipelines: Vec<Arc<Built>>,
    groups: Vec<Arc<Bound>>,
}
/// The device chosen, and its queue.
#[derive(Clone, Debug)]
pub struct Adapter { pub properties: Properties, pub memories: Memories, pub family: u32,
    /// Whether it draws, too: its queue does, and it has depth images.
    pub draws: bool,
    /// Whether its depth images can have marks.
    pub marks: bool,
    /// What it can do that not every device can, of what AGX uses: a bit for each feature (call.rs has their numbers).
    pub features: u64,
    /// How its memory is shared.
    way: u32,
    /// The same for images, by [`draw::HOLDS`], and for those with four samples, and in how many sizes; none where they need not be shared.
    image_ways: [[Option<(u32, u32)>; draw::HOLDS.len()]; 2],
    /// The newest version of Vulkan both sides speak.
    pub version: u32 }

impl Adapter {
    /// What it can do, whether AGX lets it through or not.
    pub fn abilities(&self) -> Abilities {
        let (p, has) = (&self.properties, |f: u32| self.features >> f & 1 != 0);
        let whole = |bytes: u32| bytes & !3;
        // Of the sizes of a texture, those that every format may have. (Where images need not say that they are shared, that is all.)
        let sizes = draw::HOLDS.iter().zip(&self.image_ways[0]).filter(|(h, _)| matches!(h, draw::Holds::Color(_))).filter_map(|(_, w)| w.map(|w| w.1)).min().unwrap_or(u32::MAX);
        Abilities {
            spirv: (1, self.newest_spirv()), marks: self.marks, vertex_writes: has(call::VERTEX_STORAGE), fragment_writes: has(call::FRAGMENT_STORAGE),
            unnamed_reads: has(call::READ_ANY_FORMAT), unnamed_writes: has(call::WRITE_ANY_FORMAT), some_images: has(call::EACH_ITS_OWN), draw_places: has(call::DRAW_PLACES),
            side: [p.image, p.frame[0], p.frame[1], p.viewport[0], p.viewport[1]].into_iter().min().unwrap_or(0), sizes,
            uniform_bytes: whole(p.uniform_range), storage_bytes: whole(p.storage_range), push_bytes: p.push_bytes,
            groups: p.groups, group: p.group_size, group_invocations: p.group_invocations, group_bytes: p.shared_bytes,
            sets: p.sets, uniforms: p.stage_uniform, storages: p.stage_storage, images: p.stage_images, textures: p.stage_textures, samplers: p.stage_samplers,
            attributes: p.attributes, vertex_buffers: p.vertex_buffers, between: p.vertex_gives.min(p.fragment_takes) / 4, fragment_gives: p.fragment_gives,
            ..Abilities::all(u64::MAX)
        }
    }
    /// SPIR-V 1.3 came with Vulkan 1.1, 1.5 with 1.2 and 1.6 with 1.3.
    fn newest_spirv(&self) -> u8 { match self.version >> 12 & 0x3FF { 1 => 3, 2 => 5, _ => 6 } }
}

/// The timeline our only queue's fences are on. (0 is for calls that have been made.)
const TIMELINE: u32 = 1;
const VERSION_1_1: u32 = 1 << 22 | 1 << 12;
const VERSION_1_3: u32 = 1 << 22 | 3 << 12;
const MOST_DEVICES: usize = 8;
const MOST_FAMILIES: usize = 16;
/// The longest answer: that about a device.
const ANSWER: usize = 2048;
const PAGE: u64 = 4096;
/// The features AGX uses where they are.
const FEATURES: u64 = 1 << call::WIDE_INDICES | 1 << call::VERTEX_STORAGE | 1 << call::FRAGMENT_STORAGE | 1 << call::READ_ANY_FORMAT | 1 << call::WRITE_ANY_FORMAT | 1 << call::EACH_ITS_OWN;
const DEVICE_LOST: i32 = -4;

fn went(how: i32) -> Result<(), Error> { if how < 0 { Err(if how == DEVICE_LOST { Error::Lost } else { Error::Vulkan(how) }) } else { Ok(()) } }

/// Sends what `write` writes, and has `read` read the answers.
fn ask<H: Host, T>(host: &mut H, s: &mut Stream, until: Until, write: impl FnOnce(&mut Stream), read: impl FnOnce(&mut Reply) -> Result<T, Garbled>) -> Result<T, Error> {
    s.clear();
    let (resource, bytes) = host.answers();
    call::answers_to(s, resource, 0, bytes - MARK);
    write(s);
    call::answers_to(s, resource, bytes - MARK, MARK);
    call::instance_version(s);
    let mut answer = [0; ANSWER];
    host.send(s.done()?, until, &mut answer)?;
    Ok(read(&mut Reply::new(&answer))?)
}

impl<H: Host> Device<H> {
    /// Opens the best device there is: one with memory of its own, then one that shares ours, a virtual one, and a
    /// processor last.
    pub fn open(mut host: H, limits: Limits) -> Result<Self, Error> {
        let mut s = Stream::new(limits.stream);
        let mut next = 0;
        let mut name = || { next += 1; next };
        let (how, theirs) = ask(&mut host, &mut s, Until::Called, call::instance_version, call::instance_version_answer)?;
        went(how)?;
        let version = theirs.min(VERSION_1_3);
        if version < VERSION_1_1 { return Err(Error::NoDevice); }
        let instance = call::Instance(name());
        went(ask(&mut host, &mut s, Until::Called, |s| call::create_instance(s, instance, version), call::create_instance_answer)?)?;
        let ids: [_; MOST_DEVICES] = core::array::from_fn(|_| call::PhysicalDevice(name()));
        let (how, n) = ask(&mut host, &mut s, Until::Called, |s| call::physical_devices(s, instance, &ids), |r| call::physical_devices_answer(r, MOST_DEVICES))?;
        went(how)?;
        let mut best: Option<(u32, call::PhysicalDevice, Adapter)> = None;
        for &d in &ids[..n] {
            let (properties, families, memories, features, depth, marks) = ask(&mut host, &mut s, Until::Called,
                |s| { call::properties(s, d); call::queue_families(s, d, MOST_FAMILIES); call::memories(s, d); call::features(s, d); call::format(s, d, draw::DEPTH_FORMAT); call::format(s, d, draw::MARKS_FORMAT) },
                |r| Ok((call::properties_answer(r)?, call::queue_families_answer(r, MOST_FAMILIES)?, call::memories_answer(r)?, call::features_answer(r)?, call::format_answer(r)?, call::format_answer(r)?)))?;
            let version = version.min(properties.version);
            // One queue for everything, if there is one.
            let can = |what: u32| families.iter().position(|f| f.0 & what == what && f.1 > 0);
            let all = can(call::QUEUE_COMPUTE | call::QUEUE_GRAPHICS);
            let draws = all.is_some() && depth & call::FORMAT_DEPTH == call::FORMAT_DEPTH;
            let marks = draws && marks & call::FORMAT_DEPTH == call::FORMAT_DEPTH;
            let family = all.or_else(|| can(call::QUEUE_COMPUTE));
            let shared = memories.kinds.iter().any(|k| k.0 & SHARED == SHARED);
            let (Some(family), true) = (family, shared && version >= VERSION_1_1) else { continue };
            let mut way = None;
            for w in call::SHARE_WAYS {
                if way.is_none() && ask(&mut host, &mut s, Until::Called, |s| call::shareable(s, d, call::BUFFER_STORAGE | call::BUFFER_UNIFORM, w), call::shareable_answer)? { way = Some(w); }
            }
            let Some(way) = way else { continue };
            // The other side makes all memory that this side could see shareable. Where that is all there is, images must say so.
            let mut ways = [[None; draw::HOLDS.len()]; 2];
            if memories.kinds.iter().all(|k| k.0 & call::MEMORY_VISIBLE != 0) {
                for (ways, samples) in ways.iter_mut().zip([Samples::One, Samples::Four]) {
                    for (to, holds) in ways.iter_mut().zip(draw::HOLDS) {
                        let k = draw::kind(holds, samples, 1);
                        *to = ask(&mut host, &mut s, Until::Called, |s| call::image_shareable(s, d, k, way), |r| call::image_shareable_answer(r, k.samples))?.map(|levels| (way, levels));
                    }
                }
            }
            let places = ask(&mut host, &mut s, Until::Called, |s| call::draw_places(s, d), call::draw_places_answer)?;
            let features = features & FEATURES | u64::from(places) << call::DRAW_PLACES;
            let rank = match properties.kind { 2 => 4, 1 => 3, 3 => 2, 4 => 1, _ => 0 };
            let a = Adapter { properties, memories, family: family as u32, draws, marks, features, way, image_ways: ways, version };
            // (Less than Vulkan demands: something is wrong with it, or with what it says.)
            if a.abilities().covers(&Abilities::BASE) && best.as_ref().is_none_or(|b| rank > b.0) { best = Some((rank, d, a)); }
        }
        let Some((_, physical, adapter)) = best else { return Err(Error::NoDevice) };
        let (device, queue, pool, commands) = (call::Device(name()), call::Queue(name()), call::CommandPool(name()), call::Commands(name()));
        went(ask(&mut host, &mut s, Until::Called, |s| call::create_device(s, physical, adapter.family, adapter.features, adapter.version >= VERSION_1_3, device), call::create_device_answer)?)?;
        went(ask(&mut host, &mut s, Until::Called, |s| { call::queue(s, device, adapter.family, TIMELINE, queue); call::create_command_pool(s, device, adapter.family, pool) }, call::create_command_pool_answer)?)?;
        went(ask(&mut host, &mut s, Until::Called, |s| call::allocate_commands(s, device, pool, commands), call::allocate_commands_answer)?)?;
        Ok(Self { host, stream: s, next, lost: false, of: Arc::new(()), limits, used: 0, used_images: 0, adapter, device, queue, instance, pool, commands, buffers: Vec::new(), images: Vec::new(), ready: draw::Ready::default(), pipelines: Vec::new(), groups: Vec::new() })
    }

    /// The device did not answer, or not sensibly: every call from then on is refused.
    pub fn is_lost(&self) -> bool { self.lost }
    pub fn abilities(&self) -> Abilities { self.adapter.abilities() }
    /// Bytes of device memory in use.
    pub fn used(&self) -> u64 { self.used + self.used_images }
    /// Bytes of the buffers there are, as they were asked for. (Those for copying nobody asked for.)
    pub fn asked(&self) -> u64 { self.buffers.iter().filter(|b| b.what != Use::Copy).map(|b| b.bytes).sum() }
    pub fn asked_images(&self) -> u64 { self.images.iter().filter(|i| !self.passing(i)).map(|i| i.asked()).sum() }
    pub fn host(&mut self) -> &mut H { &mut self.host }

    fn name(&mut self) -> u64 { self.next += 1; self.next }
    /// Keeps note of a device that is lost.
    fn noted<T>(&mut self, r: Result<T, Error>) -> Result<T, Error> { if matches!(r, Err(Error::Lost)) { self.lost = true; } r }
    fn ask<T>(&mut self, until: Until, write: impl FnOnce(&mut Stream), read: impl FnOnce(&mut Reply) -> Result<T, Garbled>) -> Result<T, Error> {
        if self.lost { return Err(Error::Lost); }
        let r = ask(&mut self.host, &mut self.stream, until, write, read);
        self.noted(r)
    }
    /// The same for a call that only says how it went.
    fn done(&mut self, until: Until, write: impl FnOnce(&mut Stream), read: impl FnOnce(&mut Reply) -> Result<i32, Garbled>) -> Result<(), Error> {
        let how = self.ask(until, write, read)?;
        self.noted(went(how))
    }
    /// Calls nobody waits for the answers of.
    fn tell(&mut self, write: impl FnOnce(&mut Stream)) { let _ = self.ask(Until::Called, write, |_| Ok(())); }

    /// Lets go of what nobody holds any more: groups first, as they hold the rest.
    pub fn sweep(&mut self) {
        let d = self.device;
        while let Some(i) = self.groups.iter().position(|g| Arc::strong_count(g) == 1) {
            let g = self.groups.swap_remove(i);
            self.tell(|s| call::destroy_descriptor_pool(s, d, g.pool));
        }
        while let Some(i) = self.pipelines.iter().position(|p| Arc::strong_count(p) == 1) {
            let p = self.pipelines.swap_remove(i);
            self.tell(|s| { 
                for x in [Some(p.pipeline)].into_iter().chain(p.others()).flatten() { call::destroy_pipeline(s, d, x); }
                self::gone(s, d, &p.modules, &p.sets, Some(p.layout));
            });
        }
        while let Some(i) = self.images.iter().position(|i| Arc::strong_count(i) == 1) { let i = self.images.swap_remove(i); self.forget(&i); }
        while let Some(i) = self.buffers.iter().position(|b| Arc::strong_count(b) == 1) {
            let b = self.buffers.swap_remove(i);
            if !self.lost { self.host.unshare(b.window); }
            self.tell(|s| { call::destroy_buffer(s, d, b.buffer); call::free(s, d, b.memory) });
            self.used -= b.whole;
        }
    }
    fn room(&mut self) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        self.sweep();
        if self.buffers.len() + self.images.len() + self.pipelines.len() + self.groups.len() >= self.limits.objects { return Err(Error::Limit); }
        Ok(())
    }

    /// Memory both sides see: for a shader's uniform or storage block, for vertices or for indices. What is in it at first is the device's business:
    /// it is made zero here, so that nobody reads what others left.
    pub fn buffer(&mut self, bytes: u64, what: Use) -> Result<Buffer, Error> {
        self.room()?;
        let most = match what { Use::Uniform => self.adapter.properties.uniform_range, Use::Storage => self.adapter.properties.storage_range, _ => u32::MAX };
        if bytes == 0 || !bytes.is_multiple_of(4) || bytes > u64::from(most) || bytes > self.limits.bytes - self.used { return Err(Error::Limit); }
        let (d, buffer, memory) = (self.device, call::Buffer(self.name()), call::Memory(self.name()));
        let usage = match what { Use::Uniform => call::BUFFER_UNIFORM, Use::Storage => call::BUFFER_STORAGE, Use::Vertex => call::BUFFER_VERTICES, Use::Index => call::BUFFER_INDICES, Use::Copy => call::BUFFER_COPY };
        let way = self.adapter.way;
        self.done(Until::Called, |s| call::create_buffer(s, d, bytes, usage, way, buffer), call::create_buffer_answer)?;
        let made = self.memory_for(buffer, memory, bytes);
        let (window, whole) = match made { Ok(m) => m, Err(e) => { self.tell(|s| call::destroy_buffer(s, d, buffer)); return Err(e); } };
        self.used += whole;
        let kept = Arc::new(Kept { of: self.of.clone(), buffer, memory, window, bytes, whole, what });
        self.buffers.push(kept.clone());
        self.clear(window, whole)?;
        Ok(Buffer(kept))
    }
    fn memory_for(&mut self, buffer: call::Buffer, memory: call::Memory, bytes: u64) -> Result<(u32, u64), Error> {
        let d = self.device;
        let (needs, _, kinds) = self.ask(Until::Called, |s| call::requirements(s, d, buffer), call::requirements_answer)?;
        let whole = needs.max(bytes).checked_next_multiple_of(PAGE).filter(|w| *w <= self.limits.bytes - self.used).ok_or(Error::Limit)?;
        // Results are read back, so memory a processor reads from its cache is best.
        let kind = self.memory_kind(kinds, &[(SHARED | call::MEMORY_CACHED, 0), (SHARED, 0)])?;
        self.done(Until::Called, |s| call::allocate(s, d, whole, kind, memory), call::allocate_answer)?;
        let bound = self.done(Until::Called, |s| call::bind_buffer(s, d, buffer, memory, 0), call::bind_buffer_answer);
        let shared = match bound { Ok(()) => { let r = self.host.share(memory, whole).map_err(Error::from); self.noted(r).and_then(|w| w.ok_or(Error::Limit)) } Err(e) => Err(e) };
        match shared { Ok(window) => Ok((window, whole)), Err(e) => { self.tell(|s| call::free(s, d, memory)); Err(e) } }
    }
    /// The first kind of memory that is one of `kinds` and like the first of `wants` that there is: (what it is, what it is not).
    fn memory_kind(&self, kinds: u32, wants: &[(u32, u32)]) -> Result<u32, Error> {
        // (Memory with other flags is there for special uses, which take features.)
        let plain = |f: u32| f & !(call::MEMORY_DEVICE | SHARED | call::MEMORY_CACHED) == 0;
        let fits = |(is, not): (u32, u32)| self.adapter.memories.kinds.iter().enumerate().position(|(i, k)| kinds >> i & 1 != 0 && k.0 & is == is && k.0 & not == 0 && plain(k.0));
        wants.iter().find_map(|w| fits(*w)).map(|k| k as u32).ok_or(Error::NoDevice)
    }
    fn clear(&mut self, window: u32, whole: u64) -> Result<(), Error> {
        let mut at = 0;
        while at < whole { let r = self.host.write(window, at, &[0; PAGE as usize]).map_err(Error::from); self.noted(r)?; at += PAGE; }
        Ok(())
    }
    fn within(&self, b: &Buffer, at: u64, n: usize) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        if !Arc::ptr_eq(&b.0.of, &self.of) { return Err(Error::Foreign); }
        if at.checked_add(n as u64).is_none_or(|end| end > b.0.bytes) { return Err(Error::Range); }
        Ok(())
    }
    pub fn write(&mut self, b: &Buffer, at: u64, data: &[u8]) -> Result<(), Error> { self.within(b, at, data.len())?; let r = self.host.write(b.0.window, at, data).map_err(Error::from); self.noted(r) }
    pub fn read(&mut self, b: &Buffer, at: u64, out: &mut [u8]) -> Result<(), Error> { self.within(b, at, out.len())?; let r = self.host.read(b.0.window, at, out).map_err(Error::from); self.noted(r) }

    /// A pipeline that computes, from a module's entry point. Only a shader that AGX itself could run goes to the device:
    /// the checks are the same.
    pub fn compute(&mut self, module: &Module, entry: &str) -> Result<Pipeline, Error> {
        self.room()?;
        let shader = Shader::new(module, Stage::Compute, entry).map_err(Error::Shader)?;
        let (p, g) = (&self.adapter.properties, shader.group());
        if (0..3).any(|i| g[i] > p.group_size[i]) || g.iter().map(|n| u64::from(*n)).product::<u64>() > u64::from(p.group_invocations) { return Err(Error::Limit); }
        let wants = Layout::of(&[&shader]).map_err(|_| Error::Limit)?;
        self.build(&[(module, &shader)], call::STAGE_COMPUTE, wants, None, |d, modules, layout, _| {
            let (device, id, module) = (d.device, call::Pipeline(d.name()), *modules.first().ok_or(Error::Unsupported)?);
            d.done(Until::Called, |s| call::create_compute(s, device, module, entry, layout, id), call::create_compute_answer)?;
            Ok(id)
        })
    }
    /// What the shaders want that only some devices have.
    fn takes(&self, module: &Module, shader: &Shader) -> Result<(), Error> {
        if module.version() > (1, self.adapter.newest_spirv()) { return Err(Error::Unsupported); }
        let has = |f: u32| self.adapter.features >> f & 1 != 0;
        // Capabilities StorageImageReadWithoutFormat, StorageImageWriteWithoutFormat and DrawParameters.
        if module.needs(55) && !has(call::READ_ANY_FORMAT) || module.needs(56) && !has(call::WRITE_ANY_FORMAT) || module.needs(4427) && !has(call::DRAW_PLACES) { return Err(Error::Unsupported); }
        let stores = shader.bindings().iter().any(|b| matches!(b.resource, Resource::Storage { .. } | Resource::Image { .. }));
        let may = match shader.stage() { Stage::Vertex => has(call::VERTEX_STORAGE), Stage::Fragment => has(call::FRAGMENT_STORAGE), _ => true };
        if stores && !may { return Err(Error::Unsupported); }
        Ok(())
    }
    /// What all pipelines are made of; `make` makes the pipeline itself.
    fn build(&mut self, shaders: &[(&Module, &Shader)], stages: u32, wants: Layout, draws: Option<draw::Draws>,
        make: impl FnOnce(&mut Self, &[call::Module], call::PipelineLayout, Option<&draw::Draws>) -> Result<call::Pipeline, Error>) -> Result<Pipeline, Error> {
        for (m, s) in shaders { self.takes(m, s)?; }
        let p = &self.adapter.properties;
        let sets = wants.slots().iter().map(|s| s.set + 1).max().unwrap_or(0);
        if sets > p.sets || wants.push_bytes() > p.push_bytes { return Err(Error::Limit); }
        let mut layouts: Vec<Vec<(u32, Descriptor)>> = (0..sets).map(|_| Vec::new()).collect();
        for s in wants.slots() {
            layouts[s.set as usize].push((s.binding, match s.kind {
                Kind::Uniform => Descriptor::Uniform, Kind::Storage { .. } => Descriptor::Storage, Kind::Texture => Descriptor::Texture, Kind::Sampler => Descriptor::Sampler,
                Kind::TextureAndSampler => Descriptor::TextureAndSampler, Kind::Image(_) => Descriptor::Image,
            }));
        }
        let of = |what: &[Descriptor]| layouts.iter().flatten().filter(|s| what.contains(&s.1)).count() as u32;
        if of(&[Descriptor::Uniform]) > p.stage_uniform || of(&[Descriptor::Storage]) > p.stage_storage || of(&[Descriptor::Image]) > p.stage_images
            || of(&[Descriptor::Texture, Descriptor::TextureAndSampler]) > p.stage_textures || of(&[Descriptor::Sampler, Descriptor::TextureAndSampler]) > p.stage_samplers { return Err(Error::Limit); }

        let d = self.device;
        let (mut modules, mut sets, mut layout) = (Vec::new(), Vec::new(), None);
        // Every step is asked for by itself: a call that names something that could not be made ends the whole context.
        let made = (|| {
            for (m, _) in shaders {
                let id = call::Module(self.name());
                self.done(Until::Called, |s| call::create_module(s, d, m.words(), id), call::create_module_answer)?;
                modules.push(id);
            }
            for slots in &layouts {
                let id = call::SetLayout(self.name());
                self.done(Until::Called, |s| call::create_set_layout(s, d, slots, stages, id), call::create_set_layout_answer)?;
                sets.push(id);
            }
            let id = call::PipelineLayout(self.name());
            self.done(Until::Called, |s| call::create_pipeline_layout(s, d, &sets, stages, wants.push_bytes(), id), call::create_pipeline_layout_answer)?;
            layout = Some(id);
            Ok((id, make(self, &modules, id, draws.as_ref())?))
        })();
        match made {
            Ok((layout, pipeline)) => {
                let built = Arc::new(Built { of: self.of.clone(), modules, sets, layout, pipeline, wants, draws });
                self.pipelines.push(built.clone());
                Ok(Pipeline(built))
            }
            Err(e) => { self.tell(|s| gone(s, d, &modules, &sets, layout)); Err(e) }
        }
    }

    /// What a pipeline is to work with: one thing for each of its bindings, as (set, binding, thing).
    pub fn group(&mut self, p: &Pipeline, with: &[(u32, u32, Given)]) -> Result<Group, Error> {
        self.room()?;
        let mine = |g: &Given| match g { Given::Buffer(b) => Arc::ptr_eq(&b.0.of, &self.of), Given::Texture(i, _) | Given::TextureAndSampler(i, ..) | Given::Image(i) => i.is_of(&self.of), Given::Sampler(_) => true };
        if !Arc::ptr_eq(&p.0.of, &self.of) || !with.iter().all(|w| mine(&w.2)) { return Err(Error::Foreign); }
        let (mut chosen, mut buffers, mut images, mut stored) = (Vec::new(), Vec::new(), draw::Needed::new(), Vec::new());
        for slot in p.0.wants.slots() {
            let wrong = Error::Binding { set: slot.set, binding: slot.binding };
            let mut them = with.iter().filter(|w| (w.0, w.1) == (slot.set, slot.binding));
            let (Some(g), None) = (them.next(), them.next()) else { return Err(wrong) };
            let seen = |view, sampler, how| Source::Seen { view, sampler, how };
            let (what, source) = match (slot.kind, g.2) {
                (Kind::Uniform | Kind::Storage { .. }, Given::Buffer(b)) => {
                    let (want, what) = if slot.kind == Kind::Uniform { (Use::Uniform, Descriptor::Uniform) } else { (Use::Storage, Descriptor::Storage) };
                    if b.0.what != want || b.0.bytes < u64::from(slot.bytes) { return Err(wrong); }
                    if want == Use::Storage { stored.push((b.0.buffer.raw(), slot.kind == Kind::Storage { write: true })); }
                    buffers.push(b.0.clone());
                    (what, Source::Buffer { buffer: b.0.buffer, at: 0, bytes: b.0.bytes })
                }
                (Kind::Sampler, Given::Sampler(x)) => (Descriptor::Sampler, seen(call::View(0), self.sampler(x)?, Arranged::Undefined)),
                (Kind::Texture, Given::Texture(i, space)) if matches!(i.holds(), Holds::Color(_)) => { draw::need(&mut images, &i.0, Arranged::Read)?; (Descriptor::Texture, seen(i.view(space), call::Sampler(0), Arranged::Read)) }
                (Kind::TextureAndSampler, Given::TextureAndSampler(i, space, x)) if matches!(i.holds(), Holds::Color(_)) => { draw::need(&mut images, &i.0, Arranged::Read)?; (Descriptor::TextureAndSampler, seen(i.view(space), self.sampler(x)?, Arranged::Read)) }
                (Kind::Image(_), Given::Image(i)) if i.holds().fits(slot.kind) && i.levels() == 1 => {
                    draw::need(&mut images, &i.0, Arranged::General)?;
                    stored.push((i.id(), true));
                    (Descriptor::Image, seen(i.view(ColorSpace::Encoded), call::Sampler(0), Arranged::General))
                }
                _ => return Err(wrong),
            };
            chosen.push((slot.set, slot.binding, what, source));
        }
        if let Some(w) = with.iter().find(|w| !chosen.iter().any(|c| (c.0, c.1) == (w.0, w.1))) { return Err(Error::Binding { set: w.0, binding: w.1 }); }
        let (d, pool) = (self.device, call::DescriptorPool(self.name()));
        let sets: Vec<_> = p.0.sets.iter().map(|_| call::Set(self.name())).collect();
        // Only push constants, or nothing: an empty pool is not allowed.
        if sets.is_empty() { return self.kept(Bound { of: self.of.clone(), pool: call::DescriptorPool(0), sets, with: p.0.clone(), images, stored, _buffers: buffers }); }
        let mut sizes: Vec<(Descriptor, u32)> = Vec::new();
        for c in &chosen { match sizes.iter_mut().find(|s| s.0 == c.2) { Some(s) => s.1 += 1, None => sizes.push((c.2, 1)) } }
        self.done(Until::Called, |s| call::create_descriptor_pool(s, d, sets.len() as u32, &sizes, pool), call::create_descriptor_pool_answer)?;
        let made = self.done(Until::Called, |s| call::allocate_sets(s, d, pool, &p.0.sets, &sets), |r| call::allocate_sets_answer(r, sets.len()));
        if let Err(e) = made { self.tell(|s| call::destroy_descriptor_pool(s, d, pool)); return Err(e); }
        let writes: Vec<_> = chosen.iter().map(|&(set, binding, what, source)| Write { set: sets[set as usize], binding, what, source }).collect();
        self.ask(Until::Called, |s| call::update_sets(s, d, &writes), |_| Ok(()))?;
        self.kept(Bound { of: self.of.clone(), pool, sets, with: p.0.clone(), images, stored, _buffers: buffers })
    }
    fn kept(&mut self, b: Bound) -> Result<Group, Error> { let b = Arc::new(b); self.groups.push(b.clone()); Ok(Group(b)) }

    /// Has the queue do what `what` writes, with the images as they are needed, and returns when it is done and buffers can
    /// be read.
    fn work(&mut self, images: &draw::Needed, what: impl FnOnce(&mut Stream, call::Commands)) -> Result<(), Error> {
        let (c, q, moved) = (self.commands, self.queue, draw::rearranged(images));
        // All in one message: waiting costs more than anything else here.
        let (began, ended, sent) = self.ask(Until::Done(TIMELINE), |s| {
            call::begin(s, c);
            let all = (call::PIPELINE_HOST | call::PIPELINE_ALL, call::ACCESS_HOST | call::ACCESS_ANY);
            call::arrange(s, c, all, all, &moved);
            what(s, c);
            call::barrier(s, c, (call::PIPELINE_ALL, call::ACCESS_ANY), (call::PIPELINE_HOST, call::ACCESS_HOST));
            call::end(s, c);
            call::submit(s, q, c);
        }, |r| Ok((call::begin_answer(r)?, call::end_answer(r)?, call::submit_answer(r)?)))?;
        // Commands that were not begun or ended were submitted all the same: what the device is now, nobody can say.
        if began < 0 || ended < 0 { self.lost = true; }
        self.noted(went(began).and(went(ended)).and(went(sent)))?;
        draw::left(images);
        Ok(())
    }

    /// Runs the pipeline of `with` on so many workgroups, and returns when it is done and its results can be read.
    pub fn dispatch(&mut self, with: &Group, push: &[u8], count: [u32; 3]) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        if !Arc::ptr_eq(&with.0.of, &self.of) { return Err(Error::Foreign); }
        let p = &with.0.with;
        if p.draws.is_some() { return Err(Error::Unsupported); }
        if (0..3).any(|i| count[i] > self.adapter.properties.groups[i]) || push.len() != p.wants.push_bytes() as usize { return Err(Error::Limit); }
        if count.contains(&0) { return Ok(()); }
        self.work(&with.0.images, |s, c| {
            call::bind(s, c, false, p.pipeline);
            if !with.0.sets.is_empty() { call::bind_sets(s, c, false, p.layout, &with.0.sets); }
            if !push.is_empty() { call::push(s, c, p.layout, call::STAGE_COMPUTE, push); }
            call::dispatch(s, c, count);
        })
    }

    /// Gives everything back and returns the way to the other side.
    pub fn close(mut self) -> H {
        self.done_with_it();
        for b in core::mem::take(&mut self.buffers) { if !self.lost { self.host.unshare(b.window); } }
        // What was made with the device goes with the context: the other side keeps count of it. Nothing runs any more, as
        // every dispatch was waited for.
        let (d, i, pool) = (self.device, self.instance, self.pool);
        self.tell(|s| { call::destroy_command_pool(s, d, pool); call::destroy_device(s, d); call::destroy_instance(s, i) });
        self.host
    }
}
const SHARED: u32 = call::MEMORY_VISIBLE | call::MEMORY_COHERENT;
/// What a pipeline was made of.
fn gone(s: &mut Stream, d: call::Device, modules: &[call::Module], sets: &[call::SetLayout], layout: Option<call::PipelineLayout>) {
    if let Some(l) = layout { call::destroy_pipeline_layout(s, d, l); }
    for l in sets { call::destroy_set_layout(s, d, *l); }
    for m in modules { call::destroy_module(s, d, *m); }
}
