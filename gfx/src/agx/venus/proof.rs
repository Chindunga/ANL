//! Whether a device does what it should: a shader with loops, branches, switches and functions (gfx/shaders/flow.comp) runs
//! there and on the interpreter, and what they leave must be the same to the bit.
use super::device::{Device, Error, Given, Host, Use};
use crate::agx::{buffers::{BufferDesc, BufferPool, Usage}, pipeline::{Bound, ComputePipeline, Dispatch, Group, Layout}, resources::ImagePool, shader::Shader, spirv::{Module, Stage}, Capabilities, SoftwareQueue};
use alloc::{sync::Arc, vec, vec::Vec};

static SHADER: &[u8] = include_bytes!("../../../shaders/flow.comp.o.spv");
const NUMBERS: usize = 96;
const GROUPS: [u32; 3] = [4, 3, 1];
const IN: usize = NUMBERS * 4;
pub const OUT: usize = NUMBERS * 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    Device(Error),
    /// The interpreter itself could not do it.
    Here,
    /// The first word that is not the same: where, what the device left, and what it should be.
    Differs(usize, u32, u32),
}
impl From<Error> for Failed { fn from(e: Error) -> Self { Failed::Device(e) } }

/// Runs it `times` times on the device, each with other numbers.
pub fn compute<H: Host>(d: &mut Device<H>, times: u32) -> Result<(), Failed> {
    let module = Module::parse(SHADER).map_err(|_| Failed::Here)?;
    let pipeline = d.compute(&module, "main")?;
    let (from, to) = (d.buffer(IN as u64, Use::Storage)?, d.buffer(OUT as u64, Use::Storage)?);
    let group = d.group(&pipeline, &[(0, 0, Given::Buffer(&from)), (0, 1, Given::Buffer(&to))])?;
    let mut seed = 0x9E37_79B9u32;
    for round in 0..times {
        let numbers: Vec<u8> = (0..NUMBERS).flat_map(|_| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed.to_le_bytes() }).collect();
        let push = [(9 + round).to_le_bytes(), (-1000i32).to_le_bytes()].concat();
        d.write(&from, 0, &numbers)?;
        d.write(&to, 0, &[0; OUT])?;
        d.dispatch(&group, &push, GROUPS)?;
        let mut there = vec![0; OUT];
        d.read(&to, 0, &mut there)?;
        let here = interpreted(&module, &numbers, push).ok_or(Failed::Here)?;
        let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        if let Some(i) = (0..OUT).step_by(4).find(|&i| word(&there, i) != word(&here, i)) { return Err(Failed::Differs(i / 4, word(&there, i), word(&here, i))); }
    }
    Ok(())
}

fn interpreted(module: &Module, numbers: &[u8], push: Vec<u8>) -> Option<Vec<u8>> {
    let shader = Arc::new(Shader::new(module, Stage::Compute, "main").ok()?);
    let mut buffers = BufferPool::new(1 << 16);
    let mut buffer = |bytes| buffers.create(BufferDesc { bytes, usage: Usage::STORAGE.with(Usage::TRANSFER_DST).with(Usage::TRANSFER_SRC) }).ok();
    let (from, to) = (buffer(IN)?, buffer(OUT)?);
    buffers.write(from, 0, numbers).ok()?;
    let layout = Arc::new(Layout::of(&[&shader]).ok()?);
    let bound = |buffer| Bound::Buffer { buffer, offset: 0, bytes: None };
    let groups = vec![Arc::new(Group::new(&layout, 0, &[(0, bound(from)), (1, bound(to))], &buffers).ok()?)];
    let d = Dispatch { pipeline: Arc::new(ComputePipeline::new(layout, shader).ok()?), groups, push, count: GROUPS };
    SoftwareQueue::default().submit_dispatch(&d, &mut ImagePool::new(Capabilities::software(1 << 16), 1 << 16), &mut buffers).ok()?;
    let mut out = vec![0; OUT];
    buffers.read(to, 0, &mut out).ok()?;
    Some(out)
}
