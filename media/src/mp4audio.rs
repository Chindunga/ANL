//! Pull-based AAC-LC to interleaved stereo at the HDA clock rate.
//! Keep two AAC decode frames and bounded output history for DMA pause/resume.
use crate::{mp4, Error, Result, RATE};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use aurora_aac::decode::Decoder;
use aurora_aac::DecodedAudio;

pub const QUEUE_PAGES: usize = 24;
// Queued DMA plus two pages for read granularity, all in interleaved samples.
const HISTORY_SAMPLES: usize = (QUEUE_PAGES + 2) * 2048;

pub struct Stream {
    spec: mp4::Audio,
    decoder: Option<Box<Decoder>>,
    packet: usize,
    base: u64,
    current: Option<DecodedAudio>,
    next: Option<DecodedAudio>,
    out: u64,
    read_sample: u64,
    history: VecDeque<i16>,
    failed: bool,
}

impl Stream {
    pub(crate) fn new(spec: mp4::Audio) -> Self {
        Self { spec, decoder: None, packet: 0, base: 0, current: None, next: None, out: 0,
            read_sample: 0, history: VecDeque::new(), failed: false }
    }

    pub fn source(&self) -> (u32, u16) {
        (self.spec.config.sample_rate, self.spec.config.channel_config.into())
    }

    fn frames48(&self) -> u64 {
        self.spec.delay48 + (self.spec.frames * u64::from(RATE)).div_ceil(u64::from(self.source().0))
    }

    pub fn duration_ms(&self) -> u64 { (self.frames48() * 1000).div_ceil(u64::from(RATE)) }

    pub fn rewind(&mut self) {
        self.decoder = None;
        self.packet = 0;
        self.base = 0;
        self.current = None;
        self.next = None;
        self.out = 0;
        self.read_sample = 0;
        self.history.clear();
        self.failed = false;
    }

    /// Refill from the last frame actually consumed by the sound card.
    pub fn resume_at(&mut self, frame: u64) -> bool {
        let sample = frame.min(self.frames48()) * 2;
        let head = self.out * 2 - self.history.len() as u64;
        if self.failed || sample < head || sample > self.out * 2 { return false; }
        self.read_sample = sample;
        true
    }

    fn packet(&mut self, file: &[u8]) -> Result<DecodedAudio> {
        let err = || Error::Format("invalid or unsupported AAC-LC packet");
        let (rate, channels) = self.source();
        let range = self.spec.packets.get(self.packet).ok_or_else(err)?.clone();
        if self.decoder.is_none() {
            self.decoder = Some(Box::new(Decoder::with_stream_config(self.spec.config.clone()).map_err(|_| err())?));
        }
        let pcm = self.decoder.as_mut().unwrap().decode(file.get(range).ok_or(Error::Truncated)?, None)
            .map_err(|_| err())?;
        if pcm.sample_rate != rate || pcm.channels != channels || pcm.frames() != self.spec.config.frame_length
            || pcm.samples.len() != pcm.frames() * usize::from(channels) { return Err(err()); }
        self.packet += 1;
        Ok(pcm)
    }

    pub fn read(&mut self, file: &[u8], dst: &mut [i16]) -> Result<usize> {
        if self.failed { return Err(Error::Format("AAC track decode previously failed")); }
        let head = self.out * 2 - self.history.len() as u64;
        let n = ((self.out * 2 - self.read_sample) as usize).min(dst.len() & !1);
        let at = (self.read_sample - head) as usize;
        for (out, &sample) in dst[..n].iter_mut().zip(self.history.iter().skip(at)) { *out = sample; }
        self.read_sample += n as u64;
        if n == dst.len() & !1 { return Ok(n); }
        let written = self.decode(file, &mut dst[n..]).map_err(|e| { self.failed = true; e })?;
        let drop = (self.history.len() + written).saturating_sub(HISTORY_SAMPLES).min(self.history.len());
        self.history.drain(..drop);
        self.history.extend(dst[n..n + written].iter().rev().take(HISTORY_SAMPLES).rev().copied());
        self.read_sample += written as u64;
        Ok(n + written)
    }

    fn decode(&mut self, file: &[u8], dst: &mut [i16]) -> Result<usize> {
        let (rate, channels) = self.source();
        let end = self.frames48();
        let frame = self.spec.config.frame_length as u64;
        let mut n = 0;
        for pair in dst.chunks_exact_mut(2) {
            if self.out == end { break; }
            if self.out < self.spec.delay48 {
                pair.fill(0);
            } else {
                let numer = (self.out - self.spec.delay48) * u64::from(rate);
                let at = self.spec.trim + numer / u64::from(RATE);
                let frac = (numer % u64::from(RATE)) as f32 / RATE as f32;
                if self.current.is_none() { self.current = Some(self.packet(file)?); }
                while at >= self.base + frame {
                    self.current = match self.next.take() { Some(p) => Some(p), None => Some(self.packet(file)?) };
                    self.base += frame;
                }
                let local = (at - self.base) as usize;
                let another = frac != 0.0 && at + 1 < self.spec.trim + self.spec.frames;
                if another && local + 1 == frame as usize && self.next.is_none() {
                    self.next = Some(self.packet(file)?);
                }
                let pcm = &self.current.as_ref().unwrap().samples;
                let ch = usize::from(channels);
                for (c, out) in pair.iter_mut().enumerate() {
                    let c = c.min(ch - 1);
                    let a = pcm[local * ch + c];
                    let b = if !another { a } else if local + 1 < frame as usize {
                        pcm[(local + 1) * ch + c]
                    } else { self.next.as_ref().unwrap().samples[c] };
                    *out = (libm::roundf((a + (b - a) * frac) * 32768.0)) as i16;
                }
            }
            self.out += 1;
            n += 2;
        }
        Ok(n)
    }
}
