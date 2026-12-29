//! AGX foundation: checked Vulkan-compatible version encoding and native resource descriptors.
//! Version bit layout adapted from Khronos Vulkan-Headers v1.3.290, vulkan_core.h.
//! Copyright 2015-2024 The Khronos Group Inc.
//! SPDX-License-Identifier: Apache-2.0
//! The licence's text: gfx/licenses/Apache-2.0.txt. Changed: the four parts are checked, not cut off.
//! This module is not a Vulkan implementation or driver.
pub mod buffers;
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
pub const API_VERSION: ApiVersion = ApiVersion(1 << 12);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { Rgba8, Bgra8 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { InvalidExtent, Overflow, BudgetExceeded }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageDesc { pub width: u32, pub height: u32, pub format: Format }
impl ImageDesc {
    pub fn checked_bytes(self, budget: usize) -> Result<usize, Error> {
        if self.width == 0 || self.height == 0 { return Err(Error::InvalidExtent); }
        let bytes = (self.width as usize).checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4)).ok_or(Error::Overflow)?;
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
        let d = ImageDesc { width: 100, height: 100, format: Format::Bgra8 };
        assert_eq!(d.checked_bytes(40000), Ok(40000));
        assert_eq!(d.checked_bytes(39999), Err(Error::BudgetExceeded));
        assert_eq!(ImageDesc { width: 0, ..d }.checked_bytes(0), Err(Error::InvalidExtent));
    }
}

 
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
}
impl Capabilities {
    pub const fn software(max_image_bytes: usize) -> Self {
        Self { backend: Backend::Software, max_image_dimension: 16384, max_image_bytes, compute: false }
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
pub struct SoftwareQueue { timeline: sync::Timeline }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError { SerialExhausted, InvalidTarget, InvalidRenderArea, ImageTarget(resources::Error), Buffer(buffers::Error), Timeline(sync::Error) }

fn validate_target(target: &crate::Canvas) -> Result<(), SubmitError> {
    let (l,t,r,b) = target.clip();
    if target.w == 0 || target.h == 0 ||
        target.w > i32::MAX as usize || target.h > i32::MAX as usize ||
        target.w.checked_mul(target.h) != Some(target.px.len()) ||
        l > r || t > b || r > target.w || b > target.h {
        return Err(SubmitError::InvalidTarget);
    }
    Ok(())
}
impl SoftwareQueue {
    pub fn completed(&self) -> u64 { self.timeline.completed() }
    pub fn submitted(&self) -> u64 { self.timeline.submitted() }
    /// Runs `work`, which was checked already, as the next submission.
    fn run(&mut self, work: impl FnOnce()) -> Result<u64, SubmitError> {
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        work();
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
    }
    pub fn submit(&mut self, buffer: &commands::CommandBuffer, target: &mut crate::Canvas) -> Result<u64, SubmitError> {
        validate_target(target)?;
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        buffer.execute_software(target)?;
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
    }

    /// Execute a software pass inside both its render area and the caller's damage clip.
    pub fn submit_pass(&mut self, pass: &render::Pass, target: &mut crate::Canvas) -> Result<u64, SubmitError> {
        validate_target(target)?;
        let (l, t, r, b) = pass.bounds();
        if r > target.w || b > target.h {
            return Err(SubmitError::InvalidRenderArea);
        }
        let (cl, ct, cr, cb) = target.clip();
        let right = r.min(cr);
        let bottom = b.min(cb);
        target.set_clip(Some((l.max(cl).min(right), t.max(ct).min(bottom), right, bottom)));
        let result = self.submit(pass.commands(), target);
        target.set_clip(Some((cl, ct, cr, cb)));
        result
    }

    /// Execute one software pass into a tightly packed RGBA8 or BGRA8 image.
    /// The caller must transition the image to ColorAttachment before submission.
    pub fn submit_image_pass(&mut self, pass: &render::Pass, pool: &mut resources::ImagePool, handle: resources::ImageHandle) -> Result<u64, SubmitError> {
        let (desc, pixels) = pool.color_attachment_mut(handle).map_err(SubmitError::ImageTarget)?;
        let (_, _, right, bottom) = pass.bounds();
        if right > desc.width as usize || bottom > desc.height as usize {
            return Err(SubmitError::InvalidRenderArea);
        }
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        pass.draw_image(desc, pixels);
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
    }

    /// Copy a rectangular image region one-to-one, replacing the destination
    /// pixels while preserving straight alpha. No scaling or filtering.
    pub fn blit_image(&mut self, pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, area: render::Area, dst: (usize, usize)) -> Result<u64, SubmitError> {
        let views = pool.blit_views(source, target).map_err(SubmitError::ImageTarget)?;
        let (l, t, r, b) = area.bounds();
        let (width, height) = (r - l, b - t);
        let (dx, dy) = dst;
        let dx_end = dx.checked_add(width).ok_or(SubmitError::InvalidRenderArea)?;
        let dy_end = dy.checked_add(height).ok_or(SubmitError::InvalidRenderArea)?;
        if r > views.source_desc.width as usize || b > views.source_desc.height as usize
            || dx_end > views.target_desc.width as usize || dy_end > views.target_desc.height as usize
        {
            return Err(SubmitError::InvalidRenderArea);
        }
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        let src_stride = views.source_desc.width as usize * 4;
        let dst_stride = views.target_desc.width as usize * 4;
        let row_bytes = width * 4;
        let swizzle = views.source_desc.format != views.target_desc.format;
        for row in 0..height {
            let from = (t + row) * src_stride + l * 4;
            let to = (dy + row) * dst_stride + dx * 4;
            let out = &mut views.target[to..to + row_bytes];
            out.copy_from_slice(&views.source[from..from + row_bytes]);
            if swizzle {
                for pixel in out.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
            }
        }
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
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
    /// Srgb assumes both source and destination RGB bytes use the sRGB transfer
    /// function; alpha remains linear. No profile conversion is performed.
    pub fn sample_image_with_options(&mut self, pool: &mut resources::ImagePool, source: resources::ImageHandle, target: resources::ImageHandle, src: render::Area, dst: render::Area, options: render::SamplingOptions) -> Result<u64, SubmitError> {
        let render::SamplingOptions { blend, filter, color_space } = options;
        let views = pool.blit_views(source, target).map_err(SubmitError::ImageTarget)?;
        let (sl, st, sr, sb) = src.bounds();
        let (dl, dt, dr, db) = dst.bounds();
        if sr > views.source_desc.width as usize || sb > views.source_desc.height as usize
            || dr > views.target_desc.width as usize || db > views.target_desc.height as usize {
            return Err(SubmitError::InvalidRenderArea);
        }
        let (sw, sh) = ((sr - sl) as u64, (sb - st) as u64);
        let (dw, dh) = ((dr - dl) as u64, (db - dt) as u64);
        let serial = self.timeline.reserve().map_err(|_| SubmitError::SerialExhausted)?;
        let src_stride = views.source_desc.width as usize * 4;
        let dst_stride = views.target_desc.width as usize * 4;
        let swizzle = views.source_desc.format != views.target_desc.format;
        for y in dt..db {
            // Pixel-center mapping, calculated in u128 to cover all u32 extents.
            let sy = st + (((2 * (y - dt) as u128 + 1) * sh as u128) / (2 * dh as u128)) as usize;
            for x in dl..dr {
                let sx = sl + (((2 * (x - dl) as u128 + 1) * sw as u128) / (2 * dw as u128)) as usize;
                let from = sy * src_stride + sx * 4;
                let to = y * dst_stride + x * 4;
                let mut pixel = match filter {
                    render::Filter::Nearest => [views.source[from], views.source[from+1], views.source[from+2], views.source[from+3]],
                    render::Filter::Linear => render::filtered_sample(views.source, src_stride, (sl, st, sr, sb), (x-dl, y-dt), (dw, dh), color_space),
                };
                if swizzle { pixel.swap(0, 2); }
                let out = &mut views.target[to..to+4];
                match blend {
                    render::TextureBlend::Replace => out.copy_from_slice(&pixel),
                    render::TextureBlend::SourceOver(opacity) => {
                        let alpha = ((u32::from(pixel[3]) * u32::from(opacity) + 127) / 255) as u8;
                        render::blend_pixel_space(out, [pixel[0], pixel[1], pixel[2]], alpha, color_space);
                    }
                }
            }
        }
        self.timeline.complete_through(serial).map_err(SubmitError::Timeline)?;
        Ok(serial)
    }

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
        assert_eq!(caps.validate_image(ImageDesc { width: 16385, height: 1, format: Format::Rgba8 }), Err(Error::InvalidExtent));
        assert!(!caps.compute);
    }
}

/// Bounded, ordered software command recording. No hardware execution is implied.
pub mod commands {
    use alloc::vec::Vec;
    use crate::canvas::{Canvas, Color};
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Command { Clear(Color), Rect { x: i32, y: i32, w: i32, h: i32, color: Color } }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Limit, InvalidRect, Allocation }
    pub const MAX_COMMANDS: usize = 16384;
    /// A rectangle in the target: left, top, right, bottom.
    type Clip = (i32, i32, i32, i32);
    #[derive(Clone, Copy)]
    pub(super) struct Recorded { command: Command, opacity: u8, scissor: Option<Clip> }
    impl Recorded {
        /// What of the target's `(l, t, r, b)` this command may colour, and with what; None if nothing.
        pub(super) fn within(&self, (l, t, r, b): (usize, usize, usize, usize)) -> Option<((usize, usize, usize, usize), Color, u8)> {
            let cut = |(l, t, r, b): (usize, usize, usize, usize), c: Clip| {
                let at = |v: i32| v.max(0) as usize;
                (l.max(at(c.0)), t.max(at(c.1)), r.min(at(c.2)), b.min(at(c.3)))
            };
            let (area, color) = match self.command {
                Command::Clear(color) => ((l, t, r, b), color),
                Command::Rect { x, y, w, h, color } => (cut((l, t, r, b), (x, y, x + w, y + h)), color),
            };
            let area = self.scissor.map_or(area, |s| cut(area, s));
            (area.0 < area.2 && area.1 < area.3 && self.opacity > 0).then_some((area, color, self.opacity))
        }
    }
    pub struct Encoder { commands: Vec<Recorded> }
    pub struct CommandBuffer { commands: Vec<Recorded> }
    impl Encoder {
        pub fn new() -> Self { Self { commands: Vec::new() } }
        pub fn record(&mut self, c: Command) -> Result<(), Error> {
            self.record_draw(c, u8::MAX, None)
        }
        pub(super) fn record_draw(&mut self, c: Command, opacity: u8, scissor: Option<Clip>) -> Result<(), Error> {
            if self.commands.len() >= MAX_COMMANDS { return Err(Error::Limit); }
            if let Command::Rect { x, y, w, h, .. } = c {
                if w <= 0 || h <= 0 || x.checked_add(w).is_none() || y.checked_add(h).is_none() {
                    return Err(Error::InvalidRect);
                }
            }
            self.commands.try_reserve(1).map_err(|_| Error::Allocation)?;
            self.commands.push(Recorded { command: c, opacity, scissor });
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

        pub fn execute_software(&self, target: &mut Canvas) -> Result<(), super::SubmitError> {
            super::validate_target(target)?;
            let all = (0, 0, target.w, target.h);
            for ((l, t, r, b), color, opacity) in self.commands.iter().filter_map(|c| c.within(all)) {
                target.fill_rect(l as i32, t as i32, (r - l) as i32, (b - t) as i32, color, f32::from(opacity) / 255.0);
            }
            Ok(())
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
    use super::commands::{self, Command, CommandBuffer, Encoder};
    use crate::canvas::Color;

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

        pub(super) fn bounds(self) -> (usize, usize, usize, usize) { self.bounds }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Load { Preserve, Clear(Color) }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TextureBlend { Replace, SourceOver(u8) }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Filter { Nearest, Linear }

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
                match SRGB_TO_LINEAR.binary_search(&value) {
                    Ok(i) => i as u8,
                    Err(i) => {
                        if i == 0 { return 0; }
                        if i == 256 { return 255; }
                        if value - SRGB_TO_LINEAR[i-1] <= SRGB_TO_LINEAR[i] - value { (i-1) as u8 } else { i as u8 }
                    }
                }
            }
        }
    }


    // Fixed-point texel-center mapping with clamp-to-source-area edges.
    // The 16-bit fraction and u64 weights make interpolation deterministic.
    fn axis_sample(index: usize, output: u64, input: usize) -> (usize, usize, u64) {
        let center = (((2 * index as u128 + 1) * input as u128 * 32768) / output as u128) as i128 - 32768;
        let clamped = center.clamp(0, (input as i128 - 1) * 65536);
        let first = (clamped / 65536) as usize;
        (first, (first + 1).min(input - 1), (clamped % 65536) as u64)
    }

    #[cfg(test)]
    pub(super) fn linear_sample(bytes: &[u8], stride: usize, bounds: (usize, usize, usize, usize), pos: (usize, usize), size: (u64, u64)) -> [u8; 4] {
        filtered_sample(bytes, stride, bounds, pos, size, ColorSpace::Encoded)
    }

    pub(super) fn filtered_sample(bytes: &[u8], stride: usize, bounds: (usize, usize, usize, usize), pos: (usize, usize), size: (u64, u64), space: ColorSpace) -> [u8; 4] {
        let (l,t,r,b) = bounds;
        let (x0,x1,fx) = axis_sample(pos.0, size.0, r-l);
        let (y0,y1,fy) = axis_sample(pos.1, size.1, b-t);
        let one = 65536u64;
        let weights = [(one-fx)*(one-fy), fx*(one-fy), (one-fx)*fy, fx*fy];
        let points = [(x0,y0),(x1,y0),(x0,y1),(x1,y1)];
        let mut alpha = 0u64;
        let mut colors = [0u64;3];
        for (i,(x,y)) in points.into_iter().enumerate() {
            let offset = (t+y)*stride+(l+x)*4;
            let aw = u64::from(bytes[offset+3])*weights[i];
            alpha += aw;
            for c in 0..3 { colors[c] += decode_channel(bytes[offset+c], space)*aw; }
        }
        let a = ((alpha + (1u64<<31)) >> 32) as u8;
        if a == 0 { return [0;4]; }
        [encode_channel((colors[0]+alpha/2)/alpha, space), encode_channel((colors[1]+alpha/2)/alpha, space), encode_channel((colors[2]+alpha/2)/alpha, space), a]
    }


    /// Straight-alpha source-over for both solid and sampled pixels.
    pub(super) fn blend_pixel(pixel: &mut [u8], rgb: [u8; 3], alpha: u8) {
        blend_pixel_space(pixel, rgb, alpha, ColorSpace::Encoded);
    }

    pub(super) fn blend_pixel_space(pixel: &mut [u8], rgb: [u8; 3], alpha: u8, space: ColorSpace) {
        if alpha == 0 { return; }
        if alpha == u8::MAX {
            pixel.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            return;
        }
        let src = u32::from(alpha) * 255;
        let dst = u32::from(pixel[3]) * (255 - u32::from(alpha));
        let weight = src + dst;
        for c in 0..3 {
            pixel[c] = encode_channel((decode_channel(rgb[c], space) * u64::from(src) + decode_channel(pixel[c], space) * u64::from(dst) + u64::from(weight / 2)) / u64::from(weight), space);
        }
        pixel[3] = ((weight + 127) / 255) as u8;
    }


    /// Immutable blend state for a software solid fill.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SolidPipeline { opacity: u8 }

    impl SolidPipeline {
        pub const OPAQUE: Self = Self { opacity: u8::MAX };

        /// Alpha ranges from fully transparent (0) to opaque (255).
        pub const fn source_over(alpha: u8) -> Self { Self { opacity: alpha } }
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
            self.encoder.record_draw(Command::Rect { x, y, w, h, color }, pipeline.opacity, self.scissor)
        }

        pub fn finish(self) -> Pass { Pass { area: self.area, buffer: self.encoder.finish() } }
    }

