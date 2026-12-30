//! The Vulkan calls AGX makes, each as it is written. Names, numbers and the order of the arguments are the Vulkan
//! specification's (vk.xml); the numbers of the calls themselves are VK_EXT_command_serialization's.
use super::wire::{Garbled, Reply, Stream};
use alloc::vec::Vec;

macro_rules! objects { ($($(#[$m:meta])* $name:ident)*) => { $(
    $(#[$m])* #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct $name(pub(in crate::agx::venus) u64);
    impl $name { /** The name the other side knows it by. */ pub const fn raw(self) -> u64 { self.0 } }
)* } }
objects! { Instance PhysicalDevice Device Queue Memory Buffer Module SetLayout PipelineLayout Pipeline DescriptorPool Set CommandPool Commands }

mod draw;
pub use draw::*;

/// Numbers of the calls.
mod number {
    pub const CREATE_INSTANCE: u32 = 0;
    pub const DESTROY_INSTANCE: u32 = 1;
    pub const ENUMERATE_PHYSICAL_DEVICES: u32 = 2;
    pub const PHYSICAL_DEVICE_PROPERTIES: u32 = 6;
    pub const QUEUE_FAMILY_PROPERTIES: u32 = 7;
    pub const MEMORY_PROPERTIES: u32 = 8;
    pub const CREATE_DEVICE: u32 = 11;
    pub const DESTROY_DEVICE: u32 = 12;
    pub const QUEUE_SUBMIT: u32 = 18;
    pub const ALLOCATE_MEMORY: u32 = 21;
    pub const FREE_MEMORY: u32 = 22;
    pub const BIND_BUFFER_MEMORY: u32 = 28;
    pub const BUFFER_REQUIREMENTS: u32 = 30;
    pub const CREATE_BUFFER: u32 = 50;
    pub const DESTROY_BUFFER: u32 = 51;
    pub const CREATE_SHADER_MODULE: u32 = 59;
    pub const DESTROY_SHADER_MODULE: u32 = 60;
    pub const CREATE_COMPUTE_PIPELINES: u32 = 66;
    pub const DESTROY_PIPELINE: u32 = 67;
    pub const CREATE_PIPELINE_LAYOUT: u32 = 68;
    pub const DESTROY_PIPELINE_LAYOUT: u32 = 69;
    pub const CREATE_SET_LAYOUT: u32 = 72;
    pub const DESTROY_SET_LAYOUT: u32 = 73;
    pub const CREATE_DESCRIPTOR_POOL: u32 = 74;
    pub const DESTROY_DESCRIPTOR_POOL: u32 = 75;
    pub const ALLOCATE_SETS: u32 = 77;
    pub const UPDATE_SETS: u32 = 79;
    pub const CREATE_COMMAND_POOL: u32 = 85;
    pub const DESTROY_COMMAND_POOL: u32 = 86;
    pub const ALLOCATE_COMMANDS: u32 = 88;
    pub const BEGIN_COMMANDS: u32 = 90;
    pub const END_COMMANDS: u32 = 91;
    pub const BIND_PIPELINE: u32 = 93;
    pub const BIND_SETS: u32 = 103;
    pub const DISPATCH: u32 = 110;
    pub const BARRIER: u32 = 126;
    pub const PUSH_CONSTANTS: u32 = 132;
    pub const INSTANCE_VERSION: u32 = 137;
    pub const DEVICE_QUEUE_2: u32 = 155;
    pub const EXTERNAL_BUFFER_PROPERTIES: u32 = 161;
    pub const SET_REPLY_STREAM: u32 = 178;
}
use number::*;

/// Types of the structures.
mod kind {
    pub const APPLICATION: i32 = 0;
    pub const INSTANCE: i32 = 1;
    pub const DEVICE_QUEUE: i32 = 2;
    pub const DEVICE: i32 = 3;
    pub const SUBMIT: i32 = 4;
    pub const MEMORY: i32 = 5;
    pub const BUFFER: i32 = 12;
    pub const SHADER_MODULE: i32 = 16;
    pub const SHADER_STAGE: i32 = 18;
    pub const COMPUTE_PIPELINE: i32 = 29;
    pub const PIPELINE_LAYOUT: i32 = 30;
    pub const SET_LAYOUT: i32 = 32;
    pub const DESCRIPTOR_POOL: i32 = 33;
    pub const SETS: i32 = 34;
    pub const WRITE_SET: i32 = 35;
    pub const COMMAND_POOL: i32 = 39;
    pub const COMMANDS: i32 = 40;
    pub const BEGIN: i32 = 42;
    pub const MEMORY_BARRIER: i32 = 46;
    pub const VULKAN_1_3: i32 = 53;
    pub const DRAW_PLACES: i32 = 1_000_063_000;
    pub const EXTERNAL_BUFFER_INFO: i32 = 1_000_071_002;
    pub const EXTERNAL_BUFFER: i32 = 1_000_071_003;
    pub const SHAREABLE_BUFFER: i32 = 1_000_072_000;
    pub const QUEUE_2: i32 = 1_000_145_003;
    /// Venus' own: which timeline of fences a queue is.
    pub const QUEUE_TIMELINE: i32 = 1_000_384_005;
}

pub const STAGE_COMPUTE: u32 = 0x20;
pub const PIPELINE_COMPUTE: u32 = 0x800;
pub const PIPELINE_HOST: u32 = 0x4000;
pub const ACCESS_SHADER: u32 = 0x20 | 0x40;
pub const ACCESS_UNIFORM: u32 = 0x8;
pub const ACCESS_HOST: u32 = 0x2000 | 0x4000;
pub const BUFFER_UNIFORM: u32 = 0x10;
pub const BUFFER_STORAGE: u32 = 0x20;
pub const MEMORY_DEVICE: u32 = 1;
pub const MEMORY_VISIBLE: u32 = 2;
pub const MEMORY_COHERENT: u32 = 4;
pub const MEMORY_CACHED: u32 = 8;
pub const QUEUE_COMPUTE: u32 = 2;
/// How memory gets from the device to this side: the other side takes the first of these its driver can export.
pub const SHARE_WAYS: [u32; 2] = [0x200, 0x1];
const EXPORTABLE: u32 = 2;

/// What a shader finds at a binding. (`VkDescriptorType`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Descriptor { Sampler = 0, TextureAndSampler = 1, Texture = 2, Image = 3, Uniform = 6, Storage = 7 }

const ANSWER: u32 = 1;
const MAX_NAME: usize = 256;
const MEMORY_TYPES: usize = 32;
const MEMORY_HEAPS: usize = 16;
/// So many features `VkPhysicalDeviceFeatures` has.
const FEATURES: usize = 55;

fn call(s: &mut Stream, number: u32, flags: u32) { s.u32(number); s.u32(flags) }
/// "Create" and "allocate": what it is to be, no allocator, and the name it gets.
fn create(s: &mut Stream, number: u32, by: u64, id: u64, info: impl FnOnce(&mut Stream)) {
    call(s, number, ANSWER);
    s.u64(by);
    s.some();
    info(s);
    s.none();
    s.some();
    s.u64(id);
}
fn destroy(s: &mut Stream, number: u32, by: u64, id: u64) { call(s, number, 0); s.u64(by); s.u64(id); s.none() }

/// The answers to the calls that follow go to these bytes of a resource the two sides share.
pub fn answers_to(s: &mut Stream, resource: u32, at: u64, bytes: u64) { call(s, SET_REPLY_STREAM, 0); s.some(); s.u32(resource); s.u64(at); s.u64(bytes) }

/// The answer to a call that says how it went; everything else of it, if it went well.
pub fn result<'a>(r: &mut Reply<'a>, number: u32) -> Result<i32, Garbled> { if r.u32()? == number { r.i32() } else { Err(Garbled) } }
/// How the "create" with this number went, for `n` objects.
fn made(r: &mut Reply, number: u32, n: usize) -> Result<i32, Garbled> {
    let how = result(r, number)?;
    r.exactly(n)?;
    for _ in 0..n { r.u64()?; }
    Ok(how)
}

pub fn instance_version(s: &mut Stream) { call(s, INSTANCE_VERSION, ANSWER); s.some(); }
pub fn instance_version_answer(r: &mut Reply) -> Result<(i32, u32), Garbled> { let how = result(r, INSTANCE_VERSION)?; r.some()?; Ok((how, r.u32()?)) }

pub fn create_instance(s: &mut Stream, id: Instance, version: u32) {
    call(s, CREATE_INSTANCE, ANSWER);
    s.some();
    s.plain(kind::INSTANCE);
    s.u32(0);
    s.some();
    s.plain(kind::APPLICATION);
    s.text("AuroraOS"); s.u32(1);
    s.text("AGX"); s.u32(1);
    s.u32(version);
    // No layers, no extensions.
    for _ in 0..2 { s.u32(0); s.none(); }
    s.none();
    s.some();
    s.u64(id.0);
}
pub fn create_instance_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_INSTANCE, 1) }
pub fn destroy_instance(s: &mut Stream, i: Instance) { call(s, DESTROY_INSTANCE, 0); s.u64(i.0); s.none() }

