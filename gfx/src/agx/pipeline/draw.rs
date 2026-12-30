//! Triangles with shaders: corners through the vertex shader, what of a triangle is in sight, its pixels, and the fragment
//! shader for each of them.
use super::{super::{colors::{Alpha, Encoding}, render::{encode, light}, shader::{run::{Machine, Stop}, Blend}, Format, ImageDesc, SubmitError}, world::{byte, some, Eye, Resources}, *};

/// Most words from corner to pixel.
const WORDS: usize = 4 * super::super::shader::MAX_LOCATIONS as usize;
/// How far outside the viewport, in its halves, triangles are cut off: beyond that a corner's place could not be told exactly.
const GUARD: f32 = 16.0;
/// A pixel has so many places for a corner in each direction.
const PARTS: i64 = 256;
/// Corners kept for the next triangle that has them, too.
const KEPT: usize = 32;

#[derive(Clone, Copy)]
struct Corner { at: [f32; 4], words: [u32; WORDS] }
impl Corner {
    /// The same as `o`, of which the first `n` words count.
    fn set(&mut self, o: &Corner, n: usize) { self.at = o.at; self.words[..n].copy_from_slice(&o.words[..n]); }
}
/// Room for `n` of them: on the heap, because they are too large for a program's stack.
fn corners(n: usize) -> Result<Vec<Corner>, RunError> {
    let mut all = Vec::new();
    all.try_reserve_exact(n).map_err(|_| RunError::Allocation)?;
    all.resize(n, Corner { at: [0.0; 4], words: [0; WORDS] });
    Ok(all)
}
/// A triangle of which a part is cut off, and what it was before that: each side of what is in sight adds a corner at most.
struct Cut { shape: Vec<Corner>, from: Vec<Corner> }
const CUT: usize = 9;
/// A corner on the image: place in [`PARTS`] of a pixel, depth, and 1 / w.
#[derive(Clone, Copy)]
struct Point { x: i64, y: i64, z: f32, w: f32 }

/// Where in a pixel triangles are looked at, in [`PARTS`].
const MIDDLE: [(i64, i64); 1] = [(PARTS / 2, PARTS / 2)];
const FOUR: [(i64, i64); 4] = [(96, 32), (224, 96), (32, 160), (160, 224)];

/// Colours, depths and marks a pass draws on, `samples` for a pixel: those of all the image, or of the pass's area if they are only the pass's.
pub(super) struct Canvas {
    area: (usize, usize, usize, usize), desc: ImageDesc, space: ColorSpace, samples: Samples,
    /// The first pixel there is, and how many are in a row.
    from: (usize, usize), row: usize,
    pixels: Vec<u8>, depths: Option<Vec<f32>>, /** None: nothing in the pass looks at them. */ marks: Option<Vec<u8>>,
}
/// `n` of them.
fn filled<T: Copy>(n: usize, v: T) -> Result<Vec<T>, RunError> {
    let mut all = Vec::new();
    all.try_reserve_exact(n).map_err(|_| RunError::Allocation)?;
    all.resize(n, v);
    Ok(all)
}

/// What stays the same for all triangles of a draw.
struct Job<'d> { draw: &'d Draw, bounds: (usize, usize, usize, usize), n: usize, late: bool }

