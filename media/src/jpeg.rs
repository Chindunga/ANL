//! JPEG (baseline and progressive) through zune-jpeg (MIT OR Apache-2.0 OR
//! Zlib, https://github.com/etemesi254/zune-image). Motion JPEG frames in AVI
//! often leave out the Huffman tables; the standard ones (ITU T.81 K.3) are
//! inserted when no DHT segment is present.
use crate::{Error, Image, Result};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;

const DHT: &[u8] = &[
    0xFF, 0xC4, 0x01, 0xA2,
    0x00, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
    0x10, 0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D,
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7,
    0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5,
    0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2,
    0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0xFA,
    0x01, 0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11,
    0x11, 0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77,
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0,
    0x15, 0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26,
    0x27, 0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5,
    0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3,
    0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA,
    0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0xFA,
];

/// True if the JPEG has its own Huffman tables before the first scan.
fn has_dht(b: &[u8]) -> bool {
    let mut o = 2;
    while o + 4 <= b.len() && b[o] == 0xFF {
        let m = b[o + 1];
        if m == 0xC4 { return true; }
        if m == 0xDA { return false; }
        o += 2 + u16::from_be_bytes([b[o + 2], b[o + 3]]) as usize;
    }
    false
}

/// Whether every frame header uses a sampling layout the decoder handles: one component, or three whose
/// two chroma components match and whose luma is sampled 1 or 2 times as finely each way (4:4:4, 4:2:2,
/// 4:4:0, 4:2:0). The factors count relative to each other: every component at 1x2, as ffmpeg's Motion JPEG
/// writes for some sources, is 4:4:4. zune-jpeg 0.4 asserts (stops the kernel) on some others, such as
/// chroma sampled more finely than luma.
fn sampling_supported(b: &[u8]) -> bool {
    // Every frame-header marker anywhere in the file, since the decoder resynchronises on markers after
    // stray bytes. Entropy-coded data cannot hold one (0xFF there is followed by 0x00 or a restart marker).
    for o in 0..b.len().saturating_sub(1) {
        let m = b[o + 1];
        if b[o] != 0xFF || !matches!(m, 0xC0..=0xCF) || matches!(m, 0xC4 | 0xC8 | 0xCC) { continue; }
        let Some(seg) = b.get(o + 4..) else { return false };
        let Some(&n) = seg.get(5) else { return false };
        let f = |i: usize| seg.get(6 + 3 * i + 1).map(|&x| (x >> 4, x & 15));
        let ok = match n {
            1 => f(0).is_some(),
            3 => match (f(0), f(1), f(2)) {
                (Some((yh, yv)), Some(c), Some(c2)) if c == c2 && (1..=2).contains(&c.0) && (1..=2).contains(&c.1) && yh <= 2 && yv <= 2 => {
                    (yh == c.0 || yh == 2 * c.0) && (yv == c.1 || yv == 2 * c.1)
                }
                _ => false,
            },
            _ => false,
        };
        if !ok { return false; }
    }
    true
}

pub fn decode(b: &[u8]) -> Result<Image> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 { return Err(Error::Format("not a JPEG")); }
    // Reject incomplete frames before handing entropy data to the decoder.
    // AVI may pad a frame after EOI, so the marker need not be the last pair.
    if !b.windows(2).any(|w| w == [0xff, 0xd9]) { return Err(Error::Truncated); }
    if !sampling_supported(b) { return Err(Error::Unsupported(String::from("JPEG: this colour sampling layout is not supported"))); }
    let fixed: Vec<u8>;
    let data = if has_dht(b) { b } else {
        let mut v = Vec::with_capacity(b.len() + DHT.len());
        v.extend_from_slice(&b[..2]); v.extend_from_slice(DHT); v.extend_from_slice(&b[2..]);
        fixed = v; &fixed
    };
    let opts = DecoderOptions::new_fast().jpeg_set_out_colorspace(ColorSpace::RGB).set_max_width(4096).set_max_height(4096);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(data, opts);
    d.decode_headers().map_err(|e| Error::Unsupported(format!("JPEG: {:?}", e)))?;
    let info = d.info().ok_or(Error::Format("JPEG without a frame header"))?;
    if usize::from(info.width) * usize::from(info.height) > 12_000_000 {
        return Err(Error::Format("JPEG dimensions exceed the Player limit"));
    }
    let rgb = d.decode().map_err(|e| Error::Unsupported(format!("JPEG: {:?}", e)))?;
    let (w, h) = (info.width as u32, info.height as u32);
    if rgb.len() < (w * h * 3) as usize { return Err(Error::Truncated); }
    let px = rgb.chunks_exact(3).take((w * h) as usize).map(|c| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect();
    Ok(Image { w, h, px })
}

