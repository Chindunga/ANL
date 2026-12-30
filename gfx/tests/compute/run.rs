//! The jobs of shaders/jobs.rs as a program would have `gpud` do them.
use crate::jobs;
use aurora_gfx::agx::{level_size, compute::{Draw, Error, Pass, With, Worker}, pipeline::{Other, Attribute, Drawing, Load, Samples, VertexBuffer, Viewport}, render::Area, venus::device::{Holds, Host, Use}, Format};

/// Those whose messages to a device are kept for the host tests (tests/venus/talk.bin): one that computes, one that draws.
#[allow(dead_code)]
pub fn kept() -> Vec<jobs::Job> { jobs::all().into_iter().filter(|j| ["flow", "solid"].contains(&j.name)).collect() }

pub fn all(size: (u32, u32)) -> Area { Area::new(0, 0, size.0 as usize, size.1 as usize).unwrap() }
fn area(s: (u32, u32, u32, u32)) -> Area { Area::new(s.0 as usize, s.1 as usize, s.2 as usize, s.3 as usize).unwrap() }
pub fn module(name: &str, optimized: bool) -> &'static [u8] { jobs::spirv(&if optimized { format!("{name}.o") } else { name.into() }) }
pub fn how(p: &jobs::Picture) -> Drawing {
    let buffers = p.vertices.iter().map(|v| VertexBuffer { stride: v.stride, per_copy: v.per_copy, attributes: v.attributes.iter().map(|&(location, offset, format)| Attribute { location, offset, format }).collect() }).collect();
    Drawing { buffers, topology: p.topology, cull: p.cull, front: p.front, depth: p.depth, stencil: p.stencil.map(|s| s.0), blend: p.blend, space: p.space, format: p.format, others: p.others.iter().map(|o| (o.0, o.1)).collect(), samples: p.samples }
}
pub fn filled<H: Host>(w: &mut Worker<H>, data: &[u8], what: Use) -> Result<u32, Error> {
    let b = w.buffer(data.len().next_multiple_of(4) as u64, what)?;
    w.write(b, 0, data)?;
    Ok(b)
}
pub fn pixels<H: Host>(w: &mut Worker<H>, image: u32, size: (u32, u32)) -> Result<Vec<u8>, Error> {
    let mut v = vec![0; (size.0 * size.1) as usize * w.pixel(image)?];
    w.download(image, all(size), &mut v)?;
    Ok(v)
}

/// What the job left in the storage buffers and images, by their names. Lets go of all it made.
pub fn run<H: Host>(w: &mut Worker<H>, job: &jobs::Job, optimized: bool) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let (mut with, mut made, mut out) = (Vec::new(), Vec::new(), Vec::new());
    let mut image = |w: &mut Worker<H>, size: (u32, u32), format, data: &[u8]| {
        let sizes = jobs::sizes(size, format, data);
        let i = if sizes.len() == 1 { w.image(size.0, size.1, Holds::Color(format))? } else { w.texture(size.0, size.1, format, sizes.len() as u32)? };
        made.push(i);
        for (n, data) in sizes.into_iter().enumerate() { w.upload_level(i, n as u32, all(level_size(size, n as u32)), data)?; }
        Ok::<_, Error>(i)
    };
    let mut results = Vec::new();
    for r in &job.res {
        let (at, thing) = match r {
            jobs::Res::Buffer { at, uniform, data } => {
                let b = filled(w, data, if *uniform { Use::Uniform } else { Use::Storage })?;
                results.push((*at, b, (!uniform).then_some(data.len()), None));
                (at, With::Buffer(b))
            }
            jobs::Res::Texture { at, size, format, data, space, sampler } => { let i = image(w, *size, *format, data)?; (at, sampler.map_or(With::Texture(i, *space), |s| With::TextureAndSampler(i, *space, s))) }
            jobs::Res::Image { at, size, format, data } => { let i = image(w, *size, *format, data)?; results.push((*at, i, None, Some((*size, *format)))); (at, With::Image(i)) }
            jobs::Res::Sampler { at, sampler } => (at, With::Sampler(*sampler)),
        };
        with.push((at.0, at.1, thing));
    }
    match &job.work {
        jobs::Work::Compute(name, count) => {
            let p = w.pipeline(module(name, optimized), "main")?;
            let g = w.group(p, &with)?;
            w.run(g, &job.push, *count)?;
            made.extend([p, g]);
        }
        jobs::Work::Draw(p) => {
            let pipeline = w.render((module(p.shaders[0], optimized), "main"), (module(p.shaders[1], optimized), "main"), how(p))?;
            let group = w.group(pipeline, &with)?;
            let vertices = p.vertices.iter().map(|v| Ok((filled(w, &v.data, Use::Vertex)?, 0))).collect::<Result<Vec<_>, Error>>()?;
            let indices = p.indices.as_ref().map(|(f, data)| Ok::<_, Error>((filled(w, data, Use::Index)?, 0, *f))).transpose()?;
            let target = w.image(p.size.0, p.size.1, Holds::Color(p.format))?;
            let others = p.others.iter().map(|&(f, space, c)| Ok(Other { image: w.image(p.size.0, p.size.1, Holds::Color(f))?, color: Load::Clear(c), space })).collect::<Result<Vec<_>, Error>>()?;
            let depth = (p.samples == Samples::One).then(|| w.image(p.size.0, p.size.1, if p.stencil.is_some() { Holds::DepthStencil } else { Holds::Depth })).transpose()?;
            made.extend([pipeline, group, target].into_iter().chain(depth).chain(others.iter().map(|o| o.image)).chain(vertices.iter().map(|v| v.0)).chain(indices.map(|i| i.0)));
            let draw = Draw { pipeline, group: Some(group), push: job.push.clone(), vertices, indices, range: p.first..p.first + p.count, copies: p.first_copy..p.first_copy + p.copies, base_vertex: p.base, viewport: p.viewport.unwrap_or(Viewport::whole(p.size.0, p.size.1)), scissor: p.scissor.map(area), mark: p.stencil.map_or(0, |s| s.1), counts: None };
            w.pass(&Pass { target, depth_image: depth, area: all(p.size), color: Load::Clear(p.clear), space: p.space, others: others.clone(), depth: Load::Clear(1.0), stencil: p.stencil.map_or(Load::Keep, |s| Load::Clear(s.2)), draws: vec![draw] })?;
            for (i, name) in [(Some(target), jobs::last(p.format, "color")), (depth, "depth".into())].into_iter().chain(others.iter().zip(&p.others).enumerate().map(|(k, (o, p))| (Some(o.image), format!("{}{}", jobs::last(p.0, "color"), k + 1)))) {
                let Some(i) = i else { continue };
                out.push((format!("{}.{name}", job.name), pixels(w, i, p.size)?)); }
        }
    }
    for (at, id, bytes, size) in results {
        let name = |f| format!("{}.{}.{}.{}", job.name, at.0, at.1, jobs::last(f, "out"));
        if let Some(n) = bytes { let mut v = vec![0; n]; w.read(id, 0, &mut v)?; out.push((name(Format::Rgba8), v)); } else if let Some((size, f)) = size { out.push((name(f), pixels(w, id, size)?)); }
        if size.is_none() { made.push(id); }
    }
    for id in made { w.drop(id)?; }
    Ok(out)
}
