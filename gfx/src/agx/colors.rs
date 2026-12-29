//! What the numbers of an image mean. Every image says it when it is made, and the queue keeps to it: a draw that would take
//! numbers of one kind for another is refused, a draw in linear light converts them.

use super::render::{ColorSpace, LINEAR8_TO_SRGB, SRGB_TO_LINEAR8};

/// How the light of a colour becomes its three numbers. There are the primaries of sRGB only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    /// By the curve of sRGB, as pictures, themes and screens have it.
    #[default]
    Srgb,
    /// The numbers are the light. With eight bits dark shades are coarse: for coverage and light that is added up, not pictures.
    Linear,
}

/// What the fourth byte is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alpha {
    /// How much the pixel covers; the colour beside it is not multiplied by it.
    #[default]
    Straight,
    /// Every pixel covers all. The byte is 255 whatever is drawn, copied or written there, so it can be shown or read as it is.
    Opaque,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorInfo { pub encoding: Encoding, pub alpha: Alpha }

impl ColorInfo {
    /// Straight alpha: what an image has that does not say anything else.
    pub const SRGB: Self = Self { encoding: Encoding::Srgb, alpha: Alpha::Straight };
    /// A screen or a window.
    pub const SRGB_OPAQUE: Self = Self { encoding: Encoding::Srgb, alpha: Alpha::Opaque };
    pub const LINEAR: Self = Self { encoding: Encoding::Linear, alpha: Alpha::Straight };

    /// How the numbers of such an image are mixed in a draw in `space`: those of a linear image are light already.
    pub(super) fn mixing(self, space: ColorSpace) -> ColorSpace {
        if self.encoding == Encoding::Linear { ColorSpace::Encoded } else { space }
    }

    /// Whether a draw in `space` may go from such an image to one of `to`: without light being looked at, the numbers must
    /// mean the same.
    pub(super) fn draws_on(self, to: Self, space: ColorSpace) -> bool { self.encoding == to.encoding || space == ColorSpace::Srgb }

    /// The number in an image of `to` for each number here; None if they are the same.
    pub(super) fn turned(self, to: Self) -> Option<&'static [u8; 256]> {
        match (self.encoding, to.encoding) {
            (Encoding::Srgb, Encoding::Linear) => Some(&SRGB_TO_LINEAR8),
            (Encoding::Linear, Encoding::Srgb) => Some(&LINEAR8_TO_SRGB),
            _ => None,
        }
    }

    /// Whether the alpha of pixels that come from `from` as they are must be put to 255.
    pub(super) fn covers(self, from: Self) -> bool { self.alpha == Alpha::Opaque && from.alpha != Alpha::Opaque }

    /// Makes bytes from outside those of such an image. They are whole pixels.
    pub(super) fn settle(self, pixels: &mut [u8]) {
        if self.alpha == Alpha::Opaque { pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255); }
    }
}

/// What a backend can do with colours. It says what there is, not what is planned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorCapabilities {
    /// Bits of each of the four numbers.
    pub channel_bits: u8,
    /// Whether draws can mix in linear light.
    pub linear_light: bool,
    /// Primaries beyond those of sRGB.
    pub wide_gamut: bool,
    /// Light brighter than the white of sRGB.
    pub hdr: bool,
}
impl ColorCapabilities {
    pub const SOFTWARE: Self = Self { channel_bits: 8, linear_light: true, wide_gamut: false, hdr: false };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agx::{render::{Area, Filter, Load, PassEncoder, SamplingOptions, SolidPipeline, TextureBlend}, resources::{ImageHandle, ImagePool}, state::{ImageBarrier, ImageState}, Capabilities, Format, ImageDesc, SoftwareQueue, SubmitError};
    use crate::Canvas;
    use alloc::vec::Vec;

    const KINDS: [ColorInfo; 4] = [ColorInfo::SRGB, ColorInfo::SRGB_OPAQUE, ColorInfo::LINEAR, ColorInfo { encoding: Encoding::Linear, alpha: Alpha::Opaque }];
    const TO: (usize, usize) = (7, 5);
    const FROM: (usize, usize) = (5, 6);

