//! Runs whatever is given as SPIR-V, if it is accepted: with resources for all it asks for, next to shaders that are known.
use aurora_gfx::agx::{
    buffers::{BufferDesc, BufferPool, Usage}, pipeline::*, render::{Area, ColorSpace, Filter}, resources::ImagePool, shader::Shader, spirv::Stage, state::{ImageBarrier, ImageState}, Capabilities, Format, ImageDesc, SoftwareQueue,
};
use std::sync::Arc;

/// What became of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done { Refused, NoPipeline, Ran }

/// `vertex` and `fragment`: for the other half of a pipeline.
pub fn run(bytes: &[u8], vertex: &Arc<Shader>, fragment: &Arc<Shader>) -> Done {
    let Some(shader) = [Stage::Vertex, Stage::Fragment, Stage::Compute].into_iter().find_map(|s| Shader::parse(bytes, s, "main").ok()) else { return Done::Refused };
    let shader = Arc::new(shader);
    let (mut buffers, mut images) = (BufferPool::new(1 << 22), ImagePool::new(Capabilities::software(1 << 20), 1 << 20));
    let ways = match shader.stage() { Stage::Vertex => vec![&shader, fragment], Stage::Fragment => vec![vertex, &shader], _ => vec![&shader] }.into_iter().map(|s| &**s).collect::<Vec<_>>();
    let Ok(layout) = Layout::of(&ways) else { return Done::NoPipeline };
    // (What is only read has three sizes: 5x3, 2x1 and 1x1.)
    let mut image = |last, format: Format| {
        let levels = if last == ImageState::ShaderRead { 3 } else { 1 };
        let i = images.create_with_levels(ImageDesc::new(5, 3, format), levels).unwrap();
        images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
        let bytes = |k: usize| (0..k * format.bytes()).map(|k| (k as u8).wrapping_mul(37)).collect::<Vec<_>>();
        images.upload(i, 0, &bytes(15)).unwrap();
        for n in 1..levels { images.upload_level(i, n, &bytes(3 - n as usize)).unwrap(); }
        images.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: last }).unwrap();
        i
    };
    let sampler = Sampler { wrap: [Wrap::Mirror, Wrap::Border], ..Sampler::new(Filter::Linear, Wrap::Edge) };
    let mut bound = Vec::new();
    for s in layout.slots() {
        bound.push((s.set, (s.binding, match s.kind {
            Kind::Uniform | Kind::Storage { .. } => {
                // (Not always whole elements of an open array.)
                let n = (s.bytes as usize + 60).next_multiple_of(4);
                let Ok(buffer) = buffers.create(BufferDesc { bytes: n, usage: Usage::TRANSFER_DST.with(Usage::UNIFORM).with(Usage::STORAGE) }) else { return Done::NoPipeline };
                buffers.write(buffer, 0, &(0..n).map(|k| (k * 29) as u8).collect::<Vec<_>>()).unwrap();
                Bound::Buffer { buffer, offset: 0, bytes: None }
            }
            Kind::Texture => Bound::Texture(image(ImageState::ShaderRead, Format::Rgba8), ColorSpace::Srgb),
            Kind::Sampler => Bound::Sampler(sampler),
            Kind::TextureAndSampler => Bound::TextureAndSampler(image(ImageState::ShaderRead, if s.binding % 2 == 0 { Format::Rgba8 } else { Format::Rgba16F }), ColorSpace::Encoded, sampler),
            Kind::Image(f) => Bound::Image(image(ImageState::Storage, f.unwrap_or(Format::Rgba8))),
        })));
    }
    let layout = Arc::new(layout);
    let groups: Vec<_> = (0..MAX_SETS).filter(|s| layout.slots().iter().any(|l| l.set == *s)).map(|set| Arc::new(Group::new(&layout, set, &bound.iter().filter(|b| b.0 == set).map(|b| b.1).collect::<Vec<_>>(), &buffers).unwrap())).collect();
    let push = vec![3; layout.push_bytes() as usize];
    let mut queue = SoftwareQueue::default();
    queue.limit_steps(1 << 15);
    if shader.stage() == Stage::Compute {
        let Ok(pipeline) = ComputePipeline::new(layout, shader) else { return Done::NoPipeline };
        let _ = queue.submit_dispatch(&Dispatch { pipeline: Arc::new(pipeline), groups, push, count: [2, 1, 1] }, &mut images, &mut buffers);
        return Done::Ran;
    }
    let (vs, fs) = if shader.stage() == Stage::Vertex { (shader, fragment.clone()) } else { (vertex.clone(), shader) };
    // A buffer with a vec4 for every input there is.
    let attributes = vs.inputs().iter().map(|p| Attribute { location: p.location, offset: 16 * p.location, format: match p.number { aurora_gfx::agx::shader::Number::Float => VertexFormat::Float(4), aurora_gfx::agx::shader::Number::Int => VertexFormat::Int(4), _ => VertexFormat::Uint(4) } }).collect();
    let mut how = Drawing::new(Format::Rgba8);
    how.buffers = vec![VertexBuffer { stride: 512, per_copy: false, attributes }];
    // As many images as it has colours for, and never more than there may be.
    let more = fs.outputs().iter().map(|o| o.location as usize).max().unwrap_or(0).min(MAX_TARGETS - 1);
    how.others = vec![(Format::Bgra8, ColorSpace::Srgb); more];
    let Ok(pipeline) = RenderPipeline::new(layout, vs, fs, how) else { return Done::NoPipeline };
    let v = buffers.create(BufferDesc { bytes: 512 * 6, usage: Usage::TRANSFER_DST.with(Usage::VERTEX) }).unwrap();
    buffers.write(v, 0, &(0..128 * 6).flat_map(|k: u32| (((k * 7919) % 41) as f32 / 10.0 - 2.0).to_le_bytes()).collect::<Vec<_>>()).unwrap();
    let mut d = Draw::new(Arc::new(pipeline), Viewport::whole(8, 6), 0..6);
    (d.groups, d.push, d.vertex_buffers) = (groups, push, vec![(v, 0)]);
    let mut on = |format| {
        let i = images.create(ImageDesc::new(8, 6, format)).unwrap();
        images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
        i
    };
    let target = on(Format::Rgba8);
    let others = (0..more).map(|_| Other { image: on(Format::Bgra8), color: Load::Keep, space: ColorSpace::Encoded }).collect();
    let pass = Pass { area: Area::new(0, 0, 8, 6).unwrap(), color: Load::Clear([0.0; 4]), space: ColorSpace::Encoded, others, depth: Load::Keep, stencil: Load::Keep, draws: vec![d] };
    let _ = queue.submit_shaded_pass(&pass, &mut images, &mut buffers, target, None);
    Done::Ran
}

