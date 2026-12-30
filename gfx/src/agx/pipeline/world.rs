//! What shaders see of images and buffers, and the copies they write to; and compute, which needs nothing else.
use super::{super::{buffers::{BufferHandle, BufferPool}, colors::Alpha, halves, render::light, resources::{self, ImageHandle, ImagePool}, shader::run::{Machine, Stop, World}, Format, ImageDesc, SubmitError}, *};

/// The resources of all draws of a submission, by draw and slot, and copies of all that is written.
pub(super) struct Resources { tables: Vec<Vec<Seen>>, buffers: Vec<(BufferHandle, Vec<u8>)>, images: Vec<(ImageHandle, ImageDesc, Vec<u8>)> }

#[derive(Clone, Copy)]
enum Seen { Buffer { buffer: BufferHandle, at: usize, len: usize }, Texture { image: ImageHandle, space: ColorSpace, sampler: Option<Sampler> }, Sampler(Sampler), Image(usize) }

/// The same for one draw, with the bytes at hand.
pub(super) struct View<'a> { slots: Vec<Open<'a>>, buffers: &'a mut [(BufferHandle, Vec<u8>)], images: &'a mut [(ImageHandle, ImageDesc, Vec<u8>)], push: &'a [u8], shared: Vec<u8> }
enum Open<'a> { Bytes(&'a [u8]), Copy { of: usize, at: usize, len: usize }, Texture(Texture<'a>), Sampler(Sampler), Image(usize) }
struct Texture<'a> { bytes: &'a [u8], smaller: &'a [Vec<u8>], desc: ImageDesc, light: bool, sampler: Option<Sampler> }

/// What one shader sees: its resources are these slots.
pub(super) struct Eye<'v, 'a> { pub view: &'v mut View<'a>, pub map: &'v [u16], /** Only looks: a pixel that is there for the slopes of others. */ pub looks: bool }

impl Resources {
    pub fn new() -> Self { Self { tables: Vec::new(), buffers: Vec::new(), images: Vec::new() } }

    /// The resources of the next draw, which is number `draw`. They must be there, and images in the state for their use.
    pub fn add(&mut self, layout: &Layout, groups: &[Arc<Group>], images: &ImagePool, buffers: &BufferPool, draw: usize) -> Result<(), RunError> {
        let mut table = Vec::new();
        table.try_reserve_exact(layout.slots.len()).map_err(|_| RunError::Allocation)?;
        let image = |h, kind| images.in_state(h, state(kind)).map_err(|e| RunError::Submit { draw, error: SubmitError::ImageTarget(e) });
        for s in &layout.slots {
            let missing = RunError::NoGroup { draw, set: s.set };
            let g = groups.iter().find(|g| g.set == s.set).ok_or(missing)?;
            let bound = g.slots.iter().position(|o| o == s).map(|i| g.bound[i]).ok_or(missing)?;
            table.push(match bound {
                Bound::Buffer { .. } => {
                    let (buffer, at, len) = part(buffers, bound, *s).ok_or(RunError::Submit { draw, error: SubmitError::Buffer(super::super::buffers::Error::InvalidHandle) })?;
                    if s.kind == (Kind::Storage { write: true }) && !self.buffers.iter().any(|b| b.0 == buffer) {
                        let bytes = copy(buffers.raw(buffer).ok_or(missing)?)?;
                        self.buffers.try_reserve(1).map_err(|_| RunError::Allocation)?;
                        self.buffers.push((buffer, bytes));
                    }
                    Seen::Buffer { buffer, at, len }
                }
                Bound::Texture(i, space) => { image(i, s.kind)?; Seen::Texture { image: i, space, sampler: None } }
                Bound::TextureAndSampler(i, space, sampler) => { image(i, s.kind)?; Seen::Texture { image: i, space, sampler: Some(sampler) } }
                Bound::Sampler(sampler) => Seen::Sampler(sampler),
                Bound::Image(i) => {
                    let desc = image(i, s.kind)?;
                    // (The order of 8-bit colours is the image's own business.)
                    if matches!(s.kind, Kind::Image(Some(f)) if f.bytes() != desc.format.bytes()) { return Err(RunError::Submit { draw, error: SubmitError::ImageTarget(resources::Error::Format) }); }
                    Seen::Image(match self.images.iter().position(|o| o.0 == i) {
                        Some(k) => k,
                        None => {
                            let bytes = copy(images.raw(i).ok_or(missing)?)?;
                            self.images.try_reserve(1).map_err(|_| RunError::Allocation)?;
                            self.images.push((i, desc, bytes));
                            self.images.len() - 1
                        }
                    })
                }
            });
        }
        self.tables.try_reserve(1).map_err(|_| RunError::Allocation)?;
        self.tables.push(table);
        Ok(())
    }

    /// Whether shaders of this submission write to the buffer.
    pub fn writes(&self, b: BufferHandle) -> bool { self.buffers.iter().any(|x| x.0 == b) }

    pub fn view<'a>(&'a mut self, draw: usize, push: &'a [u8], shared: u32, images: &'a ImagePool, buffers: &'a BufferPool) -> Result<View<'a>, RunError> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(self.tables[draw].len()).map_err(|_| RunError::Allocation)?;
        for s in &self.tables[draw] {
            slots.push(match *s {
                Seen::Buffer { buffer, at, len } => match self.buffers.iter().position(|b| b.0 == buffer) {
                    Some(of) => Open::Copy { of, at, len },
                    None => Open::Bytes(buffers.raw(buffer).and_then(|b| b.get(at..at + len)).unwrap_or_default()),
                },
                Seen::Texture { image, space, sampler } => {
                    let (desc, bytes) = images.shader_texture(image).map_err(|e| RunError::Submit { draw, error: SubmitError::ImageTarget(e) })?;
                    Open::Texture(Texture { bytes, smaller: images.smaller(image), desc, light: desc.curved(space), sampler })
                }
                Seen::Sampler(s) => Open::Sampler(s),
                Seen::Image(k) => Open::Image(k),
            });
        }
        let mut own = Vec::new();
        own.try_reserve_exact(shared as usize).map_err(|_| RunError::Allocation)?;
        own.resize(shared as usize, 0);
        Ok(View { slots, buffers: &mut self.buffers, images: &mut self.images, push, shared: own })
    }

    /// What was written takes the places of the images and buffers.
    pub fn keep(self, images: &mut ImagePool, buffers: &mut BufferPool) {
        for (h, bytes) in self.buffers { if let Some(to) = buffers.raw_mut(h) { to.copy_from_slice(&bytes); } }
        for (h, _, bytes) in self.images { if let Some(to) = images.raw_mut(h) { to.copy_from_slice(&bytes); } }
    }

    pub fn compute(&mut self, d: &Dispatch, images: &ImagePool, buffers: &BufferPool, left: &mut u64) -> Result<(), RunError> {
        let (s, stop) = (&*d.pipeline.shader, |fault| RunError::Shader { draw: 0, fault });
        let size = s.group();
        let many: u32 = size.iter().product();
        // Those that wait for each other each need their registers; others can use the same ones after each other.
        let mut machines = Vec::new();
        let n = if s.barriers { many as usize } else { 1 };
        machines.try_reserve_exact(n).map_err(|_| RunError::Allocation)?;
        for _ in 0..n { machines.push(Machine::new(s).ok_or(RunError::Allocation)?); }
        let mut view = self.view(0, &d.push, s.shared, images, buffers)?;
        let set = |m: &mut Machine, group: [u32; 3], i: u32| {
            let local = [i % size[0], i / size[0] % size[1], i / size[0] / size[1]];
            m.again();
            if let Some(r) = s.takes(BuiltIn::NumWorkgroups) { m.put(r, d.count); }
            if let Some(r) = s.takes(BuiltIn::WorkgroupId) { m.put(r, group); }
            if let Some(r) = s.takes(BuiltIn::LocalInvocationId) { m.put(r, local); }
            if let Some(r) = s.takes(BuiltIn::GlobalInvocationId) { m.put::<3>(r, core::array::from_fn(|k| group[k].wrapping_mul(size[k]).wrapping_add(local[k]))); }
            if let Some(r) = s.takes(BuiltIn::LocalInvocationIndex) { m.put(r, [i]); }
        };
        for z in 0..d.count[2] { for y in 0..d.count[1] { for x in 0..d.count[0] {
            view.shared.fill(0);
            let mut eye = Eye { view: &mut view, map: &d.pipeline.slots, looks: false };
            if !s.barriers {
                for i in 0..many { set(&mut machines[0], [x, y, z], i); some(&mut machines[0], s, &mut eye, left).map_err(stop)?; }
                continue;
            }
            for (i, m) in machines.iter_mut().enumerate() { set(m, [x, y, z], i as u32); }
            loop {
                let mut waiting = 0;
                for m in &mut machines { if some(m, s, &mut eye, left).map_err(stop)? == Stop::Barrier { waiting += 1; } }
                match waiting { 0 => break, w if w == n => {} _ => return Err(stop(Fault::Barrier)) }
            }
        } } }
        Ok(())
    }
}

/// Runs an invocation with its share of the steps that are left.
pub(super) fn some(m: &mut Machine, s: &Shader, eye: &mut Eye<'_, '_>, left: &mut u64) -> Result<Stop, Fault> {
    let given = INVOCATION_STEPS.min(*left);
    let mut fuel = given;
    let done = m.run(s, eye, &mut fuel);
    *left -= given - fuel;
    done
}

fn copy(of: &[u8]) -> Result<Vec<u8>, RunError> {
    let mut out = Vec::new();
    out.try_reserve_exact(of.len()).map_err(|_| RunError::Allocation)?;
    out.extend_from_slice(of);
    Ok(out)
}

/// A pixel's numbers, or the light they stand for; red first. Of one that is not there: zeros.
#[inline]
fn numbers(bytes: &[u8], desc: ImageDesc, x: usize, y: usize, as_light: bool) -> [f32; 4] {
    let at = y * desc.width as usize + x;
    if desc.format == Format::Rgba16F { return bytes.get(at * 8..).and_then(|b| b.first_chunk()).map_or([0.0; 4], halves::numbers); }
    let p = bytes.get(at * 4..).and_then(|b| b.first_chunk::<4>()).copied().unwrap_or_default();
    let [r, g, b, a] = if desc.format == Format::Bgra8 { [p[2], p[1], p[0], p[3]] } else { p };
    let n = |v: u8| if as_light { light(v) } else { f32::from(v) / 255.0 };
    [n(r), n(g), n(b), f32::from(a) / 255.0]
}
/// The byte nearest to a number; 0 for none.
pub(super) fn byte(v: f32) -> u8 { (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8 }

impl Texture<'_> {
    /// `n`: a level that there is.
    fn level(&self, n: usize) -> (ImageDesc, &[u8]) { match n { 0 => (self.desc, self.bytes), n => (self.desc.level(n as u32), &self.smaller[n - 1]) } }
    /// Which level, and how far it is to the next one, from how much of the texture is in a pixel.
    fn pick(&self, s: Sampler, lod: f32, grad: Option<[f32; 4]>) -> (usize, f32) {
        let most = self.smaller.len() as f32;
        let base = grad.map_or(0.0, |g| {
            let (w, h) = (self.desc.width as f32, self.desc.height as f32);
            let long = |x: f32, y: f32| { let (x, y) = (x * w, y * h); x * x + y * y };
            0.5 * libm::log2f(long(g[0], g[1]).max(long(g[2], g[3])))
        });
        // (`max` and `min` make a number of what is none.)
        let l = (base + lod).max(0.0).min(most);
        if s.between == Filter::Nearest { return ((libm::ceilf(l + 0.5) as usize).saturating_sub(1).min(self.smaller.len()), 0.0); }
        let whole = libm::floorf(l);
        (whole as usize, l - whole)
    }
    fn sample(&self, s: Sampler, at: [f32; 2], lod: f32, grad: Option<[f32; 4]>) -> [f32; 4] {
        if self.smaller.is_empty() { return self.sample_in(0, s, at); }
        let (n, part) = self.pick(s, lod, grad);
        let near = self.sample_in(n, s, at);
        if part == 0.0 { return near; }
        let far = self.sample_in(n + 1, s, at);
        core::array::from_fn(|i| near[i] + (far[i] - near[i]) * part)
    }
    fn sample_in(&self, level: usize, s: Sampler, at: [f32; 2]) -> [f32; 4] {
        let (desc, bytes) = self.level(level);
        let size = [desc.width as i64, desc.height as i64];
        let texel = |x: i64, y: i64| -> [f32; 4] {
            let place = |i: i64, n: i64, w: Wrap| match w {
                Wrap::Edge => Some(i.clamp(0, n - 1)),
                Wrap::Repeat => Some(i.rem_euclid(n)),
                Wrap::Mirror => { let m = i.rem_euclid(2 * n); Some(if m < n { m } else { 2 * n - 1 - m }) }
                Wrap::Border => (0..n).contains(&i).then_some(i),
            };
            match (place(x, size[0], s.wrap[0]), place(y, size[1], s.wrap[1])) {
                (Some(x), Some(y)) => numbers(bytes, desc, x as usize, y as usize, self.light),
                _ => [0.0; 4],
            }
        };
        // Far outside there is nothing new, and the numbers stay whole.
        let on = |k: usize, less: f32| (at[k] * size[k] as f32 - less).clamp(-1.0e9, 1.0e9);
        if s.filter == Filter::Nearest { return texel(libm::floorf(on(0, 0.0)) as i64, libm::floorf(on(1, 0.0)) as i64); }
        let (x, y) = (on(0, 0.5), on(1, 0.5));
        let (x0, y0) = (libm::floorf(x), libm::floorf(y));
        let (fx, fy, x0, y0) = (x - x0, y - y0, x0 as i64, y0 as i64);
        let four = [texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1)];
        core::array::from_fn(|c| {
            let (a, b) = (four[0][c] + (four[1][c] - four[0][c]) * fx, four[2][c] + (four[3][c] - four[2][c]) * fx);
            a + (b - a) * fy
        })
    }
}

