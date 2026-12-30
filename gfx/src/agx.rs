//! AGX foundation: checked Vulkan-compatible version encoding and native resource descriptors.
//! Version bit layout adapted from Khronos Vulkan-Headers v1.3.290, vulkan_core.h.
//! Copyright 2015-2024 The Khronos Group Inc.
//! SPDX-License-Identifier: Apache-2.0
//! The licence's text: gfx/licenses/Apache-2.0.txt. Changed: the four parts are checked, not cut off.
//! This module is not a Vulkan implementation or driver.
pub mod abilities;
pub mod buffers;
pub mod colors;
pub mod compute;
pub mod halves;
pub mod levels;
pub mod pipeline;
pub mod scene;
pub mod shader;
pub mod spirv;
pub mod surface;
pub mod triangles;
pub mod venus;
pub mod work;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiVersion(u32);
impl ApiVersion {
    pub const fn new(variant: u32, major: u32, minor: u32, patch: u32) -> Option<Self> {
        if variant > 7 || major > 127 || minor > 1023 || patch > 4095 { return None; }
        Some(Self((variant << 29) | (major << 22) | (minor << 12) | patch))
    }
    pub const fn raw(self) -> u32 { self.0 }
    pub const fn parts(self) -> (u32,u32,u32,u32) {
        (self.0 >> 29, (self.0 >> 22) & 127, (self.0 >> 12) & 1023, self.0 & 4095)
    }
}
pub const API_VERSION: ApiVersion = ApiVersion(2 << 12);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { Rgba8, Bgra8,
    /// Four floats of 16 bits ([`halves`]), red first. Its numbers are light as it is, brighter than white or less than none, too; what
    /// is drawn there is not cut off at 0 and 1. Only shaders draw on it and read from it ([`pipeline`]): it is for what comes before a
    /// picture, not for one that is shown.
    Rgba16F }
impl Format {
    /// Those of a pixel.
    pub const fn bytes(self) -> usize { if matches!(self, Format::Rgba16F) { 8 } else { 4 } }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { InvalidExtent, Overflow, BudgetExceeded }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageDesc { pub width: u32, pub height: u32, pub format: Format, pub color: colors::ColorInfo }
impl ImageDesc {
    /// An image in sRGB with straight alpha; [`Self::with`] says it is another kind. One of floats is linear, whatever is said.
    pub const fn new(width: u32, height: u32, format: Format) -> Self {
        Self { width, height, format, color: if matches!(format, Format::Rgba16F) { colors::ColorInfo::LINEAR } else { colors::ColorInfo::SRGB } }
    }
    pub const fn with(self, color: colors::ColorInfo) -> Self { Self { color, ..self } }
    /// Whether shaders that work with light in `space` see and leave something else than the image's numbers.
    pub(crate) fn curved(self, space: ColorSpace) -> bool { space == ColorSpace::Srgb && self.color.encoding == colors::Encoding::Srgb && self.format != Format::Rgba16F }
    /// Makes bytes from outside, whole pixels, those of such an image.
    pub(crate) fn settle(self, pixels: &mut [u8]) {
        if self.format != Format::Rgba16F { return self.color.settle(pixels); }
        if self.color.alpha == colors::Alpha::Opaque { for p in pixels.as_chunks_mut::<8>().0 { [p[6], p[7]] = halves::to_half(1.0).to_le_bytes(); } }
    }
    /// The same image at half the size, so many times: a pixel in each direction at least.
    pub const fn level(self, n: u32) -> Self {
        let (width, height) = level_size((self.width, self.height), n);
        Self { width, height, ..self }
    }
    /// How many sizes there are down to a single pixel, with its own.
    pub const fn levels(self) -> u32 { most_levels((self.width, self.height)) }
    pub fn checked_bytes(self, budget: usize) -> Result<usize, Error> {
        if self.width == 0 || self.height == 0 { return Err(Error::InvalidExtent); }
        let bytes = (self.width as usize).checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(self.format.bytes())).ok_or(Error::Overflow)?;
        if bytes > budget { return Err(Error::BudgetExceeded); }
        Ok(bytes)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn version_roundtrip() {
        let v = ApiVersion::new(0,1,3,290).unwrap();
        assert_eq!(v.parts(), (0,1,3,290));
        assert!(ApiVersion::new(0,128,0,0).is_none());
    }
    #[test] fn image_budget() {
        let d = ImageDesc::new(100, 100, Format::Bgra8);
        assert_eq!(d.checked_bytes(40000), Ok(40000));
        assert_eq!(d.checked_bytes(39999), Err(Error::BudgetExceeded));
        assert_eq!(ImageDesc { width: 0, ..d }.checked_bytes(0), Err(Error::InvalidExtent));
    }
}

 
pub use levels::{level_pixels, level_size, most_levels};
use render::ColorSpace;
/// Native graphics adapter capabilities. Software is the only advertised backend
/// until a hardware implementation has successfully initialized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend { Software, Vulkan }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub backend: Backend,
    pub max_image_dimension: u32,
    pub max_image_bytes: usize,
    pub compute: bool,
    pub color: colors::ColorCapabilities,
}
impl Capabilities {
    pub const fn software(max_image_bytes: usize) -> Self {
        Self { backend: Backend::Software, max_image_dimension: 16384, max_image_bytes, compute: true, color: colors::ColorCapabilities::SOFTWARE }
    }
    pub fn validate_image(&self, desc: ImageDesc) -> Result<usize, Error> {
        if desc.width > self.max_image_dimension || desc.height > self.max_image_dimension {
            return Err(Error::InvalidExtent);
        }
        desc.checked_bytes(self.max_image_bytes)
    }
}

/// A synchronous software queue using the common submission timeline.
#[derive(Debug, Default)]
pub struct SoftwareQueue { timeline: sync::Timeline, steps: Option<u64> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError { SerialExhausted, InvalidTarget, InvalidRenderArea, ImageTarget(resources::Error), Buffer(buffers::Error), Timeline(sync::Error),
    Allocation,
    /// The pass draws from images: [`SoftwareQueue::submit_screen_pass`], [`SoftwareQueue::submit_image_pass`] and [`work`] have them.
    NoImages,
    /// The colours of the two images are encoded differently, which only a draw in linear light converts.
    Colors }

fn validate_target(target: &crate::Canvas) -> Result<(), SubmitError> {
    let (l,t,r,b) = target.pixel_clip();
    if target.pw == 0 || target.ph == 0 ||
        target.pw > i32::MAX as usize || target.ph > i32::MAX as usize ||
        target.pw.checked_mul(target.ph) != Some(target.px.len()) ||
        l > r || t > b || r > target.pw || b > target.ph {
        return Err(SubmitError::InvalidTarget);
    }
    Ok(())
}
impl SoftwareQueue {
    pub fn completed(&self) -> u64 { self.timeline.completed() }
    pub fn submitted(&self) -> u64 { self.timeline.submitted() }
    /// How many steps the shaders of one submission may take together; [`pipeline::STEPS`] if nothing was said.
    pub fn limit_steps(&mut self, steps: u64) { self.steps = Some(steps); }
    fn steps_left(&self) -> u64 { self.steps.unwrap_or(pipeline::STEPS) }
    /// Runs `work`, which was checked already, as the next submission.
    fn run(&mut self, work: impl FnOnce()) -> Result<u64, SubmitError> {
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        work();
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
    }
    pub fn submit(&mut self, buffer: &commands::CommandBuffer, target: &mut crate::Canvas) -> Result<u64, SubmitError> {
        validate_target(target)?;
        if buffer.textures().next().is_some() { return Err(SubmitError::NoImages); }
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        buffer.execute_software(target)?;
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
    }

    /// Execute a software pass inside both its render area and the caller's damage clip.
    pub fn submit_pass(&mut self, pass: &render::Pass, target: &mut crate::Canvas) -> Result<u64, SubmitError> {
        check_screen(pass, target)?;
        if pass.commands().textures().next().is_some() { return Err(SubmitError::NoImages); }
        self.run(|| draw_screen(pass, None, target))
    }

    /// The same for a pass that draws images of `pool`, which must be in `ShaderRead`. A canvas is an opaque sRGB image; one
    /// that is turned round (for a language from the right) is refused, since images are not.
    pub fn submit_screen_pass(&mut self, pass: &render::Pass, pool: &resources::ImagePool, target: &mut crate::Canvas) -> Result<u64, SubmitError> {
        check_screen_pass(pass, pool, target)?;
        self.run(|| draw_screen(pass, Some(pool), target))
    }

    /// Execute one software pass into a tightly packed RGBA8 or BGRA8 image.
    /// The caller must transition the image to ColorAttachment before submission.
    pub fn submit_image_pass(&mut self, pass: &render::Pass, pool: &mut resources::ImagePool, handle: resources::ImageHandle) -> Result<u64, SubmitError> {
        check_pass(pass, pool, handle)?;
        self.run(|| pass.draw_image(pool, handle))
    }

    /// Copy a rectangular image region one-to-one, replacing the destination
    /// pixels while preserving straight alpha. No scaling or filtering. Both
    /// images must have their colours encoded alike.
    pub fn blit_image(&mut self, pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, area: render::Area, dst: (usize, usize)) -> Result<u64, SubmitError> {
        check_blit(pool, source, target, area, dst)?;
        self.run(|| blit(pool, source, target, area, dst))
    }
    /// Nearest-neighbor texture sampling with optional straight-alpha blending.
    /// Source and destination rectangles must fit their respective images.
    /// Uses the same checked, non-aliasing resource views as one-to-one blits.
    pub fn sample_image(&mut self, pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, src: render::Area, dst: render::Area, blend: render::TextureBlend) -> Result<u64, SubmitError> {
        self.sample_image_filtered(pool, source, target, src, dst, blend, render::Filter::Nearest)
    }

    /// Sample with explicit filtering. Bilinear interpolation is alpha-weighted
    /// to prevent hidden RGB in transparent pixels from producing color fringes.
    pub fn sample_image_filtered(&mut self, pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, src: render::Area, dst: render::Area, blend: render::TextureBlend, filter: render::Filter) -> Result<u64, SubmitError> {
        self.sample_image_with_options(pool, source, target, src, dst, render::SamplingOptions { blend, filter, color_space: render::ColorSpace::Encoded })
    }

