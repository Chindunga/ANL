//! A GPU worker (`abi/gpuipc.rs`): a program's side of one. The program brings shaders (SPIR-V) and data; `gpud`, a process of its
//! own, has them compute and draw on the GPU where there is one, and on the processor elsewhere.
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
    /// What is to be here is missing or unsuitable.
    Binding { set: u32, binding: u32 },
    /// The shaders of a pipeline and what it draws do not go together.
    Parts,
    /// The work did not come to its end; it changed nothing.
    Endless,
    /// The device is gone, and with it all that was made on it. Start another worker.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Uniform, Storage, Vertex, Index }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pipeline(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group(pub u32);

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
    /// More memory between this program and the worker, for whole pictures: `bytes` long at least. The worker takes it as [`ipc::LEND`] by its number.
    pub fn more(&self, bytes: usize) -> Result<Memory, Errno> {
        let pages = bytes.div_ceil(4096);
        if pages as u64 > sysabi::HELPER_PAGES { return Err(Errno::Inval); }
        let nr = checked(syscall(sysabi::SYS_HELPER, sysabi::HELPER_MORE, self.h as u64 | (pages as u64) << 32))? as u32;
        Ok(Memory { nr, at: mmap_shm(nr, pages, true, false)?, bytes: pages * 4096 })
    }
    /// Into the shared memory, and out of it; what is longer than that is cut off.
    pub fn put(&mut self, b: &[u8]) { self.put_at(0, b); }
    fn put_at(&mut self, at: usize, b: &[u8]) {
        let at = at.min(ipc::DATA_BYTES);
        // SAFETY: the memory is mapped as long as this is there, it is so long, and nobody here has a reference to it.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.mem.add(at), b.len().min(ipc::DATA_BYTES - at)) }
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

/// Memory that a worker writes pictures into. It is unmapped when this is dropped; the worker's part of it goes with [`ipc::DROP`].
pub struct Memory { nr: u32, at: *mut u8, bytes: usize }
impl Memory {
    /// What the kernel calls it.
    pub fn number(&self) -> u32 { self.nr }
    pub fn bytes(&self) -> usize { self.bytes }
    /// Out of it, from byte `at` on; false if there is not so much.
    pub fn copy(&self, at: usize, to: &mut [u8]) -> bool {
        if at.checked_add(to.len()).is_none_or(|end| end > self.bytes) { return false; }
        fence(Ordering::SeqCst);
        // SAFETY: the memory is mapped as long as this is there, it is so long, and there is no reference to it.
        unsafe { core::ptr::copy_nonoverlapping(self.at.add(at), to.as_mut_ptr(), to.len()) };
        true
    }
}
impl Drop for Memory { fn drop(&mut self) { let _ = munmap(self.at, self.bytes); } }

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
    /// What can be asked of it, in words (`gfx/src/agx/abilities.rs`): so many of them, or as many as there are.
    pub fn abilities<const N: usize>(&mut self) -> Result<([u32; N], usize), Error> {
        let n = (self.ask(ipc::ABOUT, [ipc::OF_ABILITIES, 0, 0, 0], &[])?.a as usize).min(N);
        let mut b = [[0u8; 4]; N];
        self.line.take(b[..n].as_flattened_mut());
        Ok((b.map(u32::from_le_bytes), n))
    }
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
            ipc::PARTS => Err(Error::Parts),
            _ => Err(Error::Lost),
        }
    }
    fn put(&mut self, b: &[u8]) -> Result<(), Error> { if b.len() > ipc::DATA_BYTES { return Err(Error::Limit); } self.line.put(b); Ok(()) }

    /// A buffer of zeros. The length is in whole words.
    pub fn buffer(&mut self, bytes: u32, kind: Kind) -> Result<Buffer, Error> { Ok(Buffer(self.ask(ipc::BUFFER, [bytes, match kind { Kind::Uniform => ipc::UNIFORM, Kind::Storage => ipc::STORAGE, Kind::Vertex => ipc::VERTEX, Kind::Index => ipc::INDEX }, 0, 0], &[])?.a)) }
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

    /// An image of `ipc::RGBA`, `BGRA`, `DEPTH` or `DEPTH_MARKS`.
    pub fn image(&mut self, width: u32, height: u32, holds: u32) -> Result<Image, Error> { Ok(Image(self.ask(ipc::IMAGE, [width, height, holds, 0], &[])?.a)) }
    /// One of colours that shaders only read, in so many sizes, `levels` with its own.
    pub fn texture(&mut self, width: u32, height: u32, holds: u32, levels: u32) -> Result<Image, Error> { Ok(Image(self.ask(ipc::IMAGE, [width, height, holds, levels], &[])?.a)) }
    /// All pixels of one of those.
    pub fn upload_level(&mut self, i: Image, level: u32, size: (u32, u32), data: &[u8]) -> Result<(), Error> { self.put(data)?; self.ask(ipc::UPLOAD, [i.0, 0, size.0 | size.1 << 16, level], &[]).map(|_| ()) }
    /// Pixels into a part of an image (`at` column and row, `size` width and height), and back: what the shared memory has room for.
    pub fn upload(&mut self, i: Image, at: (u32, u32), size: (u32, u32), data: &[u8]) -> Result<(), Error> { self.put(data)?; self.ask(ipc::UPLOAD, [i.0, at.0 | at.1 << 16, size.0 | size.1 << 16, 0], &[]).map(|_| ()) }
    pub fn download(&mut self, i: Image, at: (u32, u32), size: (u32, u32), out: &mut [u8]) -> Result<(), Error> { self.ask(ipc::DOWNLOAD, [i.0, at.0 | at.1 << 16, size.0 | size.1 << 16, 0], &[])?; self.line.take(out); Ok(()) }
    /// Has the worker take more memory, and an image drawn into that: `width` x `height` pixels from its corner. Returns what the worker calls it.
    pub fn lend(&mut self, bytes: usize) -> Result<(u32, Memory), Error> {
        let m = self.line.more(bytes).map_err(|e| if e == Errno::Inval { Error::Wrong } else { Error::Limit })?;
        Ok((self.lend_as(m.number(), m.bytes() as u32)?, m))
    }
    pub fn lend_as(&mut self, nr: u32, bytes: u32) -> Result<u32, Error> { Ok(self.ask(ipc::LEND, [nr, bytes, 0, 0], &[])?.a) }
    pub fn show(&mut self, i: Image, (width, height): (u32, u32), into: u32) -> Result<(), Error> { self.ask(ipc::SHOW, [i.0, 0, width | height << 16, into], &[]).map(|_| ()) }
    pub fn take_back(&mut self, lent: u32) -> Result<(), Error> { self.ask(ipc::DROP, [lent, 0, 0, 0], &[]).map(|_| ()) }
    /// Runs a group for as many workgroups as the three words at `at` in a storage buffer say.
    pub fn run_counted(&mut self, g: Group, push: &[u8], counts: Buffer, at: u32) -> Result<(), Error> { self.ask(ipc::RUN_COUNTED, [g.0, counts.0, at, 0], push).map(|_| ()) }
    /// Colours from a part of one image, in one of its sizes, to a place in one of another, which holds the same.
    pub fn copy(&mut self, from: (Image, u32), at: (u32, u32), size: (u32, u32), to: (Image, u32), there: (u32, u32)) -> Result<(), Error> {
        let mut more = [0; 32];
        for (b, w) in more.chunks_exact_mut(4).zip([from.1, at.0, at.1, size.0, size.1, to.1, there.0, there.1]) { b.copy_from_slice(&w.to_le_bytes()); }
        self.ask(ipc::COPY, [from.0.0, to.0.0, 0, 0], &more).map(|_| ())
    }
    /// A pipeline that draws, from two modules whose entry points are both "main"; `how`, and what the next two take, as
    /// `gfx::agx::compute::wire` writes it.
    pub fn render(&mut self, vertex: &[u8], fragment: &[u8], how: &[u8]) -> Result<Pipeline, Error> {
        let (v, f, h) = (vertex.len(), fragment.len(), how.len());
        if v + f + h > ipc::DATA_BYTES { return Err(Error::Limit); }
        for (at, part) in [(0, vertex), (v, fragment), (v + f, how)] { self.line.put_at(at, part); }
        Ok(Pipeline(self.ask(ipc::RENDER, [v as u32, f as u32, h as u32, 0], b"main\0main")?.a))
    }
    pub fn group_of(&mut self, p: Pipeline, with: &[u8]) -> Result<Group, Error> { self.put(with)?; Ok(Group(self.ask(ipc::GROUP_OF, [p.0, with.len() as u32, 0, 0], &[])?.a)) }
    pub fn pass(&mut self, pass: &[u8]) -> Result<(), Error> { self.put(pass)?; self.ask(ipc::PASS, [pass.len() as u32, 0, 0, 0], &[]).map(|_| ()) }
    /// Lets go of something. What still needs it keeps it.
    pub fn drop_image(&mut self, i: Image) -> Result<(), Error> { self.ask(ipc::DROP, [i.0, 0, 0, 0], &[]).map(|_| ()) }
    pub fn drop_buffer(&mut self, b: Buffer) -> Result<(), Error> { self.ask(ipc::DROP, [b.0, 0, 0, 0], &[]).map(|_| ()) }
    pub fn drop_pipeline(&mut self, p: Pipeline) -> Result<(), Error> { self.ask(ipc::DROP, [p.0, 0, 0, 0], &[]).map(|_| ()) }
    pub fn drop_group(&mut self, g: Group) -> Result<(), Error> { self.ask(ipc::DROP, [g.0, 0, 0, 0], &[]).map(|_| ()) }
}