impl View<'_> {
    /// Whether a shader whose resources are these slots leaves it to the pixels which of a texture's sizes it sees, and there are some.
    pub fn sized(&self, s: &Shader, map: &[u16]) -> bool {
        map.iter().enumerate().any(|(i, &slot)| s.sized >> i & 1 != 0 && matches!(&self.slots[slot as usize], Open::Texture(t) if !t.smaller.is_empty()))
    }
}

impl<'a> Eye<'_, 'a> {
    fn slot(&self, i: u16) -> &Open<'a> { &self.view.slots[self.map[i as usize] as usize] }
    fn image(&self, i: u16, level: u32) -> Option<(ImageDesc, &[u8], bool)> {
        match self.slot(i) {
            Open::Texture(t) => (level as usize <= t.smaller.len()).then(|| { let (d, b) = t.level(level as usize); (d, b, t.light) }),
            &Open::Image(k) if level == 0 => self.view.images.get(k).map(|(_, d, b)| (*d, &b[..], false)),
            _ => None,
        }
    }
}

fn inside(desc: ImageDesc, [x, y]: [i32; 2]) -> Option<(usize, usize)> {
    let at = |v: i32, n: u32| usize::try_from(v).ok().filter(|&v| v < n as usize);
    Some((at(x, desc.width)?, at(y, desc.height)?))
}