/// Gives the devices there are these names, as many as there are names for.
pub fn physical_devices(s: &mut Stream, i: Instance, ids: &[PhysicalDevice]) {
    call(s, ENUMERATE_PHYSICAL_DEVICES, ANSWER);
    s.u64(i.0);
    s.some();
    s.u32(ids.len() as u32);
    s.array(ids, |s, d| s.u64(d.0));
}
/// How it went, and how many there are; at most `most`.
pub fn physical_devices_answer(r: &mut Reply, most: usize) -> Result<(i32, usize), Garbled> {
    let how = result(r, ENUMERATE_PHYSICAL_DEVICES)?;
    r.some()?;
    let n = r.u32()? as usize;
    if n > most { return Err(Garbled); }
    r.exactly(n)?;
    for _ in 0..n { r.u64()?; }
    Ok((how, n))
}

/// What a device is and what it can do, as far as AGX asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Properties {
    pub version: u32, pub vendor: u32, pub device: u32,
    /// `VkPhysicalDeviceType`: 1 integrated, 2 discrete, 3 virtual, 4 a processor.
    pub kind: i32,
    pub name: alloc::string::String,
    pub uniform_range: u32, pub storage_range: u32, pub push_bytes: u32, pub allocations: u32,
    pub sets: u32, pub stage_storage: u32, pub stage_uniform: u32,
    pub shared_bytes: u32, pub groups: [u32; 3], pub group_invocations: u32, pub group_size: [u32; 3],
    /// Pixels of an image along a side.
    pub image: u32,
    pub stage_samplers: u32, pub stage_textures: u32, pub stage_images: u32,
    /// Numbers a vertex shader takes and gives, and a fragment shader takes; and buffers of vertices.
    pub attributes: u32, pub vertex_buffers: u32, pub vertex_gives: u32, pub fragment_takes: u32,
    /// Colours, buffers and images that a fragment shader writes to, together.
    pub fragment_gives: u32,
    /// Pixels of a viewport and of what is drawn on.
    pub viewport: [u32; 2], pub frame: [u32; 2],
}
pub fn properties(s: &mut Stream, d: PhysicalDevice) { call(s, PHYSICAL_DEVICE_PROPERTIES, ANSWER); s.u64(d.0); s.some() }
pub fn properties_answer(r: &mut Reply) -> Result<Properties, Garbled> {
    if r.u32()? != PHYSICAL_DEVICE_PROPERTIES { return Err(Garbled); }
    r.some()?;
    let (version, _driver, vendor, device, kind) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.i32()?);
    r.exactly(MAX_NAME)?;
    let name = r.raw(MAX_NAME)?;
    let name = &name[..name.iter().position(|b| *b == 0).ok_or(Garbled)?];
    // It is shown to people: printable characters only.
    let name = name.iter().map(|b| if (b' '..=b'~').contains(b) { *b as char } else { '?' }).collect();
    r.exactly(16)?;
    r.raw(16)?;
    // The limits, in their order. Images and texel buffers first.
    r.skip(1)?;
    let image = r.u32()?;
    r.skip(4)?;
    let (uniform_range, storage_range, push_bytes, allocations) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
    r.skip(1 + 2 + 2)?;
    let sets = r.u32()?;
    let (stage_samplers, stage_uniform, stage_storage, stage_textures, stage_images) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?);
    // The rest of the descriptors.
    r.skip(2 + 8)?;
    let (attributes, vertex_buffers) = (r.u32()?, r.u32()?);
    r.skip(2)?;
    let vertex_gives = r.u32()?;
    // Tessellation and geometry.
    r.skip(8 + 5)?;
    let fragment_takes = r.u32()?;
    r.skip(2)?;
    let fragment_gives = r.u32()?;
    let shared_bytes = r.u32()?;
    let three = |r: &mut Reply| -> Result<[u32; 3], Garbled> { r.exactly(3)?; Ok([r.u32()?, r.u32()?, r.u32()?]) };
    let groups = three(r)?;
    let group_invocations = r.u32()?;
    let group_size = three(r)?;
    r.skip(8)?;
    r.exactly(2)?;
    let viewport = [r.u32()?, r.u32()?];
    // The bounds of viewports, alignments and offsets.
    r.skip(4 + 1 + 8 + 7)?;
    let frame = [r.u32()?, r.u32()?];
    // Layers, samples, clipping, points and lines, copies; sparse memory.
    r.skip(5 + 7 + 2 + 4 + 8 + 4 + 6 + 5)?;
    Ok(Properties { version, vendor, device, kind, name, uniform_range, storage_range, push_bytes, allocations, sets, stage_storage, stage_uniform, shared_bytes, groups, group_invocations, group_size,
        image, stage_samplers, stage_textures, stage_images, attributes, vertex_buffers, vertex_gives, fragment_takes, fragment_gives, viewport, frame })
}

