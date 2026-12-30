//! The calls for pictures: images, samplers, and triangles drawn on them.
use super::{super::wire::{Garbled, Reply, Stream}, *};

objects! { Image View Sampler RenderPass Frame }

mod number {
    pub const DEVICE_FEATURES: u32 = 3;
    pub const FORMAT_PROPERTIES: u32 = 4;
    pub const BIND_IMAGE_MEMORY: u32 = 29;
    pub const IMAGE_REQUIREMENTS: u32 = 31;
    pub const CREATE_IMAGE: u32 = 54;
    pub const DESTROY_IMAGE: u32 = 55;
    pub const CREATE_VIEW: u32 = 57;
    pub const DESTROY_VIEW: u32 = 58;
    pub const CREATE_GRAPHICS_PIPELINES: u32 = 65;
    pub const CREATE_SAMPLER: u32 = 70;
    pub const DESTROY_SAMPLER: u32 = 71;
    pub const CREATE_FRAME: u32 = 80;
    pub const DESTROY_FRAME: u32 = 81;
    pub const CREATE_RENDER_PASS: u32 = 82;
    pub const DESTROY_RENDER_PASS: u32 = 83;
    pub const SET_VIEWPORT: u32 = 94;
    pub const SET_SCISSOR: u32 = 95;
    pub const SET_STENCIL_REFERENCE: u32 = 102;
    pub const BIND_INDICES: u32 = 104;
    pub const BIND_VERTICES: u32 = 105;
    pub const DRAW: u32 = 106;
    pub const DRAW_INDEXED: u32 = 107;
    pub const COPY_IMAGE: u32 = 113;
    pub const COPY_BUFFER_TO_IMAGE: u32 = 115;
    pub const COPY_IMAGE_TO_BUFFER: u32 = 116;
    pub const CLEAR_COLOR: u32 = 119;
    pub const CLEAR_DEPTH: u32 = 120;
    pub const BEGIN_PASS: u32 = 133;
    pub const END_PASS: u32 = 135;
    pub const DEVICE_FEATURES_2: u32 = 147;
    pub const IMAGE_FORMAT_PROPERTIES: u32 = 150;
}
use number::*;

mod kind {
    pub const FEATURES_2: i32 = 1_000_059_000;
    pub const DRAW_PLACES: i32 = super::super::kind::DRAW_PLACES;
    pub const IMAGE_FORMAT: i32 = 1_000_059_003;
    pub const IMAGE_FORMAT_INFO: i32 = 1_000_059_004;
    pub const EXTERNAL_IMAGE_INFO: i32 = 1_000_071_000;
    pub const EXTERNAL_IMAGE: i32 = 1_000_071_001;
    pub const SHAREABLE_IMAGE: i32 = 1_000_072_001;
    pub const IMAGE: i32 = 14;
    pub const VIEW: i32 = 15;
    pub const VERTICES: i32 = 19;
    pub const ASSEMBLY: i32 = 20;
    pub const VIEWPORT: i32 = 22;
    pub const RASTER: i32 = 23;
    pub const SAMPLES: i32 = 24;
    pub const DEPTH: i32 = 25;
    pub const BLEND: i32 = 26;
    pub const DYNAMIC: i32 = 27;
    pub const GRAPHICS_PIPELINE: i32 = 28;
    pub const SAMPLER: i32 = 31;
    pub const FRAME: i32 = 37;
    pub const RENDER_PASS: i32 = 38;
    pub const PASS_BEGIN: i32 = 43;
    pub const IMAGE_BARRIER: i32 = 45;
    pub const VIEW_USAGE: i32 = 1_000_117_002;
}

