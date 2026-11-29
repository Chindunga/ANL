//! RIFF AVI demuxer (AVI 1.0 and OpenDML 'AVIX' extensions read in order):
//! the first video stream (Motion JPEG) and the first audio stream (PCM or
//! MPEG audio). Frame timing comes from the video stream header
//! (dwScale / dwRate), falling back to the main header.
use crate::wav::chunks;
use crate::{Error, Image, Pcm, Result};
use alloc::format;
use alloc::vec::Vec;

fn le16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
fn le32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }

#[derive(Clone, Debug)]
pub struct Avi {
    pub width: u32,
    pub height: u32,
    /// Microseconds per frame.
    pub frame_us: u64,
    /// FourCC of the video codec ("MJPG").
    pub codec: [u8; 4],
    /// (offset, length) of each video frame in the file; empty frames
    /// (length 0, "drop" frames) repeat the previous picture.
    pub frames: Vec<(usize, usize)>,
    /// Audio stream format (WAVEFORMATEX) and its chunks.
    audio_fmt: Option<(usize, usize)>,
    audio: Vec<(usize, usize)>,
}

impl Avi {
    pub fn codec_name(&self) -> &'static str {
        match &self.codec { b"MJPG" | b"mjpg" | b"AVRn" | b"dmb1" => "Motion JPEG", _ => "unknown" }
    }
    /// Decodes video frame `i` (repeating back to the last non-empty frame).
    pub fn frame(&self, file: &[u8], i: usize) -> Result<Image> {
        if !matches!(&self.codec, b"MJPG" | b"mjpg" | b"AVRn" | b"dmb1") {
            return Err(Error::Unsupported(format!("video codec {}", core::str::from_utf8(&self.codec).unwrap_or("?"))));
        }
        let mut k = i.min(self.frames.len().saturating_sub(1));
        while k > 0 && self.frames[k].1 == 0 { k -= 1; }
        let (o, n) = *self.frames.get(k).ok_or(Error::Format("no video frames"))?;
        crate::jpeg::decode(&file[o..o + n])
    }
    /// The audio track as PCM (codec name for display).
    pub fn audio_pcm(&self, file: &[u8]) -> Result<(Pcm, &'static str)> {
        let Some((fo, fl)) = self.audio_fmt else { return Ok((Pcm::default(), "none")) };
        let fmt = &file[fo..fo + fl];
        let mut data = Vec::new();
        for &(o, n) in &self.audio { data.extend_from_slice(&file[o..o + n]); }
        match le16(fmt, 0) {
            0x55 | 0x50 => Ok((crate::mp3::decode(&data)?, "MP3")),
            _ => crate::wav::pcm_from(fmt, &data),
        }
    }
}

pub fn parse(b: &[u8]) -> Result<Avi> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"AVI " { return Err(Error::Format("not an AVI file")); }
    let mut a = Avi { width: 0, height: 0, frame_us: 0, codec: [0; 4], frames: Vec::new(), audio_fmt: None, audio: Vec::new() };
    let mut main_us = 0u64;
    let (mut vid, mut aud): (Option<u32>, Option<u32>) = (None, None);
    let mut movis: Vec<(usize, usize)> = Vec::new();
    // Top level: the AVI RIFF, then any OpenDML 'RIFF AVIX' continuations.
    let mut riffs = Vec::new();
    let mut o = 0usize;
    while o + 12 <= b.len() && &b[o..o + 4] == b"RIFF" {
        let len = le32(b, o + 4) as usize;
        riffs.push((o + 12, (o + 8 + len).min(b.len())));
        o = o + 8 + len + (len & 1);
    }
    for (ri, &(s, e)) in riffs.iter().enumerate() {
        for (id, body, stop) in chunks(b, s, e) {
            if &id != b"LIST" || stop < body + 4 { continue; }
            match &b[body..body + 4] {
                b"hdrl" if ri == 0 => {
                    let mut n = 0u32;
                    for (id, cb, ce) in chunks(b, body + 4, stop) {
                        if &id == b"avih" && ce - cb >= 40 { main_us = le32(b, cb) as u64; a.width = le32(b, cb + 32); a.height = le32(b, cb + 36); }
                        if &id != b"LIST" || &b[cb..cb + 4] != b"strl" { continue; }
                        let sub = chunks(b, cb + 4, ce);
                        let strh = sub.iter().find(|c| &c.0 == b"strh");
                        let strf = sub.iter().find(|c| &c.0 == b"strf");
                        if let (Some(h), Some(f)) = (strh, strf) {
                            if h.2 - h.1 < 32 { n += 1; continue; }
                            let kind = &b[h.1..h.1 + 4];
                            if kind == b"vids" && vid.is_none() {
                                vid = Some(n);
                                a.codec = [b[h.1 + 4], b[h.1 + 5], b[h.1 + 6], b[h.1 + 7]];
                                if f.2 - f.1 >= 20 {
                                    a.width = le32(b, f.1 + 4); a.height = (le32(b, f.1 + 8) as i32).unsigned_abs();
                                    let cc = [b[f.1 + 16], b[f.1 + 17], b[f.1 + 18], b[f.1 + 19]];
                                    if cc != [0; 4] { a.codec = cc; }
                                }
                                let (scale, rate) = (le32(b, h.1 + 20) as u64, le32(b, h.1 + 24) as u64);
                                if scale > 0 && rate > 0 { a.frame_us = scale * 1_000_000 / rate; }
                            } else if kind == b"auds" && aud.is_none() && f.2 - f.1 >= 16 {
                                aud = Some(n);
                                a.audio_fmt = Some((f.1, f.2 - f.1));
                            }
                        }
                        n += 1;
                    }
                }
                b"movi" => movis.push((body + 4, stop)),
                _ => {}
            }
        }
    }
    if a.frame_us == 0 { a.frame_us = if main_us > 0 { main_us } else { 40_000 }; }
    let tag = |n: Option<u32>| n.map(|n| [b'0' + (n / 10) as u8, b'0' + (n % 10) as u8]);
    let (vt, at) = (tag(vid), tag(aud));
    fn walk(b: &[u8], s: usize, e: usize, vt: Option<[u8; 2]>, at: Option<[u8; 2]>, a: &mut Avi, depth: u32) {
        for (id, body, stop) in chunks(b, s, e) {
            if &id == b"LIST" && depth < 2 && stop >= body + 4 && &b[body..body + 4] == b"rec " { walk(b, body + 4, stop, vt, at, a, depth + 1); continue; }
            let st = [id[0], id[1]];
            if Some(st) == vt && (&id[2..] == b"dc" || &id[2..] == b"db") { a.frames.push((body, stop - body)); }
            else if Some(st) == at && &id[2..] == b"wb" { a.audio.push((body, stop - body)); }
        }
    }
    for (s, e) in movis { walk(b, s, e, vt, at, &mut a, 0); }
    if vid.is_none() && aud.is_none() { return Err(Error::Format("AVI without audio or video streams")); }
    Ok(a)
}
