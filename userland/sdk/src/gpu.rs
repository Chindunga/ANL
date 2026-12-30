//! Computing (1.24) and drawing (1.25) with shaders of the app's own, on the GPU where the system can use one and on the processor elsewhere. What
//! an app can ask for is in [`appkit::gpu`].
//!
//! Start one with [`start`], ask for everything at once, and call [`Queue::step`](appkit::gpu::Queue::step) from `App::work` until
//! there is nothing more. Return [`waits`] from `App::waits`, so that `work` is called as soon as something is there.
pub use appkit::gpu::{Buffer, Error, Frame, Group, Kind, Pipeline, Reading, Said, What, Work};
/// Images, and what a pipeline draws and how (1.25).
pub use appkit::gpu::{Area, Attribute, Bound, ColorBlend, ColorSpace, Compare, Cull, Depth, Draw, Drawing, Filter, Format, Front, Image, IndexFormat, Load, Pass, Sampler, Samples, Stencil, StencilFace, StencilOp, Topology, VertexBuffer, VertexFormat, Viewport, Wrap};
extern crate alloc;
use alloc::rc::Rc;
use appkit::gpu::{Gone, Pixels, Queue, Wire};
use aurora_userland::gpu::{Line, Memory, ANSWER_MS};
use aurora_userland::sysabi::Errno;
use aurora_userland::uptime_ms;

/// The app's side of the channel, and when something was last asked.
pub struct Channel { line: Line, since: u64 }
impl Wire for Channel {
    fn send(&mut self, message: &[u8]) -> Result<(), Gone> { self.since = uptime_ms(); self.line.send(message).map_err(|_| Gone) }
    fn hear(&mut self) -> Result<Option<[u8; aurora_userland::gpuipc::ANSWER]>, Gone> {
        match self.line.hear() {
            Ok(None) if uptime_ms().saturating_sub(self.since) > ANSWER_MS => Err(Gone),
            r => r.map_err(|_| Gone),
        }
    }
    fn put(&mut self, b: &[u8]) { self.line.put(b) }
    fn take(&mut self, to: &mut [u8]) { self.line.take(to) }
    fn more(&mut self, bytes: usize) -> Option<(u32, Rc<dyn Pixels>)> { self.line.more(bytes).ok().map(|m| (m.number(), Rc::new(Picture(m)) as Rc<dyn Pixels>)) }
}
struct Picture(Memory);
impl Pixels for Picture {
    fn bytes(&self) -> usize { self.0.bytes() }
    fn copy(&self, at: usize, to: &mut [u8]) { self.0.copy(at, to); }
}
pub type Gpu = Queue<Channel>;

/// A worker for this app. An error: `Errno::Again` when too many are at work now (an app may have two); before ABI 1.46 there
/// are none (`Errno::NoSys`).
pub fn start() -> Result<Gpu, Errno> { Ok(Queue::new(Channel { line: Line::open()?, since: uptime_ms() })) }
/// For `App::waits`.
pub fn waits(g: &Gpu) -> Option<u32> { if g.busy() { g.wire().map(|c| c.line.handle()) } else { None } }
