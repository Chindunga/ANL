//! The sizes of a texture: its own, and smaller ones, each half as large as the one before, for where it is seen from far away.
//! A shader that takes one of about as many pixels as it is drawn on neither flickers nor reads more than it needs.
use super::{render::{encode, light}, ColorSpace};
use alloc::{vec, vec::Vec};

/// An image of this size after `n` halvings: a pixel at least in each direction. (Of nothing, nothing.)
pub const fn level_size(size: (u32, u32), n: u32) -> (u32, u32) {
    const fn less(v: u32, n: u32) -> u32 { if v == 0 { return 0; } match v.checked_shr(n) { None | Some(0) => 1, Some(v) => v } }
    (less(size.0, n), less(size.1, n))
}
/// How many sizes there are down to a single pixel, with its own.
pub const fn most_levels(size: (u32, u32)) -> u32 { u32::BITS - (size.0 | size.1).leading_zeros() }
/// The pixels of the first so many sizes together.
pub fn level_pixels(size: (u32, u32), levels: u32) -> u64 { (0..levels.min(u32::BITS)).map(|n| level_size(size, n)).map(|(w, h)| u64::from(w) * u64::from(h)).sum() }

/// Which pixels of a row of `n` become the one at `i` of a row half as long, and how much of each: two, or three where the row is odd.
fn from(n: u32, i: u32) -> [(usize, f32); 3] {
    let (half, i) = (n / 2, i as usize);
    if half == 0 { return [(0, 1.0), (0, 0.0), (0, 0.0)]; }
    if n % 2 == 0 { return [(2 * i, 0.5), (2 * i + 1, 0.5), (0, 0.0)]; }
    let all = n as f32;
    [(2 * i, (half as usize - i) as f32 / all), (2 * i + 1, half as f32 / all), (2 * i + 2, (i + 1) as f32 / all)]
}

/// The next smaller size of an image of `size`, with colours first and alpha last. In [`ColorSpace::Srgb`] the light of its pixels is
/// mixed, as an eye far away would; else the numbers, as is right for a map of anything but colours. What is clear does not colour what is beside it.
/// Of `data` that is not as long as the image: nothing.
pub fn smaller(size: (u32, u32), data: &[u8], space: ColorSpace) -> Vec<u8> {
    if data.len() as u64 != level_pixels(size, 1) * 4 { return Vec::new(); }
    let ((w, h), row) = (level_size(size, 1), size.0 as usize);
    let (as_light, pixels) = (space == ColorSpace::Srgb, data.as_chunks::<4>().0);
    let mut out = vec![0; w as usize * h as usize * 4];
    if pixels.is_empty() { return out; }
    for (i, to) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (across, down) = (from(size.0, i as u32 % w), from(size.1, i as u32 / w));
        // The colours as much as they are seen, the same as they are, and how much is seen.
        let (mut seen, mut plain, mut alpha) = ([0.0f32; 3], [0.0f32; 3], 0.0);
        for (y, b) in down {
            for (x, a) in across {
                let part = a * b;
                if part == 0.0 { continue; }
                let p = pixels[y * row + x];
                let much = part * f32::from(p[3]) / 255.0;
                alpha += much;
                for c in 0..3 {
                    let v = if as_light { light(p[c]) } else { f32::from(p[c]) / 255.0 };
                    seen[c] += v * much;
                    plain[c] += v * part;
                }
            }
        }
        for c in 0..3 {
            let v = if alpha > 0.0 { seen[c] / alpha } else { plain[c] };
            to[c] = if as_light { encode(v) } else { (v.min(1.0) * 255.0 + 0.5) as u8 };
        }
        to[3] = (alpha.min(1.0) * 255.0 + 0.5) as u8;
    }
    out
}
/// All sizes of an image after its own, down to a single pixel.
pub fn all_smaller(size: (u32, u32), data: &[u8], space: ColorSpace) -> Vec<Vec<u8>> {
    let mut all: Vec<Vec<u8>> = Vec::new();
    for n in 1..most_levels(size) {
        let next = smaller(level_size(size, n - 1), all.last().map_or(data, |v| v), space);
        if next.is_empty() { return Vec::new(); }
        all.push(next);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn halves_down_to_one_pixel() {
        assert_eq!((0..most_levels((20, 3))).map(|n| level_size((20, 3), n)).collect::<Vec<_>>(), [(20, 3), (10, 1), (5, 1), (2, 1), (1, 1)]);
        assert_eq!((level_size((7, 7), 40), level_size((0, 5), 1), most_levels((0, 0)), most_levels((1, 1)), most_levels((1 << 14, 1))), ((1, 1), (0, 2), 0, 1, 15));
        assert_eq!((level_pixels((4, 4), 3), level_pixels((4, 4), 1), level_pixels((16384, 16384), 15)), (21, 16, 357_913_941));
    }
    #[test]
    fn a_smaller_one_is_the_mean_of_what_it_shows() {
        // One colour stays as it is, whatever the size, in light and in numbers.
        for space in [ColorSpace::Srgb, ColorSpace::Encoded] {
            for size in [(1, 1), (2, 2), (5, 3), (1, 9), (64, 7)] {
                let all = all_smaller(size, &[7, 130, 255, 90].repeat((size.0 * size.1) as usize), space);
                assert_eq!(all.len() as u32, most_levels(size) - 1);
                assert!(all.iter().flat_map(|l| l.as_chunks::<4>().0).all(|p| *p == [7, 130, 255, 90]), "{size:?}");
            }
        }
        // Black and white: half of the light is the number 188, half of the numbers 128.
        let checks = [[0, 0, 0, 255], [255; 4], [255; 4], [0, 0, 0, 255]].concat();
        assert_eq!(smaller((2, 2), &checks, ColorSpace::Srgb), [188, 188, 188, 255]);
        assert_eq!(smaller((2, 2), &checks, ColorSpace::Encoded), [128, 128, 128, 255]);
        // Red beside clear green stays red, half as much of it; of what is all clear the colour is kept.
        assert_eq!(smaller((2, 1), &[255, 0, 0, 255, 0, 255, 0, 0], ColorSpace::Srgb), [255, 0, 0, 128]);
        assert_eq!(smaller((2, 1), &[200, 0, 0, 0, 100, 0, 0, 0], ColorSpace::Encoded), [150, 0, 0, 0]);
        // Of three, each counts as much: the middle one of five is in both, in halves of what it is.
        assert_eq!(smaller((3, 1), &[0, 0, 0, 255, 90, 0, 0, 255, 180, 0, 0, 255], ColorSpace::Encoded), [90, 0, 0, 255]);
        assert_eq!(smaller((5, 1), &[0, 0, 0, 255, 0, 0, 0, 255, 100, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255], ColorSpace::Encoded), [20, 0, 0, 255, 20, 0, 0, 255]);
    }
    #[test]
    fn of_what_does_not_fit_there_is_nothing() {
        assert!(smaller((2, 2), &[0; 15], ColorSpace::Srgb).is_empty());
        assert!(all_smaller((2, 2), &[0; 4], ColorSpace::Srgb).is_empty());
        assert!(all_smaller((0, 4), &[], ColorSpace::Srgb).is_empty());
    }
}