#[cfg(test)]
mod tests {
    use super::sampling_supported;

    /// A frame header (SOF0) with three components at these sampling factors (high nibble horizontal).
    fn sof(f: [u8; 3]) -> [u8; 19] {
        [0xFF, 0xC0, 0, 17, 8, 0, 240, 1, 64, 3, 1, f[0], 0, 2, f[1], 1, 3, f[2], 1]
    }

    #[test]
    fn incomplete_progressive_frames_stop_before_decode() {
        // Recorded media timeout cases, with the fuzzer's selector bytes removed.
        for frame in [
            &[
                255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 2, 0, 0, 1, 6, 1, 0, 0,
                49, 48, 50, 0, 255, 219, 0, 67, 0, 8, 4, 4, 4, 4, 4, 5, 66, 77, 40, 9,
                96, 3, 9, 6, 7, 1, 0, 0, 0, 0, 0, 2, 1, 3, 5, 4, 0, 18, 17, 7,
                6, 68, 195, 70, 133, 131, 34, 196, 20, 19, 51, 49, 33, 65, 98, 38, 138, 148, 34, 53,
                130, 49, 230, 230, 230, 52, 23, 36, 100, 83, 118, 82, 98, 129, 55, 255, 194, 0, 17, 8,
                0, 24, 0, 32, 3, 1, 18, 0, 2, 18, 0, 3, 18, 0, 255, 218, 0, 12, 3, 1,
                0, 2, 17, 3, 17, 0, 0, 0, 0, 0, 3, 18, 0, 255, 218, 0, 12, 3, 1, 0,
                2, 17, 3, 17, 0, 0, 0, 0, 0, 0, 0, 0, 255, 16, 97, 0, 231, 217, 134, 254,
                64, 90, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253, 253,
                253, 253, 253, 253, 253, 253, 0, 73, 110, 102, 111, 0, 0, 0, 15, 0, 0, 0, 9, 0,
                0, 8, 14, 0, 48, 48, 48, 48, 48, 48, 48, 48, 48, 255, 255, 255, 255, 255, 255, 255,
                255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
                255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
                255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
                255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
                255, 255, 255, 255, 255, 255, 209, 255, 255, 255, 255, 255, 255, 255, 255, 48, 48, 74, 74, 74,
                74, 74, 74, 74, 74, 74, 74, 74, 100, 100, 100, 100, 100, 100, 37, 100, 100, 100, 100, 100,
                126, 34, 0, 0, 0, 0, 0, 0, 0, 126, 126, 152, 152, 152, 152, 152, 152, 152, 152, 152,
                152, 178, 178, 178, 178, 152, 178, 178, 178, 178, 178, 178, 178, 204, 204, 204, 204, 204, 204, 92,
                202, 37, 14, 180, 62, 129, 215, 81, 17, 52, 205, 81, 166, 233, 133, 239, 42, 112, 60, 112,
                145, 100, 252, 11, 106, 208, 199, 48, 228, 57, 151, 79, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 6, 0, 0, 5, 7, 1, 1, 1, 0, 2, 68, 75, 18, 157, 225, 0, 0, 0,
            ][..],
            &[
                255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1, 2, 0, 0, 1, 1, 0, 0, 8,
                9, 0, 0, 0, 76, 97, 118, 64, 2, 0, 0, 51, 49, 46, 49, 48, 50, 0, 255, 219,
                0, 67, 0, 8, 4, 4, 4, 4, 4, 52, 33, 34, 65, 23, 181, 21, 82, 53, 180, 198,
                8, 9, 3, 9, 6, 7, 1, 0, 0, 0, 0, 0, 0, 2, 1, 3, 5, 4, 0, 18,
                17, 7, 6, 68, 195, 70, 133, 131, 34, 196, 20, 19, 51, 50, 33, 65, 98, 38, 138, 148,
                34, 53, 130, 49, 230, 230, 230, 52, 23, 36, 100, 83, 118, 82, 98, 129, 51, 255, 194, 0,
                17, 8, 0, 24, 0, 32, 3, 1, 18, 0, 2, 18, 0, 3, 18, 0, 255, 218, 0, 12,
                3, 1, 0, 2, 17, 3, 17, 0, 0, 1, 0, 0, 8, 244, 244, 244, 244, 244, 255, 255,
                211, 212, 254, 244, 101, 29, 245, 223, 224, 112, 66, 49, 240, 23, 12, 225, 155, 123, 10, 6,
                109, 1, 182, 113, 40, 7, 104, 0, 235, 126, 9, 104, 132, 150, 95, 102, 238, 43, 203, 29,
                252, 213, 88, 246, 93, 14, 253, 202, 225, 214, 163, 211, 140, 148, 193, 217, 45, 43, 88, 157,
                109, 21, 80, 222, 83, 178, 168, 34, 167, 116, 55, 22, 185, 34, 214, 179, 192, 124, 22, 170,
                170, 185, 170, 170, 216, 102, 170, 171, 255, 0, 85, 111, 228, 197, 217, 155, 223, 34, 234, 56,
                69, 134, 37, 255, 255, 255, 255, 255, 255, 255, 255, 255, 121, 134, 26, 109, 134, 89, 9, 102,
                154, 105, 160, 22, 219, 105, 176, 67, 16, 0, 1, 68, 17, 1, 20, 68, 39, 17, 20, 68,
                68, 75, 18, 157, 225, 140, 175, 99, 156, 163, 69, 245, 203, 75, 73, 75, 97, 137, 89, 86,
                90, 150, 97, 134, 231, 217, 97, 134, 64, 90, 101, 150, 155, 25, 49, 6, 219, 108, 17, 0,
                0, 5, 16, 64, 5, 17, 5, 8, 8, 8, 7, 7, 7, 6, 6, 7, 7, 8, 8, 8,
                8, 9, 9, 9, 8, 8, 8, 8, 29, 10, 79, 103, 103, 83, 0, 6, 164, 94, 1, 164,
                213, 96, 105, 9, 80, 25, 88, 168, 1, 64, 241, 64, 17, 114, 225, 125, 54, 127, 183, 57,
                244, 253, 103, 180, 139, 177, 249, 134, 87, 94, 194, 228, 152, 241, 205, 177, 189, 242, 139, 92,
                101, 46, 217, 123, 238, 115, 111, 203, 27, 176, 130, 99, 24, 155, 200, 246, 101, 8, 81, 145,
                75, 166, 7, 92, 0, 200, 170, 180, 100, 197, 230, 90, 136, 104, 14, 230, 243, 232, 96, 0,
                255, 0, 0,
            ][..],
        ] {
            assert!(matches!(super::decode(frame), Err(super::Error::Truncated)));
        }
    }

    #[test]
    fn sampling_layouts() {
        // 4:4:4, 4:2:2, 4:2:0, 4:4:0.
        for f in [[0x11, 0x11, 0x11], [0x21, 0x11, 0x11], [0x22, 0x11, 0x11], [0x12, 0x11, 0x11]] { assert!(sampling_supported(&sof(f)), "{:x?}", f); }
        // Every component at 1x2 (ffmpeg's Motion JPEG for some sources) is 4:4:4; 2x2 everywhere too.
        assert!(sampling_supported(&sof([0x12, 0x12, 0x12])));
        assert!(sampling_supported(&sof([0x22, 0x22, 0x22])));
        // Factors above 2 stay refused, even where the proportions would fit.
        assert!(!sampling_supported(&sof([0x24, 0x12, 0x12])));
        // Chroma finer than luma, chroma components that differ, or luma 3 times chroma: refused.
        assert!(!sampling_supported(&sof([0x11, 0x22, 0x22])));
        assert!(!sampling_supported(&sof([0x22, 0x11, 0x21])));
        assert!(!sampling_supported(&sof([0x31, 0x11, 0x11])));
        assert!(!sampling_supported(&sof([0x22, 0x00, 0x00])));
    }
}