/// The families of queues: what each can do, and how many there are of it. Room for `most`.
pub fn queue_families(s: &mut Stream, d: PhysicalDevice, most: usize) { call(s, QUEUE_FAMILY_PROPERTIES, ANSWER); s.u64(d.0); s.some(); s.u32(most as u32); s.count(most) }
pub fn queue_families_answer(r: &mut Reply, most: usize) -> Result<Vec<(u32, u32)>, Garbled> {
    if r.u32()? != QUEUE_FAMILY_PROPERTIES { return Err(Garbled); }
    r.some()?;
    let n = r.u32()? as usize;
    if n > most { return Err(Garbled); }
    r.exactly(n)?;
    (0..n).map(|_| { let f = (r.u32()?, r.u32()?); r.skip(4)?; Ok(f) }).collect()
}

/// The kinds of memory: what each is, and its heap; and the bytes of the heaps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memories { pub kinds: Vec<(u32, u32)>, pub heaps: Vec<u64> }
pub fn memories(s: &mut Stream, d: PhysicalDevice) { call(s, MEMORY_PROPERTIES, ANSWER); s.u64(d.0); s.some(); s.count(MEMORY_TYPES); s.count(MEMORY_HEAPS) }
pub fn memories_answer(r: &mut Reply) -> Result<Memories, Garbled> {
    if r.u32()? != MEMORY_PROPERTIES { return Err(Garbled); }
    r.some()?;
    let n = r.u32()? as usize;
    r.exactly(MEMORY_TYPES)?;
    let mut kinds = (0..MEMORY_TYPES).map(|_| Ok((r.u32()?, r.u32()?))).collect::<Result<Vec<_>, _>>()?;
    let h = r.u32()? as usize;
    r.exactly(MEMORY_HEAPS)?;
    let mut heaps = (0..MEMORY_HEAPS).map(|_| { let b = r.u64()?; r.u32()?; Ok(b) }).collect::<Result<Vec<_>, _>>()?;
    if n > MEMORY_TYPES || h > MEMORY_HEAPS || kinds[..n].iter().any(|k| k.1 as usize >= h) { return Err(Garbled); }
    kinds.truncate(n);
    heaps.truncate(h);
    Ok(Memories { kinds, heaps })
}