/// Changes some words of a module: most often so that it still makes sense, now and then anyhow.
pub fn change(words: &mut [u32], next: &mut dyn FnMut() -> u64) {
    let mut at = Vec::new();
    let mut i = 5;
    while i < words.len() { at.push(i); i += (words[i] >> 16).max(1) as usize; }
    // Operations that take and give the same: numbers, comparisons of floats, whole numbers, comparisons of those, bits, functions.
    const LIKE: [&[u32]; 6] = [&[129, 131, 133, 136, 140, 141], &[180, 182, 183, 184, 186, 188, 190, 189], &[128, 130, 132, 134, 135, 137, 138, 139, 194, 195, 196, 197, 198, 199], &[170, 171, 172, 173, 174, 175, 176, 177, 178, 179], &[227, 229, 234, 235, 236, 237, 238, 239, 240, 241, 242], &[126, 200, 204, 205]];
    for _ in 0..1 + next() % 4 {
        let good = words.to_vec();
        let ins = at[next() as usize % at.len()];
        let len = ((words[ins] >> 16).max(1) as usize).min(words.len() - ins);
        let odd = [0, 1, 2, 3, 31, 32, 0x7FFF_FFFF, 0x8000_0000, u32::MAX, 0x7F80_0000, 0x7FC0_0000, 1.0f32.to_bits(), (-1.0e30f32).to_bits()];
        match next() % 8 {
            0..=2 => {
                let constants: Vec<_> = at.iter().copied().filter(|&i| words[i] & 0xFFFF == 43 && i + 3 < words.len()).collect();
                if let Some(&c) = constants.get(next() as usize % constants.len().max(1)) { words[c + 3] = if next() % 2 == 0 { odd[next() as usize % odd.len()] } else { words[c + 3].wrapping_add(next() as u32 % 9).wrapping_sub(4) }; }
            }
            3 | 4 => {
                let some: Vec<_> = at.iter().copied().filter_map(|i| Some((i, LIKE.iter().find(|l| l.contains(&(words[i] & 0xFFFF)))?))).collect();
                if let Some((i, like)) = some.get(next() as usize % some.len().max(1)) { words[*i] = words[*i] & 0xFFFF_0000 | like[next() as usize % like.len()]; }
            }
            5 if len > 4 => words.swap(ins + 3 + next() as usize % (len - 3), ins + 3 + next() as usize % (len - 3)),
            6 => { let i = 5 + next() as usize % (words.len() - 5); words[i] = good[next() as usize % good.len()]; }
            _ => { let i = 5 + next() as usize % (words.len() - 5); words[i] = match next() % 3 { 0 => words[i] ^ 1 << (next() % 32), 1 => words[i].wrapping_add(next() as u32 % 5).wrapping_sub(2), _ => next() as u32 }; }
        }
    }
}