impl World for Eye<'_, '_> {
    fn buffer(&self, i: u16) -> &[u8] {
        match *self.slot(i) { Open::Bytes(b) => b, Open::Copy { of, at, len } => self.view.buffers.get(of).and_then(|b| b.1.get(at..at + len)).unwrap_or_default(), _ => &[] }
    }
    fn buffer_mut(&mut self, i: u16) -> Option<&mut [u8]> {
        if self.looks { return None; }
        match *self.slot(i) { Open::Copy { of, at, len } => self.view.buffers.get_mut(of)?.1.get_mut(at..at + len), _ => None }
    }
    fn push(&self) -> &[u8] { self.view.push }
    fn shared(&mut self) -> &mut [u8] { &mut self.view.shared }
    fn sample(&self, image: u16, sampler: u16, at: [f32; 2], lod: f32, grad: Option<[f32; 4]>) -> [f32; 4] {
        let Open::Texture(t) = self.slot(image) else { return [0.0; 4] };
        let s = match self.slot(sampler) { Open::Sampler(s) => *s, Open::Texture(Texture { sampler: Some(s), .. }) => *s, _ => return [0.0; 4] };
        t.sample(s, at, lod, grad)
    }
    fn pixel(&self, image: u16, at: [i32; 2], level: u32) -> Option<[f32; 4]> {
        let (desc, bytes, as_light) = self.image(image, level)?;
        let (x, y) = inside(desc, at)?;
        Some(numbers(bytes, desc, x, y, as_light))
    }
    fn set_pixel(&mut self, image: u16, at: [i32; 2], v: [f32; 4]) {
        let (&Open::Image(k), false) = (self.slot(image), self.looks) else { return };
        let Some((_, desc, bytes)) = self.view.images.get_mut(k) else { return };
        let Some((x, y)) = inside(*desc, at) else { return };
        let at = y * desc.width as usize + x;
        if desc.format == Format::Rgba16F {
            if let Some(to) = bytes.get_mut(at * 8..).and_then(|b| b.first_chunk_mut()) { *to = halves::pixel(if desc.color.alpha == Alpha::Opaque { [v[0], v[1], v[2], 1.0] } else { v }); }
            return;
        }
        let mut p = v.map(byte);
        if desc.format == Format::Bgra8 { p.swap(0, 2); }
        if desc.color.alpha == Alpha::Opaque { p[3] = 255; }
        if let Some(to) = bytes.get_mut(at * 4..).and_then(|b| b.first_chunk_mut()) { *to = p; }
    }
    fn image_size(&self, image: u16, level: u32) -> [u32; 2] { self.image(image, level).map_or([0; 2], |(d, ..)| [d.width, d.height]) }
    fn image_levels(&self, image: u16) -> u32 { match self.slot(image) { Open::Texture(t) => t.smaller.len() as u32 + 1, _ => 1 } }
}