/// Whether memory of buffers used so can be shared this way.
pub fn shareable(s: &mut Stream, d: PhysicalDevice, usage: u32, way: u32) {
    call(s, EXTERNAL_BUFFER_PROPERTIES, ANSWER);
    s.u64(d.0);
    s.some();
    s.plain(kind::EXTERNAL_BUFFER_INFO);
    s.u32(0); s.u32(usage); s.u32(way);
    s.some();
    s.plain(kind::EXTERNAL_BUFFER);
}
pub fn shareable_answer(r: &mut Reply) -> Result<bool, Garbled> {
    if r.u32()? != EXTERNAL_BUFFER_PROPERTIES { return Err(Garbled); }
    r.some()?;
    if r.i32()? != kind::EXTERNAL_BUFFER { return Err(Garbled); }
    r.exactly(0)?;
    let how = r.u32()?;
    r.skip(2)?;
    Ok(how & EXPORTABLE != 0)
}

/// Features by their place: indices of all 32 bits, shaders of vertices and of pixels that have buffers and images to write
/// to, and images read and written whatever their format.
pub const WIDE_INDICES: u32 = 1;
pub const VERTEX_STORAGE: u32 = 25;
pub const FRAGMENT_STORAGE: u32 = 26;
/// Images of colours that a pipeline draws on may differ in what is done to them.
pub const EACH_ITS_OWN: u32 = 3;
pub const READ_ANY_FORMAT: u32 = 31;
pub const WRITE_ANY_FORMAT: u32 = 32;
/// Vertex shaders may ask for the first vertex and copy of their draw. (Not one of `VkPhysicalDeviceFeatures`: see [`draw_places`].)
pub const DRAW_PLACES: u32 = 63;
/// A device with one queue and these features (a bit for each). `robustBufferAccess`, which every device has, is always among
/// them: a shader that reads or writes past a buffer reaches nothing of anyone else's. With Vulkan 1.3 (`newest`) the same
/// holds for images, and a fragment shader may take less than the vertex shader gives.
pub fn create_device(s: &mut Stream, d: PhysicalDevice, family: u32, features: u64, newest: bool, id: Device) {
    create(s, CREATE_DEVICE, d.0, id.0, |s| {
        s.i32(kind::DEVICE);
        // (What follows a structure stands before its own members.)
        let places = features >> DRAW_PLACES & 1 != 0;
        if places { s.some(); s.i32(kind::DRAW_PLACES); }
        if newest {
            s.some();
            s.plain(kind::VULKAN_1_3);
            // robustImageAccess is the first of fifteen, maintenance4 the last.
            for f in 0..15 { s.u32((f == 0 || f == 14) as u32); }
        } else { s.none(); }
        if places { s.u32(1); }
        s.u32(0);
        s.list(&[()], |s, _| { s.plain(kind::DEVICE_QUEUE); s.u32(0); s.u32(family); s.list(&[1.0], |s, p| s.f32(*p)) });
        for _ in 0..2 { s.u32(0); s.none(); }
        s.some();
        for f in 0..FEATURES { s.u32(((features | 1) >> f & 1) as u32); }
    });
}
pub fn create_device_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_DEVICE, 1) }
pub fn destroy_device(s: &mut Stream, d: Device) { call(s, DESTROY_DEVICE, 0); s.u64(d.0); s.none() }

