#![no_main]
//! Programs that compute on the GPU, from both sides: a program that asks its worker for anything at all (`gpud`), and an app
//! whose worker answers with anything at all (the SDK's `gpu`).
use appkit::gpu::{Buffer, Gone, Kind, Queue, Said, Wire, PART};
use aurora_gfx::agx::compute::{serve::{ipc, serve, Shared}, Limits, Nowhere, Worker};
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeSet;

#[path = "../../gfx/tests/shaders/any.rs"]
#[allow(dead_code)]
mod any;

macro_rules! ours { ($($n:literal)*) => { [$(include_bytes!(concat!("../../gfx/shaders/", $n, ".spv")), include_bytes!(concat!("../../gfx/shaders/", $n, ".o.spv")),)*] } }
static OURS: [&[u8]; 14] = ours!("floats.comp" "ints.comp" "flow.comp" "memory.comp" "group.comp" "picture.comp" "until.comp");
const LIMITS: Limits = Limits { bytes: 1 << 20, objects: 24, steps: 200_000 };

/// The input, byte by byte; zeros after its end.
struct From<'a>(&'a [u8]);
impl From<'_> {
    fn byte(&mut self) -> u8 { let Some((b, rest)) = self.0.split_first() else { return 0 }; self.0 = rest; *b }
    fn word(&mut self) -> u32 { u32::from_le_bytes([self.byte(), self.byte(), self.byte(), self.byte()]) }
    /// Mostly a small number, sometimes a large one or any.
    fn some(&mut self) -> u32 {
        match self.byte() { b @ 0..=199 => (b % 40).into(), b @ 200..=229 => u32::from(b - 199) * 4096 / 4, b @ 230..=247 => [255, 256, 257, 65536, PART as u32 - 4, PART as u32, PART as u32 + 4, 1 << 20, 1 << 31, u32::MAX, u32::MAX - 3, 0][b as usize % 12], _ => self.word() }
    }
}

struct Memory(Vec<u8>);
impl Shared for Memory {
    fn take(&self, n: usize) -> Vec<u8> { self.0[..n].to_vec() }
    fn give(&mut self, b: &[u8]) { self.0[..b.len()].copy_from_slice(b); }
}

/// Requests to a worker on the processor.
fn asked(mut f: From) {
    let mut w: Worker<Nowhere> = Worker::on_processor(LIMITS);
    let mut m = Memory(vec![0; PART]);
    let mut given = BTreeSet::new();
    for nr in 0..48 {
        if f.0.is_empty() { break; }
        let mut q = ipc::Ask { op: u32::from(f.byte()) % 10, nr, a: f.some(), b: f.some(), c: f.some(), d: 1 };
        let mut more = Vec::new();
        match q.op {
            ipc::BUFFER => q.b = 1 + q.b % 3,
            ipc::WRITE => for i in 0..8 { m.0[i] = f.byte(); },
            ipc::COMPUTE => {
                let mut words: Vec<u32> = OURS[f.byte() as usize % OURS.len()].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                if f.byte() % 2 == 1 { any::change(&mut words, &mut || (0..3).fold(0, |n, _| n << 8 | u64::from(f.byte()))); }
                if q.a < 200 { q.a = words.len() as u32 * 4; }
                for (to, w) in m.0.chunks_exact_mut(4).zip(words) { to.copy_from_slice(&w.to_le_bytes()); }
                more = if f.byte() < 240 { b"main".to_vec() } else { (0..5).map(|_| f.byte()).collect() };
            }
            ipc::GROUP => {
                q.b = q.b.min(40);
                // Most often what is there: the last buffers, at the first bindings.
                for i in 0..q.b {
                    let b = f.byte();
                    let of = given.iter().rev().nth(b as usize % 8).copied().unwrap_or(b.into());
                    for (j, v) in [u32::from(b == 255), i, of].into_iter().enumerate() { m.0[(i * 12) as usize + j * 4..][..4].copy_from_slice(&v.to_le_bytes()); }
                }
            }
            ipc::RUN => { (q.b, q.c) = (q.b % 70000, q.c % 9); q.d = 1 + u32::from(f.byte() == 255); more = (0..f.byte() as usize).map(|i| i as u8).collect(); }
            _ => {}
        }
        // Many requests are about something there is.
        if matches!(q.op, ipc::DROP | ipc::WRITE | ipc::READ | ipc::GROUP | ipc::RUN) { if let Some(id) = given.iter().rev().nth(q.a as usize % 16) { q.a = *id; } }
        let a = serve(&mut w, &q, &more, &mut m);
        assert_eq!(a.nr, nr);
        assert!(a.state <= ipc::ENDLESS, "a worker on the processor was lost");
        assert!(w.used() <= LIMITS.bytes);
        if a.state == ipc::DONE && matches!(q.op, ipc::BUFFER | ipc::COMPUTE | ipc::GROUP) { assert!(given.insert(a.a), "a number was given twice"); }
    }
}

