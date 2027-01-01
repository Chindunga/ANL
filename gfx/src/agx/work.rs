//! Work recorded for a queue: barriers, passes, and copies between images and buffers, run in order as one submission.
//!
//! All of it is checked before any of it is done, each step in the state the steps before it leave the images in. Work that is
//! refused has changed no pixel, no byte and no image's state, and has taken no serial; the error says which step was wrong.
//!
//! Recorded work holds handles, not the images and buffers themselves: what has been destroyed by the time the work is
//! submitted refuses it. A pass belongs to the work it was given to. Work can be submitted again.
use super::{blit, buffers::{self, BufferHandle, BufferPool, CopyRegion, Layout}, check_blit, check_pass, check_sample, commands::Error, render::{Area, Pass, SamplingOptions}, resources::{ImageHandle, ImagePool}, sample, state::ImageBarrier, SoftwareQueue, SubmitError};
use alloc::vec::Vec;

/// Most steps of one piece of work.
pub const MAX_STEPS: usize = 4096;

enum Step {
    Barrier(ImageHandle, ImageBarrier),
    Pass(Pass, ImageHandle),
    Blit { from: ImageHandle, to: ImageHandle, area: Area, at: (usize, usize) },
    Sample { from: ImageHandle, to: ImageHandle, src: Area, dst: Area, options: SamplingOptions },
    ToImage { from: BufferHandle, layout: Layout, to: ImageHandle, area: Area },
    ToBuffer { from: ImageHandle, area: Area, to: BufferHandle, layout: Layout },
    CopyBuffer(CopyRegion),
}

/// Records steps; [`finish`](Self::finish) seals them.
#[derive(Default)]
pub struct Recorder { steps: Vec<Step> }
/// Steps for [`SoftwareQueue::submit_work`].
pub struct Work { steps: Vec<Step> }

/// The step that was wrong, from 0 on, and what was; `at` is the number of steps when it was none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkError { pub at: usize, pub error: SubmitError }

impl Recorder {
    pub fn new() -> Self { Self::default() }

    fn push(&mut self, step: Step) -> Result<(), Error> {
        if self.steps.len() >= MAX_STEPS { return Err(Error::Limit); }
        self.steps.try_reserve(1).map_err(|_| Error::Allocation)?;
        self.steps.push(step);
        Ok(())
    }

    /// The image is used in another way from here on, as by [`ImagePool::barrier`].
    pub fn barrier(&mut self, image: ImageHandle, barrier: ImageBarrier) -> Result<(), Error> { self.push(Step::Barrier(image, barrier)) }

    /// As [`SoftwareQueue::submit_image_pass`].
    pub fn pass(&mut self, pass: Pass, target: ImageHandle) -> Result<(), Error> { self.push(Step::Pass(pass, target)) }

    /// As [`SoftwareQueue::blit_image`].
    pub fn blit_image(&mut self, from: ImageHandle, to: ImageHandle, area: Area, at: (usize, usize)) -> Result<(), Error> { self.push(Step::Blit { from, to, area, at }) }

    /// As [`SoftwareQueue::sample_image_with_options`].
    pub fn sample_image(&mut self, from: ImageHandle, to: ImageHandle, src: Area, dst: Area, options: SamplingOptions) -> Result<(), Error> { self.push(Step::Sample { from, to, src, dst, options }) }

    /// As [`SoftwareQueue::copy_buffer_to_image`]. The buffer is read when the work runs, not now.
    pub fn copy_buffer_to_image(&mut self, from: BufferHandle, layout: Layout, to: ImageHandle, area: Area) -> Result<(), Error> { self.push(Step::ToImage { from, layout, to, area }) }

    /// As [`SoftwareQueue::copy_image_to_buffer`].
    pub fn copy_image_to_buffer(&mut self, from: ImageHandle, area: Area, to: BufferHandle, layout: Layout) -> Result<(), Error> { self.push(Step::ToBuffer { from, area, to, layout }) }

