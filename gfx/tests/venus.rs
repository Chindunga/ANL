//! `agx::venus` without another side: what was said and answered once (gfx/tests/venus/talk.bin, written by
//! `scripts/test-agx-venus.sh --keep`, which talks to the real one) is said again.
#[allow(dead_code)]
#[path = "shaders/jobs.rs"]
mod jobs;
#[path = "compute/run.rs"]
mod run;
use aurora_gfx::agx::{compute::{self, Worker}, venus::{call::Memory, device::{Device, Error, Host, Limits, Lost, Until, Use}}};
use std::collections::HashMap;

static TALK: &[u8] = include_bytes!("venus/talk.bin");
/// Every message and its answer.
fn talk() -> Vec<(&'static [u8], &'static [u8])> {
    let mut rest = TALK;
    let mut part = || { let (n, r) = rest.split_at_checked(4)?; let (p, r) = r.split_at(u32::from_le_bytes(n.try_into().unwrap()) as usize); rest = r; Some(p) };
    std::iter::from_fn(|| Some((part()?, part()?))).collect()
}

/// Answers message `spoil.0` with something else.
#[derive(Default)]
struct Parrot { at: usize, spoil: Option<(usize, Vec<u8>)>, silent_from: Option<usize>, strict: bool, windows: HashMap<u32, Vec<u8>>, next: u32, most: u64 }
impl Host for Parrot {
    fn send(&mut self, stream: &[u8], _: Until, answer: &mut [u8]) -> Result<(), Lost> {
        let (all, at) = (talk(), self.at);
        self.at += 1;
        assert!(stream.len() % 4 == 0 && answer.iter().all(|b| *b == 0));
        if self.silent_from.is_some_and(|n| at >= n) { return Err(Lost); }
        let Some((said, answered)) = all.get(at) else { assert!(!self.strict, "message {at} was never said"); return Ok(()) };
        if self.strict { assert!(stream == *said, "message {at} is not what it was:\n{stream:02x?}\n{said:02x?}"); }
        let what = match &self.spoil { Some((n, b)) if *n == at => b, _ => *answered };
        answer[..what.len()].copy_from_slice(what);
        Ok(())
    }
    fn answers(&self) -> (u32, u64) { (1, 65536) }
    fn share(&mut self, _: Memory, bytes: u64) -> Result<Option<u32>, Lost> {
        assert!(bytes <= self.most, "{bytes} bytes were shared");
        self.next += 1;
        self.windows.insert(self.next, vec![0xAA; bytes as usize]);
        Ok(Some(self.next))
    }
    fn unshare(&mut self, w: u32) { assert!(self.windows.remove(&w).is_some()); }
    fn write(&mut self, w: u32, at: u64, data: &[u8]) -> Result<(), Lost> { self.windows.get_mut(&w).unwrap()[at as usize..][..data.len()].copy_from_slice(data); Ok(()) }
    fn read(&mut self, w: u32, at: u64, out: &mut [u8]) -> Result<(), Lost> { out.copy_from_slice(&self.windows[&w][at as usize..][..out.len()]); Ok(()) }
}
fn limits() -> Limits { Limits { bytes: 1 << 20, ..Limits::default() } }
/// The whole of it: open, the jobs, close. What came of them, and what is left of the other side.
fn all_of_it(p: Parrot) -> (Result<Vec<(String, Vec<u8>)>, compute::Error>, Option<Parrot>) {
    let d = match Device::open(Parrot { most: limits().bytes, ..p }, limits()) { Ok(d) => d, Err(e) => return (Err(e.into()), None) };
    let mut w = Worker::on_device(d, compute::Limits::default());
    let r = run::kept().iter().map(|j| run::run(&mut w, j, true)).collect::<Result<Vec<_>, _>>().map(|r| r.concat());
    let mut d = w.into_device().unwrap();
    d.sweep();
    d.rest();
    assert_eq!(d.used(), 0);
    if matches!(r, Err(compute::Error::Lost)) { assert!(d.is_lost()); }
    if d.is_lost() { let n = d.host().at; assert_eq!(d.buffer(64, Use::Storage).err(), Some(Error::Lost)); assert_eq!(d.host().at, n, "a lost device was spoken to"); }
    (r, Some(d.close()))
}