    /// Explicit color-space policy for software texture operations.
    /// Srgb filters and blends in linear light and converts between the images'
    /// encodings; Encoded takes the numbers as they are and wants both images
    /// encoded alike. Alpha is never encoded.
    pub fn sample_image_with_options(&mut self, pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, src: render::Area, dst: render::Area, options: render::SamplingOptions) -> Result<u64, SubmitError> {
        check_sample(pool, source, target, src, dst, options.color_space)?;
        self.run(|| sample(pool, source, target, src, dst, options))
    }
}

/// A canvas as an image is described.
fn screen_desc(target: &crate::Canvas) -> ImageDesc {
    ImageDesc::new(target.pw as u32, target.ph as u32, Format::Rgba8).with(colors::ColorInfo::SRGB_OPAQUE)
}

fn check_screen(pass: &render::Pass, target: &crate::Canvas) -> Result<(), SubmitError> {
    validate_target(target)?;
    if target.is_turned() && pass.commands().has_triangles() { return Err(SubmitError::InvalidTarget); }
    inside(pass.area(), screen_desc(target))
}

/// What [`SoftwareQueue::submit_screen_pass`] asks of the canvas and the images.
fn check_screen_pass(pass: &render::Pass, pool: &resources::ImagePool, target: &crate::Canvas) -> Result<(), SubmitError> {
    check_screen(pass, target)?;
    let on = screen_desc(target);
    pass.commands().textures().try_for_each(|t| {
        if target.is_turned() { return Err(SubmitError::InvalidTarget); }
        let (from, _) = pool.texture(t.image).map_err(SubmitError::ImageTarget)?;
        if !from.color.draws_on(on.color, t.options.color_space) { return Err(SubmitError::Colors); }
        inside(t.src, from)
    })
}

/// After those.
fn draw_screen(pass: &render::Pass, pool: Option<&resources::ImagePool>, target: &mut crate::Canvas) {
    let ((l, t, r, b), clip) = (pass.bounds(), target.pixel_clip());
    let (right, bottom) = (r.min(clip.2), b.min(clip.3));
    target.set_pixel_clip((l.max(clip.0).min(right), t.max(clip.1).min(bottom), right, bottom));
    pass.commands().draw_screen(pool, target);
    target.set_pixel_clip(clip);
}

/// Whether `area` is inside an image.
fn inside(area: render::Area, desc: ImageDesc) -> Result<(), SubmitError> {
    let (_, _, r, b) = area.bounds();
    if r > desc.width as usize || b > desc.height as usize { return Err(SubmitError::InvalidRenderArea); }
    Ok(())
}

/// What [`SoftwareQueue::submit_image_pass`] asks of its images.
fn check_pass(pass: &render::Pass, pool: &resources::ImagePool, target: resources::ImageHandle) -> Result<(), SubmitError> {
    inside(pass.area(), pool.attachment(target).map_err(SubmitError::ImageTarget)?)?;
    pass.commands().textures().try_for_each(|t| inside(t.src, pair(pool, t.image, target, t.options.color_space)?.0))
}

/// An image to draw from and one to draw on, whose colours a draw in `space` brings together.
fn pair(pool: &resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, space: render::ColorSpace) -> Result<(ImageDesc, ImageDesc), SubmitError> {
    let (from, to) = pool.pair(source, target).map_err(SubmitError::ImageTarget)?;
    if from.color.draws_on(to.color, space) { Ok((from, to)) } else { Err(SubmitError::Colors) }
}

fn check_blit(pool: &resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, area: render::Area, dst: (usize, usize)) -> Result<(), SubmitError> {
    let (from, to) = pair(pool, source, target, render::ColorSpace::Encoded)?;
    let (l, t, r, b) = area.bounds();
    inside(area, from)?;
    inside(render::Area::new(dst.0, dst.1, r - l, b - t).map_err(|_| SubmitError::InvalidRenderArea)?, to)
}

fn check_sample(pool: &resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, src: render::Area, dst: render::Area, space: render::ColorSpace) -> Result<(), SubmitError> {
    let (from, to) = pair(pool, source, target, space)?;
    inside(src, from)?;
    inside(dst, to)
}

/// After [`check_blit`]: one pixel for one, whatever its alpha.
fn blit(pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, area: render::Area, dst: (usize, usize)) {
    let ((l, t, r, b), (x, y)) = (area.bounds(), dst);
    let Ok(views) = pool.blit_views(source, target) else { return };
    let options = render::SamplingOptions { blend: render::TextureBlend::Replace, filter: render::Filter::Nearest, color_space: render::ColorSpace::Encoded };
    let (w, h) = (r - l, b - t);
    render::sample(views, area.bounds(), (x as i64, y as i64, w as u64, h as u64), (x, y, x + w, y + h), options);
}

/// After [`check_sample`].
fn sample(pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, src: render::Area, dst: render::Area, options: render::SamplingOptions) {
    let (l, t, r, b) = dst.bounds();
    let Ok(views) = pool.blit_views(source, target) else { return };
    render::sample(views, src.bounds(), (l as i64, t as i64, (r - l) as u64, (b - t) as u64), dst.bounds(), options);
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use commands::{Command, Encoder};
    #[test]
    fn software_submission_orders_commands_and_preserves_clip() {
        let mut target = crate::Canvas::new(4, 4, 0);
        target.set_clip(Some((1, 1, 3, 3)));
        let mut encoder = Encoder::new();
        encoder.record(Command::Clear(0x112233)).unwrap();
        encoder.record(Command::Rect { x: 2, y: 2, w: 8, h: 8, color: 0xabcdef }).unwrap();
        let buffer = encoder.finish();
        let mut queue = SoftwareQueue::default();
        assert_eq!(queue.submit(&buffer, &mut target), Ok(1));
        assert_eq!(target.px[0], 0);
        assert_eq!(target.px[5], 0x112233);
        assert_eq!(target.px[10], 0xabcdef);
        assert_eq!(target.px[15], 0);
        assert_eq!(queue.submit(&buffer, &mut target), Ok(2));
    }
    #[test]
    fn invalid_target_never_consumes_serial_or_draws() {
        let mut q = SoftwareQueue::default();
        let mut e = Encoder::new();
        e.record(Command::Clear(0xffffff)).unwrap();
        let b = e.finish();
        let mut target = crate::Canvas::new(2, 2, 0);
        target.px.pop();
        assert_eq!(b.execute_software(&mut target), Err(SubmitError::InvalidTarget));
        assert_eq!(q.submit(&b, &mut target), Err(SubmitError::InvalidTarget));
        assert_eq!(q.submitted(), 0);
        assert_eq!(q.completed(), 0);
        assert!(target.px.iter().all(|p| *p == 0));
    }
    #[test]
    fn capabilities_reject_oversized_images() {
        let caps = Capabilities::software(usize::MAX);
        assert_eq!(caps.validate_image(ImageDesc::new(16385, 1, Format::Rgba8)), Err(Error::InvalidExtent));
        assert!(caps.compute);
    }
}

/// Bounded, ordered software command recording. No hardware execution is implied.
pub mod commands {
    use alloc::vec::Vec;
    use super::{render::{self, Area, ColorSpace, SamplingOptions, SolidPipeline}, resources::{BlitViews, ImageHandle, ImagePool}};
    use crate::canvas::{Canvas, Color};
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Command { Clear(Color), Rect { x: i32, y: i32, w: i32, h: i32, color: Color } }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Limit, InvalidRect, Allocation }
    pub const MAX_COMMANDS: usize = 16384;
    /// A rectangle in the target: left, top, right, bottom.
    type Clip = (i32, i32, i32, i32);
    #[derive(Clone, Copy)]
    pub(super) enum Draw { Solid(Command, SolidPipeline), Triangle(super::triangles::Triangle, Color, SolidPipeline), Texture(Texture) }
    /// `src` of an image, over `dst` (x, y, width, height) of the target.
    #[derive(Clone, Copy)]
    pub(super) struct Texture { pub(super) image: ImageHandle, pub(super) src: Area, pub(super) dst: Clip, pub(super) options: SamplingOptions }
    #[derive(Clone, Copy)]
    pub(super) struct Recorded { pub(super) draw: Draw, scissor: Option<Clip> }
    impl Recorded {
        /// What of the target's `(l, t, r, b)` this draw may colour; None if nothing.
        pub(super) fn within(&self, (l, t, r, b): (usize, usize, usize, usize)) -> Option<(usize, usize, usize, usize)> {
            let cut = |(l, t, r, b): (usize, usize, usize, usize), c: Clip| {
                let at = |v: i32| v.max(0) as usize;
                (l.max(at(c.0)), t.max(at(c.1)), r.min(at(c.2)), b.min(at(c.3)))
            };
            let all = (l, t, r, b);
            let area = match self.draw {
                Draw::Solid(_, p) | Draw::Triangle(_, _, p) if p.opacity() == 0 => return None,
                Draw::Triangle(geometry, _, _) => cut(all, geometry.bounds()),
                Draw::Solid(Command::Clear(_), _) => all,
                Draw::Solid(Command::Rect { x, y, w, h, .. }, _) | Draw::Texture(Texture { dst: (x, y, w, h), .. }) => cut(all, (x, y, x + w, y + h)),
            };
            let area = self.scissor.map_or(area, |s| cut(area, s));
            (area.0 < area.2 && area.1 < area.3).then_some(area)
        }
    }
    pub struct Encoder { commands: Vec<Recorded> }
    pub struct CommandBuffer { commands: Vec<Recorded> }
    impl Encoder {
        pub fn new() -> Self { Self { commands: Vec::new() } }
        pub fn record(&mut self, c: Command) -> Result<(), Error> {
            self.record_draw(Draw::Solid(c, SolidPipeline::OPAQUE), None)
        }
        pub(super) fn record_draw(&mut self, draw: Draw, scissor: Option<Clip>) -> Result<(), Error> {
            if self.commands.len() >= MAX_COMMANDS { return Err(Error::Limit); }
            if let Draw::Solid(Command::Rect { x, y, w, h, .. }, _) | Draw::Texture(Texture { dst: (x, y, w, h), .. }) = draw {
                if w <= 0 || h <= 0 || x.checked_add(w).is_none() || y.checked_add(h).is_none() {
                    return Err(Error::InvalidRect);
                }
            }
            self.commands.try_reserve(1).map_err(|_| Error::Allocation)?;
            self.commands.push(Recorded { draw, scissor });
            Ok(())
        }
        pub(super) fn len(&self) -> usize { self.commands.len() }
        pub(super) fn truncate(&mut self, len: usize) { self.commands.truncate(len); }
        pub fn finish(self) -> CommandBuffer { CommandBuffer { commands: self.commands } }
    }
    impl CommandBuffer {
        pub fn len(&self) -> usize { self.commands.len() }
        pub fn is_empty(&self) -> bool { self.commands.is_empty() }
        pub(super) fn draws(&self) -> impl Iterator<Item = &Recorded> + '_ { self.commands.iter() }
        pub(super) fn has_triangles(&self) -> bool { self.commands.iter().any(|c| matches!(c.draw, Draw::Triangle(..))) }
        pub(super) fn textures(&self) -> impl Iterator<Item = &Texture> + '_ {
            self.commands.iter().filter_map(|c| if let Draw::Texture(t) = &c.draw { Some(t) } else { None })
        }

        /// Draws on a screen; one with texture draws is refused as a whole.
        pub fn execute_software(&self, target: &mut Canvas) -> Result<(), super::SubmitError> {
            super::validate_target(target)?;
            if self.textures().next().is_some() { return Err(super::SubmitError::NoImages); }
            self.draw_screen(None, target);
            Ok(())
        }