/// A worker that says what the input says.
struct Any<'a> { f: From<'a>, nr: u32, open: bool, asked: usize }
impl Wire for Any<'_> {
    fn send(&mut self, b: &[u8]) -> Result<(), Gone> {
        assert!(self.open, "spoken to after it was gone");
        let q = ipc::Ask::from(b).expect("a whole request");
        assert!(b.len() - ipc::ASK <= ipc::MORE_MAX);
        (self.nr, self.asked) = (q.nr, self.asked + 1);
        if self.f.byte() == 255 { self.open = false; return Err(Gone); }
        Ok(())
    }
    fn hear(&mut self) -> Result<Option<[u8; ipc::ANSWER]>, Gone> {
        assert!(self.open, "listened to after it was gone");
        let a = match self.f.byte() {
            0..=199 => ipc::Answer { nr: self.nr, state: ipc::DONE, a: self.f.some(), b: self.f.some() },
            200..=239 => ipc::Answer { nr: self.nr, state: u32::from(self.f.byte() % 9), a: self.f.word(), b: self.f.word() },
            240..=249 => { self.open = false; ipc::Answer { nr: self.nr.wrapping_add(self.f.some() | 1 << 31), state: 0, a: 0, b: 0 } }
            _ => { self.open = false; return Err(Gone); }
        };
        if a.state >= ipc::LOST { self.open = false; }
        Ok(Some(a.bytes()))
    }
    fn put(&mut self, b: &[u8]) { assert!(b.len() <= PART); }
    fn take(&mut self, to: &mut [u8]) { assert!(to.len() <= PART); to.fill(self.f.byte()); }
}
fn answered(mut f: From) {
    let what: Vec<[u8; 3]> = (0..f.byte() % 24).map(|_| [f.byte(), f.byte(), f.byte()]).collect();
    let mut q = Queue::new(Any { f, nr: 0, open: true, asked: 0 });
    let (mut buffers, mut pipelines, mut groups): (Vec<Buffer>, _, _) = (Vec::new(), Vec::new(), Vec::new());
    let (mut reads, mut lost) = (Vec::new(), false);
    for [op, a, b] in what {
        let (at, i) = (u32::from(b) * 4, a as usize);
        match op % 9 {
            0 => buffers.push(q.buffer(at, if a % 2 == 0 { Kind::Storage } else { Kind::Uniform })),
            1 => if let Some(to) = buffers.get(i % buffers.len().max(1)) { q.write(*to, at, vec![op; if a > 250 { PART + 4 } else { i }]); },
            2 => if let Some(of) = buffers.get(i % buffers.len().max(1)) { let n = if a > 250 { 2 * PART } else { b as usize }; reads.push((q.read(*of, at, n), n)); },
            3 => pipelines.push(q.pipeline(&vec![op; if a > 250 { PART + 1 } else { i }], if b > 250 { "a very long name, repeated: a very long name" } else { "main" })),
            4 => if let Some(p) = pipelines.get(i % pipelines.len().max(1)) { let with: Vec<_> = buffers.iter().map(|x| (0, a.into(), *x)).cycle().take(if buffers.is_empty() { 0 } else { b as usize % 40 }).collect(); groups.push(q.group(*p, &with)); },
            5 => if let Some(g) = groups.get(i % groups.len().max(1)) { q.run(*g, &vec![1; b as usize * 2], [a.into(), 1, 1]); },
            6 => if let Some(x) = buffers.get(i % buffers.len().max(1)) { q.drop_buffer(*x); },
            7 => if let Some(x) = groups.get(i % groups.len().max(1)) { q.drop_group(*x); },
            _ => for _ in 0..a % 4 { if let Some(s) = q.step() { heard(s, &mut reads, &mut lost); } },
        }
    }
    let mut n = 0;
    while let Some(s) = q.step() { heard(s, &mut reads, &mut lost); n += 1; assert!(n < 1000); }
    assert!(!q.busy(), "it waits for nothing");
    if !lost { assert!(reads.is_empty(), "nothing was said to a question"); }
}
fn heard(s: Said, reads: &mut Vec<(appkit::gpu::Reading, usize)>, lost: &mut bool) {
    assert!(!*lost, "something came after the end");
    match s {
        Said::Data(r, d) => { let i = reads.iter().position(|x| x.0 == r).expect("not asked for, or twice"); assert_eq!(d.len(), reads.remove(i).1); }
        Said::Refused(appkit::gpu::What::Read(r), _) => { let i = reads.iter().position(|x| x.0 == r).expect("not asked for, or twice"); reads.remove(i); }
        Said::Lost => *lost = true,
        _ => {}
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((which, rest)) = data.split_first() else { return };
    if which % 2 == 0 { asked(From(rest)) } else { answered(From(rest)) }
});
