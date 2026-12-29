//! A GPU worker (`abi/gpuipc.rs`): a program's side of one. The program brings shaders (SPIR-V) and data; `gpud`, a process of its
//! own, has them computed on the GPU where there is one, and on the processor elsewhere.
use crate::gpuipc::{self as ipc, Answer, Ask};
use crate::sysabi::{self, Errno};
use crate::{chan_read, chan_wait, chan_write, checked, handle_close, mmap_shm, munmap, syscall};
use core::sync::atomic::{fence, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is no worker to be had now: too many are at work, or there is too little memory.
    Busy,
    /// Something that is not there, or outside of a buffer.
    Wrong,
    /// More than a program may have, or than the device can do.
    Limit,
    /// The shader is not valid, or uses what is not in the subset (docs/AGX.md); the word of the module it is about.
    Shader(u32),
    /// A buffer is missing or unsuitable here.
    Binding { set: u32, binding: u32 },
    /// The work did not come to its end; it changed nothing.
    Endless,
    /// The device is gone, and with it all that was made on it. Start another worker.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Uniform, Storage }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pipeline(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group(u32);

/// The way to a worker: a channel, and memory that both have. It ends when this is dropped.
pub struct Line { h: u32, mem: *mut u8 }
impl Line {
    pub fn open() -> Result<Line, Errno> {
        let r = checked(syscall(sysabi::SYS_HELPER, sysabi::HELPER_GPU, 0))?;
        let (h, id) = (r as u32, (r >> 32) as u32);
        match mmap_shm(id, ipc::PAGES as usize, true, false) {
            Ok(mem) => Ok(Line { h, mem }),
            Err(e) => { let _ = handle_close(h); Err(e) }
        }
    }
    /// The handle that has something to read when there is an answer.
    pub fn handle(&self) -> u32 { self.h }
    /// Sends a request, with what goes behind it. One at a time.
    pub fn send(&self, message: &[u8]) -> Result<(), Errno> { fence(Ordering::SeqCst); chan_write(self.h, message, &[]).map(|_| ()) }
    /// The answer, if it is there. An error: the worker is gone.
    pub fn hear(&self) -> Result<Option<[u8; ipc::ANSWER]>, Errno> {
        let mut b = [0; ipc::ANSWER];
        match chan_read(self.h, &mut b, &mut []) { Ok((n, _)) if n == b.len() => {} Err(Errno::Again) => return Ok(None), Ok(_) => return Err(Errno::Inval), Err(e) => return Err(e) }
        fence(Ordering::SeqCst);
        Ok(Some(b))
    }
    /// Into the shared memory, and out of it; what is longer than that is cut off.
    pub fn put(&mut self, b: &[u8]) {
        // SAFETY: the memory is mapped as long as this is there, it is so long, and nobody here has a reference to it.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.mem, b.len().min(ipc::DATA_BYTES)) }
    }
    pub fn take(&self, to: &mut [u8]) {
        // SAFETY: as above.
        unsafe { core::ptr::copy_nonoverlapping(self.mem, to.as_mut_ptr(), to.len().min(ipc::DATA_BYTES)) }
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        let _ = handle_close(self.h);
        let _ = munmap(self.mem, ipc::BYTES);
    }
}

/// A worker, and all that was made with it. Everything here waits until it is done; apps use the SDK's `gpu`, which does not.
pub struct Gpu { line: Line, nr: u32, on_device: bool, bytes: u32 }

/// Longer than any work may take.
pub const ANSWER_MS: u64 = 120_000;

impl Gpu {
    pub fn start() -> Result<Gpu, Error> {
        let mut g = Gpu { line: Line::open().map_err(|_| Error::Busy)?, nr: 0, on_device: false, bytes: 0 };
        let a = g.ask(ipc::ABOUT, [0; 4], &[])?;
        (g.on_device, g.bytes) = (a.a == ipc::ON_DEVICE, a.b);
        Ok(g)
    }
    /// Whether the work is done by a GPU. (The results are the same.)
    pub fn on_device(&self) -> bool { self.on_device }
    /// How many bytes all buffers together may have.
    pub fn room(&self) -> u32 { self.bytes }

    fn ask(&mut self, op: u32, [a, b, c, d]: [u32; 4], more: &[u8]) -> Result<Answer, Error> {
        if more.len() > ipc::MORE_MAX { return Err(Error::Limit); }
        self.nr = self.nr.wrapping_add(1);
        let mut m = [0u8; ipc::ASK + ipc::MORE_MAX];
        m[..ipc::ASK].copy_from_slice(&Ask { op, nr: self.nr, a, b, c, d }.bytes());
        m[ipc::ASK..ipc::ASK + more.len()].copy_from_slice(more);
        // A worker that is gone, or does not answer, is of no more use, whatever the reason.
        self.line.send(&m[..ipc::ASK + more.len()]).map_err(|_| Error::Lost)?;
        chan_wait(&[self.line.handle()], ANSWER_MS).map_err(|_| Error::Lost)?;
        let m = self.line.hear().ok().flatten().ok_or(Error::Lost)?;
        let a = Answer::from(&m).filter(|a| a.nr == self.nr).ok_or(Error::Lost)?;
        match a.state {
            ipc::DONE => Ok(a),
            ipc::WRONG => Err(Error::Wrong),
            ipc::LIMIT => Err(Error::Limit),
            ipc::SHADER => Err(Error::Shader(a.a)),
            ipc::BINDING => Err(Error::Binding { set: a.a, binding: a.b }),
            ipc::ENDLESS => Err(Error::Endless),
            _ => Err(Error::Lost),
        }
    }
    fn put(&mut self, b: &[u8]) -> Result<(), Error> { if b.len() > ipc::DATA_BYTES { return Err(Error::Limit); } self.line.put(b); Ok(()) }

    /// A buffer of zeros. The length is in whole words.
    pub fn buffer(&mut self, bytes: u32, kind: Kind) -> Result<Buffer, Error> { Ok(Buffer(self.ask(ipc::BUFFER, [bytes, match kind { Kind::Uniform => ipc::UNIFORM, Kind::Storage => ipc::STORAGE }, 0, 0], &[])?.a)) }
    /// Writes into a buffer, from byte `at` on, in whole words.
    pub fn write(&mut self, b: Buffer, at: u32, data: &[u8]) -> Result<(), Error> {
        for (i, part) in data.chunks(ipc::DATA_BYTES).enumerate() {
            self.put(part)?;
            let at = at.checked_add((i * ipc::DATA_BYTES) as u32).ok_or(Error::Wrong)?;
            self.ask(ipc::WRITE, [b.0, at, part.len() as u32, 0], &[])?;
        }
        Ok(())
    }
    pub fn read(&mut self, b: Buffer, at: u32, out: &mut [u8]) -> Result<(), Error> {
        for (i, part) in out.chunks_mut(ipc::DATA_BYTES).enumerate() {
            let at = at.checked_add((i * ipc::DATA_BYTES) as u32).ok_or(Error::Wrong)?;
            self.ask(ipc::READ, [b.0, at, part.len() as u32, 0], &[])?;
            self.line.take(part);
        }
        Ok(())
    }
    /// A compute shader: a SPIR-V module, and the name of its entry point.
    pub fn compute(&mut self, module: &[u8], entry: &str) -> Result<Pipeline, Error> { self.put(module)?; Ok(Pipeline(self.ask(ipc::COMPUTE, [module.len() as u32, 0, 0, 0], entry.as_bytes())?.a)) }
    /// The buffers for a pipeline: (set, binding, buffer) for each of its bindings.
    pub fn group(&mut self, p: Pipeline, with: &[(u32, u32, Buffer)]) -> Result<Group, Error> {
        if with.len() > ipc::BINDINGS { return Err(Error::Limit); }
        let mut b = [0u8; ipc::BINDINGS * 12];
        for (to, w) in b.chunks_exact_mut(12).zip(with) { for (to, w) in to.chunks_exact_mut(4).zip([w.0, w.1, w.2 .0]) { to.copy_from_slice(&w.to_le_bytes()); } }
        self.put(&b[..with.len() * 12])?;
        Ok(Group(self.ask(ipc::GROUP, [p.0, with.len() as u32, 0, 0], &[])?.a))
    }
    /// Runs the pipeline of a group for so many workgroups, and returns when that is done.
    pub fn run(&mut self, g: Group, push: &[u8], count: [u32; 3]) -> Result<(), Error> { self.ask(ipc::RUN, [g.0, count[0], count[1], count[2]], push).map(|_| ()) }
    /// Lets go of something. What still needs it keeps it.
    pub fn drop_buffer(&mut self, b: Buffer) -> Result<(), Error> { self.ask(ipc::DROP, [b.0, 0, 0, 0], &[]).map(|_| ()) }
    pub fn drop_pipeline(&mut self, p: Pipeline) -> Result<(), Error> { self.ask(ipc::DROP, [p.0, 0, 0, 0], &[]).map(|_| ()) }
    pub fn drop_group(&mut self, g: Group) -> Result<(), Error> { self.ask(ipc::DROP, [g.0, 0, 0, 0], &[]).map(|_| ()) }
}