        /// The same with the images of `pool`, once `check_screen_pass` has looked at them; without one there are no texture draws.
        pub(super) fn draw_screen(&self, pool: Option<&ImagePool>, target: &mut Canvas) {
            let all = (0, 0, target.pw, target.ph);
            for c in &self.commands {
                let Some((l, t, r, b)) = c.within(all) else { continue };
                let (color, how) = match c.draw {
                    Draw::Solid(Command::Clear(color) | Command::Rect { color, .. }, how) => (color, how),
                    Draw::Triangle(geometry, color, how) => {
                        let clip = target.pixel_clip();
                        let (l,t,r,b) = (l.max(clip.0),t.max(clip.1),r.min(clip.2),b.min(clip.3));
                        if l >= r || t >= b { continue; }
                        for y in t..b {
                            let Some((l,r)) = geometry.span(y,l,r) else { continue };
                            if how.space() == ColorSpace::Srgb && how.opacity() < 255 {
                                let stride = target.pw;
                                for pixel in &mut target.px[y*stride+l..y*stride+r] { *pixel = render::over_in_light(*pixel,color,how.opacity()); }
                            } else { target.fill_pixels(l as i32,y as i32,r as i32,y as i32+1,color,f32::from(how.opacity())/255.0); }
                        }
                        continue;
                    }
                    Draw::Texture(Texture { image, src, dst: (x, y, w, h), options }) => {
                        let Some(Ok((source_desc, source))) = pool.map(|p| p.texture(image)) else { continue };
                        let clip = target.pixel_clip();
                        let (l, t, r, b) = (l.max(clip.0), t.max(clip.1), r.min(clip.2), b.min(clip.3));
                        if l >= r || t >= b { continue; }
                        let target_desc = super::screen_desc(target);
                        let views = BlitViews { source_desc, source, target_desc, target: &mut target.px[..] };
                        render::sample(views, src.bounds(), (x.into(), y.into(), w as u64, h as u64), (l, t, r, b), options);
                        continue;
                    }
                };
                if how.space() == ColorSpace::Srgb && how.opacity() < 255 {
                    let (cl, ct, cr, cb) = target.pixel_clip();
                    let (l, r, w) = (l.max(cl), r.min(cr), target.pw);
                    if l < r { for y in t.max(ct)..b.min(cb) { target.px[y * w + l..y * w + r].iter_mut().for_each(|p| *p = render::over_in_light(*p, color, how.opacity())); } }
                    continue;
                }
                target.fill_pixels(l as i32, t as i32, r as i32, b as i32, color, f32::from(how.opacity()) / 255.0);
            }
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn rejects_overflow_and_seals_buffer() {
            let mut e = Encoder::new();
            assert_eq!(e.record(Command::Rect { x:i32::MAX, y:0, w:1, h:1, color:0 }), Err(Error::InvalidRect));
            e.record(Command::Clear(0)).unwrap();
            assert_eq!(e.finish().len(), 1);
        }
    }
}

 
/// Typed recording for a single software color pass on a Canvas or pool image.
/// No presentation, shader, or hardware capabilities are implied.
pub mod render {
    use super::{commands::{self, Command, CommandBuffer, Draw, Encoder, Texture}, resources::{BlitViews, ImageHandle, ImagePool}, colors::ColorInfo, Format};
    use crate::{canvas::Color, rows::is_plain};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Area {
        bounds: (usize, usize, usize, usize),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct InvalidArea;

    impl Area {
        pub fn new(x: usize, y: usize, width: usize, height: usize) -> Result<Self, InvalidArea> {
            if width == 0 || height == 0 {
                return Err(InvalidArea);
            }
            let right = x.checked_add(width).ok_or(InvalidArea)?;
            let bottom = y.checked_add(height).ok_or(InvalidArea)?;
            Ok(Self { bounds: (x, y, right, bottom) })
        }

        /// Left, top, right, bottom.
        pub fn bounds(self) -> (usize, usize, usize, usize) { self.bounds }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Load { Preserve, Clear(Color) }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TextureBlend { Replace, SourceOver(u8) }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Filter { Nearest, Linear }

    /// In what a draw mixes colours: the numbers as they are, or the light they stand for.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ColorSpace { Encoded, Srgb }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SamplingOptions {
        pub blend: TextureBlend,
        pub filter: Filter,
        pub color_space: ColorSpace,
    }

    // sRGB transfer curve, quantized once to 16-bit linear light.
    const SRGB_TO_LINEAR: [u16; 256] = [
        0, 20, 40, 60, 80, 99, 119, 139, 159, 179, 199, 219, 241, 264, 288, 313, 340, 367, 396, 427, 458, 491, 526, 562, 599, 637, 677, 718, 761, 805, 851, 898, 947, 997, 1048, 1101, 1156, 1212, 1270, 1330, 1391, 1453, 1517, 1583, 1651, 1720, 1790, 1863, 1937, 2013, 2090, 2170, 2250, 2333, 2418, 2504, 2592, 2681, 2773, 2866, 2961, 3058, 3157, 3258, 3360, 3464, 3570, 3678, 3788, 3900, 4014, 4129, 4247, 4366, 4488, 4611, 4736, 4864, 4993, 5124, 5257, 5392, 5530, 5669, 5810, 5953, 6099, 6246, 6395, 6547, 6700, 6856, 7014, 7174, 7335, 7500, 7666, 7834, 8004, 8177, 8352, 8528, 8708, 8889, 9072, 9258, 9445, 9635, 9828, 10022, 10219, 10417, 10619, 10822, 11028, 11235, 11446, 11658, 11873, 12090, 12309, 12530, 12754, 12980, 13209, 13440, 13673, 13909, 14146, 14387, 14629, 14874, 15122, 15371, 15623, 15878, 16135, 16394, 16656, 16920, 17187, 17456, 17727, 18001, 18277, 18556, 18837, 19121, 19407, 19696, 19987, 20281, 20577, 20876, 21177, 21481, 21787, 22096, 22407, 22721, 23038, 23357, 23678, 24002, 24329, 24658, 24990, 25325, 25662, 26001, 26344, 26688, 27036, 27386, 27739, 28094, 28452, 28813, 29176, 29542, 29911, 30282, 30656, 31033, 31412, 31794, 32179, 32567, 32957, 33350, 33745, 34143, 34544, 34948, 35355, 35764, 36176, 36591, 37008, 37429, 37852, 38278, 38706, 39138, 39572, 40009, 40449, 40891, 41337, 41785, 42236, 42690, 43147, 43606, 44069, 44534, 45002, 45473, 45947, 46423, 46903, 47385, 47871, 48359, 48850, 49344, 49841, 50341, 50844, 51349, 51858, 52369, 52884, 53401, 53921, 54445, 54971, 55500, 56032, 56567, 57105, 57646, 58190, 58737, 59287, 59840, 60396, 60955, 61517, 62082, 62650, 63221, 63795, 64372, 64952, 65535
    ];

    /// Linear light in eight bits for each number of sRGB, and back.
    /// The light, from 0 to 1, that a number of an sRGB image stands for; and the number nearest to a light.
    pub(super) fn light(v: u8) -> f32 { f32::from(SRGB_TO_LINEAR[v as usize]) / 65535.0 }
    pub(super) fn encode(light: f32) -> u8 {
        let l = light.max(0.0).min(1.0);
        let v = if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * libm::powf(l, 1.0 / 2.4) - 0.055 };
        (v * 255.0 + 0.5) as u8
    }
    pub(super) const SRGB_TO_LINEAR8: [u8; 256] = {
        let (mut table, mut i) = ([0u8; 256], 0);
        while i < 256 { table[i] = ((SRGB_TO_LINEAR[i] as u32 * 255 + 32767) / 65535) as u8; i += 1; }
        table
    };
    pub(super) const LINEAR8_TO_SRGB: [u8; 256] = {
        let (mut table, mut i, mut code) = ([0u8; 256], 0, 0usize);
        while i < 256 {
            while code < 255 && nearer_next(i as u16 * 257, code) { code += 1; }
            table[i] = code as u8;
            i += 1;
        }
        table
    };

    fn decode_channel(value: u8, space: ColorSpace) -> u64 {
        match space {
            ColorSpace::Encoded => u64::from(value),
            ColorSpace::Srgb => u64::from(SRGB_TO_LINEAR[value as usize]),
        }
    }

    fn encode_channel(value: u64, space: ColorSpace) -> u8 {
        match space {
            ColorSpace::Encoded => value as u8,
            ColorSpace::Srgb => {
                let value = value.min(65535) as u16;
                let code = LINEAR_TO_SRGB[value as usize >> 4];
                // The code whose light is nearer, the lower one when it lies in the middle.
                if code < 255 && nearer_next(value, code as usize) { code + 1 } else { code }
            }
        }
    }

    /// Whether the light is nearer to the next code's than to that of `code`; in the middle it is not.
    const fn nearer_next(value: u16, code: usize) -> bool {
        let (this, next) = (SRGB_TO_LINEAR[code], SRGB_TO_LINEAR[code + 1]);
        value >= next || value > this && value - this > next - value
    }

    /// The sRGB code nearest to every sixteenth of linear light. Codes are 19 apart or more, so of the sixteen values from
    /// there on some may be one code higher, none two.
    const LINEAR_TO_SRGB: [u8; 4096] = {
        let (mut table, mut i, mut code) = ([0u8; 4096], 0, 0usize);
        while i < 4096 {
            let value = (i as u16) << 4;
            while code < 255 && nearer_next(value, code) { code += 1; }
            table[i] = code as u8;
            i += 1;
        }
        table
    };

    // Fixed-point texel-center mapping with clamp-to-source-area edges.
    // The 16-bit fraction and u64 weights make interpolation deterministic.
    fn axis_sample(index: u64, output: u64, input: usize) -> (usize, usize, u64) {
        let center = (((2 * index as u128 + 1) * input as u128 * 32768) / output as u128) as i128 - 32768;
        let clamped = center.clamp(0, (input as i128 - 1) * 65536);
        let first = (clamped / 65536) as usize;
        (first, (first + 1).min(input - 1), (clamped % 65536) as u64)
    }

    #[cfg(test)]
    pub(super) fn linear_sample(bytes: &[u8], stride: usize, bounds: (usize, usize, usize, usize), pos: (u64, u64), size: (u64, u64)) -> [u8; 4] {
        filtered_sample(bytes, stride, bounds, pos, size, ColorSpace::Encoded)
    }

    #[cfg(test)]
    pub(super) fn filtered_sample(bytes: &[u8], stride: usize, bounds: (usize, usize, usize, usize), pos: (u64, u64), size: (u64, u64), space: ColorSpace) -> [u8; 4] {
        let (l,t,r,b) = bounds;
        let (y0, y1, fy) = axis_sample(pos.1, size.1, b-t);
        let row = |y: usize| &bytes.as_chunks().0[(t + y) * (stride / 4) + l..][..r - l];
        mixed((row(y0), row(y1), fy), axis_sample(pos.0, size.0, r-l), space)
    }

    /// Four pixels mixed, of two rows and two columns: each pair with how much of the second, in 65536ths.
    #[inline]
    fn mixed((above, below, fy): (&[[u8; 4]], &[[u8; 4]], u64), (x0, x1, fx): (usize, usize, u64), space: ColorSpace) -> [u8; 4] {
        let four = [above[x0], above[x1], below[x0], below[x1]];
        // Of one colour, as most of a window is: however they are mixed, that is what comes out.
        let [first, others @ ..] = four.map(u32::from_le_bytes);
        let differ = others.iter().fold(0, |d, p| d | (p ^ first));
        if differ == 0 { return if four[0][3] == 0 { [0; 4] } else { four[0] }; }
        // (Written out, for a build that makes a loop out of every loop. The weights are 1 << 32 together.)
        let (gx, gy) = (65536 - fx, 65536 - fy);
        let w = [gx * gy, fx * gy, gx * fy, fx * fy];
        let sum = |v: [u64; 4]| v[0] * w[0] + v[1] * w[1] + v[2] * w[2] + v[3] * w[3];
        let round = |sum: u64| (sum + (1 << 31)) >> 32;
        let plain = |c: usize| [u64::from(four[0][c]), u64::from(four[1][c]), u64::from(four[2][c]), u64::from(four[3][c])];
        // Of one colour that covers more here and less there, as a shadow is.
        if differ & 0x00FF_FFFF == 0 {
            let a = round(sum(plain(3))) as u8;
            return if a == 0 { [0; 4] } else { [four[0][0], four[0][1], four[0][2], a] };
        }
        let light = |c: usize| { let p = |i: usize| decode_channel(four[i][c], space); [p(0), p(1), p(2), p(3)] };
        if four[0][3] & four[1][3] & four[2][3] & four[3][3] == 255 {
            // Nothing to divide by.
            if space == ColorSpace::Encoded { return [round(sum(plain(0))) as u8, round(sum(plain(1))) as u8, round(sum(plain(2))) as u8, 255]; }
            let channel = |c: usize| encode_channel(round(sum(light(c))), space);
            return [channel(0), channel(1), channel(2), 255];
        }
        let covers = plain(3);
        let alpha = sum(covers);
        let a = round(alpha) as u8;
        if a == 0 { return [0; 4]; }
        let channel = |c: usize| { let l = light(c); encode_channel((sum([l[0] * covers[0], l[1] * covers[1], l[2] * covers[2], l[3] * covers[3]]) + alpha / 2) / alpha, space) };
        [channel(0), channel(1), channel(2), a]
    }

    /// A pixel to draw on: four bytes of an image, or one of a screen (0x00RRGGBB), which covers all.
    pub(super) trait Pixel: Sized {
        /// What an image of the format and colours that go with it has here.
        fn set(&mut self, pixel: [u8; 4]);
        fn over(&mut self, rgb: [u8; 3], alpha: u8, space: ColorSpace);
        fn copy(line: &mut [Self], from: &[[u8; 4]]) { for (to, p) in line.iter_mut().zip(from) { to.set(*p); } }
        /// `from` over the line, each as much as it and `opacity` cover.
        fn over_all(line: &mut [Self], from: &[[u8; 4]], opacity: u8, space: ColorSpace) {
            for (to, p) in line.iter_mut().zip(from) { to.over([p[0], p[1], p[2]], part(p[3], opacity), space); }
        }
    }
    /// `opacity` of what covers `alpha`.
    #[inline(always)]
    fn part(alpha: u8, opacity: u8) -> u8 { ((u32::from(alpha) * u32::from(opacity) + 127) / 255) as u8 }
    /// Pixels are drawn in runs of at most so many.
    const RUN: usize = 64;
    /// And so many at a time are looked at whether they need to be mixed.
    const PLAIN: usize = 16;
    impl Pixel for [u8; 4] {
        fn set(&mut self, pixel: [u8; 4]) { *self = pixel; }
        fn over(&mut self, rgb: [u8; 3], alpha: u8, space: ColorSpace) { blend_pixel_space(self, rgb, alpha, space) }
        fn copy(line: &mut [Self], from: &[[u8; 4]]) { line.copy_from_slice(from); }
    }
    impl Pixel for Color {
        fn set(&mut self, [r, g, b, _]: [u8; 4]) { *self = Self::from_be_bytes([0, r, g, b]); }
        fn over(&mut self, rgb: [u8; 3], alpha: u8, space: ColorSpace) {
            if alpha == 0 { return; }
            let [_, r, g, b] = self.to_be_bytes();
            let mut mixed = [r, g, b];
            if alpha == u8::MAX { mixed = rgb } else { blend_on_opaque(&mut mixed, rgb, alpha, space) }
            self.set([mixed[0], mixed[1], mixed[2], 255]);
        }
        fn over_all(line: &mut [Self], from: &[[u8; 4]], opacity: u8, space: ColorSpace) {
            if space != ColorSpace::Encoded { for (to, p) in line.iter_mut().zip(from) { to.over([p[0], p[1], p[2]], part(p[3], opacity), space); } return; }
            crate::rows::over(line, from, opacity);
        }
    }