    impl Pass {
        pub(super) fn bounds(&self) -> (usize, usize, usize, usize) { self.area.bounds }
        pub(super) fn commands(&self) -> &CommandBuffer { &self.buffer }

        // The queue has validated the area against the image descriptor. The
        // pool allocates the complete tightly packed byte buffer at creation.
        pub(super) fn draw_image(&self, desc: super::ImageDesc, bytes: &mut [u8]) {
            let stride = desc.width as usize * 4;
            for ((l, t, r, b), color, alpha) in self.buffer.draws().filter_map(|d| d.within(self.bounds())) {
                let mut rgb = [(color >> 16) as u8, (color >> 8) as u8, color as u8];
                if desc.format == super::Format::Bgra8 { rgb.swap(0, 2); }
                for row in t..b {
                    let offset = row * stride;
                    for pixel in bytes[offset + l * 4..offset + r * 4].chunks_exact_mut(4) {
                        blend_pixel(pixel, rgb, alpha);
                    }
                }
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
                let i = pool.create(ImageDesc { width: w as u32, height: h as u32, format: Format::Bgra8 }).unwrap();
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
        fn image_pass_writes_straight_alpha_in_declared_byte_order() {
            for (format, expected) in [
                (Format::Rgba8, [0, 0, 0, 0, 6, 11, 187, 192, 0x11, 0x22, 0x33, 255]),
                (Format::Bgra8, [0, 0, 0, 0, 187, 11, 6, 192, 0x33, 0x22, 0x11, 255]),
            ] {
                let mut pool = resources::ImagePool::new(Capabilities::software(12), 12);
                let image = pool.create(ImageDesc { width: 3, height: 1, format }).unwrap();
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
            let desc = ImageDesc { width: 2, height: 2, format: Format::Rgba8 };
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
                let source_desc = ImageDesc { width: 3, height: 2, format: Format::Rgba8 };
                let target_desc = ImageDesc { width: 4, height: 2, format: Format::Bgra8 };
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
            let src = pool.create(ImageDesc { width: 2, height: 1, format: Format::Rgba8 }).unwrap();
            let dst = pool.create(ImageDesc { width: 4, height: 1, format: Format::Bgra8 }).unwrap();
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
            let desc = ImageDesc { width: 2, height: 2, format: Format::Rgba8 };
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
    use super::{Format, ImageDesc, API_VERSION};
    pub const FORMAT_RGBA8: u32 = 1;
    pub const FORMAT_BGRA8: u32 = 2;
    pub const VERSION: u32 = API_VERSION.raw();

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ImageDescV1 {
        pub struct_size: u32,
        pub width: u32,
        pub height: u32,
        pub format: u32,
        pub reserved: u32,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Size, Reserved, Format }
    impl TryFrom<ImageDescV1> for ImageDesc {
        type Error = Error;
        fn try_from(d: ImageDescV1) -> Result<Self, Error> {
            if d.struct_size != core::mem::size_of::<ImageDescV1>() as u32 { return Err(Error::Size); }
            if d.reserved != 0 { return Err(Error::Reserved); }
            let format = match d.format {
                FORMAT_RGBA8 => Format::Rgba8,
                FORMAT_BGRA8 => Format::Bgra8,
                _ => return Err(Error::Format),
            };
            Ok(Self { width: d.width, height: d.height, format })
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn fixed_layout_and_validation() {
            assert_eq!(core::mem::size_of::<ImageDescV1>(), 20);
            assert_eq!(core::mem::align_of::<ImageDescV1>(), 4);
            let d = ImageDescV1 { struct_size: 20, width: 8, height: 8, format: FORMAT_RGBA8, reserved: 0 };
            assert_eq!(ImageDesc::try_from(d).unwrap().width, 8);
            assert_eq!(ImageDesc::try_from(ImageDescV1 { format: 99, ..d }), Err(Error::Format));
            assert_eq!(ImageDesc::try_from(ImageDescV1 { reserved: 1, ..d }), Err(Error::Reserved));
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
    pub enum Error { Descriptor(DescriptorError), Budget, Limit, Allocation, InvalidHandle, AliasedImages, Range, State(state::Error) }
    struct Image { desc: ImageDesc, bytes: Vec<u8>, state: ImageState }
    struct Slot { generation: u64, image: Option<Image> }
    pub(super) struct BlitViews<'a> {
        pub(super) source_desc: ImageDesc,
        pub(super) source: &'a [u8],
        pub(super) target_desc: ImageDesc,
        pub(super) target: &'a mut [u8],
    }
    pub struct ImagePool {
        id: u64,
        caps: Capabilities,
        budget: usize,
        used: usize,
        slots: Vec<Slot>,
    }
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
        pub fn create(&mut self, desc: ImageDesc) -> Result<ImageHandle, Error> {
            if self.id == 0 { return Err(Error::Limit); }
            let size = self.caps.validate_image(desc).map_err(Error::Descriptor)?;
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
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size).map_err(|_| Error::Allocation)?;
            bytes.resize(size, 0);
            let image = Some(Image { desc, bytes, state: ImageState::Undefined });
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
            let from_state = self.image(source)?.state;
            let to_state = self.image(target)?.state;
            if source.slot == target.slot { return Err(Error::AliasedImages); }
            if from_state != ImageState::ShaderRead || to_state != ImageState::ColorAttachment {
                return Err(Error::State(state::Error::StateMismatch));
            }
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
                target_desc: output.desc, target: &mut output.bytes,
            })
        }

        /// Software pool images cannot be presented or used for compute.
        pub fn barrier(&mut self, h: ImageHandle, barrier: ImageBarrier) -> Result<(), Error> {
            let image = self.image_mut(h)?;
            image.state = barrier.validate(image.state, false, false).map_err(Error::State)?;
            Ok(())
        }
        pub fn bytes(&self, h: ImageHandle) -> Result<&[u8], Error> {
            let image = self.image(h)?;
            if image.state != ImageState::TransferSrc { return Err(Error::State(state::Error::StateMismatch)); }
            Ok(&image.bytes)
        }
        /// Raw bytes in the declared RGBA8 or BGRA8 order. Transfers are
        /// pixel-aligned and tightly packed; no implicit format conversion.
        pub fn upload(&mut self, h: ImageHandle, offset: usize, data: &[u8]) -> Result<(), Error> {
            if h.pool != self.id { return Err(Error::InvalidHandle); }
            let slot = self.slots.get_mut(h.slot).ok_or(Error::InvalidHandle)?;
            if slot.generation != h.generation { return Err(Error::InvalidHandle); }
            let image = slot.image.as_mut().ok_or(Error::InvalidHandle)?;
            if image.state != ImageState::TransferDst { return Err(Error::State(state::Error::StateMismatch)); }
            if offset % 4 != 0 || data.len() % 4 != 0 { return Err(Error::Range); }
            let end = offset.checked_add(data.len()).ok_or(Error::Range)?;
            let dst = image.bytes.get_mut(offset..end).ok_or(Error::Range)?;
            dst.copy_from_slice(data);
            Ok(())
        }
        pub fn readback(&self, h: ImageHandle, offset: usize, out: &mut [u8]) -> Result<(), Error> {
            let image = self.image(h)?;
            if image.state != ImageState::TransferSrc { return Err(Error::State(state::Error::StateMismatch)); }
            if offset % 4 != 0 || out.len() % 4 != 0 { return Err(Error::Range); }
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
            self.used -= image.bytes.len();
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
            let h = p.create(ImageDesc { width: 2, height: 2, format: Format::Bgra8 }).unwrap();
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
            let desc = ImageDesc { width: 2, height: 2, format: Format::Rgba8 };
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
