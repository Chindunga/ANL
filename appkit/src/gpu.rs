//! Computing with shaders of the app's own (1.24): what an app asks for, one after the other.
//!
//! An app brings compute shaders (SPIR-V; what they may use is in docs/AGX.md) and data. A process of the system's own, locked in
//! so that it can only compute, checks the shaders and runs them: on the GPU where the system can use one, elsewhere on the
//! processor, with the same results. A shader that is broken, or never ends, can harm neither the app nor the screen.
//!
//! Nothing here waits. Everything that is asked for is done in that order, and may name what was made before it at once;
//! [`Queue::step`] brings what is there.
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use gfx::agx::compute::serve::ipc::{self, Answer, Ask};

/// The way to the worker: a channel, and memory that both have.
pub trait Wire {
    /// Sends a request. An error: the worker is gone.
    fn send(&mut self, message: &[u8]) -> Result<(), Gone>;
    /// The answer, if it is there.
    fn hear(&mut self) -> Result<Option<[u8; ipc::ANSWER]>, Gone>;
    /// Into the shared memory, and out of it: at most [`PART`] bytes.
    fn put(&mut self, b: &[u8]);
    fn take(&mut self, to: &mut [u8]);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gone;
pub const PART: usize = ipc::DATA_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Uniform, Storage }
/// Numbers given by a [`Queue`]. One means nothing to another queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Buffer(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pipeline(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Group(u32);
/// A run that was asked for, and data that was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Work(u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reading(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Something that is not there (also because making it was refused), or outside of a buffer, or not in whole words.
    Wrong,
    /// More than an app may have, or than the GPU can do.
    Limit,
    /// The shader is not valid, or uses what is not in the subset; the word of the module this is about.
    Shader(u32),
    /// A buffer is missing or unsuitable here.
    Binding { set: u32, binding: u32 },
    /// The work did not come to its end. It changed nothing.
    Endless,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What { Buffer(Buffer), Pipeline(Pipeline), Group(Group), Write(Buffer), Read(Reading), Run(Work) }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// Once, first: whether a GPU does the work, and how many bytes all buffers together may have.
    Ready { on_gpu: bool, bytes: u32 },
    Done(Work),
    Data(Reading, Vec<u8>),
    Refused(What, Error),
    /// The GPU was taken away (its driver was started again, or work on it did not end), and everything made here is gone.
    /// Nothing more comes; an app that wants to go on starts another.
    Lost,
}

enum Job {
    About,
    Buffer { new: u32, bytes: u32, kind: Kind },
    Write { to: Buffer, at: u32, data: Vec<u8>, sent: usize },
    Read { r: Reading, from: Buffer, at: u32, data: Vec<u8>, got: usize },
    Pipeline { new: u32, module: Vec<u8>, entry: String },
    Group { new: u32, of: Pipeline, with: Vec<(u32, u32, Buffer)> },
    Run { w: Work, g: Group, push: Vec<u8>, count: [u32; 3] },
    Drop(u32),
}
impl Job {
    fn what(&self) -> Option<What> {
        Some(match self {
            Job::About | Job::Drop(_) => return None,
            Job::Buffer { new, .. } => What::Buffer(Buffer(*new)), Job::Pipeline { new, .. } => What::Pipeline(Pipeline(*new)), Job::Group { new, .. } => What::Group(Group(*new)),
            Job::Write { to, .. } => What::Write(*to), Job::Read { r, .. } => What::Read(*r), Job::Run { w, .. } => What::Run(*w),
        })
    }
}
/// What there is to send for a job.
enum Next { Ask(u32, [u32; 4], Vec<u8>), Nothing(Option<Said>) }

pub struct Queue<W: Wire> {
    w: Option<W>, nr: u32, last: u32,
    /// The worker's numbers for ours.
    there: BTreeMap<u32, u32>,
    jobs: VecDeque<Job>, on: Option<Job>, said: VecDeque<Said>,
}