pub const STAGES_DRAW: u32 = 0x1 | 0x10;
pub const PIPELINE_TRANSFER: u32 = 0x1000;
pub const PIPELINE_ALL: u32 = 0x10000;
pub const ACCESS_TRANSFER: u32 = 0x800 | 0x1000;
pub const ACCESS_ANY: u32 = 0x8000 | 0x10000;
const ACCESS_WRITTEN: u32 = 0x10000;
pub const BUFFER_COPY: u32 = 0x1 | 0x2;
pub const BUFFER_INDICES: u32 = 0x40;
pub const BUFFER_VERTICES: u32 = 0x80;
pub const IMAGE_COPY: u32 = 0x1 | 0x2;
pub const IMAGE_SAMPLED: u32 = 0x4;
pub const IMAGE_STORAGE: u32 = 0x8;
pub const IMAGE_COLOR: u32 = 0x10;
pub const IMAGE_DEPTH: u32 = 0x20;
/// It is only there while a pass draws.
pub const IMAGE_PASSING: u32 = 0x40;
/// Its views may be of another format of the same bits.
pub const IMAGE_MUTABLE: u32 = 0x8;
pub const QUEUE_GRAPHICS: u32 = 1;
/// What a format must be able to do for a depth image: be drawn with, and be copied from and to.
pub const FORMAT_DEPTH: u32 = 0x200 | 0x4000 | 0x8000;
/// Parts of an image: its colours, its depths, and its marks.
pub const COLORS: u32 = 1;
pub const DEPTHS: u32 = 2;
pub const MARKS: u32 = 4;

/// How an image's pixels are arranged in memory: by what is done with it next. (`VkImageLayout`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Arranged { Undefined = 0, General = 1, Color = 2, Depth = 3, Read = 5, From = 6, To = 7 }

/// The features a device can have, by their place in `VkPhysicalDeviceFeatures`.
pub fn features(s: &mut Stream, d: PhysicalDevice) { call(s, DEVICE_FEATURES, ANSWER); s.u64(d.0); s.some() }
/// A bit for each.
pub fn features_answer(r: &mut Reply) -> Result<u64, Garbled> {
    if r.u32()? != DEVICE_FEATURES { return Err(Garbled); }
    r.some()?;
    let mut all = 0;
    for f in 0..FEATURES { if r.u32()? != 0 { all |= 1 << f; } }
    Ok(all)
}

/// Whether the device has `shaderDrawParameters` ([`DRAW_PLACES`]). It takes one with Vulkan 1.1.
pub fn draw_places(s: &mut Stream, d: PhysicalDevice) {
    call(s, DEVICE_FEATURES_2, ANSWER);
    s.u64(d.0);
    s.some();
    s.i32(kind::FEATURES_2);
    s.some();
    s.plain(kind::DRAW_PLACES);
}
pub fn draw_places_answer(r: &mut Reply) -> Result<bool, Garbled> {
    if r.u32()? != DEVICE_FEATURES_2 { return Err(Garbled); }
    r.some()?;
    if r.i32()? != kind::FEATURES_2 { return Err(Garbled); }
    r.some()?;
    if r.i32()? != kind::DRAW_PLACES { return Err(Garbled); }
    r.exactly(0)?;
    let there = r.u32()? != 0;
    r.skip(FEATURES)?;
    Ok(there)
}

/// What images of a format can be used for.
pub fn format(s: &mut Stream, d: PhysicalDevice, format: u32) { call(s, FORMAT_PROPERTIES, ANSWER); s.u64(d.0); s.u32(format); s.some() }
pub fn format_answer(r: &mut Reply) -> Result<u32, Garbled> {
    if r.u32()? != FORMAT_PROPERTIES { return Err(Garbled); }
    r.some()?;
    let (_linear, optimal, _buffer) = (r.u32()?, r.u32()?, r.u32()?);
    Ok(optimal)
}

