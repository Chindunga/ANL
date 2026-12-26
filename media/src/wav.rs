//! RIFF WAVE: PCM 8/16/24/32-bit, IEEE float 32, WAVE_FORMAT_EXTENSIBLE; also RF64, for files over 4 GiB.
use crate::source::{Pieces, Source};
use crate::{Error, Result};
use alloc::format;
use alloc::vec::Vec;

pub(crate) fn le16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
pub(crate) fn le32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }

/// A RIFF chunk: its name, where its content begins and where it ends.
pub(crate) type Chunk = ([u8; 4], u64, u64);
/// Walks the RIFF chunks between `start` and `end`, `most` of them at most.
pub(crate) fn chunks(file: &dyn Source, start: u64, end: u64, most: usize) -> Result<Vec<Chunk>> {
    let mut out = Vec::new();
    let mut o = start;
    let end = end.min(file.len());
    while o.saturating_add(8) <= end && out.len() < most {
        let mut h = [0; 8];
        file.read(o, &mut h)?;
        let len = le32(&h, 4) as u64;
        let body = o + 8;
        out.push(([h[0], h[1], h[2], h[3]], body, (body + len).min(end)));
        o = body + len + (len & 1);
    }
    Ok(out)
}

/// Sound as it is: no codec.
pub struct Pcm {
    track: Pieces,
    tag: u16,
    bits: u16,
    pub rate: u32,
    pub channels: u16,
    /// The next sample (of one channel).
    next: u64,
}
/// Samples read at a time.
const BLOCK: usize = 4096;

impl Pcm {
    /// `fmt` is a WAVEFORMATEX.
    pub fn open(fmt: &[u8], track: Pieces) -> Result<Pcm> {
        if fmt.len() < 16 { return Err(Error::Format("short fmt chunk")); }
        let mut tag = le16(fmt, 0);
        let (channels, rate, bits) = (le16(fmt, 2), le32(fmt, 4), le16(fmt, 14));
        if tag == 0xFFFE && fmt.len() >= 26 { tag = le16(fmt, 24); }
        if channels == 0 || channels > 8 || rate == 0 || rate > 384_000 { return Err(Error::Format("bad WAV format")); }
        if !matches!((tag, bits), (1, 8 | 16 | 24 | 32) | (3, 32)) { return Err(Error::Unsupported(format!("WAV format tag {:#x}, {} bits", tag, bits))); }
        Ok(Pcm { track, tag, bits, rate, channels, next: 0 })
    }
    pub fn codec(&self) -> &'static str { match (self.tag, self.bits) { (3, _) => "PCM float 32", (_, 8) => "PCM 8-bit", (_, 24) => "PCM 24-bit", (_, 32) => "PCM 32-bit", _ => "PCM 16-bit" } }
    /// Bytes of a sample of every channel.
    fn width(&self) -> usize { self.channels as usize * self.bits as usize / 8 }
    pub fn total(&self) -> u64 { self.track.len() / self.width() as u64 }
    pub fn seek(&mut self, sample: u64) { self.next = sample.min(self.total()); }

    /// Adds the next samples to `out`, left and right; false at the end.
    pub fn more(&mut self, file: &dyn Source, out: &mut Vec<[i16; 2]>) -> Result<bool> {
        let (w, one) = (self.width(), self.bits as usize / 8);
        let n = (self.total() - self.next).min(BLOCK as u64) as usize;
        if n == 0 { return Ok(false); }
        let mut b = alloc::vec![0; n * w];
        self.track.read(file, self.next * w as u64, &mut b)?;
        self.next += n as u64;
        let float = self.tag == 3;
        let sample = |c: &[u8]| match one {
            1 => ((c[0] as i16) - 128) << 8,
            2 => i16::from_le_bytes([c[0], c[1]]),
            3 => i16::from_le_bytes([c[1], c[2]]),
            _ if float => (f32::from_le_bytes([c[0], c[1], c[2], c[3]]).clamp(-1.0, 1.0) * 32767.0) as i16,
            _ => i16::from_le_bytes([c[2], c[3]]),
        };
        // Channels after front left and right are left out; one alone is both.
        let right = if self.channels == 1 { 0 } else { one };
        out.extend(b.chunks_exact(w).map(|f| [sample(f), sample(&f[right..])]));
        Ok(true)
    }
}

/// Chunks looked at before the sound.
const CHUNKS_MAX: usize = 1000;

pub fn open(file: &dyn Source) -> Result<Pcm> {
    let mut h = [0; 12];
    file.read(0, &mut h).map_err(|_| Error::Format("not a WAV file"))?;
    let long = &h[..4] == b"RF64";
    if !(long || &h[..4] == b"RIFF") || &h[8..] != b"WAVE" { return Err(Error::Format("not a WAV file")); }
    let cs = chunks(file, 12, file.len(), CHUNKS_MAX)?;
    let find = |id: &[u8; 4]| cs.iter().find(|c| &c.0 == id);
    let fmt = find(b"fmt ").ok_or(Error::Format("no fmt chunk"))?;
    let &(_, data, mut end) = find(b"data").ok_or(Error::Format("no data chunk"))?;
    if let (true, Some(&(_, at, stop))) = (long, find(b"ds64")) {
        // The lengths that 32 bits cannot hold.
        if stop - at >= 24 { let b = file.bytes(at + 8, 8)?; end = data.saturating_add(u64::from_le_bytes(b.try_into().unwrap())).min(file.len()); }
    }
    Pcm::open(&file.bytes(fmt.1, (fmt.2 - fmt.1).min(64) as usize)?, Pieces::one(data, end - data))
}
