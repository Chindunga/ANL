//! AAC-LC in MP4, a packet at a time.
use crate::source::Source;
use crate::{mp4, Error, Result};
use alloc::boxed::Box;
use alloc::vec::Vec;
use aurora_aac::decode::Decoder;

pub struct Aac {
    track: mp4::Audio,
    decoder: Option<Box<Decoder>>,
    packet: usize,
    /// Samples (of one channel) not to be given out, and how many may be after that.
    skip: u64,
    left: u64,
    bytes: Vec<u8>,
}

impl Aac {
    pub(crate) fn new(track: mp4::Audio) -> Aac {
        let (skip, left) = (track.trim, track.frames);
        Aac { track, decoder: None, packet: 0, skip, left, bytes: Vec::new() }
    }
    pub fn source(&self) -> (u32, u16) { (self.track.config.sample_rate, self.track.config.channel_config.into()) }
    pub fn total(&self) -> u64 { self.track.frames }

    pub fn seek(&mut self, sample: u64) {
        let sample = sample.min(self.track.frames);
        let (at, len) = (self.track.trim + sample, self.track.config.frame_length as u64);
        // A packet's sound begins in the one before it.
        self.packet = (at / len).saturating_sub(2) as usize;
        self.skip = at - self.packet as u64 * len;
        self.left = self.track.frames - sample;
        self.decoder = None;
    }

    /// Adds the next samples to `out`, left and right; false at the end.
    pub fn more(&mut self, file: &dyn Source, out: &mut Vec<[i16; 2]>) -> Result<bool> {
        let err = || Error::Format("invalid or unsupported AAC-LC packet");
        let (rate, channels) = self.source();
        while self.left > 0 {
            let Some((at, len)) = self.track.packets.get(self.packet) else { return Ok(false) };
            self.bytes.resize(len as usize, 0);
            file.read(at, &mut self.bytes)?;
            if self.decoder.is_none() { self.decoder = Some(Box::new(Decoder::with_stream_config(self.track.config.clone()).map_err(|_| err())?)); }
            let pcm = self.decoder.as_mut().unwrap().decode(&self.bytes, None).map_err(|_| err())?;
            if pcm.sample_rate != rate || pcm.channels != channels || pcm.frames() != self.track.config.frame_length || pcm.samples.len() != pcm.frames() * channels as usize { return Err(err()); }
            self.packet += 1;
            let ch = channels as usize;
            let skip = self.skip.min(pcm.frames() as u64) as usize;
            self.skip -= skip as u64;
            let give = ((pcm.frames() - skip) as u64).min(self.left) as usize;
            self.left -= give as u64;
            if give == 0 { continue; }
            let s = |x: f32| libm::roundf(x * 32768.0) as i16;
            out.extend(pcm.samples[skip * ch..(skip + give) * ch].chunks_exact(ch).map(|c| [s(c[0]), s(c[ch - 1])]));
            return Ok(true);
        }
        Ok(false)
    }
}