/// What an image is to be: its format, what it is for, flags, and how many samples a pixel has.
#[derive(Clone, Copy)]
pub struct Kind { pub format: u32, pub usage: u32, pub flags: u32, pub samples: u32 }
/// Whether the memory of such images can be shared this `way`.
pub fn image_shareable(s: &mut Stream, d: PhysicalDevice, k: Kind, way: u32) {
    call(s, IMAGE_FORMAT_PROPERTIES, ANSWER);
    s.u64(d.0);
    s.some();
    s.i32(kind::IMAGE_FORMAT_INFO);
    s.some();
    s.plain(kind::EXTERNAL_IMAGE_INFO);
    s.u32(way);
    s.u32(k.format); s.i32(1); s.i32(0); s.u32(k.usage); s.u32(k.flags);
    s.some();
    s.i32(kind::IMAGE_FORMAT);
    s.some();
    s.plain(kind::EXTERNAL_IMAGE);
}
/// (Images that cannot be shared so are an error of the call.) `samples`: so many must be possible.
/// How many sizes it can have.
pub fn image_shareable_answer(r: &mut Reply, samples: u32) -> Result<Option<u32>, Garbled> {
    let how = result(r, IMAGE_FORMAT_PROPERTIES)?;
    r.some()?;
    if r.i32()? != kind::IMAGE_FORMAT { return Err(Garbled); }
    r.some()?;
    if r.i32()? != kind::EXTERNAL_IMAGE { return Err(Garbled); }
    r.exactly(0)?;
    let what = r.u32()?;
    // (Which kinds of memory go with it and can be brought back; the format; how large it can be, in how many sizes and layers.)
    r.skip(2 + 1 + 3)?;
    let levels = r.u32()?;
    r.skip(1)?;
    let can = r.u32()?;
    r.skip(2)?;
    Ok((how == 0 && what & EXPORTABLE != 0 && can & samples != 0).then_some(levels))
}

/// An image in so many sizes, whose memory may be shared one `way` if there is one.
pub fn create_image(s: &mut Stream, d: Device, size: (u32, u32), levels: u32, k: Kind, way: Option<u32>, id: Image) {
    create(s, CREATE_IMAGE, d.0, id.0, |s| {
        s.i32(kind::IMAGE);
        match way { None => s.none(), Some(w) => { s.some(); s.plain(kind::SHAREABLE_IMAGE); s.u32(w); } }
        s.u32(k.flags); s.i32(1); s.u32(k.format);
        for v in [size.0, size.1, 1] { s.u32(v); }
        // One layer; arranged as the device likes it.
        for v in [levels, 1, k.samples, 0] { s.u32(v); }
        s.u32(k.usage); s.u32(0); s.u32(0); s.none(); s.i32(Arranged::Undefined as i32);
    });
}
pub fn create_image_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_IMAGE, 1) }
pub fn destroy_image(s: &mut Stream, d: Device, i: Image) { destroy(s, DESTROY_IMAGE, d.0, i.0) }
pub fn image_requirements(s: &mut Stream, d: Device, i: Image) { call(s, IMAGE_REQUIREMENTS, ANSWER); s.u64(d.0); s.u64(i.0); s.some() }
pub fn image_requirements_answer(r: &mut Reply) -> Result<(u64, u64, u32), Garbled> { wants(r, IMAGE_REQUIREMENTS) }
pub fn bind_image(s: &mut Stream, d: Device, i: Image, m: Memory, at: u64) { call(s, BIND_IMAGE_MEMORY, ANSWER); s.u64(d.0); s.u64(i.0); s.u64(m.0); s.u64(at) }
pub fn bind_image_answer(r: &mut Reply) -> Result<i32, Garbled> { result(r, BIND_IMAGE_MEMORY) }

/// All sizes there are (`VK_REMAINING_MIP_LEVELS`), one layer.
fn whole(s: &mut Stream, parts: u32) { for v in [parts, 0, u32::MAX, 0, 1] { s.u32(v); } }

/// These parts of an image seen as `format`, for `usage`.
pub fn create_view(s: &mut Stream, d: Device, i: Image, format: u32, usage: u32, parts: u32, id: View) {
    create(s, CREATE_VIEW, d.0, id.0, |s| {
        s.i32(kind::VIEW);
        s.some();
        s.plain(kind::VIEW_USAGE);
        s.u32(usage);
        s.u32(0); s.u64(i.0); s.i32(1); s.u32(format);
        for _ in 0..4 { s.u32(0); }
        whole(s, parts);
    });
}
pub fn create_view_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_VIEW, 1) }
pub fn destroy_view(s: &mut Stream, d: Device, v: View) { destroy(s, DESTROY_VIEW, d.0, v.0) }

