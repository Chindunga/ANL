//! AuroraOS media layer (`no_std` + `alloc`, linked into the kernel).
//!
//! * Containers: RIFF WAVE, RIFF AVI (MJPEG video, PCM or MP3 audio), raw MP3,
//!   and flat MP4 and Annex B for H.264/AVC and H.265/HEVC video.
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
pub mod bmp;
pub mod jpeg;
pub mod mp3;
mod mp4;
pub mod native;
pub mod resample;
pub mod sync;
pub mod playback;
pub mod mp4audio;
pub mod avc_feed;
pub mod wav;

use alloc::{format, string::String};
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
pub enum Kind {
    Wav, Mp3, Avi, Jpeg, Bmp, Png, Gif, WebP, Tiff, IsoBmff, Heif, Avif,
    Ebml, Ogg, Opus, Flac, Aac, Aiff, Asf, MpegPs, H264, Hevc, Av1,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wav => "WAVE", Self::Mp3 => "MPEG audio", Self::Avi => "AVI",
            Self::Jpeg => "JPEG", Self::Bmp => "BMP", Self::Png => "PNG",
            Self::Gif => "GIF", Self::WebP => "WebP", Self::Tiff => "TIFF",
            Self::IsoBmff => "MP4/QuickTime-family container", Self::Heif => "HEIF",
            Self::Avif => "AVIF", Self::Ebml => "EBML (e.g. Matroska/WebM)",
            Self::Ogg => "Ogg", Self::Opus => "Ogg Opus", Self::Flac => "FLAC",
            Self::Aac => "ADTS AAC", Self::Aiff => "AIFF", Self::Asf => "ASF",
            Self::MpegPs => "MPEG program stream", Self::H264 => "H.264 elementary stream",
            Self::Hevc => "HEVC elementary stream", Self::Av1 => "AV1 in IVF",
        }
    }
}

/// Identify file headers, not the codecs inside generic containers. Extensions
/// only disambiguate Annex B and ADTS; they never by themselves identify a file.
pub fn probe(b: &[u8], name: &str) -> Option<Kind> {
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE" { return Some(Kind::Wav); }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"AVI " { return Some(Kind::Avi); }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") { return Some(Kind::WebP); }
    for (sig, kind) in [
        (&b"\xff\xd8\xff"[..], Kind::Jpeg), (b"\x89PNG\r\n\x1a\n", Kind::Png),
        (b"GIF87a", Kind::Gif), (b"GIF89a", Kind::Gif),
        (b"II*\0", Kind::Tiff), (b"MM\0*", Kind::Tiff), (b"fLaC", Kind::Flac),
        (b"\x1a\x45\xdf\xa3", Kind::Ebml), (b"\x00\x00\x01\xba", Kind::MpegPs),
        (b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\x00\xaa\x00\x62\xce\x6c", Kind::Asf),
    ] {
        if b.starts_with(sig) { return Some(kind); }
    }
    if b.starts_with(b"BM") && b.len() >= 26 { return Some(Kind::Bmp); }
    if b.starts_with(b"FORM") && matches!(b.get(8..12), Some(b"AIFF" | b"AIFC")) { return Some(Kind::Aiff); }
    if b.starts_with(b"DKIF") && b.get(8..12) == Some(b"AV01") { return Some(Kind::Av1); }
    if b.get(4..8) == Some(b"ftyp") {
        let len = u32::from_be_bytes(b[..4].try_into().ok()?) as usize;
        if len < 16 || len > b.len() { return None; }
        let mut brands = core::iter::once(&b[8..12]).chain(b[16..len].chunks_exact(4));
        let mut kind = Kind::IsoBmff;
        for brand in &mut brands {
            match brand { b"avif" | b"avis" => return Some(Kind::Avif),
                b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" => kind = Kind::Heif, _ => {} }
        }
        return Some(kind);
    }
    if b.starts_with(b"OggS") && b.get(4) == Some(&0) {
        if let Some(&n) = b.get(26) {
            let n = n as usize;
            if n != 0 && b.get(27).copied().unwrap_or(0) >= 19
                && b.get(27 + n..46 + n).is_some_and(|p| p.starts_with(b"OpusHead"))
                && b[5] & 0x03 == 0x02 { return Some(Kind::Opus); }
            if b.len() >= 27 + n { return Some(Kind::Ogg); }
        }
    }
    let lower = name.to_ascii_lowercase();
    if b.len() >= 7 && b[0] == 0xff && b[1] & 0xf6 == 0xf0 && lower.ends_with(".aac") { return Some(Kind::Aac); }
    let nal = b.strip_prefix(b"\0\0\0\x01").or_else(|| b.strip_prefix(b"\0\0\x01"));
    if let Some(nal) = nal {
        if let Some(&h) = nal.first().filter(|&&h| h & 0x80 == 0) {
            if lower.ends_with(".h264") && matches!(h & 31, 1..=12) { return Some(Kind::H264); }
            if (lower.ends_with(".hevc") || lower.ends_with(".h265")) && (h >> 1) <= 40
                && nal.get(1).is_some_and(|b| b & 7 != 0) { return Some(Kind::Hevc); }
        }
    }
    if (b.len() >= 10 && b.starts_with(b"ID3") && b[3] != 0xff && b[6..10].iter().all(|v| v & 0x80 == 0))
        || (b.len() > 2 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0 && nanomp3::detect(b)) { return Some(Kind::Mp3); }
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
    pub native_video: Option<native::Video>,
    pub still: Option<Image>,
}

impl Media {
    pub fn open(b: &[u8], name: &str) -> Result<Media> {
        let kind = probe(b, name).ok_or(Error::Format("unrecognized or incomplete media header"))?;
        if matches!(kind, Kind::Jpeg | Kind::Bmp) {
            let image = if kind == Kind::Jpeg { jpeg::decode(b)? } else { bmp::decode(b)? };
            return Ok(Media { kind, audio: Vec::new(), source: (0, 0, ""), video: None, native_video: None, still: Some(image) });
        }
        if matches!(kind, Kind::H264 | Kind::Hevc | Kind::IsoBmff) {
            let native_video = Some(native::Video::open(b, kind)?);
            return Ok(Media { kind, audio: Vec::new(), source: (0, 0, ""), video: None, native_video, still: None });
        }
        let (pcm, codec, video) = match kind {
            Kind::Wav => { let (p, c) = wav::decode(b)?; (p, c, None) }
            Kind::Mp3 => (mp3::decode(b)?, "MP3", None),
            Kind::Avi => {
                let a = avi::parse(b)?;
                let (p, c) = a.audio_pcm(b)?;
                (p, c, Some(a))
            }
            other => return Err(Error::Unsupported(format!("{} recognized; no native decoder for this format", other.label()))),
        };
        let source = (pcm.rate, pcm.channels, codec);
        let audio = if pcm.samples.is_empty() { Vec::new() } else { resample::to_stereo48(&pcm) };
        Ok(Media { kind, audio, source, video, native_video: None, still: None })
    }
    /// Length in milliseconds (the longer of the audio and video tracks).
    pub fn duration_ms(&self) -> u64 {
        let a = self.audio.len() as u64 / 2 * 1000 / RATE as u64;
        let v = self.video.as_ref().map(|v| v.frames.len() as u64 * v.frame_us / 1000).unwrap_or(0);
        a.max(v).max(self.native_video.as_ref().map(|v| v.duration_us.div_ceil(1000)
            .max(v.audio.as_ref().map_or(0, |a| a.duration_ms()))).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests;