impl Canvas {
    pub fn new(pass: &Pass, images: &ImagePool, target: ImageHandle, depth: Option<&DepthImage>) -> Result<Self, RunError> {
        let refused = |e| RunError::Submit { draw: 0, error: SubmitError::ImageTarget(e) };
        let desc = images.attachment(target).map_err(refused)?;
        if pass.samples() != Samples::One { return Self::own(pass, desc); }
        let from = images.raw(target).ok_or(RunError::Allocation)?;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(from.len()).map_err(|_| RunError::Allocation)?;
        pixels.extend_from_slice(from);
        let mut depths = None;
        if let Some(d) = depth {
            let mut v = Vec::new();
            v.try_reserve_exact(d.values.len()).map_err(|_| RunError::Allocation)?;
            v.extend_from_slice(&d.values);
            depths = Some(v);
        }
        let mut marks = None;
        if let Some(from) = depth.and_then(|d| d.marks.as_ref()).filter(|_| pass.stencil != Load::Keep || pass.draws.iter().any(|d| d.pipeline.how.stencil.is_some())) {
            let mut v = Vec::new();
            v.try_reserve_exact(from.len()).map_err(|_| RunError::Allocation)?;
            v.extend_from_slice(from);
            marks = Some(v);
        }
        let mut c = Self { area: pass.area.bounds(), desc, space: pass.space, samples: Samples::One, from: (0, 0), row: desc.width as usize, pixels, depths, marks };
        let (l, t, r, b) = c.area;
        let w = desc.width as usize;
        if let Load::Clear(v) = pass.color {
            let p = c.bytes(v, pass.space);
            for y in t..b { c.pixels[(y * w + l) * 4..(y * w + r) * 4].as_chunks_mut().0.fill(p); }
        }
        if let (Load::Clear(z), Some(d)) = (pass.depth, &mut c.depths) { for y in t..b { d[y * w + l..y * w + r].fill(z); } }
        if let (Load::Clear(m), Some(d)) = (pass.stencil, &mut c.marks) { for y in t..b { d[y * w + l..y * w + r].fill(m); } }
        Ok(c)
    }
    /// What is only the pass's, as it begins.
    fn own(pass: &Pass, desc: ImageDesc) -> Result<Self, RunError> {
        let (samples, area) = (pass.samples(), pass.area.bounds());
        let (l, t, r, b) = area;
        let n = (r - l) * (b - t) * samples.count();
        let mut c = Self { area, desc, space: pass.space, samples, from: (l, t), row: r - l, pixels: filled(n * 4, 0)?, depths: None, marks: None };
        if let Load::Clear(v) = pass.color { let p = c.bytes(v, pass.space); c.pixels.as_chunks_mut().0.fill(p); }
        if let Load::Clear(z) = pass.depth { c.depths = Some(filled(n, z)?); }
        if let Load::Clear(m) = pass.stencil { c.marks = Some(filled(n, m)?); }
        Ok(c)
    }
    /// The pass is over: what it drew goes where it belongs.
    pub fn leave(self, to: &mut [u8], depth: Option<&mut DepthImage>) {
        if self.samples == Samples::One {
            to.copy_from_slice(&self.pixels);
            if let Some(d) = depth {
                if let Some(new) = self.depths { d.values = new; }
                if self.marks.is_some() { d.marks = self.marks; }
            }
            return;
        }
        let ((l, t, r, b), w) = (self.area, self.desc.width as usize);
        let as_light = self.as_light(self.space);
        for (y, from) in (t..b).zip(self.pixels.chunks_exact((self.row * 16).max(1))) {
            for (to, of) in to[(y * w + l) * 4..(y * w + r) * 4].as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0.as_chunks::<4>().0) {
                *to = if of.iter().all(|p| *p == of[0]) { of[0] } else {
                    core::array::from_fn(|i| if as_light && i < 3 { encode(of.iter().map(|p| light(p[i])).sum::<f32>() * 0.25) } else { (of.iter().map(|p| u32::from(p[i])).sum::<u32>() + 2 >> 2) as u8 })
                };
            }
        }
    }
    /// Whether shaders give light, which this image has as numbers.
    fn as_light(&self, space: ColorSpace) -> bool { space == ColorSpace::Srgb && self.desc.color.encoding == Encoding::Srgb }

    /// A colour as this image has it.
    fn bytes(&self, v: [f32; 4], space: ColorSpace) -> [u8; 4] {
        let as_light = self.as_light(space);
        let c = |v: f32| if as_light { encode(v) } else { byte(v) };
        let (r, g, b) = (c(v[0]), c(v[1]), c(v[2]));
        let a = if self.desc.color.alpha == Alpha::Opaque { 255 } else { byte(v[3]) };
        if self.desc.format == Format::Bgra8 { [b, g, r, a] } else { [r, g, b, a] }
    }

    pub fn draw(&mut self, d: &Draw, n: usize, world: &mut Resources, images: &ImagePool, buffers: &BufferPool, left: &mut u64) -> Result<(), RunError> {
        let p = &*d.pipeline;
        let range = RunError::Range { draw: n };
        let refused = |e| RunError::Submit { draw: n, error: SubmitError::Buffer(e) };
        if d.range.is_empty() || d.copies.is_empty() { return Ok(()); }
        if d.vertex_buffers.iter().map(|b| b.0).chain(d.indices.map(|i| i.0)).any(|b| world.writes(b)) { return Err(RunError::Aliased { draw: n }); }
        // The indices, and the least and greatest vertex they name.
        let indices = match d.indices {
            None => None,
            Some((h, at, format)) => {
                let size = if format == IndexFormat::U16 { 2 } else { 4 };
                let bytes = buffers.with(h, Usage::INDEX).map_err(refused)?;
                let from = d.range.start as usize * size + at;
                if !at.is_multiple_of(size) { return Err(range); }
                Some((bytes.get(from..from + d.range.len() * size).ok_or(range)?, format))
            }
        };
        let index = |k: usize| -> i64 {
            i64::from(d.base_vertex) + match indices {
                None => i64::from(d.range.start) + k as i64,
                Some((b, IndexFormat::U16)) => i64::from(u16::from_le_bytes([b[2 * k], b[2 * k + 1]])),
                Some((b, IndexFormat::U32)) => i64::from(u32::from_le_bytes([b[4 * k], b[4 * k + 1], b[4 * k + 2], b[4 * k + 3]])),
            }
        };
        let many = d.range.len();
        let (low, high) = if indices.is_some() { (0..many).map(index).fold((i64::MAX, i64::MIN), |(a, b), i| (a.min(i), b.max(i))) } else { (index(0), index(many - 1)) };
        if low < 0 || high > i64::from(u32::MAX) { return Err(range); }
        // Every vertex and copy is in its buffer, whole.
        let mut sources = Vec::new();
        sources.try_reserve_exact(p.how.buffers.len()).map_err(|_| RunError::Allocation)?;
        for (b, &(h, at)) in p.how.buffers.iter().zip(&d.vertex_buffers) {
            let bytes = buffers.with(h, Usage::VERTEX).map_err(refused)?.get(at..).filter(|_| at.is_multiple_of(4)).ok_or(range)?;
            let last = if b.per_copy { u64::from(d.copies.end - 1) } else { high as u64 };
            let need = b.attributes.iter().filter_map(|a| Some(a.offset + a.format.parts()?.0)).max().unwrap_or(0);
            if last * u64::from(b.stride) + u64::from(need) > bytes.len() as u64 { return Err(range); }
            sources.push((bytes, b.stride as usize, b.per_copy));
        }
        let (vs, fs) = (&*p.vertex, &*p.fragment);
        let (mut m, mut pixel) = (Machine::new(vs).ok_or(RunError::Allocation)?, Machine::new(fs).ok_or(RunError::Allocation)?);
        let mut view = world.view(n, &d.push, 0, images, buffers)?;
        let mut bounds = self.area;
        if let Some(s) = d.scissor { let s = s.bounds(); bounds = (bounds.0.max(s.0), bounds.1.max(s.1), bounds.2.min(s.2), bounds.3.min(s.3)); }
        // What a shader does besides its colour it does for pixels that turn out to be hidden, too.
        let writes = fs.bindings().iter().any(|b| matches!(b.resource, Resource::Storage { write: true, .. } | Resource::Image { write: true, .. }));
        let job = Job { draw: d, bounds, n, late: writes || fs.discards || fs.gives(BuiltIn::FragDepth).is_some() };
        let words = p.links.len().min(WORDS);
        let (mut kept, mut three, mut cut) = (corners(KEPT)?, corners(3)?, Cut { shape: corners(CUT)?, from: corners(CUT)? });
        for copy in d.copies.clone() {
            let (mut names, mut next) = ([-1i64; KEPT], 0);
            let mut corner = |to: &mut Corner, k: usize, view: &mut world::View<'_>, left: &mut u64| -> Result<(), RunError> {
                let i = index(k);
                if let Some(at) = names.iter().position(|&n| n == i) { to.set(&kept[at], words); return Ok(()); }
                m.again();
                for f in &p.fetches {
                    let (bytes, stride, per_copy) = sources[f.buffer];
                    let at = if per_copy { copy as usize } else { i as usize } * stride + f.offset as usize;
                    let v = fetch(&bytes[at..], f.format);
                    for c in 0..f.port.count as usize { m.regs[f.port.at as usize + c] = v[c]; }
                }
                if let Some(r) = vs.takes(BuiltIn::VertexIndex) { m.put(r, [i as u32]); }
                if let Some(r) = vs.takes(BuiltIn::InstanceIndex) { m.put(r, [copy]); }
                *left = left.saturating_sub(32);
                some(&mut m, vs, &mut Eye { view, map: &p.slots[0] }, left).map_err(|fault| RunError::Shader { draw: n, fault })?;
                to.at = m.get_f(p.position);
                for (w, l) in to.words.iter_mut().zip(&p.links) { *w = m.regs[l.from as usize]; }
                kept[next].set(to, words);
                names[next] = i;
                next = (next + 1) % KEPT;
                Ok(())
            };
            let triangles = if p.how.topology == Topology::Strip { many.saturating_sub(2) } else { many / 3 };
            for t in 0..triangles {
                // In a strip every other triangle goes round the other way; its first corner stays the first.
                let k = if p.how.topology == Topology::Strip { [t, t + 1 + t % 2, t + 2 - t % 2] } else { [3 * t, 3 * t + 1, 3 * t + 2] };
                for (to, k) in three.iter_mut().zip(k) { corner(to, k, &mut view, left)?; }
                self.triangle(&job, &three, &mut cut, &mut view, &mut pixel, left)?;
            }
        }
        Ok(())
    }

    /// Cuts off what is not in front of the viewer, and draws the rest.
    fn triangle(&mut self, job: &Job<'_>, corners: &[Corner], cut: &mut Cut, view: &mut world::View<'_>, m: &mut Machine, left: &mut u64) -> Result<(), RunError> {
        *left = left.saturating_sub(32);
        // (Triangles whose pixels are all hidden run no shader that would notice.)
        if *left == 0 { return Err(RunError::Shader { draw: job.n, fault: Fault::Fuel }); }
        if corners.iter().any(|c| c.at.iter().any(|v| !v.is_finite())) { return Ok(()); }
        // How far inside of each side a corner is.
        const SIDES: [fn([f32; 4]) -> f32; 6] = [|c| c[2], |c| c[3] - c[2], |c| GUARD * c[3] - c[0], |c| GUARD * c[3] + c[0], |c| GUARD * c[3] - c[1], |c| GUARD * c[3] + c[1]];
        let links = &job.draw.pipeline.links;
        let words = links.len().min(WORDS);
        // Most triangles are whole, and stay where they are.
        let (mut is_cut, mut many) = (false, 3);
        for side in SIDES {
            if (if is_cut { &cut.shape[..many] } else { corners }).iter().all(|c| side(c.at) >= 0.0) { continue; }
            if is_cut { core::mem::swap(&mut cut.shape, &mut cut.from); } else { for (to, c) in cut.from.iter_mut().zip(corners) { to.set(c, words); } }
            is_cut = true;
            let (Cut { shape, from }, mut to) = (&mut *cut, 0);
            for k in 0..many {
                let (a, b) = (&from[k], &from[(k + 1) % many]);
                let (da, db) = (side(a.at), side(b.at));
                if da >= 0.0 && to < shape.len() { shape[to].set(a, words); to += 1; }
                if (da >= 0.0) != (db >= 0.0) && to < shape.len() {
                    // From inside to outside, whichever way the side is walked, so that neighbours are cut at the same place.
                    let (i, o, t) = if da >= 0.0 { (a, b, da / (da - db)) } else { (b, a, db / (db - da)) };
                    let c = &mut shape[to];
                    c.at = core::array::from_fn(|v| i.at[v] + (o.at[v] - i.at[v]) * t);
                    // What is even on the screen and not in space: as far as it is on the screen.
                    let flat = t * o.at[3] / c.at[3];
                    for (v, l) in links.iter().enumerate() {
                        let (x, y) = (f32::from_bits(i.words[v]), f32::from_bits(o.words[v]));
                        c.words[v] = (x + (y - x) * if l.blend == Blend::Linear { flat } else { t }).to_bits();
                    }
                    to += 1;
                }
            }
            many = to;
            if many < 3 { return Ok(()); }
        }
        let shape = if is_cut { &cut.shape[..many] } else { corners };
        let v = &job.draw.viewport;
        let mut points = [Point { x: 0, y: 0, z: 0.0, w: 0.0 }; CUT];
        for (p, c) in points.iter_mut().zip(shape) {
            if c.at[3] <= 0.0 { return Ok(()); }
            let w = 1.0 / c.at[3];
            let place = |c: f32, from: f32, size: f32| libm::rintf((c * w * (size * 0.5) + (from + size * 0.5)) * PARTS as f32) as i64;
            *p = Point { x: place(c.at[0], v.x, v.width), y: place(c.at[1], v.y, v.height), z: v.near + c.at[2] * w * (v.far - v.near), w };
        }
        for k in 1..many - 1 {
            let (p, c) = ([0, k, k + 1].map(|i| &points[i]), [0, k, k + 1].map(|i| &shape[i]));
            match self.samples {
                Samples::One => self.fill(&MIDDLE, job, p, c, &corners[0], view, m, left)?,
                Samples::Four => self.fill(&FOUR, job, p, c, &corners[0], view, m, left)?,
            }
        }
        Ok(())
    }

    /// `first`: the corner that gives what is flat. `N` samples for a pixel, whose places are `places`: for the compiler, so that one sample costs
    /// nothing of what four need.
    #[allow(clippy::too_many_arguments)]
    fn fill<const N: usize>(&mut self, places: &[(i64, i64); N], job: &Job<'_>, mut p: [&Point; 3], mut c: [&Corner; 3], first: &Corner, view: &mut world::View<'_>, m: &mut Machine, left: &mut u64) -> Result<(), RunError> {
        let pipe = &*job.draw.pipeline;
        let area = (p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[1].y - p[0].y) * (p[2].x - p[0].x);
        if area == 0 { return Ok(()); }
        // (y goes down: more than 0 is clockwise.)
        let front = (area > 0) == (pipe.how.front == Front::Clockwise);
        if pipe.how.cull == (if front { Cull::Front } else { Cull::Back }) { return Ok(()); }
        if area < 0 { p.swap(1, 2); c.swap(1, 2); }
        let whole = area.unsigned_abs() as f64;
        let (l, t, r, b) = job.bounds;
        let row = |y: i64| usize::try_from(y.div_euclid(PARTS)).unwrap_or(0);
        let ys = p.map(|p| p.y);
        let (top, bottom) = (ys[0].min(ys[1]).min(ys[2]), ys[0].max(ys[1]).max(ys[2]));
        if bottom < 0 { return Ok(()); }
        let fs = &*pipe.fragment;
        let out = fs.outputs().first().copied();
        let (near, far) = (job.draw.viewport.near.min(job.draw.viewport.far), job.draw.viewport.near.max(job.draw.viewport.far));
        let sides: [_; 3] = core::array::from_fn(|i| { let (a, z) = (p[i], p[(i + 1) % 3]); (a, z.x - a.x, z.y - a.y) });
        let step = sides.map(|s| -s.2 * PARTS);
        for y in t.max(row(top))..b.min(row(bottom) + 1) {
            // How far a place of the row's first pixel is inside of each side.
            let inside = |(x, down): (i64, i64)| sides.map(|(a, dx, dy)| dx * (y as i64 * PARTS + down - a.y) - dy * (l as i64 * PARTS + x - a.x));
            // Where the row is inside all three. What is right on a side is the triangle's if that is a top or left one.
            let (mut spans, mut e) = ([(0i64, 0i64); N], [[0i64; 3]; N]);
            for ((span, e), place) in spans.iter_mut().zip(&mut e).zip(places) {
                *e = inside(*place);
                let (mut lo, mut hi) = (0, r as i64 - l as i64);
                for i in 0..3 {
                    let (_, dx, dy) = sides[i];
                    let least = i64::from(!(dy < 0 || dy == 0 && dx > 0));
                    if step[i] > 0 { lo = lo.max(-(e[i] - least).div_euclid(step[i])); }
                    else if step[i] < 0 { hi = hi.min((e[i] - least).div_euclid(-step[i]) + 1); }
                    else if e[i] < least { hi = 0; }
                }
                *span = (lo, hi);
            }
            let middle = if N == 1 { e[0] } else { inside(MIDDLE[0]) };
            if *left == 0 { return Err(RunError::Shader { draw: job.n, fault: Fault::Fuel }); }
            let (lo, hi) = spans.iter().filter(|s| s.0 < s.1).fold((i64::MAX, 0), |(a, b), s| (a.min(s.0), b.max(s.1)));
            for x in lo..hi {
                // A bit for each place that is inside.
                let mut on = if N == 1 { 1 } else { spans.iter().enumerate().fold(0u8, |on, (i, s)| on | u8::from((s.0..s.1).contains(&x)) << i) };
                if on == 0 { continue; }
                *left = left.saturating_sub(8 * N as u64);
                // How much of each corner is at a place: the side across from it says so.
                let part = |e: &[i64; 3], i: usize| ((e[i] + x * step[i]) as f64 / whole) as f32;
                let parts = |e: &[i64; 3]| [part(e, 1), part(e, 2), part(e, 0)];
                let blend = |k: [f32; 3], v: [f32; 3]| k[0] * v[0] + k[1] * v[1] + k[2] * v[2];
                let deep = |k| blend(k, p.map(|p| p.z)).clamp(near, far);
                // The shader sees the middle, also where that is a little outside.
                let k = parts(&middle);
                let mix = |v| blend(k, v);
                let at = ((y - self.from.1) * self.row + l + x as usize - self.from.0) * N;
                let z = deep(k);
                // Whether each place that is `on` may be drawn, at the depth the shader gave or its own.
                let look = |c: &mut Self, on: u8, given: Option<f32>| (0..N).filter(|i| on >> i & 1 != 0).fold(on, |on, i| {
                    let z = given.unwrap_or_else(|| if N == 1 { z } else { deep(parts(&e[i])) });
                    if c.shows(job.draw, front, at + i, z) { on } else { on & !(1 << i) }
                });
                if !job.late { on = look(self, on, None); if on == 0 { continue; } }
                let w = mix(p.map(|p| p.w));
                m.again();
                for (v, link) in pipe.links.iter().enumerate() {
                    let of = c.map(|c| f32::from_bits(c.words[v]));
                    m.regs[link.to as usize] = match link.blend {
                        Blend::Flat => first.words[v],
                        Blend::Linear => mix(of).to_bits(),
                        Blend::Smooth => (mix([of[0] * p[0].w, of[1] * p[1].w, of[2] * p[2].w]) / w).to_bits(),
                    };
                }
                if let Some(r) = fs.takes(BuiltIn::FragCoord) { m.put_f(r, [(l + x as usize) as f32 + 0.5, y as f32 + 0.5, z, w]); }
                if let Some(r) = fs.takes(BuiltIn::FrontFacing) { m.put(r, [u32::from(front)]); }
                let stop = some(m, fs, &mut Eye { view, map: &pipe.slots[1] }, left).map_err(|fault| RunError::Shader { draw: job.n, fault })?;
                if stop == Stop::Discard { continue; }
                if job.late {
                    on = look(self, on, fs.gives(BuiltIn::FragDepth).map(|r| m.get_f::<1>(r)[0].clamp(near, far)));
                    if on == 0 { continue; }
                }
                if let Some(o) = out {
                    let mut v = [0.0, 0.0, 0.0, 1.0];
                    for n in 0..o.count as usize { v[o.component as usize + n] = f32::from_bits(m.regs[o.at as usize + n]); }
                    self.put::<N>(pipe, at, on, v);
                }
            }
        }
        Ok(())
    }

    /// Whether a pixel may be drawn at this depth, by its mark first. Depth and mark are as they must be after that.
    fn shows(&mut self, d: &Draw, front: bool, at: usize, z: f32) -> bool {
        let how = &d.pipeline.how;
        let Some((s, there)) = how.stencil.zip(self.marks.as_mut().map(|m| &mut m[at])) else { return nearer(how.depth, &mut self.depths, at, z) };
        let side = if front { s.front } else { s.back };
        let marked = compares(side.compare, d.mark & s.read, *there & s.read);
        let yes = marked && nearer(how.depth, &mut self.depths, at, z);
        let new = match if yes { side.pass } else if marked { side.depth_fail } else { side.fail } {
            StencilOp::Keep => *there, StencilOp::Zero => 0, StencilOp::Replace => d.mark, StencilOp::Invert => !*there,
            StencilOp::IncrementClamp => there.saturating_add(1), StencilOp::DecrementClamp => there.saturating_sub(1),
            StencilOp::IncrementWrap => there.wrapping_add(1), StencilOp::DecrementWrap => there.wrapping_sub(1),
        };
        *there = *there & !s.write | new & s.write;
        yes
    }

    /// `on`: a bit for each of the places from `at` on that gets it.
    fn put<const N: usize>(&mut self, p: &RenderPipeline, at: usize, on: u8, v: [f32; 4]) {
        let (blend, space) = (p.how.blend, p.how.space);
        // (`max` and `min` make a number of what is none.)
        let s = v.map(|v| v.max(0.0).min(1.0));
        // (The places of a pixel mostly have the same colour, and get the same.)
        let mut last: Option<([u8; 4], [u8; 4])> = None;
        for i in (0..N).filter(|i| on >> i & 1 != 0).map(|i| (at + i) * 4) {
            let Some(&to) = self.pixels.get(i..).and_then(|p| p.first_chunk::<4>()) else { return };
            let new = match last { Some((was, new)) if blend == ColorBlend::Replace || was == to => new, _ => self.mixed(blend, space, s, to) };
            last = Some((to, new));
            self.pixels[i..i + 4].copy_from_slice(&new);
        }
    }
    /// `s` on the colour `to`.
    #[inline(always)]
    fn mixed(&self, blend: ColorBlend, space: ColorSpace, s: [f32; 4], to: [u8; 4]) -> [u8; 4] {
        let there = if self.desc.format == Format::Bgra8 { [to[2], to[1], to[0], to[3]] } else { to };
        let out = if blend == ColorBlend::Replace { s } else {
            let as_light = self.as_light(space);
            let d: [f32; 4] = core::array::from_fn(|i| if as_light && i < 3 { light(there[i]) } else { f32::from(there[i]) / 255.0 });
            let (mine, theirs) = match blend { ColorBlend::Over => (s[3], 1.0 - s[3]), ColorBlend::Premultiplied => (1.0, 1.0 - s[3]), _ => (1.0, 1.0) };
            [s[0] * mine + d[0] * theirs, s[1] * mine + d[1] * theirs, s[2] * mine + d[2] * theirs, s[3] + d[3] * theirs]
        };
        self.bytes(out, space)
    }
}

