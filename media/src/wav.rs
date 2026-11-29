//! RIFF WAVE: PCM 8/16/24/32-bit, IEEE float 32, WAVE_FORMAT_EXTENSIBLE.
use crate::{Error, Pcm, Result};
use alloc::format;
use alloc::vec::Vec;

fn le16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
fn le32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }

/// Walks RIFF chunks in `b[start..end]`: (id, body).
pub(crate) fn chunks(b: &[u8], start: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut o = start;
    let end = end.min(b.len());
    while o + 8 <= end {
        let id = [b[o], b[o + 1], b[o + 2], b[o + 3]];
        let len = le32(b, o + 4) as usize;
        let body = o + 8;
        let stop = body.saturating_add(len).min(end);
        out.push((id, body, stop));
        o = body.saturating_add(len + (len & 1));
    }
    out
}

/// Converts interleaved PCM in `fmt` (WAVEFORMATEX) to 16-bit.
pub(crate) fn pcm_from(fmt: &[u8], data: &[u8]) -> Result<(Pcm, &'static str)> {
    if fmt.len() < 16 { return Err(Error::Format("short fmt chunk")); }
    let mut tag = le16(fmt, 0);
    let channels = le16(fmt, 2);
    let rate = le32(fmt, 4);
    let bits = le16(fmt, 14);
    if tag == 0xFFFE && fmt.len() >= 26 { tag = le16(fmt, 24); }
    if channels == 0 || channels > 8 || rate == 0 || rate > 384_000 { return Err(Error::Format("bad WAV format")); }
    let samples: Vec<i16> = match (tag, bits) {
        (1, 8) => data.iter().map(|&x| ((x as i16) - 128) << 8).collect(),
        (1, 16) => data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect(),
        (1, 24) => data.chunks_exact(3).map(|c| i16::from_le_bytes([c[1], c[2]])).collect(),
        (1, 32) => data.chunks_exact(4).map(|c| (i32::from_le_bytes([c[0], c[1], c[2], c[3]]) >> 16) as i16).collect(),
        (3, 32) => data.chunks_exact(4).map(|c| {
            let f = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            (f.clamp(-1.0, 1.0) * 32767.0) as i16
        }).collect(),
        _ => return Err(Error::Unsupported(format!("WAV format tag {:#x}, {} bits", tag, bits))),
    };
    let codec = match (tag, bits) { (3, _) => "PCM float 32", (_, 8) => "PCM 8-bit", (_, 24) => "PCM 24-bit", (_, 32) => "PCM 32-bit", _ => "PCM 16-bit" };
    let n = samples.len() / channels as usize * channels as usize;
    let mut samples = samples; samples.truncate(n);
    Ok((Pcm { rate, channels, samples }, codec))
}

pub fn decode(b: &[u8]) -> Result<(Pcm, &'static str)> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" { return Err(Error::Format("not a WAV file")); }
    let cs = chunks(b, 12, b.len());
    let fmt = cs.iter().find(|c| &c.0 == b"fmt ").ok_or(Error::Format("no fmt chunk"))?;
    let data = cs.iter().find(|c| &c.0 == b"data").ok_or(Error::Format("no data chunk"))?;
    pcm_from(&b[fmt.1..fmt.2], &b[data.1..data.2])
}
