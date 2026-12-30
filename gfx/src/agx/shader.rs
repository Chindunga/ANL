//! Shaders that run: a checked subset of SPIR-V, turned into plain steps and carried out by the processor.
//!
//! [`Shader::new`] takes a module that [`spirv::Module`] has framed, and goes through everything the entry point can reach:
//! the type of every operand, that a value exists on every way to where it is used, the layout of what is in buffers, and what
//! the shader takes from outside. What is not in the subset is refused, with the instruction's number and place; nothing is
//! skipped or guessed. What passes is run by [`run`], which can neither leave its own registers nor the buffers it was given,
//! and stops when it has taken too many steps.
//!
//! The subset, "profile 1" (docs/AGX.md has it in full):
//! - vertex, fragment and compute shaders, logical addressing, 32-bit numbers, vectors, matrices, arrays and structures;
//! - uniform and storage buffers, push constants, 2D colour textures in several sizes with samplers, storage images, shared memory;
//! - all structured control flow, functions, how a value changes from pixel to pixel, GLSL.std.450 without the packed and the matrix functions but for `unorm4x8`.
//!
//! Not in it: 8, 16 and 64-bit numbers, arrays of textures,
//! geometry and tessellation, pointers in variables, subgroups.
use super::spirv::{self, Module, Stage};
use alloc::vec::Vec;

mod check;
pub(super) mod run;

pub use run::Fault;

/// Most 32-bit words of one shader's values, variables and constants together.
pub const MAX_REGISTERS: u32 = 1 << 16;
/// Most steps a shader is turned into.
pub const MAX_STEPS: usize = 1 << 17;
/// Most identifiers of a module that is to run.
pub const MAX_IDS: u32 = 1 << 16;
/// Most words of one value.
pub const MAX_VALUE: u32 = 4096;
/// Most locations between two stages, and most inputs of a vertex.
pub const MAX_LOCATIONS: u32 = 32;
/// Most resources of one shader.
pub const MAX_BINDINGS: usize = 32;
/// Most bytes of push constants.
pub const MAX_PUSH: u32 = 256;
/// Most invocations of one workgroup, and most bytes they share.
pub const MAX_GROUP: u32 = 1024;
pub const MAX_SHARED: u32 = 32 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The bytes are no framed module.
    Module(spirv::Error),
    /// There is no such entry point.
    Entry,
    /// Outside the subset. `word`: where in the module, `op`: the instruction.
    Unsupported { word: usize, op: u16 },
    /// Not valid SPIR-V.
    Invalid { word: usize, op: u16 },
    /// Too many registers, steps, resources or levels.
    Limit,
    Allocation,
}
impl From<spirv::Error> for Error { fn from(e: spirv::Error) -> Self { Self::Module(e) } }

/// What the 32 bits of a number are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Number { Float, Int, Uint }

/// How a value goes from the corners of a triangle to its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// With the perspective.
    Smooth,
    /// Evenly over the screen.
    Linear,
    /// The first corner's.
    Flat,
}

/// One to four numbers at a location: an input or output of a shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port { pub location: u32, pub component: u32, pub count: u32, pub number: Number, pub blend: Blend, pub(super) at: u32 }

/// Values the pipeline itself gives to a shader or takes from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BuiltIn {
    Position, PointSize, VertexIndex, InstanceIndex, /** The first corner and the first copy of the draw: both are in the two before. */ BaseVertex, BaseInstance,
    FragCoord, FrontFacing, FragDepth,
    NumWorkgroups, WorkgroupId, LocalInvocationId, GlobalInvocationId, LocalInvocationIndex,
}

/// What a shader wants at a set and binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    /// A buffer of at least so many bytes, only read.
    Uniform { bytes: u32 },
    /// A buffer that is read, and written if `write`. `bytes`: without the array of open length at its end.
    Storage { bytes: u32, write: bool },
    Texture, Sampler, TextureAndSampler,
    /// An image whose pixels are read and written one by one. `format`: the one it must have; `None`: as it comes.
    Image { read: bool, write: bool, format: Option<super::Format> },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding { pub set: u32, pub binding: u32, pub resource: Resource }

/// A shader that has passed the checks and can run.
pub struct Shader {
    stage: Stage,
    pub(super) steps: Vec<run::Step>,
    pub(super) maps: Vec<u32>,
    /// The registers at the start of every invocation: the constants, and zeros.
    pub(super) start: Vec<u32>,
    pub(super) shared: u32,
    pub(super) inputs: Vec<Port>,
    pub(super) outputs: Vec<Port>,
    pub(super) built_in: Vec<(BuiltIn, u32)>,
    pub(super) built_out: Vec<(BuiltIn, u32)>,
    pub(super) bindings: Vec<Binding>,
    push: u32,
    group: [u32; 3],
    pub(super) barriers: bool,
    pub(super) discards: bool,
    /// It asks how something changes from pixel to pixel, so that pixels are drawn four at a time.
    pub(super) slopes: bool,
    /// A bit for each of its bindings that is a texture whose size it leaves to the pixels it is drawn on.
    pub(super) sized: u32,
}

impl Shader {
    /// Checks everything entry point `name` can reach, and makes it ready to run.
    pub fn new(module: &Module, stage: Stage, name: &str) -> Result<Self, Error> { check::compile(module, stage, name) }
    /// The same from a module's bytes.
    pub fn parse(bytes: &[u8], stage: Stage, name: &str) -> Result<Self, Error> { Self::new(&Module::parse(bytes)?, stage, name) }

    pub fn stage(&self) -> Stage { self.stage }
    pub fn inputs(&self) -> &[Port] { &self.inputs }
    pub fn outputs(&self) -> &[Port] { &self.outputs }
    /// Only what the entry point can reach.
    pub fn bindings(&self) -> &[Binding] { &self.bindings }
    /// Bytes of push constants it reads up to.
    pub fn push_bytes(&self) -> u32 { self.push }
    /// Invocations of a compute shader's workgroup in each direction.
    pub fn group(&self) -> [u32; 3] { self.group }
    pub(super) fn takes(&self, b: BuiltIn) -> Option<u32> { self.built_in.iter().find(|x| x.0 == b).map(|x| x.1) }
    pub(super) fn gives(&self, b: BuiltIn) -> Option<u32> { self.built_out.iter().find(|x| x.0 == b).map(|x| x.1) }
}

impl core::fmt::Debug for Shader {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?} shader: {} steps, {} registers, {:?} -> {:?}, {:?}", self.stage, self.steps.len(), self.start.len(), self.inputs, self.outputs, self.bindings)
    }
}
