//! The jobs of shaders/jobs.rs on a Vulkan device behind messages.
use crate::jobs;
use aurora_gfx::agx::{spirv::Module, venus::device::{Device, Error, Host, Use}};

/// One of the jobs on the device: what it left in the storage buffers, by their names.
pub fn run<H: Host>(d: &mut Device<H>, job: &jobs::Job, optimized: bool) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let jobs::Work::Compute(name, count) = &job.work else { return Err(Error::Unsupported) };
    let module = Module::parse(jobs::spirv(&if optimized { format!("{name}.o") } else { (*name).into() })).unwrap();
    let pipeline = d.compute(&module, "main")?;
    let mut buffers = Vec::new();
    for r in &job.res {
        let jobs::Res::Buffer { at, uniform, data } = r else { return Err(Error::Unsupported) };
        let b = d.buffer(data.len() as u64, if *uniform { Use::Uniform } else { Use::Storage })?;
        d.write(&b, 0, data)?;
        buffers.push((*at, *uniform, b));
    }
    let with: Vec<_> = buffers.iter().map(|(at, _, b)| (at.0, at.1, b)).collect();
    let group = d.group(&pipeline, &with)?;
    d.dispatch(&group, &job.push, *count)?;
    buffers.iter().filter(|b| !b.1).map(|(at, _, b)| { let mut v = vec![0; b.bytes() as usize]; d.read(b, 0, &mut v)?; Ok((format!("{}.{}.{}.out", job.name, at.0, at.1), v)) }).collect()
}