/// `linear`: mixed of the pixels around, and then of the two sizes that are nearest; `wrap`: `VkSamplerAddressMode` in each direction. Outside there is nothing.
pub fn create_sampler(s: &mut Stream, d: Device, linear: [bool; 2], wrap: [u32; 2], id: Sampler) {
    create(s, CREATE_SAMPLER, d.0, id.0, |s| {
        s.plain(kind::SAMPLER);
        s.u32(0);
        for v in [linear[0] as u32, linear[0] as u32, linear[1] as u32, wrap[0], wrap[1], 2] { s.u32(v); }
        s.f32(0.0); s.u32(0); s.f32(1.0); s.u32(0); s.u32(0);
        // Whatever sizes there are. (`VK_LOD_CLAMP_NONE`)
        s.f32(0.0); s.f32(1000.0);
        s.u32(0); s.u32(0);
    });
}
pub fn create_sampler_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_SAMPLER, 1) }
pub fn destroy_sampler(s: &mut Stream, d: Device, x: Sampler) { destroy(s, DESTROY_SAMPLER, d.0, x.0) }

/// Drawing on images of `colors`, and a depth image of `depth` if there is one; each (format, whether it is cleared first). For the
/// marks of the depth image, if it has them, whether they are. `samples`: if there are more than one for a pixel, as many images of the same
/// colours at the end get their mean, and they are kept only if `kept`.
pub fn create_render_pass(s: &mut Stream, d: Device, colors: &[(u32, bool)], depth: Option<(u32, bool, Option<bool>)>, samples: u32, kept: bool, id: RenderPass) {
    // (0: kept, 1: cleared or forgotten, 2: whatever is there; without marks nobody cares about them, before and after.)
    let on = |((format, clear, marks), how): ((u32, bool, Option<bool>), Arranged)| {
        let last = !kept as u32;
        let (first_mark, last_mark) = marks.map_or((2, 1), |clear| (clear as u32, last));
        ([format, samples, clear as u32, last, first_mark, last_mark], how)
    };
    let mut all: Vec<_> = colors.iter().map(|c| on(((c.0, c.1, None), Arranged::Color))).collect();
    all.extend(depth.map(|d| on((d, Arranged::Depth))));
    let (n, mean) = (colors.len() as u32, all.len() as u32);
    if samples > 1 { all.extend(colors.iter().map(|c| ([c.0, 1, 2, 0, 2, 1], Arranged::Color))); }
    create(s, CREATE_RENDER_PASS, d.0, id.0, |s| {
        s.plain(kind::RENDER_PASS);
        s.u32(0);
        s.list(&all, |s, (numbers, how)| {
            s.u32(0);
            for v in numbers { s.u32(*v); }
            s.i32(*how as i32); s.i32(*how as i32);
        });
        s.list(&[()], |s, _| {
            s.u32(0); s.u32(0);
            s.u32(0); s.none();
            let from = |first: u32| -> Vec<u32> { (first..first + n).collect() };
            s.list(&from(0), |s, i| { s.u32(*i); s.i32(Arranged::Color as i32) });
            if samples > 1 { s.array(&from(mean), |s, i| { s.u32(*i); s.i32(Arranged::Color as i32) }); } else { s.none(); }
            if depth.is_some() { s.some(); s.u32(n); s.i32(Arranged::Depth as i32); } else { s.none(); }
            s.u32(0); s.none();
        });
        s.u32(0); s.none();
    });
}
pub fn create_render_pass_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_RENDER_PASS, 1) }
pub fn destroy_render_pass(s: &mut Stream, d: Device, p: RenderPass) { destroy(s, DESTROY_RENDER_PASS, d.0, p.0) }

