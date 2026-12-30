//! Pipelines with shaders of a program's own: drawing triangles, and computing.
//!
//! A pipeline puts together shaders, the resources they want (its [`Layout`]) and everything fixed about a draw. It is
//! checked whole when it is made: every resource a shader uses is in the layout as the shader uses it, every input of the
//! vertex shader comes from a buffer, every input of the fragment shader is an output of the vertex shader. After that it
//! does not change. A [`Group`] holds the resources of one set of a layout. A [`Pass`] of draws and a [`Dispatch`] are
//! checked again with the images and buffers as they are at the moment, before anything is done.
//!
//! The conventions are Vulkan's, so that shaders and vertices are the same on a GPU: clip space with depth from 0 to 1 and y
//! downwards, the pixel's centre at a half, 8 bits of a pixel's fraction in corners, the top-left rule, the first corner of a
//! triangle for what is `flat`.
//!
//! Shaders write to copies, which take the places of the images and buffers when the whole of it is done. A shader that does
//! not come to its end changes nothing.
use super::{buffers::{BufferHandle, BufferPool, Usage}, render::{Area, ColorSpace, Filter}, resources::{ImageHandle, ImagePool}, shader::{Binding, BuiltIn, Fault, Number, Port, Resource, Shader}, spirv::Stage, state::ImageState, Format, SoftwareQueue, SubmitError};
use alloc::{sync::Arc, vec::Vec};

mod draw;
mod world;

/// Most draws of a pass, most vertices or indices and most copies of one draw.
pub const MAX_DRAWS: usize = 4096;
pub const MAX_VERTICES: u32 = 1 << 24;
/// Most pixels along a side of an image that is drawn on.
pub const MAX_SIDE: u32 = 16384;
/// Most images of colours a pass draws on.
pub const MAX_TARGETS: usize = 4;
/// Most workgroups in one direction.
pub const MAX_GROUPS: u32 = 65535;
/// Sets are numbered from 0 to 3.
pub const MAX_SETS: u32 = 4;
/// Offsets of uniform and storage buffers are multiples of this.
pub const OFFSET_ALIGN: usize = 16;
/// Steps the shaders of one submission may take together, if the queue was told nothing else; and one invocation of them.
pub const STEPS: u64 = 1 << 32;
pub const INVOCATION_STEPS: u64 = 1 << 22;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The shader is for another stage.
    Stage,
    /// A shader's resource is not in the layout, or not as it uses it; or the layout names a place twice.
    Layout { set: u32, binding: u32 },
    /// The resources of a group are not those of its set.
    Group { set: u32, binding: u32 },
    /// An input at this location that nothing gives, or that is of another kind.
    Input { location: u32 },
    /// An output at a location that is not there, or that is not four floats.
    Output { location: u32 },
    /// The vertex shader gives no position.
    Position,
    PushConstants,
    /// A vertex shader that writes to memory.
    VertexWrites,
    /// A stride, offset or alignment.
    Range,
    Limit, Allocation,
}

/// What a draw or dispatch was refused for, or ended by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunError {
    /// `draw`: which one of the pass.
    Submit { draw: usize, error: SubmitError },
    /// No group for this set, or one made for another layout.
    NoGroup { draw: usize, set: u32 },
    /// Vertices, indices, copies or workgroups outside what there is.
    Range { draw: usize },
    /// The pipeline draws on images of another format, or wants a depth image of the target's size.
    Target { draw: usize },
    /// The same image or buffer is written and used in another way, too.
    Aliased { draw: usize },
    /// A shader did not come to its end. Nothing was changed.
    Shader { draw: usize, fault: Fault },
    Allocation,
}

// --- Resources.

