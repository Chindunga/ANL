//! The jobs of shaders/jobs.rs as a program would have `gpud` do them.
use crate::jobs;
use aurora_gfx::agx::{compute::{Error, Worker}, venus::device::{Host, Use}};

/// What the job left in the storage buffers, by their names. None: it is not compute work with buffers alone.
pub fn run<H: Host>(w: &mut Worker<H>, job: &jobs::Job, optimized: bool) -> Option<Result<Vec<(String, Vec<u8>)>, Error>> {
    let jobs::Work::Compute(name, count) = &job.work else { return None };
    if job.res.iter().any(|r| !matches!(r, jobs::Res::Buffer { .. })) { return None; }
    Some((|| {
        let p = w.pipeline(jobs::spirv(&if optimized { format!("{name}.o") } else { (*name).into() }), "main")?;
        let (mut with, mut out) = (Vec::new(), Vec::new());
        for r in &job.res {
            let jobs::Res::Buffer { at, uniform, data } = r else { continue };
            let b = w.buffer(data.len() as u64, if *uniform { Use::Uniform } else { Use::Storage })?;
            w.write(b, 0, data)?;
            with.push((at.0, at.1, b));
            if !uniform { out.push((format!("{}.{}.{}.out", job.name, at.0, at.1), b, data.len())); }
        }
        let g = w.group(p, &with)?;
        w.run(g, &job.push, *count)?;
        let got = out.into_iter().map(|(n, b, len)| { let mut v = vec![0; len]; w.read(b, 0, &mut v)?; Ok((n, v)) }).collect();
        for id in with.iter().map(|b| b.2).chain([p, g]) { w.drop(id)?; }
        got
    })())
}