    /// As [`SoftwareQueue::copy_buffer`]. The source is read in submission order.
    pub fn copy_buffer(&mut self, region: CopyRegion) -> Result<(), Error> { self.push(Step::CopyBuffer(region)) }

    pub fn finish(self) -> Work { Work { steps: self.steps } }
}

impl Work {
    pub fn len(&self) -> usize { self.steps.len() }
    pub fn is_empty(&self) -> bool { self.steps.is_empty() }

    /// Goes through the steps, doing only the barriers.
    fn check(&self, images: &mut ImagePool, buffers: &BufferPool) -> Result<(), WorkError> {
        for (at, step) in self.steps.iter().enumerate() {
            match step {
                Step::Barrier(i, b) => images.barrier(*i, *b).map_err(SubmitError::ImageTarget),
                Step::Pass(p, to) => check_pass(p, images, *to),
                Step::Blit { from, to, area, at } => check_blit(images, *from, *to, *area, *at),
                Step::Sample { from, to, src, dst, options } => check_sample(images, *from, *to, *src, *dst, options.color_space),
                Step::ToImage { from, layout, to, area } => buffers::check_to_image(buffers, *from, *layout, images, *to, *area),
                Step::ToBuffer { from, area, to, layout } => buffers::check_to_buffer(images, *from, *area, buffers, *to, *layout),
                Step::CopyBuffer(r) => buffers::check_copy(buffers, *r),
            }.map_err(|error| WorkError { at, error })?;
        }
        Ok(())
    }

    /// Does the steps, after `check`.
    fn run(&self, images: &mut ImagePool, buffers: &mut BufferPool) {
        for step in &self.steps {
            match step {
                Step::Barrier(i, b) => { let done = images.barrier(*i, *b); debug_assert!(done.is_ok()); }
                Step::Pass(p, to) => p.draw_image(images, *to),
                Step::Blit { from, to, area, at } => blit(images, *from, *to, *area, *at),
                Step::Sample { from, to, src, dst, options } => sample(images, *from, *to, *src, *dst, *options),
                Step::ToImage { from, layout, to, area } => buffers::to_image(buffers, *from, *layout, images, *to, *area),
                Step::ToBuffer { from, area, to, layout } => buffers::to_buffer(images, *from, *area, buffers, *to, *layout),
                Step::CopyBuffer(r) => buffers::copy(buffers, *r),
            }
        }
    }
}