/// What is at a set and binding of a layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Uniform, Storage { write: bool }, Texture, Sampler, TextureAndSampler,
    /// Of this format, if the shader says one: [`Format::Rgba8`] or [`Format::Rgba16F`].
    Image(Option<Format>) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub set: u32, pub binding: u32, pub kind: Kind,
    /// Least bytes of a buffer.
    pub bytes: u32,
}
impl From<&Binding> for Slot {
    fn from(b: &Binding) -> Self {
        let (kind, bytes) = match b.resource {
            Resource::Uniform { bytes } => (Kind::Uniform, bytes),
            Resource::Storage { bytes, write } => (Kind::Storage { write }, bytes),
            Resource::Texture => (Kind::Texture, 0),
            Resource::Sampler => (Kind::Sampler, 0),
            Resource::TextureAndSampler => (Kind::TextureAndSampler, 0),
            Resource::Image { format, .. } => (Kind::Image(format), 0),
        };
        Self { set: b.set, binding: b.binding, kind, bytes }
    }
}

/// The resources and push constants of a pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout { slots: Vec<Slot>, push: u32 }
impl Layout {
    pub fn new(slots: &[Slot], push: u32) -> Result<Self, Error> {
        if push > super::shader::MAX_PUSH || !push.is_multiple_of(4) { return Err(Error::PushConstants); }
        let mut all: Vec<Slot> = Vec::new();
        all.try_reserve_exact(slots.len()).map_err(|_| Error::Allocation)?;
        for &s in slots {
            if s.set >= MAX_SETS || all.iter().any(|o| (o.set, o.binding) == (s.set, s.binding)) { return Err(Error::Layout { set: s.set, binding: s.binding }); }
            if all.len() >= super::shader::MAX_BINDINGS { return Err(Error::Limit); }
            all.push(s);
        }
        all.sort_by_key(|s| (s.set, s.binding));
        Ok(Self { slots: all, push })
    }
    /// Just what these shaders want.
    pub fn of(shaders: &[&Shader]) -> Result<Self, Error> {
        let mut all: Vec<Slot> = Vec::new();
        for b in shaders.iter().flat_map(|s| s.bindings()) {
            let new = Slot::from(b);
            match all.iter_mut().find(|o| (o.set, o.binding) == (new.set, new.binding)) {
                None => all.push(new),
                Some(old) => {
                    old.kind = match (old.kind, new.kind) { (Kind::Storage { write: a }, Kind::Storage { write: b }) => Kind::Storage { write: a || b }, (a, b) if a == b => a, _ => return Err(Error::Layout { set: new.set, binding: new.binding }) };
                    old.bytes = old.bytes.max(new.bytes);
                }
            }
        }
        Self::new(&all, shaders.iter().map(|s| s.push_bytes().next_multiple_of(4)).max().unwrap_or(0))
    }
    pub fn slots(&self) -> &[Slot] { &self.slots }
    pub fn push_bytes(&self) -> u32 { self.push }
    fn set(&self, set: u32) -> &[Slot] { let from = self.slots.partition_point(|s| s.set < set); let to = self.slots.partition_point(|s| s.set <= set); &self.slots[from..to] }

    /// Which slot each of a shader's resources is.
    fn admits(&self, s: &Shader) -> Result<Vec<u16>, Error> {
        if s.push_bytes() > self.push { return Err(Error::PushConstants); }
        s.bindings().iter().map(|b| {
            let (want, no) = (Slot::from(b), Error::Layout { set: b.set, binding: b.binding });
            let i = self.slots.iter().position(|o| (o.set, o.binding) == (b.set, b.binding)).ok_or(no)?;
            let have = self.slots[i];
            let fits = match (have.kind, want.kind) { (Kind::Storage { write: may }, Kind::Storage { write }) => may || !write, (a, b) => a == b };
            if fits && have.bytes >= want.bytes { Ok(i as u16) } else { Err(no) }
        }).collect()
    }
}

/// What a sampler does beyond a texture's edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wrap { #[default] Edge, Repeat, Mirror,
    /// Nothing: a clear pixel.
    Border }