/// The device's queue. `timeline`: fences of this number are passed when what was submitted to it before is done.
pub fn queue(s: &mut Stream, d: Device, family: u32, timeline: u32, id: Queue) {
    call(s, DEVICE_QUEUE_2, 0);
    s.u64(d.0);
    s.some();
    s.i32(kind::QUEUE_2);
    s.some();
    s.plain(kind::QUEUE_TIMELINE);
    s.u32(timeline);
    s.u32(0); s.u32(family); s.u32(0);
    s.some();
    s.u64(id.0);
}

/// A buffer whose memory is to be shared, this `way`.
pub fn create_buffer(s: &mut Stream, d: Device, bytes: u64, usage: u32, way: u32, id: Buffer) {
    create(s, CREATE_BUFFER, d.0, id.0, |s| {
        s.i32(kind::BUFFER);
        s.some();
        s.plain(kind::SHAREABLE_BUFFER);
        s.u32(way);
        s.u32(0); s.u64(bytes); s.u32(usage); s.u32(0); s.u32(0); s.none();
    });
}
pub fn create_buffer_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_BUFFER, 1) }
pub fn destroy_buffer(s: &mut Stream, d: Device, b: Buffer) { destroy(s, DESTROY_BUFFER, d.0, b.0) }

/// What memory a buffer wants: bytes, how they are aligned, and which kinds will do.
pub fn requirements(s: &mut Stream, d: Device, b: Buffer) { call(s, BUFFER_REQUIREMENTS, ANSWER); s.u64(d.0); s.u64(b.0); s.some() }
pub fn requirements_answer(r: &mut Reply) -> Result<(u64, u64, u32), Garbled> { wants(r, BUFFER_REQUIREMENTS) }
fn wants(r: &mut Reply, number: u32) -> Result<(u64, u64, u32), Garbled> {
    if r.u32()? != number { return Err(Garbled); }
    r.some()?;
    let (bytes, align, kinds) = (r.u64()?, r.u64()?, r.u32()?);
    if !align.is_power_of_two() { return Err(Garbled); }
    Ok((bytes, align, kinds))
}
pub fn allocate(s: &mut Stream, d: Device, bytes: u64, kind: u32, id: Memory) { create(s, ALLOCATE_MEMORY, d.0, id.0, |s| { s.plain(kind::MEMORY); s.u64(bytes); s.u32(kind) }) }
pub fn allocate_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, ALLOCATE_MEMORY, 1) }
pub fn free(s: &mut Stream, d: Device, m: Memory) { destroy(s, FREE_MEMORY, d.0, m.0) }
pub fn bind_buffer(s: &mut Stream, d: Device, b: Buffer, m: Memory, at: u64) { call(s, BIND_BUFFER_MEMORY, ANSWER); s.u64(d.0); s.u64(b.0); s.u64(m.0); s.u64(at) }
pub fn bind_buffer_answer(r: &mut Reply) -> Result<i32, Garbled> { result(r, BIND_BUFFER_MEMORY) }