impl SoftwareQueue {
    /// Runs all steps as one submission, or none of them.
    pub fn submit_work(&mut self, work: &Work, images: &mut ImagePool, buffers: &mut BufferPool) -> Result<u64, WorkError> {
        let whole = |error| WorkError { at: work.steps.len(), error };
        let states = images.states().map_err(SubmitError::ImageTarget).map_err(whole)?;
        let checked = work.check(images, buffers);
        images.restore(&states);
        checked?;
        self.run(|| work.run(images, buffers)).map_err(whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agx::{buffers::{self, BufferDesc, Usage}, colors::ColorInfo, render::{self, ColorSpace, Filter, Load, PassEncoder, SolidPipeline, TextureBlend}, resources, state::{self, ImageState}, Capabilities, Format, ImageDesc};

    fn area(x: usize, y: usize, w: usize, h: usize) -> Area { Area::new(x, y, w, h).unwrap() }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 % n as u64) as usize }
        fn of<T: Copy>(&mut self, all: &[T]) -> T { all[self.next(all.len())] }
    }

    /// A step for any `Set`: images and buffers by their number.
    #[derive(Clone, Copy, Debug)]
    struct Plan { kind: usize, i: usize, j: usize, b: usize, xy: (usize, usize), a: Area, c: Area, options: SamplingOptions, layout: Layout, barrier: ImageBarrier }
    impl Plan {
        fn new(r: &mut Rng, on: &Set) -> Plan {
            const OF: [ImageState; 4] = [ImageState::TransferDst, ImageState::TransferSrc, ImageState::ShaderRead, ImageState::ColorAttachment];
            let (i, xy) = (r.next(3), (r.next(5), r.next(5)));
            let before = if r.next(25) == 0 { r.of(&OF) } else { on.images.state(on.i[i]).unwrap() };
            Plan {
                kind: r.next(11), i, j: r.next(3), b: r.next(2), xy, a: area(xy.0, xy.1, 1 + r.next(4), 1 + r.next(4)), c: area(r.next(4), r.next(4), 1 + r.next(3), 1 + r.next(3)),
                options: SamplingOptions { blend: r.of(&[TextureBlend::Replace, TextureBlend::SourceOver(255), TextureBlend::SourceOver(90)]), filter: r.of(&[Filter::Nearest, Filter::Linear]), color_space: r.of(&[ColorSpace::Encoded, ColorSpace::Srgb]) },
                layout: Layout { offset: 4 * r.next(9), bytes_per_row: 4 * (3 + r.next(9)) },
                barrier: ImageBarrier { before, after: if r.next(50) == 0 { ImageState::Storage } else { r.of(&OF) } },
            }
        }
        fn pass(&self, on: &Set) -> Pass {
            let (x, y) = (self.xy.0 as i32, self.xy.1 as i32);
            let mut p = PassEncoder::begin(self.c, if x == 0 { Load::Clear(0x204060) } else { Load::Preserve }).unwrap();
            p.draw_rect(SolidPipeline::source_over(100), (x - 2, y - 2, 4, 3), 0xC08040).unwrap();
            p.set_scissor(Some((1, 1, 2 + x, 2 + y))).unwrap();
            p.draw_texture(on.i[self.j], self.a, (y - 3, x - 3, y + 5, x + 6), self.options).unwrap();
            p.finish()
        }
        fn record(&self, on: &Set, rec: &mut Recorder) {
            let (i, j, b) = (on.i[self.i], on.i[self.j], on.b[self.b]);
            match self.kind {
                0..=4 => rec.barrier(i, self.barrier),
                5 => rec.blit_image(j, i, self.a, self.xy),
                6 => rec.sample_image(j, i, self.a, self.c, self.options),
                7 => rec.copy_buffer_to_image(b, self.layout, i, self.a),
                8 => rec.copy_image_to_buffer(i, self.a, b, self.layout),
                9 => rec.copy_buffer(CopyRegion { source: b, source_offset: self.xy.0 * 4,
                    destination: on.b[self.j % 2], destination_offset: self.xy.1 * 4, bytes: self.layout.bytes_per_row }),
                _ => rec.pass(self.pass(on), i),
            }.unwrap();
        }
        fn run(&self, on: &mut Set) -> Result<(), SubmitError> {
            let (i, j, b) = (on.i[self.i], on.i[self.j], on.b[self.b]);
            match self.kind {
                0..=4 => on.images.barrier(i, self.barrier).map(|()| 0).map_err(SubmitError::ImageTarget),
                5 => on.q.blit_image(&mut on.images, j, i, self.a, self.xy),
                6 => on.q.sample_image_with_options(&mut on.images, j, i, self.a, self.c, self.options),
                7 => on.q.copy_buffer_to_image(&on.buffers, b, self.layout, &mut on.images, i, self.a),
                8 => on.q.copy_image_to_buffer(&on.images, i, self.a, &mut on.buffers, b, self.layout),
                9 => on.q.copy_buffer(&mut on.buffers, CopyRegion { source: b, source_offset: self.xy.0 * 4,
                    destination: on.b[self.j % 2], destination_offset: self.xy.1 * 4, bytes: self.layout.bytes_per_row }),
                _ => { let p = self.pass(on); on.q.submit_image_pass(&p, &mut on.images, i) }
            }.map(|_| ())
        }
    }

    /// Three images and two buffers, with the same states and contents each time; every fifth pixel is wholly clear.
    struct Set { images: ImagePool, buffers: BufferPool, i: Vec<ImageHandle>, b: Vec<BufferHandle>, q: SoftwareQueue }
    impl Set {
        fn new() -> Set {
            let (mut images, mut buffers) = (ImagePool::new(Capabilities::software(4096), 8192), BufferPool::new(4096));
            let i = [(9, 7, Format::Rgba8), (7, 8, Format::Bgra8), (8, 8, Format::Rgba8)].iter().zip([ImageState::ColorAttachment, ImageState::ShaderRead, ImageState::TransferSrc]).enumerate().map(|(n, (&(width, height, format), last))| {
                let i = images.create(ImageDesc::new(width, height, format).with([ColorInfo::SRGB, ColorInfo::SRGB_OPAQUE, ColorInfo::LINEAR][n])).unwrap();
                images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
                images.upload(i, 0, &(0..width * height * 4).map(|k| if k % 20 == 3 { 0 } else { (k * 37 + n as u32 * 91) as u8 }).collect::<Vec<u8>>()).unwrap();
                images.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: last }).unwrap();
                i
            }).collect();
            let both = Usage::TRANSFER_SRC.with(Usage::TRANSFER_DST);
            let b: Vec<_> = [both, both].iter().map(|&usage| buffers.create(BufferDesc { bytes: 256, usage }).unwrap()).collect();
            buffers.map(b[0], 0, 256).unwrap().iter_mut().enumerate().for_each(|(k, v)| *v = (k * 53 + 7) as u8);
            Set { images, buffers, i, b, q: SoftwareQueue::default() }
        }
        /// Everything there is to see.
        fn all(&self) -> (Vec<Option<(ImageState, Vec<u8>)>>, Vec<Option<Vec<u8>>>) { (self.images.all(), self.buffers.all()) }
    }

    #[test]
    fn work_does_what_its_steps_do_or_nothing() {
        let (mut whole, mut refused, mut kinds) = (0, 0, [0; 11]);
        for seed in 1..=60_000u64 {
            let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let (mut one, mut two) = (Set::new(), Set::new());
            let (mut plans, mut wrong) = (Vec::new(), None);
            for at in 0..1 + r.next(12) {
                let plan = Plan::new(&mut r, &one);
                plans.push(plan);
                // What comes after a wrong step is recorded, too: it must not run either.
                if wrong.is_none() { wrong = plan.run(&mut one).err().map(|error| WorkError { at, error }); }
            }
            let mut rec = Recorder::new();
            plans.iter().for_each(|p| p.record(&two, &mut rec));
            let (work, before) = (rec.finish(), two.all());
            let done = two.q.submit_work(&work, &mut two.images, &mut two.buffers);
            if let Some(e) = wrong {
                assert_eq!(done, Err(e), "{seed}: {plans:?}");
                assert_eq!((two.q.submitted(), two.all()), (0, before), "{seed}: {plans:?}");
                refused += 1;
            } else {
                assert_eq!((done, two.q.completed()), (Ok(1), 1), "{seed}: {plans:?}");
                assert_eq!(two.all(), one.all(), "{seed}: {plans:?}");
                plans.iter().for_each(|p| kinds[p.kind] += 1);
                whole += 1;
            }
        }
        assert!(whole > 1500 && refused > 1500 && kinds.iter().all(|&n| n > 100), "{whole} {refused} {kinds:?}");
    }

    #[test]
    fn what_is_gone_when_the_work_runs_refuses_it() {
        let mut s = Set::new();
        let mut rec = Recorder::new();
        rec.barrier(s.i[0], ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
        rec.copy_image_to_buffer(s.i[0], area(0, 0, 2, 2), s.b[0], Layout { offset: 0, bytes_per_row: 8 }).unwrap();
        let work = rec.finish();
        assert_eq!((work.len(), work.is_empty(), Recorder::new().finish().is_empty()), (2, false, true));
        assert_eq!(s.q.submit_work(&work, &mut s.images, &mut s.buffers), Ok(1));
        // The image is in another state now; brought back, the same work runs again.
        let mismatch = SubmitError::ImageTarget(resources::Error::State(state::Error::StateMismatch));
        assert_eq!(s.q.submit_work(&work, &mut s.images, &mut s.buffers), Err(WorkError { at: 0, error: mismatch }));
        s.images.barrier(s.i[0], ImageBarrier { before: ImageState::TransferSrc, after: ImageState::ColorAttachment }).unwrap();
        assert_eq!(s.q.submit_work(&work, &mut s.images, &mut s.buffers), Ok(2));
        s.images.barrier(s.i[0], ImageBarrier { before: ImageState::TransferSrc, after: ImageState::ColorAttachment }).unwrap();
        s.buffers.destroy(s.b[0]).unwrap();
        assert_eq!(s.q.submit_work(&work, &mut s.images, &mut s.buffers), Err(WorkError { at: 1, error: SubmitError::Buffer(buffers::Error::InvalidHandle) }));
        assert_eq!(s.images.state(s.i[0]), Ok(ImageState::ColorAttachment), "the barrier before it did not stay");
        s.images.destroy(s.i[0]).unwrap();
        assert_eq!(s.q.submit_work(&work, &mut s.images, &mut s.buffers), Err(WorkError { at: 0, error: SubmitError::ImageTarget(resources::Error::InvalidHandle) }));
        let mut rec = Recorder::new();
        for _ in 0..MAX_STEPS { rec.blit_image(s.i[1], s.i[2], area(0, 0, 1, 1), (0, 0)).unwrap(); }
        assert_eq!(rec.blit_image(s.i[1], s.i[2], area(0, 0, 1, 1), (0, 0)), Err(Error::Limit));
    }

    #[test]
    fn a_texture_draw_shows_a_part_of_the_whole_one() {
        // Drawn half outside, cut by a scissor and the render area: the same pixels as of the whole draw on a larger image.
        let mut r = Rng(77);
        for n in 0..3000 {
            let mut images = ImagePool::new(Capabilities::software(1 << 16), 1 << 18);
            let mut image = |width: u32, height: u32, format, last, seed: u32| {
                let i = images.create(ImageDesc::new(width, height, format)).unwrap();
                images.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
                images.upload(i, 0, &(0..width * height * 4).map(|k| (k * 41 + seed) as u8).collect::<Vec<u8>>()).unwrap();
                images.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: last }).unwrap();
                i
            };
            let source = image(9, 9, Format::Rgba8, ImageState::ShaderRead, 5);
            let small = image(12, 10, Format::Bgra8, ImageState::ColorAttachment, 0);
            let mut plan = Plan::new(&mut r, &Set::new());
            let (dx, dy, w, h) = (r.next(24) as i32 - 12, r.next(24) as i32 - 12, 1 + r.next(16), 1 + r.next(16));
            // Of the same size, too: that takes a shorter way.
            let (w, h) = if n % 3 == 0 { let (l, t, r, b) = plan.a.bounds(); (r - l, b - t) } else { (w, h) };
            if n % 2 == 0 { plan.options.blend = TextureBlend::Replace; }
            let whole = image(60, 60, Format::Bgra8, ImageState::ColorAttachment, 0);
            let (cut, seen) = ((r.next(8) as i32, r.next(8) as i32, r.next(9) as i32, r.next(9) as i32), area(1, 1, 10, 8));
            let mut p = PassEncoder::begin(seen, Load::Clear(0x336699)).unwrap();
            p.set_scissor(Some(cut)).unwrap();
            p.draw_texture(source, plan.a, (dx, dy, w as i32, h as i32), plan.options).unwrap();
            let mut q = SoftwareQueue::default();
            q.submit_image_pass(&p.finish(), &mut images, small).unwrap();
            q.submit_image_pass(&PassEncoder::begin(area(0, 0, 60, 60), Load::Clear(0x336699)).unwrap().finish(), &mut images, whole).unwrap();
            q.sample_image_with_options(&mut images, source, whole, plan.a, area((dx + 20) as usize, (dy + 20) as usize, w, h), plan.options).unwrap();
            let all = images.all();
            let px = |n: usize, stride: usize, x: usize, y: usize| { let at = (y * stride + x) * 4; all[n].as_ref().unwrap().1[at..at + 4].to_vec() };
            for y in 1..9 { for x in 1..11 {
                let (sx, sy) = (x as i32, y as i32);
                let shown = sx >= cut.0 && sx < cut.0 + cut.2 && sy >= cut.1 && sy < cut.1 + cut.3;
                assert_eq!(px(1, 12, x, y), if shown { px(2, 60, x + 20, y + 20) } else { [0x99, 0x66, 0x33, 255].to_vec() }, "{n} {x} {y} {plan:?}");
            } }
        }
    }

    #[test]
    fn the_short_way_for_the_same_size_gives_the_same_pixels() {
        let mut r = Rng(5);
        for n in 0..4000 {
            let mut s = Set::new();
            let mut options = Plan::new(&mut r, &s).options;
            options.filter = if n % 2 == 0 { Filter::Linear } else { Filter::Nearest };
            let opacity = r.next(256) as u8;
            options.blend = if n % 3 == 0 { TextureBlend::Replace } else { TextureBlend::SourceOver(opacity) };
            let all = s.images.all();
            let (from, mut want) = (&all[1].as_ref().unwrap().1, all[0].as_ref().unwrap().1.clone());
            for y in 0..6 { for x in 0..5 {
                let mut p = render::filtered_sample(from, 28, (1, 2, 6, 8), (x as u64, y as u64), (5, 6), options.color_space);
                let at = ((y + 2) * 7 + x + 1) * 4;
                if options.filter == Filter::Nearest { p.copy_from_slice(&from[at..at + 4]); }
                p.swap(0, 2);
                let to = (y * 9 + x + 2) * 4;
                match options.blend {
                    TextureBlend::Replace => want[to..to + 4].copy_from_slice(&p),
                    TextureBlend::SourceOver(o) => render::blend_pixel_space((&mut want[to..to + 4]).try_into().unwrap(), [p[0], p[1], p[2]], ((u32::from(p[3]) * u32::from(o) + 127) / 255) as u8, options.color_space),
                }
            } }
            s.q.sample_image_with_options(&mut s.images, s.i[1], s.i[0], area(1, 2, 5, 6), area(2, 0, 5, 6), options).unwrap();
            assert_eq!(s.images.all()[0].as_ref().unwrap().1, want, "{n} {options:?}");
        }
    }

    #[test]
    fn a_screen_takes_no_texture_draws() {
        let s = Set::new();
        let mut p = PassEncoder::begin(area(0, 0, 2, 2), Load::Clear(9)).unwrap();
        for bad in [(0, 0, 0, 1), (0, 0, 1, -1), (i32::MAX, 0, 1, 1)] {
            assert_eq!(p.draw_texture(s.i[1], area(0, 0, 1, 1), bad, SamplingOptions { blend: TextureBlend::Replace, filter: Filter::Nearest, color_space: ColorSpace::Encoded }), Err(Error::InvalidRect));
        }
        p.draw_texture(s.i[1], area(0, 0, 1, 1), (0, 0, 1, 1), SamplingOptions { blend: TextureBlend::Replace, filter: Filter::Nearest, color_space: ColorSpace::Encoded }).unwrap();
        let (pass, mut screen, mut q) = (p.finish(), crate::Canvas::new(2, 2, 7), SoftwareQueue::default());
        assert_eq!(q.submit_pass(&pass, &mut screen), Err(SubmitError::NoImages));
        assert_eq!((q.submitted(), &screen.px[..], screen.clip()), (0, &[7; 4][..], (0, 0, 2, 2)));
    }
}