/// How a texture is read: between its pixels, beyond its edge, and `between` two of its sizes, if it has more than one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sampler { pub filter: Filter, pub wrap: [Wrap; 2], pub between: Filter }
impl Sampler {
    /// Between sizes as between pixels.
    pub const fn new(filter: Filter, wrap: Wrap) -> Self { Self { filter, wrap: [wrap; 2], between: filter } }
}

/// One resource of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    /// `bytes` of a buffer from `offset` on; `None`: to its end.
    Buffer { buffer: BufferHandle, offset: usize, bytes: Option<usize> },
    /// [`ColorSpace::Srgb`]: the shader sees light, whatever the image's encoding; `Encoded`: the numbers as they are.
    Texture(ImageHandle, ColorSpace),
    Sampler(Sampler),
    TextureAndSampler(ImageHandle, ColorSpace, Sampler),
    /// For reading and writing pixels by their place, as numbers.
    Image(ImageHandle),
}

/// The resources of one set, for every pipeline whose layout has the same slots in that set.
#[derive(Debug)]
pub struct Group { set: u32, slots: Vec<Slot>, bound: Vec<Bound> }
impl Group {
    /// One resource for every slot of `set`, by its binding.
    pub fn new(layout: &Layout, set: u32, resources: &[(u32, Bound)], buffers: &BufferPool) -> Result<Self, Error> {
        let slots = layout.set(set);
        if let Some(r) = resources.iter().find(|r| !slots.iter().any(|s| s.binding == r.0)) { return Err(Error::Group { set, binding: r.0 }); }
        if set >= MAX_SETS { return Err(Error::Limit); }
        let mut bound = Vec::new();
        for s in slots {
            let no = Error::Group { set, binding: s.binding };
            let mut of = resources.iter().filter(|r| r.0 == s.binding);
            let (Some(&(_, b)), None) = (of.next(), of.next()) else { return Err(no) };
            match (s.kind, b) {
                (Kind::Uniform | Kind::Storage { .. }, Bound::Buffer { .. }) => { part(buffers, b, *s).ok_or(no)?; }
                (Kind::Texture, Bound::Texture(..)) | (Kind::Sampler, Bound::Sampler(_)) | (Kind::TextureAndSampler, Bound::TextureAndSampler(..)) | (Kind::Image(_), Bound::Image(_)) => {}
                _ => return Err(no),
            }
            bound.push(b);
        }
        Ok(Self { set, slots: slots.to_vec(), bound })
    }
}

/// The part of a buffer that is bound to a slot, if it is still there and long enough.
fn part(buffers: &BufferPool, b: Bound, slot: Slot) -> Option<(BufferHandle, usize, usize)> {
    let Bound::Buffer { buffer, offset, bytes } = b else { return None };
    let desc = buffers.descriptor(buffer).ok()?;
    let usage = if slot.kind == Kind::Uniform { Usage::UNIFORM } else { Usage::STORAGE };
    let len = match bytes { Some(b) => b, None => desc.bytes.checked_sub(offset)? };
    let end = offset.checked_add(len)?;
    (desc.usage.has(usage) && offset.is_multiple_of(OFFSET_ALIGN) && len.is_multiple_of(4) && len > 0 && len >= slot.bytes as usize && end <= desc.bytes).then_some((buffer, offset, len))
}

// --- Pipelines.