pub fn create_module(s: &mut Stream, d: Device, code: &[u32], id: Module) {
    create(s, CREATE_SHADER_MODULE, d.0, id.0, |s| { s.plain(kind::SHADER_MODULE); s.u32(0); s.u64(code.len() as u64 * 4); s.array(code, |s, w| s.u32(*w)) });
}
pub fn create_module_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_SHADER_MODULE, 1) }
pub fn destroy_module(s: &mut Stream, d: Device, m: Module) { destroy(s, DESTROY_SHADER_MODULE, d.0, m.0) }

pub fn create_set_layout(s: &mut Stream, d: Device, slots: &[(u32, Descriptor)], stages: u32, id: SetLayout) {
    create(s, CREATE_SET_LAYOUT, d.0, id.0, |s| {
        s.plain(kind::SET_LAYOUT);
        s.u32(0);
        s.list(slots, |s, (binding, what)| { s.u32(*binding); s.u32(*what as u32); s.u32(1); s.u32(stages); s.none() });
    });
}
pub fn create_set_layout_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_SET_LAYOUT, 1) }
pub fn destroy_set_layout(s: &mut Stream, d: Device, l: SetLayout) { destroy(s, DESTROY_SET_LAYOUT, d.0, l.0) }

pub fn create_pipeline_layout(s: &mut Stream, d: Device, sets: &[SetLayout], stages: u32, push: u32, id: PipelineLayout) {
    let push: &[u32] = if push == 0 { &[] } else { &[push] };
    create(s, CREATE_PIPELINE_LAYOUT, d.0, id.0, |s| {
        s.plain(kind::PIPELINE_LAYOUT);
        s.u32(0);
        s.list(sets, |s, l| s.u64(l.0));
        s.list(push, |s, bytes| { s.u32(stages); s.u32(0); s.u32(*bytes) });
    });
}
pub fn create_pipeline_layout_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_PIPELINE_LAYOUT, 1) }
pub fn destroy_pipeline_layout(s: &mut Stream, d: Device, l: PipelineLayout) { destroy(s, DESTROY_PIPELINE_LAYOUT, d.0, l.0) }