/// Whether `new` compares so with what is there.
fn compares<T: PartialOrd>(how: Compare, new: T, there: T) -> bool {
    match how {
        Compare::Never => false, Compare::Less => new < there, Compare::Equal => new == there, Compare::LessEqual => new <= there,
        Compare::Greater => new > there, Compare::NotEqual => new != there, Compare::GreaterEqual => new >= there, Compare::Always => true,
    }
}
/// Whether a pixel may be drawn at this depth, which stays if so.
fn nearer(how: Option<Depth>, depths: &mut Option<Vec<f32>>, at: usize, z: f32) -> bool {
    let (Some(d), Some(depths)) = (how, depths) else { return true };
    let yes = compares(d.compare, z, depths[at]);
    if yes && d.write { depths[at] = z; }
    yes
}

/// Four numbers of a vertex, as a shader's registers have them; those that are not there are 0, 0, 0, 1.
fn fetch(b: &[u8], format: VertexFormat) -> [u32; 4] {
    let word = |i: usize| b.get(4 * i..).and_then(|b| b.first_chunk()).map_or(0, |b| u32::from_le_bytes(*b));
    let (w, one) = (word(0), 1.0f32.to_bits());
    let half = |i: u32| (w >> (16 * i)) as u16;
    let words = |n: u8, last: u32| core::array::from_fn(|i| if i < n as usize { word(i) } else if i == 3 { last } else { 0 });
    let float = |v: [f32; 4]| v.map(f32::to_bits);
    match format {
        VertexFormat::Float(n) => words(n, one),
        VertexFormat::Int(n) | VertexFormat::Uint(n) => words(n, 1),
        VertexFormat::Unorm8x4 => float(w.to_le_bytes().map(|v| f32::from(v) / 255.0)),
        VertexFormat::Snorm8x4 => float(w.to_le_bytes().map(|v| (f32::from(v as i8) / 127.0).max(-1.0))),
        VertexFormat::Uint8x4 => w.to_le_bytes().map(u32::from),
        VertexFormat::Unorm16x2 => float([f32::from(half(0)) / 65535.0, f32::from(half(1)) / 65535.0, 0.0, 1.0]),
        VertexFormat::Snorm16x2 => float([(f32::from(half(0) as i16) / 32767.0).max(-1.0), (f32::from(half(1) as i16) / 32767.0).max(-1.0), 0.0, 1.0]),
        VertexFormat::Float16x2 => float([half_float(half(0)), half_float(half(1)), 0.0, 1.0]),
    }
}

fn half_float(v: u16) -> f32 {
    let (sign, exp, part) = (u32::from(v >> 15) << 31, u32::from(v >> 10) & 31, u32::from(v) & 1023);
    match exp {
        0 => { let m = part as f32 / 16_777_216.0; if sign != 0 { -m } else { m } }
        31 => f32::from_bits(sign | 0x7F80_0000 | part << 13),
        _ => f32::from_bits(sign | (exp + 112) << 23 | part << 13),
    }
}
