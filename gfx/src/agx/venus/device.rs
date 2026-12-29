//! A Vulkan device on the other side: its memory, compute pipelines from checked shaders, and work done and waited for.
//!
//! What a caller holds ([`Buffer`], [`Compute`], [`Group`]) names things the device keeps until nobody holds them any more.
//! One piece of work runs at a time, and a call returns when it is done, so nothing is ever freed under the GPU's hands.
//! A device that stops answering, or answers nonsense, is lost: from then on every call says so, and nothing is sent.
use super::{call::{self, Descriptor, Memories, Properties, Write}, wire::{Garbled, Reply, Stream, TooLong}};
use crate::agx::{pipeline::{Kind, Layout}, shader::Shader, spirv::{Module, Stage}};
use alloc::{sync::Arc, vec::Vec};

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
    /// The shader is not one AGX takes, or wants what is not here yet (textures, images).
    Shader(crate::agx::shader::Error),
    Unsupported,
    /// More than the device's limits, or than this device may have.
    Limit,
    /// A buffer is missing, too small, or of the wrong kind for this binding.
    Binding { set: u32, binding: u32 },
    /// Something of another device.
    Foreign,
    /// Outside the buffer.
    Range,
}
impl From<Lost> for Error { fn from(_: Lost) -> Self { Error::Lost } }
impl From<Garbled> for Error { fn from(_: Garbled) -> Self { Error::Lost } }
impl From<TooLong> for Error { fn from(_: TooLong) -> Self { Error::TooLong } }