pub fn create_compute(s: &mut Stream, d: Device, m: Module, entry: &str, l: PipelineLayout, id: Pipeline) {
    call(s, CREATE_COMPUTE_PIPELINES, ANSWER);
    s.u64(d.0);
    s.u64(0);
    s.list(&[()], |s, _| {
        s.plain(kind::COMPUTE_PIPELINE);
        s.u32(0);
        s.plain(kind::SHADER_STAGE);
        s.u32(0); s.u32(STAGE_COMPUTE); s.u64(m.0); s.text(entry); s.none();
        s.u64(l.0);
        s.u64(0); s.i32(-1);
    });
    s.none();
    s.array(&[id], |s, p| s.u64(p.0));
}
pub fn create_compute_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_COMPUTE_PIPELINES, 1) }
pub fn destroy_pipeline(s: &mut Stream, d: Device, p: Pipeline) { destroy(s, DESTROY_PIPELINE, d.0, p.0) }

pub fn create_descriptor_pool(s: &mut Stream, d: Device, sets: u32, sizes: &[(Descriptor, u32)], id: DescriptorPool) {
    create(s, CREATE_DESCRIPTOR_POOL, d.0, id.0, |s| { s.plain(kind::DESCRIPTOR_POOL); s.u32(0); s.u32(sets); s.list(sizes, |s, (what, n)| { s.u32(*what as u32); s.u32(*n) }) });
}
pub fn create_descriptor_pool_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_DESCRIPTOR_POOL, 1) }
pub fn destroy_descriptor_pool(s: &mut Stream, d: Device, p: DescriptorPool) { destroy(s, DESTROY_DESCRIPTOR_POOL, d.0, p.0) }
/// One set for each layout. `layouts` and `ids` are of one length.
pub fn allocate_sets(s: &mut Stream, d: Device, p: DescriptorPool, layouts: &[SetLayout], ids: &[Set]) {
    call(s, ALLOCATE_SETS, ANSWER);
    s.u64(d.0);
    s.some();
    s.plain(kind::SETS);
    s.u64(p.0);
    s.list(layouts, |s, l| s.u64(l.0));
    s.array(ids, |s, i| s.u64(i.0));
}
pub fn allocate_sets_answer(r: &mut Reply, n: usize) -> Result<i32, Garbled> { made(r, ALLOCATE_SETS, n) }
/// What is at a binding of a set: a buffer or a part of it; or an image as it will be arranged, a sampler, or both.
#[derive(Clone, Copy, Debug)]
pub enum Source { Buffer { buffer: Buffer, at: u64, bytes: u64 }, Seen { view: View, sampler: Sampler, how: Arranged } }
#[derive(Clone, Copy, Debug)]
pub struct Write { pub set: Set, pub binding: u32, pub what: Descriptor, pub source: Source }
pub fn update_sets(s: &mut Stream, d: Device, all: &[Write]) {
    call(s, UPDATE_SETS, 0);
    s.u64(d.0);
    s.list(all, |s, w| {
        s.plain(kind::WRITE_SET);
        s.u64(w.set.0); s.u32(w.binding); s.u32(0); s.u32(1); s.u32(w.what as u32);
        match w.source {
            Source::Buffer { buffer, at, bytes } => { s.none(); s.count(1); s.u64(buffer.0); s.u64(at); s.u64(bytes); }
            Source::Seen { view, sampler, how } => { s.count(1); s.u64(sampler.0); s.u64(view.0); s.i32(how as i32); s.none(); }
        }
        s.none();
    });
    s.u32(0);
    s.none();
}