/// Numbers of a vertex in a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexFormat {
    /// One to four 32-bit numbers.
    Float(u8), Int(u8), Uint(u8),
    /// Four bytes: from 0 to 1, from -1 to 1, or as they are.
    Unorm8x4, Snorm8x4, Uint8x4,
    /// Two 16-bit numbers.
    Unorm16x2, Snorm16x2, Float16x2,
}
impl VertexFormat {
    /// Bytes of it, if there is such a format.
    pub fn bytes(self) -> Option<u32> { self.parts().map(|p| p.0) }
    /// Bytes, how many numbers, and what they are to a shader. `None` for a count that does not exist.
    fn parts(self) -> Option<(u32, u32, Number)> {
        let words = |n: u8, k| (1..=4).contains(&n).then_some((4 * u32::from(n), u32::from(n), k));
        match self {
            Self::Float(n) => words(n, Number::Float), Self::Int(n) => words(n, Number::Int), Self::Uint(n) => words(n, Number::Uint),
            Self::Unorm8x4 | Self::Snorm8x4 => Some((4, 4, Number::Float)), Self::Uint8x4 => Some((4, 4, Number::Uint)),
            Self::Unorm16x2 | Self::Snorm16x2 | Self::Float16x2 => Some((4, 2, Number::Float)),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attribute { pub location: u32, pub offset: u32, pub format: VertexFormat }
/// Vertices in a buffer, `stride` bytes from one to the next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexBuffer { pub stride: u32,
    /// The next one for every copy drawn, not for every vertex.
    pub per_copy: bool, pub attributes: Vec<Attribute> }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Topology { #[default] Triangles, Strip }
/// Which triangles are left out, by how their corners go round on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cull { #[default] None, Front, Back }
/// How the corners of a triangle go round that shows its front, as it is seen on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Front { #[default] CounterClockwise, Clockwise }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare { Never, Less, Equal, LessEqual, Greater, NotEqual, GreaterEqual, Always }
/// A pixel is drawn if its depth compares so with what is there, and leaves its own if `write`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Depth { pub compare: Compare, pub write: bool }
/// What happens to a pixel's mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StencilOp { #[default] Keep, Zero,
    /// It becomes the draw's own.
    Replace,
    /// One more, or one less, until there is no more.
    IncrementClamp, DecrementClamp,
    /// Every bit of it the other way.
    Invert,
    /// One more, or one less: after 255 comes 0.
    IncrementWrap, DecrementWrap }
/// What a triangle does with marks. A pixel is drawn if the draw's mark compares so with the one that is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StencilFace { pub compare: Compare,
    /// If it does not; if it does, and the depth does not; and if both do.
    pub fail: StencilOp, pub depth_fail: StencilOp, pub pass: StencilOp }
impl StencilFace {
    /// Drawn everywhere, and no mark changes.
    pub const NONE: Self = Self { compare: Compare::Always, fail: StencilOp::Keep, depth_fail: StencilOp::Keep, pass: StencilOp::Keep };
}
/// A mark for every pixel, a number of 8 bits beside its depth, says where is drawn. `front` and `back`: for triangles that show that side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stencil { pub front: StencilFace, pub back: StencilFace,
    /// The bits that are compared, and those that change.
    pub read: u8, pub write: u8 }
impl Stencil {
    /// The same for both sides, and with all bits.
    pub fn both(how: StencilFace) -> Self { Self { front: how, back: how, read: 255, write: 255 } }
}
/// How a colour goes over what is there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorBlend {
    #[default] Replace,
    /// By its alpha, which its colour was not multiplied by.
    Over,
    /// By its alpha, which its colour was multiplied by.
    Premultiplied,
    /// Added.
    Add,
}

/// At how many places of each pixel a triangle is looked at. With four its edges are smooth, for little more work: the fragment shader still
/// gives one colour for a pixel, which the places inside have. (They are Vulkan's: 6,2 14,6 2,10 10,14 of 16.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Samples { #[default] One, Four }
impl Samples { pub const fn count(self) -> usize { match self { Samples::One => 1, Samples::Four => 4 } } }