/// How much one device's holder may have.
#[derive(Clone, Copy, Debug)]
pub struct Limits { pub bytes: u64, pub objects: usize, pub stream: usize }
impl Default for Limits { fn default() -> Self { Self { bytes: 64 << 20, objects: 256, stream: 1 << 20 } } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use { Uniform, Storage }

struct Kept { of: Arc<()>, buffer: call::Buffer, memory: call::Memory, window: u32, bytes: u64, whole: u64, what: Use }
/// Memory the device and this side both see.
#[derive(Clone)]
pub struct Buffer(Arc<Kept>);
impl Buffer { pub fn bytes(&self) -> u64 { self.0.bytes } }

struct Built { of: Arc<()>, module: call::Module, sets: Vec<call::SetLayout>, layout: call::PipelineLayout, pipeline: call::Pipeline, wants: Layout }
/// A compute pipeline.
#[derive(Clone)]
pub struct Compute(Arc<Built>);
impl Compute { pub fn layout(&self) -> &Layout { &self.0.wants } }

struct Bound { of: Arc<()>, pool: call::DescriptorPool, sets: Vec<call::Set>, with: Arc<Built>, _buffers: Vec<Arc<Kept>> }
/// The buffers for a pipeline.
#[derive(Clone)]
pub struct Group(Arc<Bound>);

pub struct Device<H: Host> {
    host: H,
    stream: Stream,
    next: u64,
    lost: bool,
    of: Arc<()>,
    limits: Limits,
    used: u64,
    pub adapter: Adapter,
    device: call::Device,
    queue: call::Queue,
    instance: call::Instance,
    pool: call::CommandPool,
    commands: call::Commands,
    buffers: Vec<Arc<Kept>>,
    pipelines: Vec<Arc<Built>>,
    groups: Vec<Arc<Bound>>,
}
/// The device chosen, and its queue.
#[derive(Clone, Debug)]
pub struct Adapter { pub properties: Properties, pub memories: Memories, pub family: u32,
    /// How its memory is shared.
    way: u32,
    /// The newest version of Vulkan both sides speak.
    pub version: u32 }

/// The timeline our only queue's fences are on. (0 is for calls that have been made.)
const TIMELINE: u32 = 1;
const VERSION_1_1: u32 = 1 << 22 | 1 << 12;
const VERSION_1_3: u32 = 1 << 22 | 3 << 12;
const MOST_DEVICES: usize = 8;
const MOST_FAMILIES: usize = 16;
/// The longest answer: that about a device.
const ANSWER: usize = 2048;
const PAGE: u64 = 4096;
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
            let (properties, families, memories) = ask(&mut host, &mut s, Until::Called,
                |s| { call::properties(s, d); call::queue_families(s, d, MOST_FAMILIES); call::memories(s, d) },
                |r| Ok((call::properties_answer(r)?, call::queue_families_answer(r, MOST_FAMILIES)?, call::memories_answer(r)?)))?;
            let version = version.min(properties.version);
            let family = families.iter().position(|f| f.0 & call::QUEUE_COMPUTE != 0 && f.1 > 0);
            let shared = memories.kinds.iter().any(|k| k.0 & SHARED == SHARED);
            let (Some(family), true) = (family, shared && version >= VERSION_1_1) else { continue };
            let mut way = None;
            for w in call::SHARE_WAYS {
                if way.is_none() && ask(&mut host, &mut s, Until::Called, |s| call::shareable(s, d, call::BUFFER_STORAGE | call::BUFFER_UNIFORM, w), call::shareable_answer)? { way = Some(w); }
            }
            let Some(way) = way else { continue };
            let rank = match properties.kind { 2 => 4, 1 => 3, 3 => 2, 4 => 1, _ => 0 };
            if best.as_ref().is_none_or(|b| rank > b.0) { best = Some((rank, d, Adapter { properties, memories, family: family as u32, way, version })); }
        }
        let Some((_, physical, adapter)) = best else { return Err(Error::NoDevice) };
        let (device, queue, pool, commands) = (call::Device(name()), call::Queue(name()), call::CommandPool(name()), call::Commands(name()));
        went(ask(&mut host, &mut s, Until::Called, |s| call::create_device(s, physical, adapter.family, device), call::create_device_answer)?)?;
        went(ask(&mut host, &mut s, Until::Called, |s| { call::queue(s, device, adapter.family, TIMELINE, queue); call::create_command_pool(s, device, adapter.family, pool) }, call::create_command_pool_answer)?)?;
        went(ask(&mut host, &mut s, Until::Called, |s| call::allocate_commands(s, device, pool, commands), call::allocate_commands_answer)?)?;
        Ok(Self { host, stream: s, next, lost: false, of: Arc::new(()), limits, used: 0, adapter, device, queue, instance, pool, commands, buffers: Vec::new(), pipelines: Vec::new(), groups: Vec::new() })
    }

    /// The device did not answer, or not sensibly: every call from then on is refused.
    pub fn is_lost(&self) -> bool { self.lost }
    /// Bytes of device memory in use.
    pub fn used(&self) -> u64 { self.used }
    /// Bytes of the buffers there are, as they were asked for.
    pub fn asked(&self) -> u64 { self.buffers.iter().map(|b| b.bytes).sum() }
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
            self.tell(|s| { call::destroy_pipeline(s, d, p.pipeline); call::destroy_pipeline_layout(s, d, p.layout); for l in &p.sets { call::destroy_set_layout(s, d, *l); } call::destroy_module(s, d, p.module) });
        }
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
        if self.buffers.len() + self.pipelines.len() + self.groups.len() >= self.limits.objects { return Err(Error::Limit); }
        Ok(())
    }

    /// Memory both sides see, for a shader's uniform or storage block. What is in it at first is the device's business:
    /// it is made zero here, so that nobody reads what others left.
    pub fn buffer(&mut self, bytes: u64, what: Use) -> Result<Buffer, Error> {
        self.room()?;
        let most = match what { Use::Uniform => self.adapter.properties.uniform_range, Use::Storage => self.adapter.properties.storage_range };
        if bytes == 0 || !bytes.is_multiple_of(4) || bytes > u64::from(most) || bytes > self.limits.bytes - self.used { return Err(Error::Limit); }
        let (d, buffer, memory) = (self.device, call::Buffer(self.name()), call::Memory(self.name()));
        let usage = match what { Use::Uniform => call::BUFFER_UNIFORM, Use::Storage => call::BUFFER_STORAGE };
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
        let fits = |want: u32| self.adapter.memories.kinds.iter().enumerate().position(|(i, k)| kinds >> i & 1 != 0 && k.0 & want == want);
        let kind = fits(SHARED | call::MEMORY_CACHED).or_else(|| fits(SHARED)).ok_or(Error::NoDevice)?;
        self.done(Until::Called, |s| call::allocate(s, d, whole, kind as u32, memory), call::allocate_answer)?;
        let bound = self.done(Until::Called, |s| call::bind_buffer(s, d, buffer, memory, 0), call::bind_buffer_answer);
        let shared = match bound { Ok(()) => { let r = self.host.share(memory, whole).map_err(Error::from); self.noted(r).and_then(|w| w.ok_or(Error::Limit)) } Err(e) => Err(e) };
        match shared { Ok(window) => Ok((window, whole)), Err(e) => { self.tell(|s| call::free(s, d, memory)); Err(e) } }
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

    /// A compute pipeline from a module's entry point. Only a shader that AGX itself could run goes to the device: the
    /// checks are the same.
    pub fn compute(&mut self, module: &Module, entry: &str) -> Result<Compute, Error> {
        self.room()?;
        let shader = Shader::new(module, Stage::Compute, entry).map_err(Error::Shader)?;
        let p = &self.adapter.properties;
        let g = shader.group();
        if (0..3).any(|i| g[i] > p.group_size[i]) || g.iter().map(|n| u64::from(*n)).product::<u64>() > u64::from(p.group_invocations) { return Err(Error::Limit); }
        // SPIR-V 1.3 came with Vulkan 1.1, 1.5 with 1.2 and 1.6 with 1.3.
        let newest = match self.adapter.version >> 12 & 0x3FF { 1 => 3, 2 => 5, _ => 6 };
        if module.version() > (1, newest) { return Err(Error::Unsupported); }
        let wants = Layout::of(&[&shader]).map_err(|_| Error::Limit)?;
        let sets = wants.slots().iter().map(|s| s.set + 1).max().unwrap_or(0);
        if sets > p.sets || wants.push_bytes() > p.push_bytes { return Err(Error::Limit); }
        let mut layouts: Vec<Vec<(u32, Descriptor)>> = (0..sets).map(|_| Vec::new()).collect();
        for s in wants.slots() {
            layouts[s.set as usize].push((s.binding, match s.kind { Kind::Uniform => Descriptor::Uniform, Kind::Storage { .. } => Descriptor::Storage, _ => return Err(Error::Unsupported) }));
        }
        let of = |what| layouts.iter().flatten().filter(|s| s.1 == what).count() as u32;
        if of(Descriptor::Uniform) > p.stage_uniform || of(Descriptor::Storage) > p.stage_storage { return Err(Error::Limit); }

        let d = self.device;
        // Every step is asked for by itself: a call that names something that could not be made ends the whole context.
        let id = call::Module(self.name());
        self.done(Until::Called, |s| call::create_module(s, d, module.words(), id), call::create_module_answer)?;
        let mut sets = Vec::new();
        let made = self.pipeline_of(id, entry, &layouts, &mut sets, wants.push_bytes());
        match made {
            Ok((layout, pipeline)) => {
                let built = Arc::new(Built { of: self.of.clone(), module: id, sets, layout, pipeline, wants });
                self.pipelines.push(built.clone());
                Ok(Compute(built))
            }
            Err(e) => { self.tell(|s| { for l in &sets { call::destroy_set_layout(s, d, *l); } call::destroy_module(s, d, id) }); Err(e) }
        }
    }
    fn pipeline_of(&mut self, module: call::Module, entry: &str, layouts: &[Vec<(u32, Descriptor)>], sets: &mut Vec<call::SetLayout>, push: u32) -> Result<(call::PipelineLayout, call::Pipeline), Error> {
        let d = self.device;
        for slots in layouts {
            let id = call::SetLayout(self.name());
            self.done(Until::Called, |s| call::create_set_layout(s, d, slots, call::STAGE_COMPUTE, id), call::create_set_layout_answer)?;
            sets.push(id);
        }
        let (layout, pipeline) = (call::PipelineLayout(self.name()), call::Pipeline(self.name()));
        self.done(Until::Called, |s| call::create_pipeline_layout(s, d, sets, call::STAGE_COMPUTE, push, layout), call::create_pipeline_layout_answer)?;
        let made = self.done(Until::Called, |s| call::create_compute(s, d, module, entry, layout, pipeline), call::create_compute_answer);
        if let Err(e) = made { self.tell(|s| call::destroy_pipeline_layout(s, d, layout)); return Err(e); }
        Ok((layout, pipeline))
    }

    /// The buffers a pipeline is to work with: one for each of its bindings, as (set, binding, buffer).
    pub fn group(&mut self, p: &Compute, with: &[(u32, u32, &Buffer)]) -> Result<Group, Error> {
        self.room()?;
        if !Arc::ptr_eq(&p.0.of, &self.of) || with.iter().any(|w| !Arc::ptr_eq(&w.2.0.of, &self.of)) { return Err(Error::Foreign); }
        let mut chosen = Vec::new();
        for slot in p.0.wants.slots() {
            let wrong = Error::Binding { set: slot.set, binding: slot.binding };
            let mut them = with.iter().filter(|w| (w.0, w.1) == (slot.set, slot.binding));
            let (Some(b), None) = (them.next(), them.next()) else { return Err(wrong) };
            let what = if slot.kind == Kind::Uniform { Use::Uniform } else { Use::Storage };
            if b.2.0.what != what || b.2.0.bytes < u64::from(slot.bytes) { return Err(wrong); }
            chosen.push((slot.set, slot.binding, b.2.0.clone()));
        }
        if let Some(w) = with.iter().find(|w| !chosen.iter().any(|c| (c.0, c.1) == (w.0, w.1))) { return Err(Error::Binding { set: w.0, binding: w.1 }); }
        let count = |what| (what, chosen.iter().filter(|c| kind_of(c.2.what) == what).count() as u32);
        let sizes: Vec<_> = [count(Descriptor::Uniform), count(Descriptor::Storage)].into_iter().filter(|s| s.1 > 0).collect();
        let (d, pool) = (self.device, call::DescriptorPool(self.name()));
        let sets: Vec<_> = p.0.sets.iter().map(|_| call::Set(self.name())).collect();
        if sets.is_empty() || sizes.is_empty() {
            // Only push constants, or nothing: an empty pool is not allowed.
            return if sets.is_empty() { self.kept(Bound { of: self.of.clone(), pool: call::DescriptorPool(0), sets, with: p.0.clone(), _buffers: Vec::new() }) } else { Err(Error::Unsupported) };
        }
        self.done(Until::Called, |s| call::create_descriptor_pool(s, d, sets.len() as u32, &sizes, pool), call::create_descriptor_pool_answer)?;
        let made = self.done(Until::Called, |s| call::allocate_sets(s, d, pool, &p.0.sets, &sets), |r| call::allocate_sets_answer(r, sets.len()));
        if let Err(e) = made { self.tell(|s| call::destroy_descriptor_pool(s, d, pool)); return Err(e); }
        let writes: Vec<_> = chosen.iter().map(|(set, binding, b)| Write { set: sets[*set as usize], binding: *binding, what: kind_of(b.what), buffer: b.buffer, at: 0, bytes: b.bytes }).collect();
        self.ask(Until::Called, |s| call::update_sets(s, d, &writes), |_| Ok(()))?;
        self.kept(Bound { of: self.of.clone(), pool, sets, with: p.0.clone(), _buffers: chosen.into_iter().map(|c| c.2).collect() })
    }
    fn kept(&mut self, b: Bound) -> Result<Group, Error> { let b = Arc::new(b); self.groups.push(b.clone()); Ok(Group(b)) }

    /// Runs the pipeline of `with` on so many workgroups, and returns when it is done and its results can be read.
    pub fn dispatch(&mut self, with: &Group, push: &[u8], count: [u32; 3]) -> Result<(), Error> {
        if self.lost { return Err(Error::Lost); }
        if !Arc::ptr_eq(&with.0.of, &self.of) { return Err(Error::Foreign); }
        let p = &with.0.with;
        if (0..3).any(|i| count[i] > self.adapter.properties.groups[i]) || push.len() != p.wants.push_bytes() as usize { return Err(Error::Limit); }
        if count.contains(&0) { return Ok(()); }
        let (c, q) = (self.commands, self.queue);
        // All in one message: waiting costs more than anything else here.
        let (began, ended, sent) = self.ask(Until::Done(TIMELINE), |s| {
            call::begin(s, c);
            call::bind_compute(s, c, p.pipeline);
            if !with.0.sets.is_empty() { call::bind_compute_sets(s, c, p.layout, &with.0.sets); }
            if !push.is_empty() { call::push(s, c, p.layout, call::STAGE_COMPUTE, push); }
            call::barrier(s, c, (call::PIPELINE_HOST, call::ACCESS_HOST), (call::PIPELINE_COMPUTE, call::ACCESS_SHADER | call::ACCESS_UNIFORM));
            call::dispatch(s, c, count);
            call::barrier(s, c, (call::PIPELINE_COMPUTE, call::ACCESS_SHADER), (call::PIPELINE_HOST, call::ACCESS_HOST));
            call::end(s, c);
            call::submit(s, q, c);
        }, |r| Ok((call::begin_answer(r)?, call::end_answer(r)?, call::submit_answer(r)?)))?;
        // Commands that were not begun or ended were submitted all the same: what the device is now, nobody can say.
        if began < 0 || ended < 0 { self.lost = true; }
        self.noted(went(began).and(went(ended)).and(went(sent)))
    }

    /// Gives everything back and returns the way to the other side.
    pub fn close(mut self) -> H {
        for b in core::mem::take(&mut self.buffers) { if !self.lost { self.host.unshare(b.window); } }
        // What was made with the device goes with the context: the other side keeps count of it. Nothing runs any more, as
        // every dispatch was waited for.
        let (d, i, pool) = (self.device, self.instance, self.pool);
        self.tell(|s| { call::destroy_command_pool(s, d, pool); call::destroy_device(s, d); call::destroy_instance(s, i) });
        self.host
    }
}
const SHARED: u32 = call::MEMORY_VISIBLE | call::MEMORY_COHERENT;
fn kind_of(u: Use) -> Descriptor { match u { Use::Uniform => Descriptor::Uniform, Use::Storage => Descriptor::Storage } }
