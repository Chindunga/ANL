//! Programs as they stand in the system's image: packed (deflate) behind their length. The kernel unpacks one when it starts it
//! or writes it to the disk. Unpacked they made most of the image, which the boot selector and an update take only up to
//! [`crate::updates::SYSTEM_MAX`], and of which the boot volume holds two.
use alloc::boxed::Box;
use alloc::vec::Vec;
use miniz_oxide::inflate::core::{decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF, DecompressorOxide};
use miniz_oxide::inflate::TINFLStatus;

/// The longest that one may be, unpacked.
pub const MAX: usize = 16 << 20;

pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::from((data.len() as u32).to_le_bytes());
    out.extend(miniz_oxide::deflate::compress_to_vec(data, 10));
    out
}

/// None: it is not packed as [`pack`] does it, or there is no memory for it.
pub fn unpack(packed: &[u8]) -> Option<Vec<u8>> {
    let (len, body) = packed.split_first_chunk::<4>()?;
    let len = u32::from_le_bytes(*len) as usize;
    if len > MAX { return None; }
    let mut out = Vec::new();
    out.try_reserve_exact(len).ok()?;
    out.resize(len, 0);
    let (how, read, wrote) = decompress(&mut Box::<DecompressorOxide>::default(), body, &mut out, 0, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
    (how == TINFLStatus::Done && read == body.len() && wrote == len).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_packed_comes_back_and_nothing_else_does() {
        let text: Vec<u8> = (0..200_000u32).map(|i| (i / 7 % 251) as u8).collect();
        for data in [&[][..], b"x", &text] {
            let p = pack(data);
            assert_eq!(unpack(&p).as_deref(), Some(data));
            // One that is cut off, has something behind it, or says another length.
            for cut in [0, 3, p.len() - 1] { assert_eq!(unpack(&p[..cut]), None, "{cut} of {}", p.len()); }
            assert_eq!(unpack(&[&p[..], b"!"].concat()), None);
            for len in [data.len() as u32 + 1, (data.len() as u32).wrapping_sub(1), u32::MAX] {
                let mut p = p.clone();
                p[..4].copy_from_slice(&len.to_le_bytes());
                assert_eq!(unpack(&p), None, "{len}");
            }
        }
        assert!(pack(&text).len() < text.len() / 20);
    }
}
