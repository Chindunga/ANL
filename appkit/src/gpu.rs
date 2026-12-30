//! Computing (1.24) and drawing (1.25) with shaders of the app's own: what an app asks for, one after the other.
//!
//! An app brings shaders (SPIR-V; what they may use is in docs/AGX.md) and data. A process of the system's own, locked in so
//! that it can only compute, checks the shaders and runs them: on the GPU where the system can use one, elsewhere on the
//! processor, with the same results. A shader that is broken, or never ends, can harm neither the app nor the screen.
//!
//! Nothing here waits. Everything that is asked for is done in that order, and may name what was made before it at once;
//! [`Queue::step`] brings what is there.
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::rc::Rc;
use alloc::vec::Vec;
use gfx::agx::{abilities, level_size, levels, compute::{self, serve::ipc::{self, Answer, Ask}, wire}};
pub use gfx::agx::pipeline::{Attribute, ColorBlend, Compare, Cull, Depth, Drawing, Front, IndexFormat, Load, Other, Sampler, Samples, Stencil, StencilFace, StencilOp, Topology, VertexBuffer, VertexFormat, Viewport, Wrap};
pub use gfx::agx::{abilities::Abilities, halves::{from_half, to_half}, render::{Area, ColorSpace, Filter}, Format};
use core::ops::Range;

/// The way to the worker: a channel, and memory that both have.
pub trait Wire {
    /// Sends a request. An error: the worker is gone.
    fn send(&mut self, message: &[u8]) -> Result<(), Gone>;
    /// The answer, if it is there.
    fn hear(&mut self) -> Result<Option<[u8; ipc::ANSWER]>, Gone>;
    /// Into the shared memory, and out of it: at most [`PART`] bytes.
    fn put(&mut self, b: &[u8]);
    fn take(&mut self, to: &mut [u8]);
    /// More memory that both have, for a whole picture: what the kernel calls it, and the memory, `bytes` long at least. None: there
    /// is no more to be had now; the picture comes in pieces then.
    fn more(&mut self, _bytes: usize) -> Option<(u32, Rc<dyn Pixels>)> { None }
}
/// Memory that the worker writes pictures into (1.25).
pub trait Pixels {
    fn bytes(&self) -> usize;
    /// Out of it, from byte `at` on: `to` is within its bounds.
    fn copy(&self, at: usize, to: &mut [u8]);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone;
pub const PART: usize = ipc::DATA_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Uniform, Storage,
    /// Corners and their numbers, for passes (1.25).
    Vertex, Index }
/// Numbers given by a [`Queue`]. One means nothing to another queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Buffer(u32);
/// Colours, or how near what was drawn is (1.25).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Image(u32, /** Bytes of a pixel. */ u8, /** Whether red comes first, in one of colours with 8 bits each. */ Option<bool>);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pipeline(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Group(u32);
/// A run that was asked for, and data that was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Work(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reading(u32);

/// What a pipeline finds at one of its bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    Buffer(Buffer),
    /// [`ColorSpace::Srgb`]: the shader sees light; `Encoded`: the numbers as they are.
    Texture(Image, ColorSpace),
    Sampler(Sampler),
    TextureAndSampler(Image, ColorSpace, Sampler),
    /// To read and write pixels by their place, as numbers. Of the format the shader says: [`Format::Rgba8`] (`rgba8`) or
    /// [`Format::Rgba16F`] (`rgba16f`).
    Image(Image),
}
impl From<Buffer> for Bound { fn from(b: Buffer) -> Self { Bound::Buffer(b) } }