impl<W: Wire> Queue<W> {
    pub fn new(w: W) -> Self {
        let mut q = Queue { w: Some(w), nr: 0, last: 0, there: BTreeMap::new(), jobs: VecDeque::new(), on: None, said: VecDeque::new() };
        q.add(Job::About);
        q
    }
    pub fn wire(&self) -> Option<&W> { self.w.as_ref() }
    /// Whether something that was asked for is still to come.
    pub fn busy(&self) -> bool { self.on.is_some() || !self.said.is_empty() }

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
    /// The buffers for a pipeline: (set, binding, buffer) for each of its bindings.
    pub fn group(&mut self, of: Pipeline, with: &[(u32, u32, Buffer)]) -> Group { let new = self.name(); self.add(Job::Group { new, of, with: with.into() }); Group(new) }
    /// Runs the pipeline of a group for so many workgroups, with these push constants.
    pub fn run(&mut self, g: Group, push: &[u8], count: [u32; 3]) -> Work { let w = Work(self.name()); self.add(Job::Run { w, g, push: push.into(), count }); w }
    /// Lets go of something, once what was asked for before is done. What still needs it keeps it.
    pub fn drop_buffer(&mut self, b: Buffer) { self.add(Job::Drop(b.0)); }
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
        let no = |j: &Job, e| Next::Nothing(j.what().map(|w| Said::Refused(w, e)));
        let there = |n: u32| self.there.get(&n).copied();
        let Some(w) = self.w.as_mut() else { return Next::Nothing(None) };
        let ask = |op, a| Next::Ask(op, a, Vec::new());
        match &*j {
            Job::About => ask(ipc::ABOUT, [0; 4]),
            Job::Buffer { bytes, kind, .. } => ask(ipc::BUFFER, [*bytes, match kind { Kind::Uniform => ipc::UNIFORM, Kind::Storage => ipc::STORAGE }, 0, 0]),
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
                let mut b = Vec::new();
                for (set, binding, buffer) in with {
                    let Some(buffer) = there(buffer.0) else { return no(j, Error::Binding { set: *set, binding: *binding }) };
                    for w in [*set, *binding, buffer] { b.extend_from_slice(&w.to_le_bytes()); }
                }
                let Some(p) = there(of.0) else { return no(j, Error::Wrong) };
                w.put(&b);
                ask(ipc::GROUP, [p, with.len() as u32, 0, 0])
            }
            Job::Run { g, push, count, .. } => match there(g.0) {
                _ if push.len() > ipc::MORE_MAX => no(j, Error::Limit),
                Some(g) => Next::Ask(ipc::RUN, [g, count[0], count[1], count[2]], push.clone()),
                None => no(j, Error::Wrong),
            },
            Job::Drop(id) => match self.there.remove(id) { Some(n) => Next::Ask(ipc::DROP, [n, 0, 0, 0], Vec::new()), None => Next::Nothing(None) },
        }
    }

    fn heard(&mut self, a: Answer) {
        let Some(mut j) = self.on.take() else { return };
        let e = match a.state {
            ipc::DONE => None,
            ipc::WRONG => Some(Error::Wrong), ipc::LIMIT => Some(Error::Limit), ipc::SHADER => Some(Error::Shader(a.a)),
            ipc::BINDING => Some(Error::Binding { set: a.a, binding: a.b }), ipc::ENDLESS => Some(Error::Endless),
            _ => return self.lost(),
        };
        if let Some(e) = e {
            self.said.extend(j.what().map(|w| Said::Refused(w, e)));
            return self.go();
        }
        match &mut j {
            Job::About => self.said.push_back(Said::Ready { on_gpu: a.a == ipc::ON_DEVICE, bytes: a.b }),
            Job::Buffer { new, .. } | Job::Pipeline { new, .. } | Job::Group { new, .. } => { self.there.insert(*new, a.a); }
            Job::Write { data, sent, .. } => { *sent = data.len().min(*sent + PART); if *sent < data.len() { self.jobs.push_front(j); } }
            Job::Read { r, data, got, .. } => {
                let n = (data.len() - *got).min(PART);
                if let Some(w) = &mut self.w { w.take(&mut data[*got..*got + n]); }
                *got += n;
                if *got < data.len() { self.jobs.push_front(j); } else { self.said.push_back(Said::Data(*r, core::mem::take(data))); }
            }
            Job::Run { w, .. } => self.said.push_back(Said::Done(*w)),
            Job::Drop(_) => {}
        }
        self.go();
    }
}