/// The images a pass draws on, all of one size.
pub fn create_frame(s: &mut Stream, d: Device, p: RenderPass, on: &[View], size: (u32, u32), id: Frame) {
    create(s, CREATE_FRAME, d.0, id.0, |s| {
        s.plain(kind::FRAME);
        s.u32(0); s.u64(p.0);
        s.list(on, |s, v| s.u64(v.0));
        for v in [size.0, size.1, 1] { s.u32(v); }
    });
}
pub fn create_frame_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_FRAME, 1) }
pub fn destroy_frame(s: &mut Stream, d: Device, f: Frame) { destroy(s, DESTROY_FRAME, d.0, f.0) }

/// Everything fixed about a draw, in Vulkan's numbers.
pub struct Fixed<'a> {
    /// The vertex and the fragment shader, by their entry points.
    pub stages: [(Module, &'a str); 2],
    /// (stride, the next one for every copy).
    pub buffers: &'a [(u32, bool)],
    /// (location, buffer, format, offset).
    pub attributes: &'a [(u32, u32, u32, u32)],
    pub strip: bool, pub cull: u32, pub clockwise: bool,
    /// None: it is not looked at and stays. (compare, write)
    pub depth: Option<(u32, bool)>,
    /// What is done with marks, for triangles that show their front and their back: in each (fail, pass, depth fail, compare), then the bits
    /// that are compared and those that change.
    pub stencil: Option<([[u32; 4]; 2], u32, u32)>,
    /// Whether the pass has a depth image, though.
    pub with_depth: bool,
    /// None: replaced. Factors of the colour that comes and the one that is there, then those of their alphas.
    pub blend: Option<[u32; 4]>,
    /// For each image of colours whether the fragment shader gives one.
    pub colors: &'a [bool],
    pub samples: u32,
}
pub fn create_graphics(s: &mut Stream, d: Device, f: &Fixed, l: PipelineLayout, p: RenderPass, id: Pipeline) {
    call(s, CREATE_GRAPHICS_PIPELINES, ANSWER);
    s.u64(d.0);
    s.u64(0);
    s.list(&[()], |s, _| {
        s.plain(kind::GRAPHICS_PIPELINE);
        s.u32(0);
        s.list(&[(1, f.stages[0]), (0x10, f.stages[1])], |s, &(stage, (m, entry))| { s.plain(super::kind::SHADER_STAGE); s.u32(0); s.u32(stage); s.u64(m.0); s.text(entry); s.none() });
        let head = |s: &mut Stream, kind| { s.some(); s.plain(kind); s.u32(0) };
        head(s, kind::VERTICES);
        s.u32(f.buffers.len() as u32);
        s.count(f.buffers.len());
        for (i, b) in f.buffers.iter().enumerate() { s.u32(i as u32); s.u32(b.0); s.u32(b.1 as u32); }
        s.list(f.attributes, |s, a| { for v in [a.0, a.1, a.2, a.3] { s.u32(v); } });
        head(s, kind::ASSEMBLY);
        s.u32(if f.strip { 4 } else { 3 }); s.u32(0);
        s.none();
        // One viewport and one scissor, which are said when drawing.
        head(s, kind::VIEWPORT);
        for _ in 0..2 { s.u32(1); s.none(); }
        head(s, kind::RASTER);
        for v in [0, 0, 0, f.cull, f.clockwise as u32, 0] { s.u32(v); }
        for v in [0.0, 0.0, 0.0, 1.0] { s.f32(v); }
        head(s, kind::SAMPLES);
        s.u32(f.samples); s.u32(0); s.f32(0.0); s.none(); s.u32(0); s.u32(0);
        if f.with_depth {
            head(s, kind::DEPTH);
            let (compare, write) = f.depth.unwrap_or((0, false));
            for v in [f.depth.is_some() as u32, write as u32, compare, 0, f.stencil.is_some() as u32] { s.u32(v); }
            // (The draw's own mark is said when drawing.)
            let (sides, read, write) = f.stencil.unwrap_or_default();
            for v in sides.iter().flat_map(|side| side.iter().chain([&read, &write, &0])) { s.u32(*v); }
            s.f32(0.0); s.f32(1.0);
        } else { s.none(); }
        head(s, kind::BLEND);
        s.u32(0); s.u32(3);
        s.list(f.colors, |s, given| {
            let [a, b, c, d] = f.blend.unwrap_or([1, 0, 1, 0]);
            for v in [f.blend.is_some() as u32, a, b, 0, c, d, 0, if *given { 0xF } else { 0 }] { s.u32(v); }
        });
        s.array(&[0.0; 4], |s, v| s.f32(*v));
        head(s, kind::DYNAMIC);
        s.list(if f.stencil.is_some() { &[0, 1, 8][..] } else { &[0, 1] }, |s, v| s.i32(*v));
        s.u64(l.0); s.u64(p.0); s.u32(0);
        s.u64(0); s.i32(-1);
    });
    s.none();
    s.array(&[id], |s, p| s.u64(p.0));
}
pub fn create_graphics_answer(r: &mut Reply) -> Result<i32, Garbled> { made(r, CREATE_GRAPHICS_PIPELINES, 1) }

/// x, y, width and height.
pub type Rect = (u32, u32, u32, u32);
fn rect(s: &mut Stream, a: Rect) { for v in [a.0, a.1, a.2, a.3] { s.u32(v); } }
/// `clear`: what is there first, where the pass clears.
pub fn begin_pass(s: &mut Stream, c: Commands, p: RenderPass, f: Frame, area: Rect, colors: &[[f32; 4]], depth: Option<(f32, u8)>) {
    call(s, BEGIN_PASS, 0);
    s.u64(c.0);
    s.some();
    s.plain(kind::PASS_BEGIN);
    s.u64(p.0); s.u64(f.0);
    rect(s, area);
    let n = colors.len() + depth.is_some() as usize;
    s.u32(n as u32);
    s.count(n);
    for c in colors { s.u32(0); numbers(s, *c); }
    if let Some((z, mark)) = depth { s.u32(1); s.f32(z); s.u32(mark.into()); }
    s.i32(0);
}
/// A `VkClearColorValue` of floats.
fn numbers(s: &mut Stream, v: [f32; 4]) { s.u32(0); s.array(&v, |s, v| s.f32(*v)) }
pub fn end_pass(s: &mut Stream, c: Commands) { call(s, END_PASS, 0); s.u64(c.0) }
/// x, y, width, height, near and far.
pub fn viewport(s: &mut Stream, c: Commands, v: [f32; 6]) { call(s, SET_VIEWPORT, 0); s.u64(c.0); s.u32(0); s.list(&[v], |s, v| for v in v { s.f32(*v) }) }
pub fn scissor(s: &mut Stream, c: Commands, a: Rect) { call(s, SET_SCISSOR, 0); s.u64(c.0); s.u32(0); s.list(&[a], |s, a| rect(s, *a)) }
/// The mark of the draws from here on, for both sides.
pub fn mark(s: &mut Stream, c: Commands, m: u8) { call(s, SET_STENCIL_REFERENCE, 0); s.u64(c.0); s.u32(3); s.u32(m.into()) }
pub fn bind_vertices(s: &mut Stream, c: Commands, all: &[(Buffer, u64)]) { call(s, BIND_VERTICES, 0); s.u64(c.0); s.u32(0); s.list(all, |s, b| s.u64(b.0.0)); s.array(all, |s, b| s.u64(b.1)) }
pub fn bind_indices(s: &mut Stream, c: Commands, b: Buffer, at: u64, wide: bool) { call(s, BIND_INDICES, 0); s.u64(c.0); s.u64(b.0); s.u64(at); s.u32(wide as u32) }
pub fn draw(s: &mut Stream, c: Commands, vertices: u32, copies: u32, first: u32, first_copy: u32) { call(s, DRAW, 0); s.u64(c.0); for v in [vertices, copies, first, first_copy] { s.u32(v); } }
pub fn draw_indexed(s: &mut Stream, c: Commands, indices: u32, copies: u32, first: u32, base: i32, first_copy: u32) { call(s, DRAW_INDEXED, 0); s.u64(c.0); for v in [indices, copies, first] { s.u32(v); } s.i32(base); s.u32(first_copy) }

/// Rows of pixels, one after another from `at` on in the buffer, and their place in one of the image's levels.
fn copied(s: &mut Stream, at: u64, area: Rect, part: u32, level: u32) {
    s.list(&[()], |s, _| {
        s.u64(at); s.u32(0); s.u32(0);
        for v in [part, level, 0, 1, area.0, area.1, 0, area.2, area.3, 1] { s.u32(v); }
    });
}
/// The image is arranged as [`Arranged::To`].
pub fn copy_in(s: &mut Stream, c: Commands, from: Buffer, at: u64, to: Image, area: Rect, part: u32, level: u32) { call(s, COPY_BUFFER_TO_IMAGE, 0); s.u64(c.0); s.u64(from.0); s.u64(to.0); s.i32(Arranged::To as i32); copied(s, at, area, part, level) }
/// The image is arranged as [`Arranged::From`].
pub fn copy_out(s: &mut Stream, c: Commands, from: Image, area: Rect, to: Buffer, at: u64, part: u32, level: u32) { call(s, COPY_IMAGE_TO_BUFFER, 0); s.u64(c.0); s.u64(from.0); s.i32(Arranged::From as i32); s.u64(to.0); copied(s, at, area, part, level) }
/// Colours from a part of one image, arranged as [`Arranged::From`], to a place in another, arranged as [`Arranged::To`]; each in one of its levels.
pub fn copy(s: &mut Stream, c: Commands, from: (Image, u32), area: Rect, to: (Image, u32), at: (u32, u32)) {
    call(s, COPY_IMAGE, 0);
    s.u64(c.0); s.u64(from.0.0); s.i32(Arranged::From as i32); s.u64(to.0.0); s.i32(Arranged::To as i32);
    s.list(&[()], |s, _| for v in [COLORS, from.1, 0, 1, area.0, area.1, 0, COLORS, to.1, 0, 1, at.0, at.1, 0, area.2, area.3, 1] { s.u32(v); });
}
/// All of an image that is arranged as [`Arranged::To`].
pub fn clear_color(s: &mut Stream, c: Commands, i: Image, v: [f32; 4]) { call(s, CLEAR_COLOR, 0); s.u64(c.0); s.u64(i.0); s.i32(Arranged::To as i32); s.some(); numbers(s, v); s.list(&[()], |s, _| whole(s, COLORS)) }
/// Marks, if they are among the `parts`, become 0.
pub fn clear_depth(s: &mut Stream, c: Commands, i: Image, z: f32, parts: u32) { call(s, CLEAR_DEPTH, 0); s.u64(c.0); s.u64(i.0); s.i32(Arranged::To as i32); s.some(); s.f32(z); s.u32(0); s.list(&[()], |s, _| whole(s, parts)) }

/// An image, its parts, and how it was and is to be arranged.
pub type Rearranged = (Image, u32, Arranged, Arranged);
/// The same as [`barrier`], and everything done to the images before is there for whatever comes after.
pub fn arrange(s: &mut Stream, c: Commands, from: (u32, u32), to: (u32, u32), images: &[Rearranged]) {
    call(s, BARRIER, 0);
    s.u64(c.0); s.u32(from.0); s.u32(to.0); s.u32(0);
    s.list(&[()], |s, _| { s.plain(super::kind::MEMORY_BARRIER); s.u32(from.1); s.u32(to.1) });
    s.u32(0); s.none();
    s.list(images, |s, &(i, parts, was, now)| {
        s.plain(kind::IMAGE_BARRIER);
        s.u32(ACCESS_WRITTEN); s.u32(ACCESS_ANY);
        s.i32(was as i32); s.i32(now as i32);
        s.u32(u32::MAX); s.u32(u32::MAX);
        s.u64(i.0);
        whole(s, parts);
    });
}