#[test]
fn the_same_is_said_as_to_the_real_one() {
    let (r, p) = all_of_it(Parrot { strict: true, ..Parrot::default() });
    let (r, p) = (r.unwrap(), p.unwrap());
    assert_eq!(p.at, talk().len());
    assert!(p.windows.is_empty());
    // Nobody ran the shader here: the buffer it would have written is as it was made, all zeros.
    assert!(r[1].1.iter().all(|b| *b == 0));
}

/// The other side falls silent at any point: an error, and nothing more is sent.
#[test]
fn a_silent_device_is_lost() {
    for n in 0..talk().len() {
        let (r, p) = all_of_it(Parrot { silent_from: Some(n), ..Parrot::default() });
        if let Some(p) = &p { assert_eq!(p.at, n + 1, "after message {n}"); }
        if p.is_none() { assert_eq!(r.err(), Some(compute::Error::Lost)); }
    }
}

/// Whatever the other side answers: an error or a result, never a panic, never more memory than was allowed, and no
/// window left open.
#[test]
fn a_lying_device_does_no_harm() {
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; rng };
    let (mut fine, mut not) = (0, 0);
    let mut hear = |n: usize, answer: Vec<u8>| {
        let (r, p) = all_of_it(Parrot { spoil: Some((n, answer)), ..Parrot::default() });
        if let Some(p) = p { assert!(p.windows.is_empty() || r.is_err()); }
        if r.is_ok() { fine += 1 } else { not += 1 }
    };
    for (n, (_, answered)) in talk().into_iter().enumerate() {
        for word in 0..answered.len().div_ceil(4) {
            let mut other = |f: &mut dyn FnMut(u32) -> u32| {
                let mut a = answered.to_vec();
                a.resize(a.len().next_multiple_of(4), 0);
                let w = &mut a[word * 4..][..4];
                let v = f(u32::from_le_bytes((&*w).try_into().unwrap()));
                w.copy_from_slice(&v.to_le_bytes());
                hear(n, a);
            };
            if word < 60 { for v in [0, 1, u32::MAX, -3i32 as u32] { other(&mut |_| v); } }
            other(&mut |v| v ^ 1 << (next() % 32));
            hear(n, answered[..word * 4].to_vec());
        }
    }
    assert!(fine > 100 && not > 100, "{fine} went well, {not} did not");
}

/// A device that does not tell shaders where a draw begins: programs learn that, and such a shader is refused before the device hears of it.
#[test]
fn a_device_that_does_not_say_where_a_draw_begins() {
    let there = |p: Parrot| {
        let mut w = Worker::on_device(Device::open(Parrot { most: limits().bytes, ..p }, limits()).unwrap(), compute::Limits::default());
        let said = w.abilities().draw_places;
        let at = w.device().unwrap().host().at;
        let r = w.render((jobs::spirv("places.vert"), "main"), (jobs::spirv("places.frag"), "main"), aurora_gfx::agx::pipeline::Drawing::new(aurora_gfx::agx::Format::Rgba8));
        (said, r.err(), w.device().unwrap().host().at - at)
    };
    let (said, _, asked) = there(Parrot::default());
    assert!(said && asked > 0);
    // vkGetPhysicalDeviceFeatures2, its structure and the one that follows it: the answer is its last word before the plain features.
    let (n, answer) = talk().into_iter().map(|t| t.1).enumerate().find(|(_, a)| a.starts_with(&147u32.to_le_bytes())).unwrap();
    let mut answer = answer.to_vec();
    assert_eq!(answer[36..40], [1, 0, 0, 0]);
    answer[36] = 0;
    assert_eq!(there(Parrot { spoil: Some((n, answer)), ..Parrot::default() }), (false, Some(compute::Error::Unsupported), 0));
}