/// The fixed part of drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawing {
    pub buffers: Vec<VertexBuffer>, pub topology: Topology, pub cull: Cull, pub front: Front, pub depth: Option<Depth>, pub stencil: Option<Stencil>, pub blend: ColorBlend,
    /// [`ColorSpace::Srgb`]: the fragment shader gives light, which is mixed as light and encoded as the image has it.
    /// `Encoded`: it gives the image's numbers. (In an image of floats that is the same.)
    pub space: ColorSpace,
    pub format: Format,
    /// The images of colours beside the first, for what the fragment shader gives at location 1, 2 and 3: the format of each, and how it gives
    /// that one's colours. All of them are blended the same way; one that the shader gives nothing for stays as it is.
    pub others: Vec<(Format, ColorSpace)>,
    /// The same for all pipelines of a [`Pass`].
    pub samples: Samples,
}
impl Drawing {
    /// Triangles that replace what is there, without vertex buffers and depth.
    pub fn new(format: Format) -> Self {
        Self { buffers: Vec::new(), topology: Topology::Triangles, cull: Cull::None, front: Front::CounterClockwise, depth: None, stencil: None, blend: ColorBlend::Replace, space: ColorSpace::Encoded, format, others: Vec::new(), samples: Samples::One }
    }
}

/// A word that a vertex shader leaves and a fragment shader finds.
#[derive(Clone, Copy, Debug)]
struct Link { from: u32, to: u32, blend: super::shader::Blend }
/// A number of a vertex: from which buffer, where in it, and its register.
#[derive(Clone, Copy, Debug)]
struct Fetch { buffer: usize, offset: u32, format: VertexFormat, port: Port }

pub struct RenderPipeline { layout: Arc<Layout>, vertex: Arc<Shader>, fragment: Arc<Shader>, slots: [Vec<u16>; 2], how: Drawing, links: Vec<Link>, fetches: Vec<Fetch>, position: u32 }

impl RenderPipeline {
    pub fn new(layout: Arc<Layout>, vertex: Arc<Shader>, fragment: Arc<Shader>, how: Drawing) -> Result<Self, Error> {
        if vertex.stage() != Stage::Vertex || fragment.stage() != Stage::Fragment { return Err(Error::Stage); }
        let slots = [layout.admits(&vertex)?, layout.admits(&fragment)?];
        if vertex.bindings().iter().any(|b| matches!(b.resource, Resource::Storage { write: true, .. } | Resource::Image { write: true, .. })) { return Err(Error::VertexWrites); }
        let position = vertex.gives(BuiltIn::Position).ok_or(Error::Position)?;
        // Every input of the vertex shader is somewhere in the buffers.
        let mut fetches: Vec<Fetch> = Vec::new();
        if how.buffers.len() > super::shader::MAX_LOCATIONS as usize || how.others.len() >= MAX_TARGETS { return Err(Error::Limit); }
        for (k, b) in how.buffers.iter().enumerate() {
            if !b.stride.is_multiple_of(4) || b.stride > 2048 { return Err(Error::Range); }
            for a in &b.attributes {
                let (bytes, count, number) = a.format.parts().ok_or(Error::Range)?;
                if !a.offset.is_multiple_of(4) || a.offset.checked_add(bytes).is_none_or(|e| e > b.stride.max(bytes)) { return Err(Error::Range); }
                if how.buffers.iter().flat_map(|b| &b.attributes).filter(|o| o.location == a.location).count() > 1 { return Err(Error::Input { location: a.location }); }
                // (What the shader does not ask for is not looked at.) Numbers it wants beyond those there are are 0, 0, 0, 1.
                for &port in vertex.inputs().iter().filter(|p| p.location == a.location) {
                    if port.number != number || port.component != 0 { return Err(Error::Input { location: a.location }); }
                    let _ = count;
                    fetches.push(Fetch { buffer: k, offset: a.offset, format: a.format, port });
                }
            }
        }
        if let Some(p) = vertex.inputs().iter().find(|p| !fetches.iter().any(|f| f.port == **p)) { return Err(Error::Input { location: p.location }); }
        // Every input of the fragment shader is an output of the vertex shader.
        let mut links = Vec::new();
        for p in fragment.inputs() {
            let from = vertex.outputs().iter().find(|o| o.location == p.location && o.component <= p.component && o.component + o.count >= p.component + p.count && o.number == p.number).ok_or(Error::Input { location: p.location })?;
            links.extend((0..p.count).map(|k| Link { from: from.at + p.component - from.component + k, to: p.at + k, blend: p.blend }));
        }
        // (All four numbers of the colour: what a GPU makes of those that are missing is its own business.)
        if let Some(p) = fragment.outputs().iter().find(|p| p.location as usize > how.others.len() || p.number != Number::Float || p.count != 4) { return Err(Error::Output { location: p.location }); }
        Ok(Self { layout, vertex, fragment, slots, how, links, fetches, position })
    }
    pub fn layout(&self) -> &Arc<Layout> { &self.layout }
    pub fn drawing(&self) -> &Drawing { &self.how }
    pub fn vertex(&self) -> &Shader { &self.vertex }
    pub fn fragment(&self) -> &Shader { &self.fragment }
}

