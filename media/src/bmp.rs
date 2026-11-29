//! Bounded decoder for uncompressed Windows BMP (24/32-bit BGR/BGRX).
use crate::{Error, Image, Result};
use alloc::{string::String, vec};

pub fn decode(b: &[u8]) -> Result<Image> {
    if !b.starts_with(b"BM") { return Err(Error::Format("not a BMP")); }
    let word = |i| b.get(i..i + 4).map(|v| u32::from_le_bytes(v.try_into().unwrap())).ok_or(Error::Truncated);
    let offset = word(10)? as usize;
    let dib = word(14)? as usize;
    let w = word(18)? as i32;
    let signed_h = word(22)? as i32;
    let h = signed_h.unsigned_abs() as usize;
    let fields = word(26)?;
    let depth = (fields >> 16) as usize;
    if dib < 40 || fields & 0xffff != 1 || !matches!(depth, 24 | 32) || word(30)? != 0 {
        return Err(Error::Unsupported(String::from("BMP must be uncompressed 24-bit BGR or 32-bit BGRX")));
    }
    if w <= 0 || w > 4096 || h == 0 || h > 4096 || (w as usize) * h > 12_000_000 {
        return Err(Error::Format("BMP dimensions exceed the Player limit"));
    }
    if offset.checked_sub(14).is_none_or(|available| available < dib) { return Err(Error::Format("invalid BMP pixel offset")); }
    let w = w as usize;
    let bytes = depth / 8;
    let stride = (w * bytes + 3) & !3;
    let pixels = b.get(offset..offset.checked_add(stride * h).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?;
    let mut px = vec![0; w * h];
    for (y, row) in px.chunks_exact_mut(w).enumerate() {
        let src = if signed_h < 0 { y } else { h - 1 - y } * stride;
        for (x, dest) in row.iter_mut().enumerate() {
            let i = src + x * bytes;
            *dest = u32::from(pixels[i]) | (u32::from(pixels[i + 1]) << 8) | (u32::from(pixels[i + 2]) << 16);
        }
    }
    Ok(Image { w: w as u32, h: h as u32, px })
}