    /// The curve of sRGB and back, for numbers and light from 0 to 1.
    fn light(v: f64) -> f64 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
    fn number(l: f64) -> f64 { if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 } }

    /// What is mixed in a draw for a number of an image, and the number for that.
    fn value(v: f64, of: ColorInfo, space: ColorSpace) -> f64 { if space == ColorSpace::Srgb && of.encoding == Encoding::Srgb { light(v) } else { v } }
    fn back(v: f64, of: ColorInfo, space: ColorSpace) -> f64 { if space == ColorSpace::Srgb && of.encoding == Encoding::Srgb { number(v) } else { v } }

    /// Red, green, blue and alpha, from 0 to 1.
    type Pixel = [f64; 4];
    fn pixel(bytes: &[u8], at: usize, d: ImageDesc) -> Pixel {
        let mut p: [u8; 4] = bytes[at * 4..at * 4 + 4].try_into().unwrap();
        if d.format == Format::Bgra8 { p.swap(0, 2); }
        if d.color.alpha == Alpha::Opaque { assert_eq!(p[3], 255); }
        p.map(|v| f64::from(v) / 255.0)
    }

    /// `alpha` of a colour over a pixel, both in what the draw mixes.
    fn over(s: Pixel, alpha: f64, d: Pixel) -> Pixel {
        let a = alpha + d[3] * (1.0 - alpha);
        if a == 0.0 { return [0.0; 4]; }
        let c = |i: usize| (s[i] * alpha + d[i] * d[3] * (1.0 - alpha)) / a;
        [c(0), c(1), c(2), a]
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
        /// Bytes with every value about as often, and clear and covering pixels among them.
        fn bytes(&mut self, pixels: usize) -> Vec<u8> {
            (0..pixels).flat_map(|_| { let [r, g, b, a, how, ..] = self.next().to_le_bytes(); [r, g, b, match how % 4 { 0 => 0, 1 => 255, _ => a }] }).collect()
        }
    }

    fn image(pool: &mut ImagePool, d: ImageDesc, bytes: &[u8], last: ImageState) -> ImageHandle {
        let i = pool.create(d).unwrap();
        pool.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
        pool.upload(i, 0, bytes).unwrap();
        pool.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: last }).unwrap();
        i
    }
    fn read(pool: &mut ImagePool, i: ImageHandle) -> Vec<u8> {
        pool.barrier(i, ImageBarrier { before: pool.state(i).unwrap(), after: ImageState::TransferSrc }).unwrap();
        pool.bytes(i).unwrap().to_vec()
    }

    /// Whether what was drawn is what the arithmetic says, but for rounding: two in 255 of the number or of the light, times
    /// what covers, as that is what is seen of a pixel.
    fn close(got: Pixel, want: Pixel, of: ColorInfo) -> bool {
        let near = |a: f64, b: f64| (a * got[3] - b * want[3]).abs() <= 2.6 / 255.0;
        (got[3] - want[3]).abs() <= 1.1 / 255.0 && (0..3).all(|c| near(got[c], want[c]) || near(value(got[c], of, ColorSpace::Srgb), value(want[c], of, ColorSpace::Srgb)))
    }

    #[test]
    fn draws_between_all_kinds_of_images_are_what_the_arithmetic_says() {
        let mut r = Rng(0x5AFE_C010);
        let mut drawn = 0;
        for n in 0..4000 {
            let pick = r.next();
            let (from, to) = (KINDS[pick as usize % 4], KINDS[(pick >> 2) as usize % 4]);
            let format = |bit: u64| if pick >> bit & 1 != 0 { Format::Rgba8 } else { Format::Bgra8 };
            let (fd, td) = (ImageDesc::new(FROM.0 as u32, FROM.1 as u32, format(4)).with(from), ImageDesc::new(TO.0 as u32, TO.1 as u32, format(5)).with(to));
            let space = if pick >> 6 & 1 != 0 { ColorSpace::Srgb } else { ColorSpace::Encoded };
            let filter = if pick >> 7 & 1 != 0 { Filter::Linear } else { Filter::Nearest };
            let opacity = (pick >> 16) as u8;
            let blend = match pick >> 8 & 3 { 0 => TextureBlend::Replace, 1 => TextureBlend::SourceOver(255), _ => TextureBlend::SourceOver(opacity) };
            let mut pool = ImagePool::new(Capabilities::software(4096), 4096);
            let (a, b) = (r.bytes(FROM.0 * FROM.1), r.bytes(TO.0 * TO.1));
            let (s, t) = (image(&mut pool, fd, &a, ImageState::ShaderRead), image(&mut pool, td, &b, ImageState::ColorAttachment));
            // Half of them at the size they have.
            let (w, h) = if pick >> 10 & 1 != 0 { (4, 5) } else { (7, 3) };
            let (src, dst) = (Area::new(1, 1, 4, 5).unwrap(), Area::new(0, 0, w, h).unwrap());
            let mut q = SoftwareQueue::default();
            let done = q.sample_image_with_options(&mut pool, s, t, src, dst, SamplingOptions { blend, filter, color_space: space });
            if space == ColorSpace::Encoded && from.encoding != to.encoding {
                assert_eq!((done, q.submitted()), (Err(SubmitError::Colors), 0));
                continue;
            }
            assert_eq!(done, Ok(1));
            drawn += 1;
            let (a, before, got) = (read(&mut pool, s), { let mut b = b; to.settle(&mut b); b }, read(&mut pool, t));
            for (x, y) in (0..TO.1).flat_map(|y| (0..TO.0).map(move |x| (x, y))) {
                let at = y * TO.0 + x;
                let was = pixel(&before, at, td);
                if x >= w || y >= h { assert_eq!(pixel(&got, at, td), was); continue; }
                let take = |x: usize, y: usize| { let p = pixel(&a, (1 + y) * FROM.0 + 1 + x, fd); [value(p[0], from, space), value(p[1], from, space), value(p[2], from, space), p[3]] };
                let along = |i: usize, of: usize, size: usize| (i as f64 + 0.5) * size as f64 / of as f64;
                let same = (w, h) == (4, 5) && blend != TextureBlend::Replace;
                let seen = if filter == Filter::Nearest || same { take(along(x, w, 4) as usize, along(y, h, 5) as usize) } else {
                    let two = |v: f64, size: usize| { let v = (v - 0.5).clamp(0.0, size as f64 - 1.0); (v as usize, (v as usize + 1).min(size - 1), v.fract()) };
                    let ((x0, x1, fx), (y0, y1, fy)) = (two(along(x, w, 4), 4), two(along(y, h, 5), 5));
                    let mut sum = [0.0; 4];
                    for (p, w) in [(take(x0, y0), (1.0 - fx) * (1.0 - fy)), (take(x1, y0), fx * (1.0 - fy)), (take(x0, y1), (1.0 - fx) * fy), (take(x1, y1), fx * fy)] {
                        for c in 0..3 { sum[c] += p[c] * p[3] * w; }
                        sum[3] += p[3] * w;
                    }
                    // Less than half a step of alpha is none, and what is clear has no colour.
                    if (sum[3] * 255.0 - 0.5).abs() < 0.01 { continue; }
                    if sum[3] * 255.0 < 0.5 { [0.0; 4] } else { [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3], sum[3]] }
                };
                let mut want = match blend {
                    TextureBlend::Replace => seen,
                    TextureBlend::SourceOver(o) => over(seen, seen[3] * f64::from(o) / 255.0, [value(was[0], to, space), value(was[1], to, space), value(was[2], to, space), was[3]]),
                };
                for c in &mut want[..3] { *c = back(*c, to, space); }
                if to.alpha == Alpha::Opaque { want[3] = 1.0; }
                let got = pixel(&got, at, td);
                assert!(close(got, want, to), "{n}: {fd:?} to {td:?}, {space:?} {filter:?} {blend:?} at {x},{y}: {got:?}, not {want:?}");
            }
        }
        assert!(drawn > 2500, "{drawn}");
    }

    #[test]
    fn solid_fills_mean_the_same_colour_on_every_image_and_on_a_screen() {
        let mut r = Rng(0xF111);
        for n in 0..3000 {
            let pick = r.next();
            let to = KINDS[pick as usize % 4];
            let td = ImageDesc::new(TO.0 as u32, TO.1 as u32, if pick >> 2 & 1 != 0 { Format::Rgba8 } else { Format::Bgra8 }).with(to);
            let light = pick >> 3 & 1 != 0;
            let space = if light { ColorSpace::Srgb } else { ColorSpace::Encoded };
            let (alpha, color) = ((pick >> 8) as u8, (pick >> 16) as u32 & 0xFF_FFFF);
            let mut pipeline = SolidPipeline::source_over(alpha);
            if light { pipeline = pipeline.in_light(); }
            let mut p = PassEncoder::begin(Area::new(1, 0, 5, 4).unwrap(), Load::Preserve).unwrap();
            p.draw_rect(pipeline, (-1, 1, 5, 9), color).unwrap();
            let pass = p.finish();
            let mut pool = ImagePool::new(Capabilities::software(4096), 4096);
            let mut before = r.bytes(TO.0 * TO.1);
            let t = image(&mut pool, td, &before, ImageState::ColorAttachment);
            to.settle(&mut before);
            let mut q = SoftwareQueue::default();
            q.submit_image_pass(&pass, &mut pool, t).unwrap();
            let after = read(&mut pool, t);
            // The colour as this image would have it, in what is mixed.
            let c = [16, 8, 0].map(|s| f64::from(color >> s & 255) / 255.0);
            let c = c.map(|v| if to.encoding == Encoding::Linear { super::tests::light(v) } else { value(v, to, space) });
            let inside = |x: usize, y: usize| (1..4).contains(&x) && (1..4).contains(&y);
            for (x, y) in (0..TO.1).flat_map(|y| (0..TO.0).map(move |x| (x, y))) {
                let at = y * TO.0 + x;
                let (was, got) = (pixel(&before, at, td), pixel(&after, at, td));
                if !inside(x, y) { assert_eq!(got, was); continue; }
                let mut want = over([c[0], c[1], c[2], 1.0], f64::from(alpha) / 255.0, [value(was[0], to, space), value(was[1], to, space), value(was[2], to, space), was[3]]);
                for c in &mut want[..3] { *c = back(*c, to, space); }
                assert!(close(got, want, to), "{n}: {color:06x} {alpha} {space:?} on {td:?} at {x},{y}: {got:?}, not {want:?}");
            }
            // A screen, inside its damage too: the pixels of an opaque image in sRGB, or one off where Canvas rounds its own way.
            if to != ColorInfo::SRGB_OPAQUE { continue; }
            let mut screen = Canvas::new(TO.0, TO.1, 0);
            let word = |bytes: &[u8], at: usize| pixel(bytes, at, td)[..3].iter().fold(0, |w, c| w << 8 | (c * 255.0).round() as u32);
            for (at, p) in screen.px.iter_mut().enumerate() { *p = word(&before, at); }
            screen.set_clip(Some((2, 0, 7, 3)));
            q.submit_pass(&pass, &mut screen).unwrap();
            for (at, &p) in screen.px.iter().enumerate() {
                let want = word(if (2..4).contains(&(at % TO.0)) && (1..3).contains(&(at / TO.0)) { &after } else { &before }, at);
                let off = p.to_be_bytes().iter().zip(want.to_be_bytes()).map(|(a, b)| a.abs_diff(b)).max().unwrap();
                assert!(off <= u8::from(!light), "{n} at {at}: {p:06x}, not {want:06x}");
            }
        }
    }

    #[test]
    fn copies_want_the_same_encoding_and_opaque_images_stay_opaque() {
        for (from, to) in KINDS.into_iter().flat_map(|f| KINDS.map(|t| (f, t))) {
            let mut pool = ImagePool::new(Capabilities::software(4096), 4096);
            let d = |c, f| ImageDesc::new(4, 4, f).with(c);
            assert_eq!(pool.create(d(to, Format::Rgba8)).map(|i| pool.all()[0].take().unwrap().1.chunks(4).all(|p| p == [0, 0, 0, if to.alpha == Alpha::Opaque { 255 } else { 0 }]) && pool.descriptor(i).unwrap().color == to), Ok(true));
            let bytes: Vec<u8> = (0..64).map(|i| i * 3).collect();
            let (s, t) = (image(&mut pool, d(from, Format::Rgba8), &bytes, ImageState::ShaderRead), image(&mut pool, d(to, Format::Rgba8), &bytes, ImageState::ColorAttachment));
            let mut q = SoftwareQueue::default();
            let done = q.blit_image(&mut pool, s, t, Area::new(0, 0, 4, 3).unwrap(), (0, 1));
            assert_eq!(done, if from.encoding == to.encoding { Ok(1) } else { Err(SubmitError::Colors) });
            // A pass with such a draw is refused before anything else of it is drawn.
            let mut p = PassEncoder::begin(Area::new(0, 0, 1, 1).unwrap(), Load::Clear(0xFFFFFF)).unwrap();
            p.draw_texture(s, Area::new(0, 0, 1, 1).unwrap(), (0, 0, 1, 1), SamplingOptions { blend: TextureBlend::Replace, filter: Filter::Nearest, color_space: ColorSpace::Encoded }).unwrap();
            assert_eq!(q.submit_image_pass(&p.finish(), &mut pool, t).map(|_| ()), done.map(|_| ()));
            let (a, b) = (read(&mut pool, s), read(&mut pool, t));
            for (at, p) in b.chunks(4).enumerate() {
                let own = &bytes[at * 4..][..4];
                let want = if done.is_ok() && at == 0 { &a[..4] } else if done.is_ok() && at >= 4 { &a[(at - 4) * 4..][..4] } else { own };
                assert_eq!((&p[..3], p[3]), (&want[..3], if to.alpha == Alpha::Opaque { 255 } else { want[3] }), "{from:?} to {to:?} at {at}");
            }
        }
    }

    #[test]
    fn eight_bit_light_and_back() {
        for i in 0..=255u8 {
            let v = f64::from(i) / 255.0;
            assert_eq!(SRGB_TO_LINEAR8[i as usize], (light(v) * 255.0).round() as u8, "{i}");
            // The code whose light is nearest.
            let far = |c: u8| (light(f64::from(c) / 255.0) - v).abs();
            assert_eq!(LINEAR8_TO_SRGB[i as usize], (0..=255).min_by(|&a, &b| far(a).total_cmp(&far(b))).unwrap(), "{i}");
        }
        let software = Capabilities::software(1).color;
        assert!(software.linear_light && !software.hdr && !software.wide_gamut && software.channel_bits == 8);
    }
}