/// Triangles, or as many as there are copies of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    pub pipeline: Pipeline, pub group: Option<Group>, pub push: Vec<u8>,
    /// A buffer and the byte it begins at, for every [`VertexBuffer`] of the pipeline.
    pub vertices: Vec<(Buffer, u32)>,
    /// Which corners, if not one after the other: a buffer, the byte it begins at, and how long a number is.
    pub indices: Option<(Buffer, u32, IndexFormat)>,
    /// Of the indices if there are any, else of the corners.
    pub range: Range<u32>, pub copies: Range<u32>,
    /// Added to every index.
    pub base_vertex: i32,
    /// Where -1 to 1 is on the image; the top is -1.
    pub viewport: Viewport,
    /// Nothing is drawn outside of it.
    pub scissor: Option<Area>,
    /// The draw's own mark, for a pipeline with a [`Stencil`].
    pub mark: u8,
    /// How much to draw, if a shader says that: a [`Kind::Storage`] buffer and the byte from which on it says so, instead of `range`, `copies` and
    /// `base_vertex`. In words: how many corners, how many copies, the first corner, the first copy. With `indices`: how many of them, how many copies,
    /// the first, what is added to each, the first copy. The last number says for how many draws there are such words, one after the other: all are
    /// drawn, alike in everything else, and one with no corners or no copies draws nothing. It counts what is there before the pass begins; what is
    /// beyond a buffer, and more than 4096 draws in a pass, is [`Error::Wrong`].
    pub counts: Option<(Buffer, u32, u32)>,
}
impl Draw {
    pub fn new(pipeline: Pipeline, viewport: Viewport, range: Range<u32>) -> Self {
        Draw { pipeline, group: None, push: Vec::new(), vertices: Vec::new(), indices: None, range, copies: 0..1, base_vertex: 0, viewport, scissor: None, mark: 0, counts: None }
    }
}
/// Draws on an image, inside `area`, and on those beside it, one after the other: all of them, or nothing if one is refused.
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    pub target: Image,
    /// Of the same size. Pipelines with a [`Depth`] need one, and those with a [`Stencil`] one with marks.
    pub depth_image: Option<Image>,
    pub area: Area,
    /// What the area is before the first draw. A colour to clear it to is light where `space` says so.
    pub color: Load<[f32; 4]>, pub space: ColorSpace,
    /// At most three more images of the same size, which a shader gives colours for at location 1, 2 and 3: one for each of
    /// [`Drawing::others`]. Each is another one, and begins with what is said for it.
    pub others: Vec<Other<Image>>,
    pub depth: Load<f32>,
    /// The marks at first. Only for a depth image that has them.
    pub stencil: Load<u8>,
    pub draws: Vec<Draw>,
}
impl Pass {
    /// Nothing yet, on what there is of the image. To write only what is different: `Pass { draws, ..Pass::new(image, area) }`.
    pub fn new(target: Image, area: Area) -> Self {
        Pass { target, depth_image: None, area, color: Load::Keep, space: ColorSpace::Encoded, others: Vec::new(), depth: Load::Keep, stencil: Load::Keep, draws: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Something that is not there (also because making it was refused), or outside of a buffer or image, or not in whole words, or
    /// an image that a pipeline cannot draw on, or that is used in two ways at once.
    Wrong,
    /// More than an app may have, or than the GPU can do.
    Limit,
    /// The shader is not valid, or uses what is not in the subset; the word of the module this is about.
    Shader(u32),
    /// What is to be here is missing or unsuitable.
    Binding { set: u32, binding: u32 },
    /// The shaders of a pipeline and what it draws do not go together; at this location, if it is about one (1.25).
    Parts(Option<u32>),
    /// The work did not come to its end. It changed nothing.
    Endless,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What { Buffer(Buffer), Image(Image), Upload(Image), Pipeline(Pipeline), Group(Group), Write(Buffer), Read(Reading), Run(Work) }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// Once, first: whether a GPU does the work, and how many bytes all buffers together may have.
    Ready { on_gpu: bool, bytes: u32 },
    Done(Work),
    Data(Reading, Vec<u8>),
    /// A picture ([`Queue::frame`], 1.25). (Later versions may say more: end a `match` with `_ => {}`.)
    Frame(Reading, Frame),
    Refused(What, Error),
    /// The GPU was taken away (its driver was started again, or work on it did not end), and everything made here is gone.
    /// Nothing more comes; an app that wants to go on starts another.
    Lost,
}

/// A picture that was drawn, to show with [`Ui::set_frame`](crate::ui::Ui::set_frame) (1.25). Its pixels are where the worker put them; it writes there again when
/// nobody has this any more.
#[derive(Clone)]
pub struct Frame { size: (usize, usize), red_first: bool, from: Source }
#[derive(Clone)]
enum Source { Lent(Rc<dyn Pixels>), Own(Rc<Vec<u8>>) }
impl Frame {
    /// Width and height in pixels.
    pub fn size(&self) -> (usize, usize) { self.size }
    /// Pixels of row `y` from column `x` on, 0x00RRGGBB; there have to be so many.
    pub fn row(&self, x: usize, y: usize, to: &mut [u32]) {
        let (w, h) = self.size;
        assert!(y < h && x + to.len() <= w);
        let at = (y * w + x) * 4;
        // SAFETY: every four bytes are a number, and numbers are bytes one after the other.
        let (_, bytes, _) = unsafe { to.align_to_mut::<u8>() };
        match &self.from { Source::Lent(m) => m.copy(at, bytes), Source::Own(v) => bytes.copy_from_slice(&v[at..at + bytes.len()]) }
        for p in to { *p = u32::from_le(*p) & 0xFF_FFFF; if self.red_first { *p = (*p & 0xFF) << 16 | *p & 0xFF00 | *p >> 16; } }
    }
    /// All of them, row after row.
    pub fn pixels(&self) -> Vec<u32> {
        let mut all = alloc::vec![0; self.size.0 * self.size.1];
        if self.size.0 > 0 { for (y, row) in all.chunks_exact_mut(self.size.0).enumerate() { self.row(0, y, row); } }
        all
    }
}
impl PartialEq for Frame { fn eq(&self, o: &Frame) -> bool { self.size == o.size && self.pixels() == o.pixels() } }
impl Eq for Frame {}
impl core::fmt::Debug for Frame { fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { write!(f, "Frame({} x {})", self.size.0, self.size.1) } }

/// Memory for pictures: what the kernel calls it, and the worker, once it has it.
struct Lent { nr: u32, there: Option<u32>, memory: Rc<dyn Pixels> }
/// So many at once: one that is shown, one that is drawn, and one between.
const FRAMES: usize = 3;
#[derive(Clone, Copy)]
enum Step { Lend, Drop(u32), Show(usize) }

enum Job {
    /// First of buffers, then, once those are known, of images, and then of all it can do.
    About { bytes: Option<u32>, images: Option<u32> },
    Buffer { new: u32, bytes: u32, kind: Kind },
    Write { to: Buffer, at: u32, data: Vec<u8>, sent: usize },
    Read { r: Reading, from: Buffer, at: u32, data: Vec<u8>, got: usize },
    Image { new: Image, size: (u32, u32), holds: u32, levels: u32 },
    Upload { to: Image, level: u32, part: Part, data: Vec<u8>, sent: usize },
    Copy { from: Image, part: Part, to: Image, level: u32, at: (u32, u32) },
    /// `frame`: what comes of it is a picture, and whether its pixels have red first.
    Download { r: Reading, from: Image, part: Part, data: Vec<u8>, got: usize, frame: Option<bool> },
    /// `step`: what was asked last for it.
    Frame { r: Reading, from: Image, part: Part, red_first: bool, step: Step },
    Pipeline { new: u32, module: Vec<u8>, entry: String },
    Render { new: u32, modules: Vec<u8>, vertex: u32, names: String, how: Drawing },
    Group { new: u32, of: Pipeline, with: Vec<(u32, u32, Bound)> },
    Pass { w: Work, pass: Pass },
    Run { w: Work, g: Group, push: Vec<u8>, count: [u32; 3] },
    RunCounted { w: Work, g: Group, push: Vec<u8>, counts: (Buffer, u32) },
    Drop(u32),
    /// Refused before it is asked for.
    Never(What),
}
impl Job {
    fn what(&self) -> Option<What> {
        Some(match self {
            Job::About { .. } | Job::Drop(_) => return None, Job::Never(w) => *w,
            Job::Buffer { new, .. } => What::Buffer(Buffer(*new)), Job::Pipeline { new, .. } | Job::Render { new, .. } => What::Pipeline(Pipeline(*new)), Job::Group { new, .. } => What::Group(Group(*new)),
            Job::Write { to, .. } => What::Write(*to), Job::Read { r, .. } | Job::Download { r, .. } | Job::Frame { r, .. } => What::Read(*r), Job::Run { w, .. } | Job::RunCounted { w, .. } | Job::Pass { w, .. } => What::Run(*w),
            Job::Image { new, .. } => What::Image(*new), Job::Upload { to, .. } | Job::Copy { to, .. } => What::Upload(*to),
        })
    }
}
/// A part of an image, and how it goes there or comes from there: as many rows at once as fit the shared memory.
#[derive(Clone, Copy)]
struct Part { x: u32, y: u32, width: u32, height: u32, /** Bytes of each. */ pixel: usize }
impl Part {
    fn of(a: Area, i: Image) -> Option<Part> {
        let (l, t, r, b) = a.bounds();
        let n = |v: usize| u16::try_from(v).ok().map(u32::from);
        (n(r).is_some() && n(b).is_some()).then_some(Part { x: n(l)?, y: n(t)?, width: n(r - l)?, height: n(b - t)?, pixel: i.1.into() })
    }
    fn bytes(self) -> usize { self.width as usize * self.height as usize * self.pixel }
    /// The rows that come after `done` bytes, as a request says them, and their bytes.
    fn next(self, done: usize) -> ([u32; 2], usize) {
        let row = self.width as usize * self.pixel;
        let first = (done / row) as u32;
        let rows = ((PART / row) as u32).min(self.height - first);
        ([(self.y + first) << 16 | self.x, rows << 16 | self.width], rows as usize * row)
    }
}
fn holding(f: Format) -> u32 { match f { Format::Rgba8 => ipc::RGBA, Format::Bgra8 => ipc::BGRA, Format::Rgba16F => ipc::HALVES } }
/// What there is to send for a job.
enum Next { Ask(u32, [u32; 4], Vec<u8>), Nothing(Option<Said>) }

pub struct Queue<W: Wire> {
    w: Option<W>, nr: u32, last: u32,
    /// The worker's numbers for ours.
    there: BTreeMap<u32, u32>,
    jobs: VecDeque<Job>, on: Option<Job>, said: VecDeque<Said>, images: u32, abilities: Option<Abilities>, on_gpu: bool,
    lent: Vec<Lent>,
    /// There was no memory for a picture of so many bytes.
    most: usize,
}

impl<W: Wire> Queue<W> {
    pub fn new(w: W) -> Self {
        let mut q = Queue { w: Some(w), nr: 0, last: 0, there: BTreeMap::new(), jobs: VecDeque::new(), on: None, said: VecDeque::new(), images: 0, abilities: None, on_gpu: false, lent: Vec::new(), most: usize::MAX };
        q.add(Job::About { bytes: None, images: None });
        q
    }
    pub fn wire(&self) -> Option<&W> { self.w.as_ref() }
    /// Whether something that was asked for is still to come.
    pub fn busy(&self) -> bool { self.on.is_some() || !self.said.is_empty() }
    /// Bytes all images may have together, 4 for each pixel, of floats 8 (1.25); 0 before [`Said::Ready`].
    pub fn images(&self) -> u32 { self.images }
    /// What can be asked for here (1.25); None before [`Said::Ready`]. What is in [`Abilities::BASE`] can be everywhere, so an app that needs no more need not look.
    pub fn abilities(&self) -> Option<&Abilities> { self.abilities.as_ref() }

    fn name(&mut self) -> u32 { self.last = self.last.wrapping_add(1); self.last }
    fn add(&mut self, j: Job) { if self.w.is_some() { self.jobs.push_back(j); self.go(); } }

    /// A buffer of zeros, in whole words.
    pub fn buffer(&mut self, bytes: u32, kind: Kind) -> Buffer { let new = self.name(); self.add(Job::Buffer { new, bytes, kind }); Buffer(new) }
    /// Writes into a buffer, from byte `at` on, in whole words.
    pub fn write(&mut self, to: Buffer, at: u32, data: Vec<u8>) { self.add(Job::Write { to, at, data, sent: 0 }); }
    /// Asks for `n` bytes of a buffer, from byte `at` on. They come as [`Said::Data`].
    pub fn read(&mut self, from: Buffer, at: u32, n: usize) -> Reading { let r = Reading(self.name()); self.add(Job::Read { r, from, at, data: alloc::vec![0; n], got: 0 }); r }
    /// A compute shader: a SPIR-V module, and the name of its entry point.
    pub fn pipeline(&mut self, module: &[u8], entry: &str) -> Pipeline { let new = self.name(); self.add(Job::Pipeline { new, module: module.into(), entry: entry.into() }); Pipeline(new) }
    /// What a pipeline works with: (set, binding, buffer) for each of its bindings, or (1.25) one of the things in [`Bound`].
    pub fn group<T: Copy + Into<Bound>>(&mut self, of: Pipeline, with: &[(u32, u32, T)]) -> Group {
        let new = self.name();
        self.add(Job::Group { new, of, with: with.iter().map(|&(set, binding, t)| (set, binding, t.into())).collect() });
        Group(new)
    }
    /// Runs the pipeline of a group for so many workgroups, with these push constants.
    pub fn run(&mut self, g: Group, push: &[u8], count: [u32; 3]) -> Work { let w = Work(self.name()); self.add(Job::Run { w, g, push: push.into(), count }); w }
    /// The same for as many workgroups as a shader before said: in three words, from this byte of a [`Kind::Storage`] buffer on (1.25).
    pub fn run_counted(&mut self, g: Group, push: &[u8], counts: (Buffer, u32)) -> Work { let w = Work(self.name()); self.add(Job::RunCounted { w, g, push: push.into(), counts }); w }

    /// An image of colours, all clear (1.25). One of [`Format::Rgba16F`] is for what comes before a picture: it keeps light that is brighter than white
    /// and the finest shades of what is dark, and adds up what is drawn there. What a person is to see a last pass draws from it on one of 8 bits.
    pub fn image(&mut self, width: u32, height: u32, format: Format) -> Image { self.any_image(width, height, holding(format), format.bytes(), 1) }
    /// An image for how near things are, from 0 to 1: as far as can be (1.25).
    pub fn depth_image(&mut self, width: u32, height: u32) -> Image { self.any_image(width, height, ipc::DEPTH, 4, 1) }
    /// The same with a mark for each pixel, a number from 0 to 255 that says where is drawn (see [`Stencil`]): 0 (1.25). It takes twice the memory.
    pub fn depth_stencil_image(&mut self, width: u32, height: u32) -> Image { self.any_image(width, height, ipc::DEPTH_MARKS, 4, 1) }
    fn any_image(&mut self, width: u32, height: u32, holds: u32, pixel: usize, levels: u32) -> Image {
        let new = Image(self.name(), pixel as u8, match holds { ipc::RGBA => Some(true), ipc::BGRA => Some(false), _ => None });
        self.add(Job::Image { new, size: (width, height), holds, levels });
        new
    }
    /// An image of colours that shaders only read, in so many sizes: its own, and `levels - 1` smaller ones, each half as large as the one before (1.25).
    /// A shader that samples it where it is seen from far away takes one with about as many pixels as it is drawn on, so nothing flickers. They are clear
    /// at first; see [`Self::upload_level`]. A GPU that cannot have such says [`Error::Limit`]; with one size it can.
    pub fn texture(&mut self, width: u32, height: u32, format: Format, levels: u32) -> Image { self.any_image(width, height, holding(format), format.bytes(), levels) }
    /// The same with the pixels `data`, and all smaller sizes made of them (1.25). `space`: [`ColorSpace::Srgb`] for colours; for a map of anything else,
    /// whose numbers are to be mixed as they are, `Encoded`.
    pub fn texture_of(&mut self, width: u32, height: u32, format: Format, data: Vec<u8>, space: ColorSpace) -> Image {
        let smaller = levels::all_smaller((width, height), format, &data, space);
        let i = self.texture(width, height, format, 1 + smaller.len() as u32);
        for (n, data) in core::iter::once(data).chain(smaller).enumerate() {
            let (w, h) = level_size((width, height), n as u32);
            match Area::new(0, 0, w as usize, h as usize) { Ok(all) => self.upload_level(i, n as u32, all, data), Err(_) => self.no(What::Upload(i)) }
        }
        i
    }
    /// Puts pixels into a part of an image of colours, row after row, 4 bytes each in the order of its format; of [`Format::Rgba16F`] 8, four halves
    /// ([`to_half`]) with the low byte first (1.25).
    pub fn upload(&mut self, to: Image, area: Area, data: Vec<u8>) { self.upload_level(to, 0, area, data) }
    /// The same for one of its sizes: 0 is its own (1.25).
    pub fn upload_level(&mut self, to: Image, level: u32, area: Area, data: Vec<u8>) {
        match Part::of(area, to).filter(|p| p.bytes() == data.len()) { Some(part) => self.add(Job::Upload { to, level, part, data, sent: 0 }), None => self.no(What::Upload(to)) }
    }
    /// Copies colours from a part of an image to a place in another one of the same format, or in one of the sizes of a texture (1.25). So what was
    /// drawn becomes a texture that is seen well from far away, each smaller size drawn from the one before; nothing of it comes here.
    /// What cannot be copied is refused as [`What::Upload`].
    pub fn copy(&mut self, from: Image, area: Area, to: Image, level: u32, at: (u32, u32)) {
        match Part::of(area, from) { Some(part) => self.add(Job::Copy { from, part, to, level, at }), None => self.no(What::Upload(to)) }
    }
    /// Asks for the pixels of a part of an image; those of a depth image are floats (1.25). They come as [`Said::Data`].
    pub fn download(&mut self, from: Image, area: Area) -> Reading {
        let r = Reading(self.name());
        match Part::of(area, from) { Some(part) => self.add(Job::Download { r, from, part, data: alloc::vec![0; part.bytes()], got: 0, frame: None }), None => self.no(What::Read(r)) }
        r
    }
    /// Asks for a part of an image of colours, 8 bits each, as a picture to show (1.25). It comes as [`Said::Frame`], from the memory the worker wrote it
    /// into: for a large one that is much less work than [`Queue::download`]. Let go of the pictures that are not shown any more: no more than
    /// three are kept like that, and others come in pieces.
    pub fn frame(&mut self, from: Image, area: Area) -> Reading {
        let r = Reading(self.name());
        match (Part::of(area, from), from.2) { (Some(part), Some(red_first)) => self.add(Job::Frame { r, from, part, red_first, step: Step::Lend }), _ => self.no(What::Read(r)) }
        r
    }
    /// Says no to what cannot even be asked for.
    fn no(&mut self, w: What) { self.add(Job::Never(w)); }
    /// A pipeline that draws triangles, from a shader for corners and one for pixels: SPIR-V modules, and the names of their entry
    /// points (1.25).
    pub fn render(&mut self, vertex: (&[u8], &str), fragment: (&[u8], &str), how: Drawing) -> Pipeline {
        let new = self.name();
        self.add(Job::Render { new, modules: [vertex.0, fragment.0].concat(), vertex: vertex.0.len() as u32, names: [vertex.1, "\0", fragment.1].concat(), how });
        Pipeline(new)
    }
    /// Draws (1.25). When that is done [`Said::Done`] comes.
    pub fn pass(&mut self, pass: Pass) -> Work { let w = Work(self.name()); self.add(Job::Pass { w, pass }); w }

    /// Lets go of something, once what was asked for before is done. What still needs it keeps it.
    pub fn drop_buffer(&mut self, b: Buffer) { self.add(Job::Drop(b.0)); }
    pub fn drop_image(&mut self, i: Image) { self.add(Job::Drop(i.0)); }
    pub fn drop_pipeline(&mut self, p: Pipeline) { self.add(Job::Drop(p.0)); }
    pub fn drop_group(&mut self, g: Group) { self.add(Job::Drop(g.0)); }

    /// What has come since. To be called until there is nothing.
    pub fn step(&mut self) -> Option<Said> {
        loop {
            if let Some(s) = self.said.pop_front() { return Some(s); }
            self.on.as_ref()?;
            match self.w.as_mut()?.hear() {
                Ok(None) => return None,
                Ok(Some(b)) => match Answer::from(&b).filter(|a| a.nr == self.nr) { Some(a) => self.heard(a), None => self.lost() },
                Err(Gone) => self.lost(),
            }
        }
    }

    fn lost(&mut self) {
        (self.w, self.on) = (None, None);
        self.jobs.clear();
        self.there.clear();
        self.lent.clear();
        self.said.push_back(Said::Lost);
    }

    /// Asks for what comes next, if nothing is being worked on.
    fn go(&mut self) {
        while self.on.is_none() {
            let Some(mut j) = self.jobs.pop_front() else { return };
            match self.next(&mut j) {
                Next::Nothing(s) => self.said.extend(s),
                Next::Ask(op, [a, b, c, d], more) => {
                    self.nr = self.nr.wrapping_add(1);
                    let mut m = Vec::from(Ask { op, nr: self.nr, a, b, c, d }.bytes());
                    m.extend_from_slice(&more);
                    if self.w.as_mut().is_none_or(|w| w.send(&m).is_err()) { return self.lost(); }
                    self.on = Some(j);
                }
            }
        }
    }

    fn next(&mut self, j: &mut Job) -> Next {
        if let Job::Frame { r, from, part, red_first, step } = j {
            if self.there.contains_key(&from.0) {
                match self.memory(part.bytes()) {
                    Some(s) => *step = s,
                    // It comes in pieces, for there is no memory to put it into.
                    None => *j = Job::Download { r: *r, from: *from, part: *part, data: alloc::vec![0; part.bytes()], got: 0, frame: Some(*red_first) },
                }
            }
        }
        let no = |j: &Job, e| Next::Nothing(j.what().map(|w| Said::Refused(w, e)));
        let there = |n: u32| self.there.get(&n).copied();
        let Some(w) = self.w.as_mut() else { return Next::Nothing(None) };
        let ask = |op, a| Next::Ask(op, a, Vec::new());
        match &*j {
            Job::About { bytes, images } => ask(ipc::ABOUT, [if images.is_some() { ipc::OF_ABILITIES } else if bytes.is_some() { ipc::OF_IMAGES } else { 0 }, 0, 0, 0]),
            Job::Buffer { bytes, kind, .. } => ask(ipc::BUFFER, [*bytes, match kind { Kind::Uniform => ipc::UNIFORM, Kind::Storage => ipc::STORAGE, Kind::Vertex => ipc::VERTEX, Kind::Index => ipc::INDEX }, 0, 0]),
            Job::Image { size, holds, levels, .. } => ask(ipc::IMAGE, [size.0, size.1, *holds, *levels]),
            Job::Write { to, at, data, sent } => {
                let part = &data[*sent..data.len().min(sent + PART)];
                let at = u32::try_from(*sent).ok().and_then(|s| at.checked_add(s));
                match (there(to.0), at) {
                    (Some(_), _) if part.is_empty() => Next::Nothing(None),
                    (Some(b), Some(at)) => { w.put(part); ask(ipc::WRITE, [b, at, part.len() as u32, 0]) }
                    _ => no(j, Error::Wrong),
                }
            }
            Job::Read { r, from, at, data, got } => {
                let n = (data.len() - got).min(PART);
                let at = u32::try_from(*got).ok().and_then(|s| at.checked_add(s));
                match (there(from.0), at) {
                    (Some(_), _) if n == 0 => Next::Nothing(Some(Said::Data(*r, Vec::new()))),
                    (Some(b), Some(at)) => ask(ipc::READ, [b, at, n as u32, 0]),
                    _ => no(j, Error::Wrong),
                }
            }
            Job::Pipeline { module, entry, .. } => {
                if module.len() > PART || entry.len() > ipc::MORE_MAX { return no(j, Error::Limit); }
                w.put(module);
                Next::Ask(ipc::COMPUTE, [module.len() as u32, 0, 0, 0], entry.as_bytes().into())
            }
            Job::Group { of, with, .. } => {
                if with.len() > ipc::BINDINGS { return no(j, Error::Limit); }
                let mut all = Vec::new();
                for &(set, binding, b) in with {
                    let thing = match b {
                        Bound::Buffer(b) => there(b.0).map(compute::With::Buffer), Bound::Sampler(s) => Some(compute::With::Sampler(s)), Bound::Image(i) => there(i.0).map(compute::With::Image),
                        Bound::Texture(i, s) => there(i.0).map(|i| compute::With::Texture(i, s)), Bound::TextureAndSampler(i, s, x) => there(i.0).map(|i| compute::With::TextureAndSampler(i, s, x)),
                    };
                    let Some(thing) = thing else { return no(j, Error::Binding { set, binding }) };
                    all.push((set, binding, thing));
                }
                let Some(p) = there(of.0) else { return no(j, Error::Wrong) };
                let b = wire::group(&all);
                w.put(&b);
                ask(ipc::GROUP_OF, [p, b.len() as u32, 0, 0])
            }
            Job::Upload { to, level, part, data, sent } => match there(to.0) {
                Some(i) => { let ([at, size], n) = part.next(*sent); w.put(&data[*sent..sent + n]); ask(ipc::UPLOAD, [i, at, size, *level]) }
                None => no(j, Error::Wrong),
            },
            Job::Copy { from, part, to, level, at } => match (there(from.0), there(to.0)) {
                (Some(a), Some(b)) => Next::Ask(ipc::COPY, [a, b, 0, 0], [0, part.x, part.y, part.width, part.height, *level, at.0, at.1].iter().flat_map(|w| w.to_le_bytes()).collect()),
                _ => no(j, Error::Wrong),
            },
            Job::Download { from, part, got, .. } => match there(from.0) {
                Some(i) => { let ([at, size], _) = part.next(*got); ask(ipc::DOWNLOAD, [i, at, size, 0]) }
                None => no(j, Error::Wrong),
            },
            Job::Frame { from, part, step, .. } => match (there(from.0), step) {
                (Some(_), Step::Lend) => match self.lent.last() { Some(l) => ask(ipc::LEND, [l.nr, l.memory.bytes().min(ipc::LENT_BYTES) as u32, 0, 0]), None => no(j, Error::Limit) },
                (Some(_), Step::Drop(n)) => ask(ipc::DROP, [*n, 0, 0, 0]),
                (Some(i), Step::Show(n)) => match self.lent.get(*n).and_then(|l| l.there) {
                    Some(to) => ask(ipc::SHOW, [i, part.y << 16 | part.x, part.height << 16 | part.width, to]),
                    None => no(j, Error::Limit),
                },
                _ => no(j, Error::Wrong),
            },
            Job::Render { modules, vertex, names, how, .. } => {
                let (of, mut b) = (modules.len(), wire::drawing(how));
                if of + b.len() > PART || names.len() > ipc::MORE_MAX { return no(j, Error::Limit); }
                let how = b.len() as u32;
                b.splice(0..0, modules.iter().copied());
                w.put(&b);
                Next::Ask(ipc::RENDER, [*vertex, of as u32 - vertex, how, 0], names.as_bytes().into())
            }
            Job::Pass { pass, .. } => {
                let Some(p) = known(pass, there) else { return no(j, Error::Wrong) };
                let b = wire::pass(&p);
                if b.len() > PART { return no(j, Error::Limit); }
                w.put(&b);
                ask(ipc::PASS, [b.len() as u32, 0, 0, 0])
            }
            Job::Never(_) => no(j, Error::Wrong),
            Job::Run { g, push, count, .. } => match there(g.0) {
                _ if push.len() > ipc::MORE_MAX => no(j, Error::Limit),
                Some(g) => Next::Ask(ipc::RUN, [g, count[0], count[1], count[2]], push.clone()),
                None => no(j, Error::Wrong),
            },
            Job::RunCounted { g, push, counts: (b, at), .. } => match (there(g.0), there(b.0)) {
                _ if push.len() > ipc::MORE_MAX => no(j, Error::Limit),
                (Some(g), Some(b)) => Next::Ask(ipc::RUN_COUNTED, [g, b, *at, 0], push.clone()),
                _ => no(j, Error::Wrong),
            },
            Job::Drop(id) => match self.there.remove(id) { Some(n) => Next::Ask(ipc::DROP, [n, 0, 0, 0], Vec::new()), None => Next::Nothing(None) },
        }
    }

    /// What to do for a picture of so many bytes: into memory that is there and that nobody looks at, or first with more of it, or with less that is
    /// too small. None: there is none.
    fn memory(&mut self, bytes: usize) -> Option<Step> {
        let free = |l: &Lent| Rc::strong_count(&l.memory) == 1;
        if let Some(i) = self.lent.iter().position(|l| free(l) && l.memory.bytes() >= bytes && l.there.is_some()) { return Some(Step::Show(i)); }
        if let Some(i) = self.lent.iter().position(free) { if let Some(n) = self.lent.remove(i).there { return Some(Step::Drop(n)); } }
        if self.lent.len() >= FRAMES || bytes >= self.most || bytes > ipc::LENT_BYTES { return None; }
        // (A little more than that: a window that is made larger does not need another each time.)
        match self.w.as_mut()?.more((bytes + bytes / 4).next_multiple_of(1 << 16).min(ipc::LENT_BYTES)) {
            Some((nr, memory)) if memory.bytes() >= bytes => { self.lent.push(Lent { nr, there: None, memory }); Some(Step::Lend) }
            _ => { self.most = bytes; None }
        }
    }

    fn heard(&mut self, a: Answer) {
        let Some(mut j) = self.on.take() else { return };
        let e = match a.state {
            ipc::DONE => None,
            ipc::WRONG => Some(Error::Wrong), ipc::LIMIT => Some(Error::Limit), ipc::SHADER => Some(Error::Shader(a.a)),
            ipc::BINDING => Some(Error::Binding { set: a.a, binding: a.b }), ipc::PARTS => Some(Error::Parts((a.a != ipc::NOWHERE).then_some(a.a))), ipc::ENDLESS => Some(Error::Endless),
            _ => return self.lost(),
        };
        if let Some(e) = e {
            // The worker cannot take that memory: without it, then.
            if let Job::Frame { part, step: Step::Lend, .. } = &j {
                self.most = part.bytes();
                self.lent.pop();
                self.jobs.push_front(j);
                return self.go();
            }
            self.said.extend(j.what().map(|w| Said::Refused(w, e)));
            return self.go();
        }
        match &mut j {
            Job::About { bytes: None, .. } => { self.on_gpu = a.a == ipc::ON_DEVICE; self.jobs.push_front(Job::About { bytes: Some(a.b), images: None }) }
            Job::About { bytes, images: None } => self.jobs.push_front(Job::About { bytes: *bytes, images: Some(a.b) }),
            Job::About { bytes: Some(bytes), images: Some(images) } => {
                let mut b = [0; abilities::WORDS * 4];
                let n = (a.a as usize).min(abilities::WORDS) * 4;
                if let Some(w) = &mut self.w { w.take(&mut b[..n]); }
                let words: Vec<u32> = b[..n].chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
                (self.images, self.abilities) = (*images, Some(Abilities::from_words(&words).unwrap_or(Abilities::BASE)));
                self.said.push_back(Said::Ready { on_gpu: self.on_gpu, bytes: *bytes });
            }
            Job::Image { new: Image(new, ..), .. } | Job::Buffer { new, .. } | Job::Pipeline { new, .. } | Job::Render { new, .. } | Job::Group { new, .. } => { self.there.insert(*new, a.a); }
            Job::Write { data, sent, .. } => { *sent = data.len().min(*sent + PART); if *sent < data.len() { self.jobs.push_front(j); } }
            Job::Read { r, data, got, .. } => {
                let n = (data.len() - *got).min(PART);
                if let Some(w) = &mut self.w { w.take(&mut data[*got..*got + n]); }
                *got += n;
                if *got < data.len() { self.jobs.push_front(j); } else { self.said.push_back(Said::Data(*r, core::mem::take(data))); }
            }
            Job::Upload { part, data, sent, .. } => { *sent += part.next(*sent).1; if *sent < data.len() { self.jobs.push_front(j); } }
            Job::Frame { r, part, red_first, step, .. } => match *step {
                Step::Show(n) => if let Some(l) = self.lent.get(n) {
                    let size = (part.width as usize, part.height as usize);
                    self.said.push_back(Said::Frame(*r, Frame { size, red_first: *red_first, from: Source::Lent(l.memory.clone()) }));
                },
                Step::Lend => { if let Some(l) = self.lent.last_mut() { l.there = Some(a.a); } self.jobs.push_front(j); }
                Step::Drop(_) => self.jobs.push_front(j),
            },
            Job::Download { r, part, data, got, frame, .. } => {
                let n = part.next(*got).1;
                if let Some(w) = &mut self.w { w.take(&mut data[*got..*got + n]); }
                *got += n;
                if *got < data.len() { self.jobs.push_front(j); } else {
                    let data = core::mem::take(data);
                    self.said.push_back(match *frame { None => Said::Data(*r, data), Some(red_first) => Said::Frame(*r, Frame { size: (part.width as usize, part.height as usize), red_first, from: Source::Own(Rc::new(data)) }) });
                }
            }
            Job::Run { w, .. } | Job::RunCounted { w, .. } | Job::Pass { w, .. } => self.said.push_back(Said::Done(*w)),
            Job::Copy { .. } | Job::Drop(_) | Job::Never(_) => {}
        }
        self.go();
    }
}

/// The pass by the worker's numbers, if there are all the things it names.
fn known(p: &Pass, there: impl Fn(u32) -> Option<u32>) -> Option<compute::Pass> {
    // (`None`: it names something that is not there.)
    let maybe = |n: Option<u32>| match n { None => Some(None), Some(n) => there(n).map(Some) };
    let draws = p.draws.iter().map(|d| Some(compute::Draw {
        pipeline: there(d.pipeline.0)?, group: maybe(d.group.map(|g| g.0))?, push: d.push.clone(), vertices: d.vertices.iter().map(|v| Some((there(v.0.0)?, v.1))).collect::<Option<_>>()?,
        indices: match d.indices { None => None, Some((b, at, f)) => Some((there(b.0)?, at, f)) }, range: d.range.clone(), copies: d.copies.clone(), base_vertex: d.base_vertex, viewport: d.viewport, scissor: d.scissor, mark: d.mark, counts: match d.counts { None => None, Some((b, at, many)) => Some((there(b.0)?, at, many)) },
    })).collect::<Option<_>>()?;
    let others = p.others.iter().map(|o| Some(Other { image: there(o.image.0)?, color: o.color, space: o.space })).collect::<Option<_>>()?;
    Some(compute::Pass { target: there(p.target.0)?, depth_image: maybe(p.depth_image.map(|i| i.0))?, area: p.area, color: p.color, space: p.space, others, depth: p.depth, stencil: p.stencil, draws })
}