    /// On what is opaque the weights are 255 together, and it stays opaque.
    #[inline]
    fn blend_on_opaque(pixel: &mut [u8], rgb: [u8; 3], alpha: u8, space: ColorSpace) {
        let (src, dst) = (u32::from(alpha), 255 - u32::from(alpha));
        let three = pixel.iter_mut().zip(rgb).take(3);
        match space {
            ColorSpace::Encoded => for (p, c) in three { *p = ((u32::from(c) * src + u32::from(*p) * dst + 127) / 255) as u8; },
            ColorSpace::Srgb => for (p, c) in three { *p = encode_channel((decode_channel(c, space) * u64::from(src) + decode_channel(*p, space) * u64::from(dst) + 127) / 255, space); },
        }
    }

    /// Straight-alpha source-over for both solid and sampled pixels.
    pub(super) fn blend_pixel_space(pixel: &mut [u8; 4], rgb: [u8; 3], alpha: u8, space: ColorSpace) {
        if alpha == 0 { return; }
        if alpha == u8::MAX {
            *pixel = [rgb[0], rgb[1], rgb[2], 255];
            return;
        }
        if pixel[3] == u8::MAX { return blend_on_opaque(pixel, rgb, alpha, space); }
        let src = u32::from(alpha) * 255;
        let dst = u32::from(pixel[3]) * (255 - u32::from(alpha));
        let weight = src + dst;
        for c in 0..3 {
            pixel[c] = encode_channel((decode_channel(rgb[c], space) * u64::from(src) + decode_channel(pixel[c], space) * u64::from(dst) + u64::from(weight / 2)) / u64::from(weight), space);
        }
        pixel[3] = ((weight + 127) / 255) as u8;
    }


    /// A colour over an opaque one, both 0xRRGGBB in sRGB, mixed in linear light.
    pub(super) fn over_in_light(under: Color, color: Color, alpha: u8) -> Color {
        let (mut p, [_, r, g, b]) = (under, color.to_be_bytes());
        p.over([r, g, b], alpha, ColorSpace::Srgb);
        p
    }

    /// Immutable blend state for a software solid fill. Its colours are given in sRGB, whatever the target's numbers mean.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SolidPipeline { opacity: u8, space: ColorSpace }

    impl SolidPipeline {
        pub const OPAQUE: Self = Self::source_over(u8::MAX);

        /// Alpha ranges from fully transparent (0) to opaque (255).
        pub const fn source_over(alpha: u8) -> Self { Self { opacity: alpha, space: ColorSpace::Encoded } }

        /// The same, mixed in linear light, as texture draws with `ColorSpace::Srgb` are.
        pub const fn in_light(self) -> Self { Self { space: ColorSpace::Srgb, ..self } }

        pub(super) const fn opacity(self) -> u8 { self.opacity }
        pub(super) const fn space(self) -> ColorSpace { self.space }
    }

    pub struct PassEncoder { area: Area, encoder: Encoder, scissor: Option<(i32, i32, i32, i32)> }
    pub struct Pass { area: Area, buffer: CommandBuffer }

    impl PassEncoder {
        pub fn begin(area: Area, load: Load) -> Result<Self, commands::Error> {
            let mut encoder = Encoder::new();
            if let Load::Clear(color) = load {
                encoder.record(Command::Clear(color))?;
            }
            Ok(Self { area, encoder, scissor: None })
        }

        /// Keeps what is drawn from here on inside `(x, y, width, height)` of the target, as well as inside the render area;
        /// None: the render area alone. It may be empty or outside: then nothing is drawn, which is no error. What the pass
        /// was cleared with at its start always covers the render area.
        pub fn set_scissor(&mut self, scissor: Option<(i32, i32, i32, i32)>) -> Result<(), commands::Error> {
            self.scissor = match scissor {
                None => None,
                Some((x, y, w, h)) if w >= 0 && h >= 0 => {
                    let (r, b) = (x.checked_add(w), y.checked_add(h));
                    Some((x, y, r.ok_or(commands::Error::InvalidRect)?, b.ok_or(commands::Error::InvalidRect)?))
                }
                _ => return Err(commands::Error::InvalidRect),
            };
            Ok(())
        }

        /// How many commands are recorded.
        pub(super) fn len(&self) -> usize { self.encoder.len() }
        pub(super) fn truncate(&mut self, len: usize) { self.encoder.truncate(len); }

        /// Record a solid rectangle in target coordinates.
        pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) -> Result<(), commands::Error> {
            self.draw_rect(SolidPipeline::OPAQUE, (x, y, w, h), color)
        }

        /// Draw with a snapshot of the pipeline's blend state. Rectangle coordinates
        /// are (x, y, width, height) in the target.
        pub fn draw_rect(&mut self, pipeline: SolidPipeline, rect: (i32, i32, i32, i32), color: Color) -> Result<(), commands::Error> {
            let (x, y, w, h) = rect;
            self.encoder.record_draw(Draw::Solid(Command::Rect { x, y, w, h, color }, pipeline), self.scissor)
        }

        /// Record a single flat triangle in target pixel coordinates with
        /// the same immutable solid pipeline as rectangle drawing. Both
        /// windings are accepted; degenerate triangles are successful no-ops.
        pub fn draw_triangle(&mut self, pipeline: SolidPipeline, vertices: [super::triangles::Point; 3], color: Color) -> Result<(), commands::Error> {
            let Some(geometry) = super::triangles::Triangle::new(vertices)? else { return Ok(()); };
            self.encoder.record_draw(Draw::Triangle(geometry, color, pipeline), self.scissor)
        }

        /// Draw `src` of an image over `dst` (x, y, width, height), which may reach out of the render area and the target:
        /// what is seen of it is the same pixels as if it did not. The image must be in the pool of the pass's target when the
        /// pass is submitted, in the state `ShaderRead`, and not be the target itself; else the whole pass is refused.
        pub fn draw_texture(&mut self, image: ImageHandle, src: Area, dst: (i32, i32, i32, i32), options: SamplingOptions) -> Result<(), commands::Error> {
            self.encoder.record_draw(Draw::Texture(Texture { image, src, dst, options }), self.scissor)
        }