/// Its commands can be begun again and again.
pub fn create_command_pool(s: &mut Stream, d: Device, family: u32, id: CommandPool) { create(s, CREATE_COMMAND_POOL, d.0, id.0, |s| { s.plain(kind::COMMAND_POOL); s.u32(2); s.u32(family) }) }
pub fn create_command_pool_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_COMMAND_POOL, 1) }
pub fn destroy_command_pool(s: &mut Stream, d: Device, p: CommandPool) { destroy(s, DESTROY_COMMAND_POOL, d.0, p.0) }
pub fn allocate_commands(s: &mut Stream, d: Device, p: CommandPool, id: Commands) {
    call(s, ALLOCATE_COMMANDS, ANSWER);
    s.u64(d.0);
    s.some();
    s.plain(kind::COMMANDS);
    s.u64(p.0); s.u32(0); s.u32(1);
    s.array(&[id], |s, c| s.u64(c.0));
}
pub fn allocate_commands_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, ALLOCATE_COMMANDS, 1) }
/// To be submitted once.
pub fn begin(s: &mut Stream, c: Commands) { call(s, BEGIN_COMMANDS, ANSWER); s.u64(c.0); s.some(); s.plain(kind::BEGIN); s.u32(1); s.none() }
pub fn begin_answer(r: &mut Reply) -> Result<i32, Garbled> { result(r, BEGIN_COMMANDS) }
pub fn end(s: &mut Stream, c: Commands) { call(s, END_COMMANDS, ANSWER); s.u64(c.0) }
pub fn end_answer(r: &mut Reply) -> Result<i32, Garbled> { result(r, END_COMMANDS) }

/// `draws`: for drawing, not for computing.
pub fn bind(s: &mut Stream, c: Commands, draws: bool, p: Pipeline) { call(s, BIND_PIPELINE, 0); s.u64(c.0); s.u32(!draws as u32); s.u64(p.0) }
pub fn bind_sets(s: &mut Stream, c: Commands, draws: bool, l: PipelineLayout, sets: &[Set]) {
    call(s, BIND_SETS, 0);
    s.u64(c.0); s.u32(!draws as u32); s.u64(l.0); s.u32(0);
    s.list(sets, |s, x| s.u64(x.0));
    s.u32(0);
    s.none();
}
pub fn push(s: &mut Stream, c: Commands, l: PipelineLayout, stages: u32, data: &[u8]) {
    call(s, PUSH_CONSTANTS, 0);
    s.u64(c.0); s.u64(l.0); s.u32(stages); s.u32(0); s.u32(data.len() as u32);
    s.count(data.len());
    s.raw(data);
}
pub fn dispatch(s: &mut Stream, c: Commands, groups: [u32; 3]) { call(s, DISPATCH, 0); s.u64(c.0); for g in groups { s.u32(g) } }
/// Everything `from` wrote is there for `to`: (stages, kinds of access).
pub fn barrier(s: &mut Stream, c: Commands, from: (u32, u32), to: (u32, u32)) {
    call(s, BARRIER, 0);
    s.u64(c.0); s.u32(from.0); s.u32(to.0); s.u32(0);
    s.list(&[()], |s, _| { s.plain(kind::MEMORY_BARRIER); s.u32(from.1); s.u32(to.1) });
    for _ in 0..2 { s.u32(0); s.none(); }
}
pub fn submit(s: &mut Stream, q: Queue, c: Commands) {
    call(s, QUEUE_SUBMIT, ANSWER);
    s.u64(q.0);
    s.list(&[c], |s, c| {
        s.plain(kind::SUBMIT);
        s.u32(0); s.none(); s.none();
        s.list(&[*c], |s, c| s.u64(c.0));
        s.u32(0); s.none();
    });
    s.u64(0);
}
pub fn submit_answer(r: &mut Reply) -> Result<i32, Garbled> { result(r, QUEUE_SUBMIT) }
