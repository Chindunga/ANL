//! AuroraOS media layer (`no_std` + `alloc`, linked into the kernel).
//!
//! * Containers: RIFF WAVE, RIFF AVI (MJPEG video, PCM or MP3 audio), raw MP3.
//! * Codecs: PCM (8/16/24/32-bit integer, 32-bit float), MP3 / MP2 / MP1
//!   (nanomp3, a pure-Rust port of minimp3), baseline and progressive JPEG
//!   (zune-jpeg) for Motion JPEG frames.
//! * Output: 48 kHz stereo 16-bit PCM, the format the HD Audio driver plays.
//! * [`sync::AvSync`]: video frames are presented against the audio clock
//!   (samples the sound card has played); late frames are dropped, never
//!   shown out of time.
#![no_std]
extern crate alloc;

pub mod avi;
pub mod jpeg;
pub mod mp3;
pub mod resample;
pub mod sync;
pub mod wav;

use alloc::string::String;
use alloc::vec::Vec;

/// Output rate of the mixer and the sound card.
pub const RATE: u32 = 48_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error { Format(&'static str), Unsupported(String), Truncated }
pub type Result<T> = core::result::Result<T, Error>;

/// Decoded audio: interleaved signed 16-bit samples.
#[derive(Clone, Debug, Default)]
pub struct Pcm { pub rate: u32, pub channels: u16, pub samples: Vec<i16> }
impl Pcm {
    pub fn frames(&self) -> usize { if self.channels == 0 { 0 } else { self.samples.len() / self.channels as usize } }
    pub fn duration_ms(&self) -> u64 { if self.rate == 0 { 0 } else { self.frames() as u64 * 1000 / self.rate as u64 } }
}

/// A decoded picture, 0x00RRGGBB per pixel.
#[derive(Clone, Debug)]
pub struct Image { pub w: u32, pub h: u32, pub px: Vec<u32> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Wav, Mp3, Avi }

/// What a file holds, from its first bytes (the name is a fallback).
pub fn probe(b: &[u8], name: &str) -> Option<Kind> {
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE" { return Some(Kind::Wav); }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"AVI " { return Some(Kind::Avi); }
    let lower = name.to_ascii_lowercase();
    if b.starts_with(b"ID3") || lower.ends_with(".mp3") || (b.len() > 2 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0 && nanomp3::detect(b)) { return Some(Kind::Mp3); }
    None
}

/// An opened media file, ready to play: audio already at 48 kHz stereo.
pub struct Media {
    pub kind: Kind,
    /// 48 kHz interleaved stereo.
    pub audio: Vec<i16>,
    /// Format of the audio track before conversion (rate, channels, codec).
    pub source: (u32, u16, &'static str),
    pub video: Option<avi::Avi>,
}

impl Media {
    pub fn open(b: &[u8], name: &str) -> Result<Media> {
        let kind = probe(b, name).ok_or(Error::Format("not a WAV, MP3 or AVI file"))?;
        let (pcm, codec, video) = match kind {
            Kind::Wav => { let (p, c) = wav::decode(b)?; (p, c, None) }
            Kind::Mp3 => (mp3::decode(b)?, "MP3", None),
            Kind::Avi => {
                let a = avi::parse(b)?;
                let (p, c) = a.audio_pcm(b)?;
                (p, c, Some(a))
            }
        };
        let source = (pcm.rate, pcm.channels, codec);
        let audio = if pcm.samples.is_empty() { Vec::new() } else { resample::to_stereo48(&pcm) };
        Ok(Media { kind, audio, source, video })
    }
    /// Length in milliseconds (the longer of the audio and video tracks).
    pub fn duration_ms(&self) -> u64 {
        let a = self.audio.len() as u64 / 2 * 1000 / RATE as u64;
        let v = self.video.as_ref().map(|v| v.frames.len() as u64 * v.frame_us / 1000).unwrap_or(0);
        a.max(v)
    }
}

#[cfg(test)]
mod tests;