        pub fn finish(self) -> Pass { Pass { area: self.area, buffer: self.encoder.finish() } }
    }

    impl Pass {
        pub(super) fn bounds(&self) -> (usize, usize, usize, usize) { self.area.bounds }
        pub(super) fn area(&self) -> Area { self.area }
        pub(super) fn commands(&self) -> &CommandBuffer { &self.buffer }

        /// Draws on an image of the pool, after `check_pass`.
        pub(super) fn draw_image(&self, pool: &mut ImagePool, target: ImageHandle) {
            for c in self.buffer.draws() {
                let Some((l, t, r, b)) = c.within(self.bounds()) else { continue };
                let (color, how, triangle) = match c.draw {
                    Draw::Solid(Command::Clear(color) | Command::Rect { color, .. }, how) => (color, how, None),
                    Draw::Triangle(geometry, color, how) => (color, how, Some(geometry)),
                    Draw::Texture(Texture { image, src, dst: (x, y, w, h), options }) => {
                        let Ok(views) = pool.blit_views(image, target) else { continue };
                        sample(views, src.bounds(), (x.into(), y.into(), w as u64, h as u64), (l, t, r, b), options);
                        continue;
                    }
                };
                let Ok((desc, bytes)) = pool.color_attachment_mut(target) else { return };
                let stride = desc.width as usize * 4;
                let mut rgb = [(color >> 16) as u8, (color >> 8) as u8, color as u8];
                if desc.format == Format::Bgra8 { rgb.swap(0, 2); }
                if let Some(turn) = ColorInfo::SRGB.turned(desc.color) { rgb = rgb.map(|c| turn[c as usize]); }
                let space = desc.color.mixing(how.space);
                for row in t..b {
                    let (l,r) = match triangle { None => (l,r), Some(g) => match g.span(row,l,r) { None => continue, Some(span) => span } };
                    let offset = row * stride;
                    for pixel in bytes[offset + l * 4..offset + r * 4].as_chunks_mut().0 {
                        blend_pixel_space(pixel, rgb, how.opacity, space);
                    }
                }
            }
        }
    }

    /// Draws `src` of one image over `dst` (x, y, width, height) of another, inside `clip`, which is inside `dst` and the
    /// target. The checks are made before: this one has no errors.
    pub(super) fn sample<P: Pixel>(views: BlitViews<P>, src: (usize, usize, usize, usize), dst: (i64, i64, u64, u64), clip: (usize, usize, usize, usize), options: SamplingOptions) {
        let SamplingOptions { blend, filter, color_space } = options;
        let ((sl, st, sr, sb), (dl, dt, dw, dh), (l, t, r, b)) = (src, dst, clip);
        let (sw, sh) = (sr - sl, sb - st);
        let (from, to) = (views.source_desc.width as usize * 4, views.target_desc.width as usize);
        let swizzle = views.source_desc.format != views.target_desc.format;
        let (source, target) = (views.source_desc.color, views.target_desc.color);
        let (turn, covers) = (source.turned(target), target.covers(source));
        let (mix_in, blend_in) = (source.mixing(color_space), target.mixing(color_space));
        // In the middle of a pixel of the target, in u128 for all sizes there are.
        let near = |i: u64, size: usize, of: u64| (((2 * u128::from(i) + 1) * size as u128) / (2 * u128::from(of))) as usize;
        let put = |out: &mut [P], run: &mut [[u8; 4]]| {
            if swizzle { for p in &mut *run { p.swap(0, 2); } }
            if let Some(turn) = turn { for p in &mut *run { for c in &mut p[..3] { *c = turn[*c as usize]; } } }
            match blend {
                TextureBlend::Replace => { if covers { for p in &mut *run { p[3] = 255; } } P::copy(out, run) }
                TextureBlend::SourceOver(opacity) => P::over_all(out, run, opacity, blend_in),
            }
        };
        let mut run = [[0u8; 4]; RUN];
        // Of the same size each pixel is one of the image, with either filter; but for the colours a wholly clear one hides,
        // which `Linear` leaves out.
        let same = sw as u64 == dw && sh as u64 == dh && (filter == Filter::Nearest || blend != TextureBlend::Replace);
        if same {
            for y in t..b {
                let out = &mut views.target[y * to + l..y * to + r];
                let at = (st + (y as i64 - dt) as usize) * from + (sl + (l as i64 - dl) as usize) * 4;
                let line = views.source[at..at + out.len() * 4].as_chunks().0;
                if blend == TextureBlend::Replace && !swizzle && !covers && turn.is_none() { P::copy(out, line); continue; }
                for (out, line) in out.chunks_mut(RUN).zip(line.chunks(RUN)) {
                    let run = &mut run[..line.len()];
                    run.copy_from_slice(line);
                    put(out, run);
                }
            }
            return;
        }
        // Which pixels a column mixes is found once for all rows, for as many columns at a time as there is room.
        let mut columns = [(0, 0, 0); RUN];
        for l in (l..r).step_by(columns.len()) {
            let n = columns.len().min(r - l);
            for (i, c) in columns[..n].iter_mut().enumerate() {
                let col = (l as i64 - dl) as u64 + i as u64;
                *c = match filter { Filter::Nearest => (near(col, sw, dw), 0, 0), Filter::Linear => axis_sample(col, dw, sw) };
            }
            for y in t..b {
                let row = (y as i64 - dt) as u64;
                match filter {
                    Filter::Nearest => {
                        let line = &views.source[(st + near(row, sh, dh)) * from + sl * 4..];
                        for (p, c) in run[..n].iter_mut().zip(&columns) { let at = c.0 * 4; *p = [line[at], line[at + 1], line[at + 2], line[at + 3]]; }
                    }
                    Filter::Linear => {
                        let (y0, y1, fy) = axis_sample(row, dh, sh);
                        let line = |y: usize| &views.source[(st + y) * from + sl * 4..][..sw * 4].as_chunks().0[..];
                        let rows = (line(y0), line(y1), fy);
                        for (run, columns) in run[..n].chunks_mut(PLAIN).zip(columns[..n].chunks(PLAIN)) {
                            // Where both rows have one colour (most of a window, and above and below it its shadow) all of these are alike.
                            let (from, to) = (columns[0].0, columns[columns.len() - 1].1 + 1);
                            if to - from <= 4 * PLAIN && is_plain(&rows.0[from..to]) && is_plain(&rows.1[from..to]) { run.fill(mixed(rows, columns[0], mix_in)); continue; }
                            for (p, c) in run.iter_mut().zip(columns) { *p = mixed(rows, *c, mix_in); }
                        }
                    }
                }
                put(&mut views.target[y * to + l..][..n], &mut run[..n]);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::{agx::{resources, state::{self, ImageBarrier, ImageState}, Capabilities, Format, ImageDesc, SoftwareQueue, SubmitError}, Canvas};

        #[test]
        fn a_scissor_keeps_draws_inside_it() {
            // Each draw's pixels are those of the same draw on the area both rectangles share, on a screen and an image alike.
            let (w, h) = (8usize, 6usize);
            for scissor in [Some((2, 1, 3, 4)), Some((-5, -5, 8, 7)), Some((6, 4, 100, 100)), Some((3, 3, 0, 5)), Some((20, 0, 4, 4)), Some((-9, 0, 4, 4)), None] {
                let mut p = PassEncoder::begin(Area::new(1, 1, 6, 5).unwrap(), Load::Clear(0x010203)).unwrap();
                p.set_scissor(scissor).unwrap();
                p.rect(0, 0, 5, 4, 0xAA0000).unwrap();
                p.draw_rect(SolidPipeline::source_over(128), (3, 2, 9, 9), 0x00BB00).unwrap();
                p.set_scissor(None).unwrap();
                p.rect(6, 5, 1, 1, 0xCC).unwrap();
                let pass = p.finish();
                let (l, t, sw, sh) = scissor.unwrap_or((0, 0, 100, 100));
                let mut want = Canvas::new(w, h, 0x777777);
                want.set_clip(Some((1, 1, 7, 6)));
                want.fill_rect(0, 0, 8, 6, 0x010203, 1.0);
                let cut = |v: i32, most: usize| v.clamp(0, most as i32) as usize;
                let (r, b) = (cut(l + sw, 7).max(1), cut(t + sh, 6).max(1));
                want.set_clip(Some((cut(l, 7).max(1).min(r), cut(t, 6).max(1).min(b), r, b)));
                if sw > 0 && sh > 0 { want.fill_rect(0, 0, 5, 4, 0xAA0000, 1.0); want.fill_rect(3, 2, 9, 9, 0x00BB00, 128.0 / 255.0); }
                want.set_clip(None);
                want.fill_rect(6, 5, 1, 1, 0xCC, 1.0);

                let mut screen = Canvas::new(w, h, 0x777777);
                SoftwareQueue::default().submit_pass(&pass, &mut screen).unwrap();
                assert_eq!(screen.px, want.px, "{scissor:?}");
                let mut pool = resources::ImagePool::new(Capabilities::software(1024), 1024);
                let i = pool.create(ImageDesc::new(w as u32, h as u32, Format::Bgra8)).unwrap();
                pool.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
                SoftwareQueue::default().submit_image_pass(&pass, &mut pool, i).unwrap();
                pool.barrier(i, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
                for (n, (px, want)) in pool.bytes(i).unwrap().chunks_exact(4).zip(&want.px).enumerate() {
                    let inside = (1..7).contains(&(n % w)) && (1..6).contains(&(n / w));
                    let near = (0..3).all(|c| px[c].abs_diff((want >> (8 * c)) as u8) <= 1);
                    assert!(if inside { px[3] == 255 && near } else { px == [0; 4] }, "{scissor:?} at {n}: {px:?} {want:x}");
                }
            }
            let mut p = PassEncoder::begin(Area::new(0, 0, 1, 1).unwrap(), Load::Preserve).unwrap();
            for bad in [(0, 0, -1, 1), (0, 0, 1, -1), (i32::MAX, 0, 1, 1), (0, i32::MAX, 1, 1)] {
                assert_eq!(p.set_scissor(Some(bad)), Err(commands::Error::InvalidRect));
            }
        }

        #[test]
        fn triangles_share_edges_and_respect_damage_scissors_and_image_color() {
            let mut pass = PassEncoder::begin(Area::new(0,0,8,8).unwrap(), Load::Clear(0)).unwrap();
            pass.set_scissor(Some((1,2,6,4))).unwrap();
            let pipeline = SolidPipeline::source_over(128).in_light();
            pass.draw_triangle(pipeline, [(0,0),(8,0),(8,8)], 0xff6633).unwrap();
            pass.draw_triangle(pipeline, [(0,0),(8,8),(0,8)], 0xff6633).unwrap();
            let old = pass.len();
            assert_eq!(pass.draw_triangle(pipeline, [(i32::MIN,0),(0,0),(0,1)], 0), Err(commands::Error::InvalidRect));
            pass.draw_triangle(pipeline, [(0,0),(1,1),(2,2)], 0).unwrap();
            assert_eq!(pass.len(), old);
            let pass = pass.finish();
            let mut screen = Canvas::new(8,8,0x111111);
            let mut queue = SoftwareQueue::default();
            screen.set_pixel_clip((0,0,8,8));
            let once = over_in_light(0,0xff6633,128);
            assert_eq!(queue.submit_pass(&pass,&mut screen),Ok(1));
            for y in 0..8 { for x in 0..8 {
                assert_eq!(screen.px[y*8+x], if (1..7).contains(&x) && (2..6).contains(&y) { once } else { 0 });
            }}
            for format in [Format::Rgba8,Format::Bgra8] {
                let mut pool=resources::ImagePool::new(Capabilities::software(256),256);
                let image=pool.create(ImageDesc::new(8,8,format)).unwrap();
                pool.barrier(image, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
                queue.submit_image_pass(&pass,&mut pool,image).unwrap();
                pool.barrier(image, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
                for (px, &color) in pool.bytes(image).unwrap().chunks_exact(4).zip(&screen.px) {
                    let [_,r,g,b]=color.to_be_bytes();
                    let want=if format==Format::Bgra8 { [b,g,r,255] } else { [r,g,b,255] };
                    assert_eq!(px,want);
                }
            }
            screen.set_pixel_clip((2,3,5,5));
            screen.px.fill(0x112233);
            queue.submit_pass(&pass,&mut screen).unwrap();
            assert_eq!(screen.pixel_clip(),(2,3,5,5));
            for y in 0..8 { for x in 0..8 {
                assert_eq!(screen.px[y*8+x], if (2..5).contains(&x) && (3..5).contains(&y) { once } else { 0x112233 });
            }}
            let completed=queue.completed();
            screen.turn(8);
            assert_eq!(queue.submit_pass(&pass,&mut screen), Err(SubmitError::InvalidTarget));
            assert_eq!(queue.completed(), completed);
        }

        #[test]
        fn image_pass_writes_straight_alpha_in_declared_byte_order() {
            for (format, expected) in [
                (Format::Rgba8, [0, 0, 0, 0, 6, 11, 187, 192, 0x11, 0x22, 0x33, 255]),
                (Format::Bgra8, [0, 0, 0, 0, 187, 11, 6, 192, 0x33, 0x22, 0x11, 255]),
            ] {
                let mut pool = resources::ImagePool::new(Capabilities::software(12), 12);
                let image = pool.create(ImageDesc::new(3, 1, format)).unwrap();
                pool.barrier(image, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
                let area = Area::new(1, 0, 2, 1).unwrap();
                let mut p = PassEncoder::begin(area, Load::Preserve).unwrap();
                let half = SolidPipeline::source_over(128);
                p.draw_rect(half, (-2, 0, 5, 1), 0x112233).unwrap();
                p.draw_rect(half, (1, 0, 1, 1), 0x0000ff).unwrap();
                p.rect(2, 0, 1, 1, 0x112233).unwrap();
                let mut queue = SoftwareQueue::default();
                assert_eq!(queue.submit_image_pass(&p.finish(), &mut pool, image), Ok(1));
                assert_eq!(queue.completed(), 1);
                assert_eq!(pool.state(image), Ok(ImageState::ColorAttachment));
                assert!(pool.bytes(image).is_err());
                pool.barrier(image, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
                assert_eq!(pool.bytes(image).unwrap(), expected);
            }
        }

        #[test]
        fn rejected_image_pass_does_not_draw_or_reserve_a_serial() {
            let mut pool = resources::ImagePool::new(Capabilities::software(16), 16);
            let mut foreign = resources::ImagePool::new(Capabilities::software(16), 16);
            let desc = ImageDesc::new(2, 2, Format::Rgba8);
            let image = pool.create(desc).unwrap();
            let other = foreign.create(desc).unwrap();
            let full = PassEncoder::begin(Area::new(0, 0, 2, 2).unwrap(), Load::Clear(0x112233)).unwrap().finish();
            let too_large = PassEncoder::begin(Area::new(1, 1, 2, 2).unwrap(), Load::Clear(0xffffff)).unwrap().finish();
            let mut queue = SoftwareQueue::default();
            assert_eq!(queue.submit_image_pass(&full, &mut pool, other), Err(SubmitError::ImageTarget(resources::Error::InvalidHandle)));
            assert_eq!(queue.submit_image_pass(&full, &mut pool, image), Err(SubmitError::ImageTarget(resources::Error::State(state::Error::StateMismatch))));
            pool.barrier(image, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
            assert_eq!(queue.submit_image_pass(&too_large, &mut pool, image), Err(SubmitError::InvalidRenderArea));
            assert_eq!((queue.submitted(), queue.completed()), (0, 0));
            pool.barrier(image, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(pool.bytes(image).unwrap(), [0; 16]);
            pool.barrier(image, ImageBarrier { before: ImageState::TransferSrc, after: ImageState::ColorAttachment }).unwrap();
            assert_eq!(queue.submit_image_pass(&full, &mut pool, image), Ok(1));
            pool.barrier(image, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(pool.bytes(image).unwrap(), [0x11, 0x22, 0x33, 255].repeat(4));
        }

        #[test]
        fn blit_copies_rows_and_swizzles_without_touching_other_pixels() {
            for reverse_slots in [false, true] {
                let mut pool = resources::ImagePool::new(Capabilities::software(96), 96);
                let source_desc = ImageDesc::new(3, 2, Format::Rgba8);
                let target_desc = ImageDesc::new(4, 2, Format::Bgra8);
                let (source, target) = if reverse_slots {
                    let target = pool.create(target_desc).unwrap();
                    (pool.create(source_desc).unwrap(), target)
                } else {
                    (pool.create(source_desc).unwrap(), pool.create(target_desc).unwrap())
                };
                pool.barrier(source, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
                let input = [1, 2, 3, 0, 11, 12, 13, 14, 21, 22, 23, 24, 31, 32, 33, 34, 41, 42, 43, 44, 51, 52, 53, 54];
                pool.upload(source, 0, &input).unwrap();
                pool.barrier(source, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead }).unwrap();
                pool.barrier(target, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
                let mut q = SoftwareQueue::default();
                assert_eq!(q.blit_image(&mut pool, source, target, Area::new(1, 0, 2, 2).unwrap(), (1, 0)), Ok(1));
                assert_eq!(q.completed(), 1);
                assert_eq!(pool.state(target), Ok(ImageState::ColorAttachment));
                pool.barrier(target, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
                assert_eq!(pool.bytes(target).unwrap(), [
                    0,0,0,0, 13,12,11,14, 23,22,21,24, 0,0,0,0,
                    0,0,0,0, 43,42,41,44, 53,52,51,54, 0,0,0,0
                ]);
                pool.barrier(source, ImageBarrier { before: ImageState::ShaderRead, after: ImageState::TransferSrc }).unwrap();
                assert_eq!(pool.bytes(source).unwrap(), input);
            }
        }

        /// The formulas as they are written down, for all cases: the shorter ways in the code must give the same.
        mod plain {
            use super::*;
            pub fn encode(value: u64) -> u8 {
                let value = value.min(65535) as u16;
                match SRGB_TO_LINEAR.binary_search(&value) {
                    Ok(i) => i as u8,
                    Err(i) => if value - SRGB_TO_LINEAR[i - 1] <= SRGB_TO_LINEAR[i] - value { (i - 1) as u8 } else { i as u8 },
                }
            }
            pub fn blend(pixel: [u8; 4], rgb: [u8; 3], alpha: u8, space: ColorSpace) -> [u8; 4] {
                let (src, dst) = (u64::from(alpha) * 255, u64::from(pixel[3]) * (255 - u64::from(alpha)));
                let weight = src + dst;
                if alpha == 0 { return pixel; }
                let c = |c: usize| encode_channel((decode_channel(rgb[c], space) * src + decode_channel(pixel[c], space) * dst + weight / 2) / weight, space);
                [c(0), c(1), c(2), ((weight + 127) / 255) as u8]
            }
            pub fn mix(four: [[u8; 4]; 4], fx: u64, fy: u64, space: ColorSpace) -> [u8; 4] {
                let one = 65536;
                let part = [(one - fx) * (one - fy), fx * (one - fy), (one - fx) * fy, fx * fy];
                let alpha: u64 = (0..4).map(|i| u64::from(four[i][3]) * part[i]).sum();
                let a = ((alpha + (1 << 31)) >> 32) as u8;
                if a == 0 { return [0; 4]; }
                let c = |c: usize| encode_channel(((0..4).map(|i| decode_channel(four[i][c], space) * u64::from(four[i][3]) * part[i]).sum::<u64>() + alpha / 2) / alpha, space);
                [c(0), c(1), c(2), a]
            }
        }

        #[test]
        fn the_shorter_formulas_give_the_same() {
            for v in 0..=70_000 { assert_eq!(encode_channel(v, ColorSpace::Srgb), plain::encode(v), "{v}"); }
            for space in [ColorSpace::Encoded, ColorSpace::Srgb] {
                for alpha in 0..=255u8 { for s in 0..=255u8 { for d in (0..=255u8).step_by(3) {
                    for a in [255, 254, 1, 0] {
                        let mut p = [d, d.wrapping_mul(7), 255 - d, a];
                        let (was, rgb) = (p, [s, 255 - s, s.wrapping_mul(5)]);
                        blend_pixel_space(&mut p, rgb, alpha, space);
                        if a != 0 || alpha != 0 { assert_eq!(p, plain::blend(was, rgb, alpha, space), "{was:?} {rgb:?} {alpha} {space:?}"); }
                    }
                } } }
                let mut n = 0x2545_F491u32;
                let mut next = || { n ^= n << 13; n ^= n >> 17; n ^= n << 5; n };
                for k in 0..200_000 {
                    let mut four = [[0; 4]; 4];
                    for p in &mut four {
                        *p = next().to_le_bytes();
                        if k % 2 == 0 || next() % 4 == 0 { p[3] = 255; }
                        if next() % 9 == 0 { p[3] = 0; }
                    }
                    let at = |v: u32| match v % 5 { 0 => 0, 1 => 65535, _ => u64::from(v >> 16) };
                    let (fx, fy) = (at(next()), at(next()));
                    assert_eq!(mixed((&four[..2], &four[2..], fy), (0, 1, fx), space), plain::mix(four, fx, fy, space), "{four:?} {fx} {fy} {space:?}");
                }
            }
        }

        #[test]
        fn srgb_linear_light_roundtrip_and_midpoint() {
            for value in 0..=255u8 {
                assert_eq!(encode_channel(decode_channel(value, ColorSpace::Srgb), ColorSpace::Srgb), value);
            }
            let pixels = [0,0,0,255,255,255,255,255];
            assert_eq!(filtered_sample(&pixels,8,(0,0,2,1),(0,0),(1,1),ColorSpace::Srgb), [188,188,188,255]);
            let mut black = [0,0,0,255];
            blend_pixel_space(&mut black, [255;3], 128, ColorSpace::Srgb);
            assert_eq!(black, [188,188,188,255]);
            let mut transparent = [0,0,255,0];
            blend_pixel_space(&mut transparent,[255,0,0],128,ColorSpace::Srgb);
            assert_eq!(transparent,[255,0,0,128]);
        }

        #[test]
        fn linear_filter_clamps_edges_and_ignores_hidden_transparent_rgb() {
            let pixels = [255,0,0,255, 0,0,255,0];
            assert_eq!(linear_sample(&pixels,8,(0,0,2,1),(0,0),(3,1)), [255,0,0,255]);
            assert_eq!(linear_sample(&pixels,8,(0,0,2,1),(1,0),(3,1)), [255,0,0,128]);
            assert_eq!(linear_sample(&pixels,8,(0,0,2,1),(2,0),(3,1)), [0,0,0,0]);
            assert_eq!(linear_sample(&pixels,8,(1,0,2,1),(0,0),(1,1)), [0,0,0,0]);
            assert_eq!(linear_sample(&[0,0,0,255,255,255,255,255],8,(0,0,2,1),(0,0),(1,1)), [128,128,128,255]);
        }

        #[test]
        fn sampled_images_scale_blend_and_preserve_outside_pixels() {
            let mut pool = resources::ImagePool::new(Capabilities::software(16), 24);
            let src = pool.create(ImageDesc::new(2, 1, Format::Rgba8)).unwrap();
            let dst = pool.create(ImageDesc::new(4, 1, Format::Bgra8)).unwrap();
            pool.barrier(src, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
            pool.upload(src, 0, &[255,0,0,128, 0,255,0,255]).unwrap();
            pool.barrier(src, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead }).unwrap();
            pool.barrier(dst, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
            let mut q = SoftwareQueue::default();
            let source = Area::new(0,0,2,1).unwrap();
            let target = Area::new(0,0,4,1).unwrap();
            assert_eq!(q.sample_image(&mut pool, src, dst, source, target, TextureBlend::Replace), Ok(1));
            let middle = Area::new(1,0,1,1).unwrap();
            let red = Area::new(0,0,1,1).unwrap();
            assert_eq!(q.sample_image(&mut pool, src, dst, red, middle, TextureBlend::SourceOver(255)), Ok(2));
            assert_eq!(q.sample_image(&mut pool, src, dst, source, Area::new(3,0,2,1).unwrap(), TextureBlend::Replace), Err(SubmitError::InvalidRenderArea));
            assert_eq!(q.completed(), 2);
            pool.barrier(dst, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(pool.bytes(dst).unwrap(), &[0,0,255,128, 0,0,255,192, 0,255,0,255, 0,255,0,255]);
        }

        #[test]
        fn invalid_blits_are_atomic_and_leave_the_timeline_untouched() {
            let mut pool = resources::ImagePool::new(Capabilities::software(32), 32);
            let desc = ImageDesc::new(2, 2, Format::Rgba8);
            let src = pool.create(desc).unwrap();
            let dst = pool.create(desc).unwrap();
            let area = Area::new(0, 0, 2, 2).unwrap();
            let mut q = SoftwareQueue::default();
            assert_eq!(q.blit_image(&mut pool, src, src, area, (0, 0)), Err(SubmitError::ImageTarget(resources::Error::AliasedImages)));
            assert_eq!(q.blit_image(&mut pool, src, dst, area, (0, 0)), Err(SubmitError::ImageTarget(resources::Error::State(state::Error::StateMismatch))));
            pool.barrier(src, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
            pool.upload(src, 0, &[123; 16]).unwrap();
            pool.barrier(src, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead }).unwrap();
            pool.barrier(dst, ImageBarrier { before: ImageState::Undefined, after: ImageState::ColorAttachment }).unwrap();
            assert_eq!(q.blit_image(&mut pool, src, dst, area, (usize::MAX, 0)), Err(SubmitError::InvalidRenderArea));
            assert_eq!(q.blit_image(&mut pool, src, dst, Area::new(1, 0, 2, 1).unwrap(), (0, 0)), Err(SubmitError::InvalidRenderArea));
            assert_eq!((q.submitted(), q.completed()), (0, 0));
            pool.barrier(dst, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(pool.bytes(dst).unwrap(), [0; 16]);
            pool.barrier(dst, ImageBarrier { before: ImageState::TransferSrc, after: ImageState::ColorAttachment }).unwrap();
            assert_eq!(q.blit_image(&mut pool, src, dst, area, (0, 0)), Ok(1));
            pool.barrier(dst, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(pool.bytes(dst).unwrap(), [123; 16]);
        }

        #[test]
        fn clear_then_draw_is_limited_to_pass_and_damage() {
            let mut canvas = Canvas::new(5, 5, 7);
            let original_clip = (0, 2, 3, 5);
            canvas.set_clip(Some(original_clip));
            let mut p = PassEncoder::begin(Area::new(1, 1, 3, 3).unwrap(), Load::Clear(9)).unwrap();
            p.rect(2, 3, 8, 8, 11).unwrap();
            let mut queue = SoftwareQueue::default();
            assert_eq!(queue.submit_pass(&p.finish(), &mut canvas), Ok(1));
            for y in 0..5 {
                for x in 0..5 {
                    let expected = match (x, y) {
                        (2, 3) => 11,
                        (1 | 2, 2 | 3) => 9,
                        _ => 7,
                    };
                    assert_eq!(canvas.px[y * 5 + x], expected);
                }
            }
            assert_eq!(canvas.clip(), original_clip);
            assert_eq!(queue.completed(), 1);
        }

        #[test]
        fn solid_pipelines_blend_in_order_and_keep_legacy_fills_opaque() {
            let mut canvas = Canvas::new(4, 1, 0x143250);
            let mut queue = SoftwareQueue::default();
            let mut pass = PassEncoder::begin(Area::new(0, 0, 3, 1).unwrap(), Load::Preserve).unwrap();
            // Same pass with opaque, translucent and zero-opacity state.
            pass.rect(0, 0, 1, 1, 0x001400).unwrap();
            pass.draw_rect(SolidPipeline::source_over(128), (0, 0, 4, 1), 0x641400).unwrap();
            pass.draw_rect(SolidPipeline::source_over(0), (0, 0, 2, 1), 0xffffff).unwrap();
            pass.rect(2, 0, 2, 1, 0x112233).unwrap();
            assert_eq!(queue.submit_pass(&pass.finish(), &mut canvas), Ok(1));
            assert_eq!(canvas.px, [0x321400, 0x3c2328, 0x112233, 0x143250]);
        }

        #[test]
        fn invalid_pass_does_not_touch_pixels_clip_or_timeline() {
            assert_eq!(Area::new(0, 0, 0, 1), Err(InvalidArea));
            assert_eq!(Area::new(usize::MAX, 0, 1, 1), Err(InvalidArea));
            let mut canvas = Canvas::new(4, 4, 7);
            let mut queue = SoftwareQueue::default();
            let p = PassEncoder::begin(Area::new(2, 2, 3, 2).unwrap(), Load::Clear(9)).unwrap().finish();
            assert_eq!(queue.submit_pass(&p, &mut canvas), Err(SubmitError::InvalidRenderArea));
            assert_eq!((queue.submitted(), queue.completed()), (0, 0));
            assert_eq!(canvas.clip(), (0, 0, 4, 4));
            assert!(canvas.px.iter().all(|&pixel| pixel == 7));
        }

        #[test]
        fn preserve_load_and_disjoint_damage_do_not_clear() {
            let mut canvas = Canvas::new(4, 4, 7);
            let mut queue = SoftwareQueue::default();
            let area = Area::new(2, 2, 2, 2).unwrap();
            let mut preserve = PassEncoder::begin(area, Load::Preserve).unwrap();
            assert_eq!(preserve.rect(i32::MAX, 0, 1, 1, 11), Err(commands::Error::InvalidRect));
            preserve.rect(2, 2, 1, 1, 11).unwrap();
            assert_eq!(queue.submit_pass(&preserve.finish(), &mut canvas), Ok(1));
            assert_eq!(canvas.px[10], 11);
            assert!(canvas.px.iter().enumerate().all(|(i, &pixel)| i == 10 || pixel == 7));
            canvas.set_clip(Some((0, 0, 2, 2)));
            let clear = PassEncoder::begin(area, Load::Clear(9)).unwrap().finish();
            assert_eq!(queue.submit_pass(&clear, &mut canvas), Ok(2));
            assert!(canvas.px.iter().enumerate().all(|(i, &pixel)| pixel == if i == 10 { 11 } else { 7 }));
            assert_eq!(canvas.clip(), (0, 0, 2, 2));
        }
    }
}

/// Backend-independent submission completion accounting. A driver may only
/// advance completion after all earlier submissions have finished.
pub mod sync {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Exhausted, FutureCompletion, Regression }
    #[derive(Debug, Default)]
    pub struct Timeline { submitted: u64, completed: u64 }
    impl Timeline {
        pub const fn new() -> Self { Self { submitted: 0, completed: 0 } }
        pub fn submitted(&self) -> u64 { self.submitted }
        pub fn completed(&self) -> u64 { self.completed }
        pub fn reserve(&mut self) -> Result<u64, Error> {
            let next = self.submitted.checked_add(1).ok_or(Error::Exhausted)?;
            self.submitted = next;
            Ok(next)
        }
        pub fn complete_through(&mut self, serial: u64) -> Result<(), Error> {
            if serial > self.submitted { return Err(Error::FutureCompletion); }
            if serial < self.completed { return Err(Error::Regression); }
            self.completed = serial;
            Ok(())
        }
        pub fn is_complete(&self, serial: u64) -> bool { serial <= self.completed }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn timeline_is_monotonic_and_bounded() {
            let mut t = Timeline::new();
            assert_eq!(t.reserve(), Ok(1));
            assert_eq!(t.reserve(), Ok(2));
            assert!(!t.is_complete(1));
            assert_eq!(t.complete_through(3), Err(Error::FutureCompletion));
            assert_eq!(t.complete_through(1), Ok(()));
            assert!(t.is_complete(1));
            assert!(!t.is_complete(2));
            assert_eq!(t.complete_through(0), Err(Error::Regression));
            assert_eq!(t.complete_through(2), Ok(()));
            assert_eq!(t.completed(), t.submitted());
            let mut exhausted = Timeline { submitted: u64::MAX, completed: 0 };
            assert_eq!(exhausted.reserve(), Err(Error::Exhausted));
        }
    }
}

/// Minimal backend contract for existing Canvas targets. Hardware-specific
/// resources and asynchronous submission will require a separate target API.
pub mod hal {
    use super::{Backend, Capabilities, SoftwareQueue, SubmitError, commands::CommandBuffer};
    use crate::Canvas;

    pub trait CanvasBackend {
        fn capabilities(&self) -> Capabilities;
        fn submit(&mut self, commands: &CommandBuffer, target: &mut Canvas) -> Result<u64, SubmitError>;
        fn completed(&self) -> u64;
    }
    pub struct SoftwareDevice {
        caps: Capabilities,
        queue: SoftwareQueue,
    }
    impl SoftwareDevice {
        pub fn new(image_budget: usize) -> Self {
            Self { caps: Capabilities::software(image_budget), queue: SoftwareQueue::default() }
        }
        pub fn backend(&self) -> Backend { Backend::Software }
    }
    impl CanvasBackend for SoftwareDevice {
        fn capabilities(&self) -> Capabilities { self.caps }
        fn submit(&mut self, commands: &CommandBuffer, target: &mut Canvas) -> Result<u64, SubmitError> {
            self.queue.submit(commands, target)
        }
        fn completed(&self) -> u64 { self.queue.completed() }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::agx::commands::{Encoder, Command};
        #[test]
        fn software_device_uses_existing_canvas() {
            let mut d = SoftwareDevice::new(64);
            assert_eq!(d.capabilities().backend, Backend::Software);
            let mut e = Encoder::new();
            e.record(Command::Clear(0x123456)).unwrap();
            let mut target = Canvas::new(2, 2, 0);
            assert_eq!(d.submit(&e.finish(), &mut target), Ok(1));
            assert_eq!(d.completed(), 1);
            assert_eq!(target.px, alloc::vec![0x123456; 4]);
        }
    }
}

/// Fixed-width C-compatible descriptors. No Rust enum discriminants or pointers
/// cross this boundary; the caller must validate all numeric values.
/// These are layout contracts, not exported dynamic-library entry points.
pub mod abi {
    use super::{colors::{Alpha, ColorInfo, Encoding}, Format, ImageDesc, API_VERSION};
    pub const FORMAT_RGBA8: u32 = 1;
    pub const FORMAT_BGRA8: u32 = 2;
    /// Bits of `color`; without any an image is in sRGB with straight alpha.
    pub const COLOR_LINEAR: u32 = 1;
    pub const COLOR_OPAQUE: u32 = 2;
    pub const VERSION: u32 = API_VERSION.raw();

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ImageDescV1 {
        pub struct_size: u32,
        pub width: u32,
        pub height: u32,
        pub format: u32,
        pub color: u32,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Size, Color, Format }
    impl TryFrom<ImageDescV1> for ImageDesc {
        type Error = Error;
        fn try_from(d: ImageDescV1) -> Result<Self, Error> {
            if d.struct_size != core::mem::size_of::<ImageDescV1>() as u32 { return Err(Error::Size); }
            if d.color & !(COLOR_LINEAR | COLOR_OPAQUE) != 0 { return Err(Error::Color); }
            let format = match d.format {
                FORMAT_RGBA8 => Format::Rgba8,
                FORMAT_BGRA8 => Format::Bgra8,
                _ => return Err(Error::Format),
            };
            let encoding = if d.color & COLOR_LINEAR != 0 { Encoding::Linear } else { Encoding::Srgb };
            let alpha = if d.color & COLOR_OPAQUE != 0 { Alpha::Opaque } else { Alpha::Straight };
            Ok(Self::new(d.width, d.height, format).with(ColorInfo { encoding, alpha }))
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn fixed_layout_and_validation() {
            assert_eq!(core::mem::size_of::<ImageDescV1>(), 20);
            assert_eq!(core::mem::align_of::<ImageDescV1>(), 4);
            let d = ImageDescV1 { struct_size: 20, width: 8, height: 8, format: FORMAT_RGBA8, color: 0 };
            assert_eq!(ImageDesc::try_from(d).unwrap().width, 8);
            assert_eq!(ImageDesc::try_from(ImageDescV1 { format: 99, ..d }), Err(Error::Format));
            assert_eq!(ImageDesc::try_from(ImageDescV1 { color: 4, ..d }), Err(Error::Color));
            assert_eq!(ImageDesc::try_from(ImageDescV1 { struct_size: 0, ..d }), Err(Error::Size));
        }
    }
}

/// Explicit image states for future GPU command validation. This is a logical
/// state machine, not a hardware cache flush or synchronization primitive.
pub mod state {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ImageState { Undefined, TransferDst, TransferSrc, ShaderRead, ColorAttachment, Storage, Present }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { StateMismatch, InvalidTransition, Unsupported }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ImageBarrier { pub before: ImageState, pub after: ImageState }
    impl ImageBarrier {
        pub fn validate(self, current: ImageState, compute: bool, presentable: bool) -> Result<ImageState, Error> {
            if current != self.before { return Err(Error::StateMismatch); }
            if self.after == ImageState::Undefined { return Err(Error::InvalidTransition); }
            if self.after == ImageState::Storage && !compute { return Err(Error::Unsupported); }
            if self.after == ImageState::Present && !presentable { return Err(Error::Unsupported); }
            // Newly allocated resources may be initialized, but not read before
            // initialization. This deliberately conservative contract must be
            // supplemented by content-validity tracking in render passes.
            if current == ImageState::Undefined && !matches!(self.after, ImageState::TransferDst | ImageState::ColorAttachment | ImageState::Storage) {
                return Err(Error::InvalidTransition);
            }
            Ok(self.after)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn rejects_mismatched_and_unsupported_transitions() {
            let b = ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst };
            assert_eq!(b.validate(ImageState::Undefined, false, false), Ok(ImageState::TransferDst));
            assert_eq!(b.validate(ImageState::TransferSrc, false, false), Err(Error::StateMismatch));
            let b = ImageBarrier { before: ImageState::TransferDst, after: ImageState::Present };
            assert_eq!(b.validate(ImageState::TransferDst, false, false), Err(Error::Unsupported));
            let b = ImageBarrier { before: ImageState::Undefined, after: ImageState::ShaderRead };
            assert_eq!(b.validate(ImageState::Undefined, false, false), Err(Error::InvalidTransition));
            let b = ImageBarrier { before: ImageState::TransferDst, after: ImageState::Storage };
            assert_eq!(b.validate(ImageState::TransferDst, false, false), Err(Error::Unsupported));
        }
    }
}

/// Per-device image ownership and aggregate memory accounting. Handles are
/// opaque, scoped to this pool, and invalidated before a slot is reused.
pub mod resources {
    use super::{Capabilities, ImageDesc, Error as DescriptorError, state::{self, ImageState, ImageBarrier}};
    use alloc::vec::Vec;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ImageHandle { pool: u64, slot: usize, generation: u64 }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Descriptor(DescriptorError), Budget, Limit, Allocation, InvalidHandle, AliasedImages, Range, State(state::Error),
        /// An image of floats where only shaders can use one, or of another format than a shader says.
        Format }
    struct Image { desc: ImageDesc, bytes: Vec<u8>, state: ImageState,
        /// The smaller ones that go with it, each half as large as the one before.
        smaller: Vec<Vec<u8>> }
    struct Slot { generation: u64, image: Option<Image> }
    /// An image to read, and the pixels of what is drawn on: another image's, or a screen's.
    pub(super) struct BlitViews<'a, P = [u8; 4]> {
        pub(super) source_desc: ImageDesc,
        pub(super) source: &'a [u8],
        pub(super) target_desc: ImageDesc,
        pub(super) target: &'a mut [P],
    }
    pub struct ImagePool {
        id: u64,
        caps: Capabilities,
        budget: usize,
        used: usize,
        slots: Vec<Slot>,
    }
    /// What is drawn without shaders is for images of 8 bits.
    fn of_bytes(d: ImageDesc) -> Result<ImageDesc, Error> { if d.format.bytes() == 4 { Ok(d) } else { Err(Error::Format) } }
    pub const MAX_IMAGES: usize = 4096;
    static NEXT_POOL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
    /// A number no other pool, of images or buffers, has; 0 when there are none left (such a pool makes nothing).
    pub(super) fn next_pool() -> u64 {
        use core::sync::atomic::Ordering::Relaxed;
        NEXT_POOL.try_update(Relaxed, Relaxed, |n| n.checked_add(1)).unwrap_or(0)
    }
    impl ImagePool {
        pub fn new(caps: Capabilities, budget: usize) -> Self {
            Self { id: next_pool(), caps, budget, used: 0, slots: Vec::new() }
        }
        pub fn used_bytes(&self) -> usize { self.used }
        pub fn budget_bytes(&self) -> usize { self.budget }
        pub fn create(&mut self, desc: ImageDesc) -> Result<ImageHandle, Error> { self.create_with_levels(desc, 1) }
        /// An image with smaller ones for where it is seen from far away: `levels` with its own.
        pub fn create_with_levels(&mut self, desc: ImageDesc, levels: u32) -> Result<ImageHandle, Error> {
            if self.id == 0 { return Err(Error::Limit); }
            let first = self.caps.validate_image(desc).map_err(Error::Descriptor)?;
            if levels == 0 || levels > desc.levels() { return Err(Error::Range); }
            let mut size = first;
            for n in 1..levels { size = size.checked_add(desc.level(n).checked_bytes(first).map_err(Error::Descriptor)?).ok_or(Error::Budget)?; }
            let next_used = self.used.checked_add(size).ok_or(Error::Budget)?;
            if next_used > self.budget { return Err(Error::Budget); }
            let vacant = self.slots.iter().position(|s| s.image.is_none() && s.generation != u64::MAX);
            let slot = match vacant {
                Some(i) => i,
                None => {
                    if self.slots.len() >= MAX_IMAGES { return Err(Error::Limit); }
                    self.slots.try_reserve(1).map_err(|_| Error::Allocation)?;
                    self.slots.len()
                }
            };
            let clear = |d: ImageDesc| {
                let (n, mut bytes) = (d.width as usize * d.height as usize * d.format.bytes(), Vec::new());
                bytes.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
                bytes.resize(n, 0);
                d.settle(&mut bytes);
                Ok(bytes)
            };
            let (bytes, mut smaller) = (clear(desc)?, Vec::new());
            smaller.try_reserve_exact(levels as usize - 1).map_err(|_| Error::Allocation)?;
            for n in 1..levels { smaller.push(clear(desc.level(n))?); }
            let image = Some(Image { desc, bytes, smaller, state: ImageState::Undefined });
            if slot == self.slots.len() {
                self.slots.push(Slot { generation: 1, image });
            } else {
                self.slots[slot].image = image;
            }
            self.used = next_used;
            Ok(ImageHandle { pool: self.id, slot, generation: self.slots[slot].generation })
        }
        fn image(&self, h: ImageHandle) -> Result<&Image, Error> {
            if h.pool != self.id { return Err(Error::InvalidHandle); }
            let slot = self.slots.get(h.slot).ok_or(Error::InvalidHandle)?;
            if slot.generation != h.generation { return Err(Error::InvalidHandle); }
            slot.image.as_ref().ok_or(Error::InvalidHandle)
        }
        pub fn descriptor(&self, h: ImageHandle) -> Result<ImageDesc, Error> { Ok(self.image(h)?.desc) }
        pub fn state(&self, h: ImageHandle) -> Result<ImageState, Error> { Ok(self.image(h)?.state) }
        fn image_mut(&mut self, h: ImageHandle) -> Result<&mut Image, Error> {
            if h.pool != self.id { return Err(Error::InvalidHandle); }
            let slot = self.slots.get_mut(h.slot).ok_or(Error::InvalidHandle)?;
            if slot.generation != h.generation { return Err(Error::InvalidHandle); }
            slot.image.as_mut().ok_or(Error::InvalidHandle)
        }
        /// An image to draw on.
        pub(super) fn attachment(&self, h: ImageHandle) -> Result<ImageDesc, Error> { self.for_shaders(h).and_then(of_bytes) }
        /// The same for shaders, which draw on those of floats, too.
        pub(super) fn for_shaders(&self, h: ImageHandle) -> Result<ImageDesc, Error> { self.in_state(h, ImageState::ColorAttachment) }
        pub(super) fn in_state(&self, h: ImageHandle, state: ImageState) -> Result<ImageDesc, Error> {
            let image = self.image(h)?;
            if image.state != state { return Err(Error::State(state::Error::StateMismatch)); }
            Ok(image.desc)
        }
        /// An image to read from.
        pub(super) fn texture(&self, h: ImageHandle) -> Result<(ImageDesc, &[u8]), Error> { let t = self.shader_texture(h)?; of_bytes(t.0)?; Ok(t) }
        /// The same for shaders, which read those of floats, too.
        pub(super) fn shader_texture(&self, h: ImageHandle) -> Result<(ImageDesc, &[u8]), Error> {
            self.in_state(h, ImageState::ShaderRead)?;
            let image = self.image(h)?;
            Ok((image.desc, &image.bytes))
        }
        /// The smaller ones that go with an image.
        pub(super) fn smaller(&self, h: ImageHandle) -> &[Vec<u8>] { self.image(h).map_or(&[], |i| &i.smaller) }
        /// One of an image's levels, 0 for its own, whatever its state.
        pub(super) fn level(&self, h: ImageHandle, n: u32) -> Option<&[u8]> {
            let i = self.image(h).ok()?;
            match n.checked_sub(1) { None => Some(&i.bytes), Some(n) => i.smaller.get(n as usize).map(|b| &b[..]) }
        }
        pub(super) fn level_mut(&mut self, h: ImageHandle, n: u32) -> Option<&mut [u8]> {
            let i = self.image_mut(h).ok()?;
            match n.checked_sub(1) { None => Some(&mut i.bytes), Some(n) => i.smaller.get_mut(n as usize).map(|b| &mut b[..]) }
        }
        /// One level of an image to read from, and one of another image to write to.
        pub(super) fn two_levels(&mut self, from: (ImageHandle, u32), to: (ImageHandle, u32)) -> Option<(&[u8], &mut [u8])> {
            let (a, b) = (from.0.slot, to.0.slot);
            self.image(from.0).and(self.image(to.0)).ok()?;
            let (left, right) = self.slots.split_at_mut_checked(a.max(b)).filter(|_| a != b)?;
            let (source, target) = if a < b { (left.get(a)?, right.first_mut()?) } else { (&*right.first()?, left.get_mut(b)?) };
            let (source, target) = (source.image.as_ref()?, target.image.as_mut()?);
            Some((match from.1.checked_sub(1) { None => &source.bytes, Some(n) => source.smaller.get(n as usize)? }, match to.1.checked_sub(1) { None => &mut target.bytes, Some(n) => target.smaller.get_mut(n as usize)? }))
        }
        /// The bytes of an image, whatever its state.
        pub(super) fn raw(&self, h: ImageHandle) -> Option<&[u8]> { Some(&self.image(h).ok()?.bytes) }
        pub(super) fn raw_mut(&mut self, h: ImageHandle) -> Option<&mut [u8]> { Some(&mut self.image_mut(h).ok()?.bytes) }
        /// An image to read from, and another one to draw on.
        pub(super) fn pair(&self, source: ImageHandle, target: ImageHandle) -> Result<(ImageDesc, ImageDesc), Error> {
            let states = (self.image(source)?.state, self.image(target)?.state);
            if source.slot == target.slot { return Err(Error::AliasedImages); }
            if states != (ImageState::ShaderRead, ImageState::ColorAttachment) { return Err(Error::State(state::Error::StateMismatch)); }
            Ok((of_bytes(self.image(source)?.desc)?, of_bytes(self.image(target)?.desc)?))
        }
        /// The state of every image, by its slot, and back to those: for a trial of barriers. No image may be made or ended between.
        pub(super) fn states(&self) -> Result<Vec<ImageState>, Error> {
            let mut all = Vec::new();
            all.try_reserve_exact(self.slots.len()).map_err(|_| Error::Allocation)?;
            all.extend(self.slots.iter().map(|s| s.image.as_ref().map_or(ImageState::Undefined, |i| i.state)));
            Ok(all)
        }
        pub(super) fn restore(&mut self, states: &[ImageState]) {
            for (slot, &state) in self.slots.iter_mut().zip(states) { if let Some(i) = &mut slot.image { i.state = state; } }
        }
        #[cfg(test)]
        pub(in crate::agx) fn all(&self) -> Vec<Option<(ImageState, Vec<u8>)>> { self.slots.iter().map(|s| s.image.as_ref().map(|i| (i.state, i.bytes.clone()))).collect() }
        pub(super) fn color_attachment_mut(&mut self, h: ImageHandle) -> Result<(ImageDesc, &mut [u8]), Error> {
            let image = self.image_mut(h)?;
            if image.state != ImageState::ColorAttachment { return Err(Error::State(state::Error::StateMismatch)); }
            Ok((image.desc, &mut image.bytes))
        }
        pub(super) fn transfer_target(&mut self, h: ImageHandle) -> Result<(ImageDesc, &mut [u8]), Error> {
            let image = self.image_mut(h)?;
            if image.state != ImageState::TransferDst { return Err(Error::State(state::Error::StateMismatch)); }
            Ok((image.desc, &mut image.bytes))
        }
        pub(super) fn blit_views(&mut self, source: ImageHandle, target: ImageHandle) -> Result<BlitViews<'_>, Error> {
            self.pair(source, target)?;
            let (from, to) = if source.slot < target.slot {
                let (left, right) = self.slots.split_at_mut(target.slot);
                (&left[source.slot], &mut right[0])
            } else {
                let (left, right) = self.slots.split_at_mut(source.slot);
                (&right[0], &mut left[target.slot])
            };
            let input = from.image.as_ref().ok_or(Error::InvalidHandle)?;
            let output = to.image.as_mut().ok_or(Error::InvalidHandle)?;
            Ok(BlitViews {
                source_desc: input.desc, source: &input.bytes,
                target_desc: output.desc, target: output.bytes.as_chunks_mut().0,
            })
        }

        /// Software pool images cannot be presented.
        pub fn barrier(&mut self, h: ImageHandle, barrier: ImageBarrier) -> Result<(), Error> {
            let compute = self.caps.compute;
            let image = self.image_mut(h)?;
            image.state = barrier.validate(image.state, compute, false).map_err(Error::State)?;
            Ok(())
        }
        pub fn bytes(&self, h: ImageHandle) -> Result<&[u8], Error> {
            let image = self.image(h)?;
            if image.state != ImageState::TransferSrc { return Err(Error::State(state::Error::StateMismatch)); }
            Ok(&image.bytes)
        }
        /// Raw bytes in the order of the declared format. Transfers are
        /// pixel-aligned and tightly packed; no implicit format conversion.
        pub fn upload(&mut self, h: ImageHandle, offset: usize, data: &[u8]) -> Result<(), Error> {
            if h.pool != self.id { return Err(Error::InvalidHandle); }
            let slot = self.slots.get_mut(h.slot).ok_or(Error::InvalidHandle)?;
            if slot.generation != h.generation { return Err(Error::InvalidHandle); }
            let image = slot.image.as_mut().ok_or(Error::InvalidHandle)?;
            if image.state != ImageState::TransferDst { return Err(Error::State(state::Error::StateMismatch)); }
            let pixel = image.desc.format.bytes();
            if offset % pixel != 0 || data.len() % pixel != 0 { return Err(Error::Range); }
            let end = offset.checked_add(data.len()).ok_or(Error::Range)?;
            let dst = image.bytes.get_mut(offset..end).ok_or(Error::Range)?;
            dst.copy_from_slice(data);
            image.desc.settle(dst);
            Ok(())
        }
        /// The pixels of one of an image's levels, all of them.
        pub fn upload_level(&mut self, h: ImageHandle, level: u32, data: &[u8]) -> Result<(), Error> {
            let image = self.image(h)?;
            if image.state != ImageState::TransferDst { return Err(Error::State(state::Error::StateMismatch)); }
            let desc = image.desc;
            let to = self.level_mut(h, level).filter(|to| to.len() == data.len()).ok_or(Error::Range)?;
            to.copy_from_slice(data);
            desc.settle(to);
            Ok(())
        }
        pub fn readback(&self, h: ImageHandle, offset: usize, out: &mut [u8]) -> Result<(), Error> {
            let image = self.image(h)?;
            if image.state != ImageState::TransferSrc { return Err(Error::State(state::Error::StateMismatch)); }
            let pixel = image.desc.format.bytes();
            if offset % pixel != 0 || out.len() % pixel != 0 { return Err(Error::Range); }
            let end = offset.checked_add(out.len()).ok_or(Error::Range)?;
            let src = image.bytes.get(offset..end).ok_or(Error::Range)?;
            out.copy_from_slice(src);
            Ok(())
        }
        pub fn destroy(&mut self, h: ImageHandle) -> Result<(), Error> {
            if h.pool != self.id { return Err(Error::InvalidHandle); }
            let slot = self.slots.get_mut(h.slot).ok_or(Error::InvalidHandle)?;
            if slot.generation != h.generation { return Err(Error::InvalidHandle); }
            let image = slot.image.take().ok_or(Error::InvalidHandle)?;
            self.used -= image.bytes.len() + image.smaller.iter().map(Vec::len).sum::<usize>();
            // Retire the slot permanently on generation exhaustion.
            slot.generation = slot.generation.saturating_add(1);
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::agx::Format;
        #[test]
        fn transfers_are_bounded_and_atomic_on_error() {
            let mut p = ImagePool::new(Capabilities::software(16), 16);
            let h = p.create(ImageDesc::new(2, 2, Format::Bgra8)).unwrap();
            assert_eq!(p.upload(h, 12, &[1,2,3,4]), Err(Error::State(state::Error::StateMismatch)));
            p.barrier(h, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
            assert_eq!(p.upload(h, 12, &[1,2,3,4]), Ok(()));
            assert_eq!(p.upload(h, 12, &[9;8]), Err(Error::Range));
            assert_eq!(p.upload(h, 1, &[9;4]), Err(Error::Range));
            assert_eq!(p.upload(h, usize::MAX - 3, &[9;4]), Err(Error::Range));
            p.barrier(h, ImageBarrier { before: ImageState::TransferDst, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(p.upload(h, 0, &[0;4]), Err(Error::State(state::Error::StateMismatch)));
            let mut out = [0;4];
            assert_eq!(p.readback(h, 12, &mut out), Ok(()));
            assert_eq!(out, [1,2,3,4]);
            assert_eq!(p.readback(h, 16, &mut out), Err(Error::Range));
            assert_eq!(out, [1,2,3,4]);
            p.destroy(h).unwrap();
            assert_eq!(p.upload(h, 0, &[0;4]), Err(Error::InvalidHandle));
        }
        #[test]
        fn budget_zeroing_and_stale_handle_rejection() {
            let mut pool = ImagePool::new(Capabilities::software(64), 32);
            let desc = ImageDesc::new(2, 2, Format::Rgba8);
            let a = pool.create(desc).unwrap();
            let b = pool.create(desc).unwrap();
            let mut other = ImagePool::new(Capabilities::software(64), 32);
            let foreign = other.create(desc).unwrap();
            assert_eq!(pool.descriptor(foreign), Err(Error::InvalidHandle));
            assert_eq!(other.destroy(a), Err(Error::InvalidHandle));
            assert_eq!(pool.used_bytes(), 32);
            assert_eq!(pool.create(desc), Err(Error::Budget));
            assert_eq!(pool.bytes(a), Err(Error::State(state::Error::StateMismatch)));
            pool.barrier(a, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
            pool.barrier(a, ImageBarrier { before: ImageState::TransferDst, after: ImageState::TransferSrc }).unwrap();
            assert_eq!(pool.bytes(a).unwrap(), &[0; 16]);
            pool.destroy(a).unwrap();
            assert_eq!(pool.destroy(a), Err(Error::InvalidHandle));
            let c = pool.create(desc).unwrap();
            assert_ne!(a, c);
            assert_eq!(pool.descriptor(a), Err(Error::InvalidHandle));
            assert_eq!(pool.descriptor(c), Ok(desc));
            pool.destroy(b).unwrap();
            pool.destroy(c).unwrap();
            assert_eq!(pool.used_bytes(), 0);
        }
    }
}