pub struct ComputePipeline { layout: Arc<Layout>, shader: Arc<Shader>, slots: Vec<u16> }
impl ComputePipeline {
    pub fn new(layout: Arc<Layout>, shader: Arc<Shader>) -> Result<Self, Error> {
        if shader.stage() != Stage::Compute { return Err(Error::Stage); }
        let slots = layout.admits(&shader)?;
        Ok(Self { layout, shader, slots })
    }
    pub fn layout(&self) -> &Arc<Layout> { &self.layout }
}

// --- Work.

/// Where clip space is on the image: x and y from -1 to 1, y downwards, depth from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport { pub x: f32, pub y: f32, pub width: f32, pub height: f32, pub near: f32, pub far: f32 }
impl Viewport {
    pub fn whole(width: u32, height: u32) -> Self { Self { x: 0.0, y: 0.0, width: width as f32, height: height as f32, near: 0.0, far: 1.0 } }
    pub(super) fn valid(&self) -> bool {
        let edge = |v: f32| v.is_finite() && v.abs() <= 32768.0;
        // A height below 0 turns the picture over, as in Vulkan.
        [self.x, self.y, self.x + self.width, self.y + self.height].into_iter().all(edge) && self.width > 0.0 && self.height != 0.0 && self.width <= 16384.0 && self.height.abs() <= 16384.0
            && (0.0..=1.0).contains(&self.near) && (0.0..=1.0).contains(&self.far)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexFormat { U16, U32 }

/// One draw of a pass.
#[derive(Clone)]
pub struct Draw {
    pub pipeline: Arc<RenderPipeline>, pub groups: Vec<Arc<Group>>, pub push: Vec<u8>,
    /// A buffer and offset for every [`VertexBuffer`] of the pipeline.
    pub vertex_buffers: Vec<(BufferHandle, usize)>,
    pub indices: Option<(BufferHandle, usize, IndexFormat)>,
    /// Of the indices if there are any, else of the vertices.
    pub range: core::ops::Range<u32>, pub copies: core::ops::Range<u32>, pub base_vertex: i32,
    pub viewport: Viewport, pub scissor: Option<Area>,
    /// The draw's own mark, for a pipeline with a [`Stencil`].
    pub mark: u8,
}
impl Draw {
    pub fn new(pipeline: Arc<RenderPipeline>, viewport: Viewport, vertices: core::ops::Range<u32>) -> Self {
        Self { pipeline, groups: Vec::new(), push: Vec::new(), vertex_buffers: Vec::new(), indices: None, range: vertices, copies: 0..1, base_vertex: 0, viewport, scissor: None, mark: 0 }
    }
}

/// What a pass begins with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Load<T> { Keep, Clear(T) }

/// An image of colours beside the first of a pass, as large as that: what it begins with, and in which space that is given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Other<I> { pub image: I, pub color: Load<[f32; 4]>, pub space: ColorSpace }

/// Draws on one image, inside `area`, and on as many `others` as its pipelines have. `stencil`: the marks at first. `color`: what a clear leaves, given as the pipeline's shaders give colours, in `space`.
///
/// A pass of pipelines with [`Samples::Four`] has its own colours, depths and marks, four of each for a pixel, and only while it lasts: it has no
/// depth image, begins with colours of its own (and with depths and marks if a pipeline looks at them), and leaves the mean of the
/// four colours in each image: of their light if that one's `space` is [`ColorSpace::Srgb`].
#[derive(Clone)]
pub struct Pass { pub area: Area, pub color: Load<[f32; 4]>, pub space: ColorSpace, pub others: Vec<Other<ImageHandle>>, pub depth: Load<f32>, pub stencil: Load<u8>, pub draws: Vec<Draw> }

impl Pass {
    /// Of its pipelines.
    pub fn samples(&self) -> Samples { self.draws.first().map_or(Samples::One, |d| d.pipeline.how.samples) }
}

/// How near each pixel is, from 0 to 1, and its mark if there are such.
pub struct DepthImage { width: u32, height: u32, values: Vec<f32>, marks: Option<Vec<u8>> }
impl DepthImage {
    /// All as far as can be.
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE { return Err(Error::Range); }
        let n = width as usize * height as usize;
        let mut values = Vec::new();
        values.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
        values.resize(n, 1.0);
        Ok(Self { width, height, values, marks: None })
    }
    /// The same with marks, all 0, for pipelines with a [`Stencil`].
    pub fn with_marks(width: u32, height: u32) -> Result<Self, Error> {
        let mut all = Self::new(width, height)?;
        let mut marks = Vec::new();
        marks.try_reserve_exact(all.values.len()).map_err(|_| Error::Allocation)?;
        marks.resize(all.values.len(), 0);
        all.marks = Some(marks);
        Ok(all)
    }
    pub fn values(&self) -> &[f32] { &self.values }
    pub fn marks(&self) -> Option<&[u8]> { self.marks.as_deref() }
}

/// A compute pipeline run for `count` workgroups in each direction.
#[derive(Clone)]
pub struct Dispatch { pub pipeline: Arc<ComputePipeline>, pub groups: Vec<Arc<Group>>, pub push: Vec<u8>, pub count: [u32; 3] }

/// A group for every set of a layout that has slots, and push constants of the right length.
fn check_groups(layout: &Layout, groups: &[Arc<Group>], push: &[u8], draw: usize) -> Result<(), RunError> {
    for set in 0..MAX_SETS {
        let slots = layout.set(set);
        if slots.is_empty() { continue; }
        let mut of = groups.iter().filter(|g| g.set == set);
        match (of.next(), of.next()) { (Some(g), None) if g.slots == slots => {} _ => return Err(RunError::NoGroup { draw, set }) }
    }
    if push.len() != layout.push as usize { return Err(RunError::Range { draw }); }
    Ok(())
}

impl SoftwareQueue {
    /// Draws a pass on an image in `ColorAttachment`, with a depth image of the same size where a pipeline asks for depth.
    /// All of it, or nothing at all.
    pub fn submit_shaded_pass(&mut self, pass: &Pass, images: &mut ImagePool, buffers: &mut BufferPool, target: ImageHandle, depth: Option<&mut DepthImage>) -> Result<u64, RunError> {
        let refused = |error| RunError::Submit { draw: 0, error };
        let desc = images.for_shaders(target).map_err(SubmitError::ImageTarget).map_err(refused)?;
        super::inside(pass.area, desc).map_err(refused)?;
        let mut formats = [None; MAX_TARGETS - 1];
        if depth.as_ref().is_some_and(|d| (d.width, d.height) != (desc.width, desc.height)) { return Err(RunError::Target { draw: 0 }); }
        if pass.others.len() >= MAX_TARGETS { return Err(RunError::Target { draw: 0 }); }
        for (n, o) in pass.others.iter().enumerate() {
            if o.image == target || pass.others[..n].iter().any(|p| p.image == o.image) { return Err(RunError::Aliased { draw: 0 }); }
            let d = images.for_shaders(o.image).map_err(SubmitError::ImageTarget).map_err(refused)?;
            if (d.width, d.height) != (desc.width, desc.height) { return Err(RunError::Target { draw: 0 }); }
            formats[n] = Some(d.format);
        }
        if pass.draws.len() > MAX_DRAWS { return Err(RunError::Range { draw: MAX_DRAWS }); }
        let samples = pass.samples();
        // What the draws find: depths, and marks.
        let (deep, marks) = if samples == Samples::One { (depth.is_some(), depth.as_ref().is_some_and(|d| d.marks.is_some())) } else { (pass.depth != Load::Keep, pass.stencil != Load::Keep) };
        if samples != Samples::One && (depth.is_some() || pass.color == Load::Keep || pass.others.iter().any(|o| o.color == Load::Keep)) || pass.depth != Load::Keep && !deep || pass.stencil != Load::Keep && !marks { return Err(RunError::Target { draw: 0 }); }
        if let Load::Clear(z) = pass.depth { if !(0.0..=1.0).contains(&z) { return Err(RunError::Range { draw: 0 }); } }
        for (n, d) in pass.draws.iter().enumerate() {
            check_groups(&d.pipeline.layout, &d.groups, &d.push, n)?;
            let how = &d.pipeline.how;
            if how.format != desc.format || !how.others.iter().map(|o| Some(o.0)).eq(formats[..pass.others.len()].iter().copied()) || how.samples != samples || how.depth.is_some() && !deep || how.stencil.is_some() && !marks { return Err(RunError::Target { draw: n }); }
            if !d.viewport.valid() || d.vertex_buffers.len() != d.pipeline.how.buffers.len() { return Err(RunError::Range { draw: n }); }
            if d.range.start > d.range.end || d.copies.start > d.copies.end || d.range.len() as u64 * d.copies.len().max(1) as u64 > u64::from(MAX_VERTICES) { return Err(RunError::Range { draw: n }); }
        }
        let mut world = world::Resources::new();
        for (n, d) in pass.draws.iter().enumerate() { world.add(&d.pipeline.layout, &d.groups, images, buffers, n)?; }
        let mut canvas = draw::Canvas::new(pass, images, target, depth.as_deref())?;
        let mut left = self.steps_left();
        for (n, d) in pass.draws.iter().enumerate() { canvas.draw(d, n, &mut world, images, buffers, &mut left)?; }
        self.run(|| {
            world.keep(images, buffers);
            for (n, h) in core::iter::once(target).chain(pass.others.iter().map(|o| o.image)).enumerate() { if let Ok((_, to)) = images.color_attachment_mut(h) { canvas.leave(n, to); } }
            canvas.leave_depth(depth);
        }).map_err(refused)
    }

    /// Computes. All of it, or nothing at all.
    pub fn submit_dispatch(&mut self, d: &Dispatch, images: &mut ImagePool, buffers: &mut BufferPool) -> Result<u64, RunError> {
        check_groups(&d.pipeline.layout, &d.groups, &d.push, 0)?;
        if d.count.iter().any(|&n| n > MAX_GROUPS) { return Err(RunError::Range { draw: 0 }); }
        let mut world = world::Resources::new();
        world.add(&d.pipeline.layout, &d.groups, images, buffers, 0)?;
        let mut left = self.steps_left();
        world.compute(d, images, buffers, &mut left)?;
        self.run(|| world.keep(images, buffers)).map_err(|error| RunError::Submit { draw: 0, error })
    }
}

/// The state an image must be in to be bound so.
fn state(kind: Kind) -> ImageState { if matches!(kind, Kind::Image(_)) { ImageState::Storage } else { ImageState::ShaderRead } }
