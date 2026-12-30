//! Numbers of 16 bits, as an image of [`super::Format::Rgba16F`] has them: a sign, 5 bits for the size and 10 for the number, which
//! makes 11 that count. From 0 to 1 there are 15361 of them, closest where it is dark, and they go on to 65504.

/// The nearest one; of two, the even one. What is more than there is becomes infinite, and what is no number stays none.
#[inline]
pub fn to_half(v: f32) -> u16 {
    let bits = v.to_bits();
    let (sign, a) = ((bits >> 16) as u16 & 0x8000, bits & 0x7FFF_FFFF);
    sign | match a {
        // Below the least whose first digit is not said, they are all as far apart.
        0..0x3880_0000 => libm::rintf(f32::from_bits(a) * 16_777_216.0) as u16,
        0x3880_0000..0x477F_F000 => ((a + 0xFFF + (a >> 13 & 1) - (112 << 23)) >> 13) as u16,
        0x477F_F000..=0x7F80_0000 => 0x7C00,
        _ => 0x7E00,
    }
}
/// The same number.
#[inline]
pub fn from_half(v: u16) -> f32 {
    let (sign, exp, part) = (u32::from(v >> 15) << 31, u32::from(v >> 10) & 31, u32::from(v) & 1023);
    match exp {
        0 => { let m = part as f32 / 16_777_216.0; if sign != 0 { -m } else { m } }
        31 => f32::from_bits(sign | 0x7F80_0000 | part << 13),
        _ => f32::from_bits(sign | (exp + 112) << 23 | part << 13),
    }
}
/// A pixel: red, green, blue, alpha.
#[inline]
pub fn pixel(v: [f32; 4]) -> [u8; 8] {
    let mut p = [0; 8];
    for (to, v) in p.as_chunks_mut().0.iter_mut().zip(v) { *to = to_half(v).to_le_bytes(); }
    p
}
/// Its numbers.
#[inline]
pub fn numbers(p: &[u8; 8]) -> [f32; 4] { core::array::from_fn(|i| from_half(u16::from_le_bytes([p[2 * i], p[2 * i + 1]]))) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_half_comes_back() {
        for v in 0..=u16::MAX {
            let f = from_half(v);
            if f.is_nan() { assert_eq!((v & 0x7C00, to_half(f) & 0x7E00), (0x7C00, 0x7E00), "{v:#x}"); } else { assert_eq!(to_half(f), v, "{v:#x}"); }
        }
        for (v, f) in [(0x3C00, 1.0), (0xC000, -2.0), (0x7BFF, 65504.0), (0x3555, 0.333_251_95), (1, 5.960_464_5e-8), (0x0400, 6.103_515_6e-5), (0x7C00, f32::INFINITY), (0xFC00, f32::NEG_INFINITY)] { assert_eq!(from_half(v), f, "{v:#x}"); }
    }
    /// Between two neighbours the nearer one, and in the middle the even one.
    #[test]
    fn the_nearest_one_is_taken() {
        for v in 0..0x7BFF_u16 {
            let (a, b) = (from_half(v), from_half(v + 1));
            let middle = (a + b) / 2.0;
            let up = f32::from_bits(middle.to_bits() + 1);
            let down = f32::from_bits(middle.to_bits() - 1);
            assert_eq!([down, middle, up].map(to_half), [v, v + (v & 1), v + 1], "{v:#x}");
            assert_eq!([down, middle, up].map(|v| to_half(-v)), [v, v + (v & 1), v + 1].map(|v| v | 0x8000), "{v:#x}");
        }
        assert_eq!([65519.9, 65520.0, 1.0e30, f32::MIN_POSITIVE, 1.0e-45, -0.0].map(to_half), [0x7BFF, 0x7C00, 0x7C00, 0, 0, 0x8000]);
    }
    #[test]
    fn a_pixel_has_red_first() {
        assert_eq!(pixel([1.0, 0.0, -2.0, 0.5]), [0, 0x3C, 0, 0, 0, 0xC0, 0, 0x38]);
        assert_eq!(numbers(&[0, 0x3C, 0, 0, 0, 0xC0, 0, 0x38]), [1.0, 0.0, -2.0, 0.5]);
    }
}
