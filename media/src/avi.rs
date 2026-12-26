//! RIFF AVI demuxer (AVI 1.0 and OpenDML 'AVIX' extensions read in order):
//! the first video stream (Motion JPEG) and the first audio stream (PCM or
//! MPEG audio). Frame timing comes from the video stream header
//! (dwScale / dwRate), falling back to the main header.
//!
//! Where the pictures and the sound lie is read from the file's index (OpenDML's `indx`, or `idx1`). Without one, or
//! if it does not fit the file, the file is gone through, a chunk at a time.
use crate::sound::Codec;
use crate::source::{Pieces, Source};
use crate::wav::{chunks, le16, le32};
use crate::{Error, Image, Result};
use alloc::format;
use alloc::vec::Vec;

/// Pictures, and pieces of sound: more than five hours at 25 pictures a second.
const MAX_CHUNKS: usize = 1 << 19;
/// Chunks in the headers, and the longest format and index chunk that is read at once.
const HEADERS_MAX: usize = 1000;
const FORMAT_MAX: u64 = 4096;
/// One picture.
const PICTURE_MAX: u32 = 8 << 20;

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
    pub frames: Vec<(u64, u32)>,
    /// Audio stream format (WAVEFORMATEX) and its chunks.
    audio_fmt: Option<Vec<u8>>,
    audio: Pieces,
}

impl Avi {
    pub fn codec_name(&self) -> &'static str {
        match &self.codec { b"MJPG" | b"mjpg" | b"AVRn" | b"dmb1" => "Motion JPEG", _ => "unknown" }
    }
    pub fn duration_us(&self) -> u64 { self.frames.len() as u64 * self.frame_us }
    /// Decodes video frame `i` (repeating back to the last non-empty frame).
    pub fn frame(&self, file: &dyn Source, i: usize) -> Result<Image> {
        if !matches!(&self.codec, b"MJPG" | b"mjpg" | b"AVRn" | b"dmb1") {
            return Err(Error::Unsupported(format!("video codec {}", core::str::from_utf8(&self.codec).unwrap_or("?"))));
        }
        let mut k = i.min(self.frames.len().saturating_sub(1));
        while k > 0 && self.frames[k].1 == 0 { k -= 1; }
        let (o, n) = *self.frames.get(k).ok_or(Error::Format("no video frames"))?;
        if n > PICTURE_MAX { return Err(Error::Format("a picture is too large")); }
        crate::jpeg::decode(&file.bytes(o, n as usize)?)
    }
    /// The audio track, if there is one.
    pub fn sound(&self, file: &dyn Source) -> Option<Result<Codec>> {
        let fmt = self.audio_fmt.as_ref().filter(|_| !self.audio.is_empty())?;
        Some(match le16(fmt, 0) {
            0x55 | 0x50 => crate::mp3::Mpeg::open(file, self.audio.clone()).map(Codec::Mpeg),
            _ => crate::wav::Pcm::open(fmt, self.audio.clone()).map(Codec::Pcm),
        })
    }

    fn video(&mut self, at: u64, len: u32) { if self.frames.len() < MAX_CHUNKS { self.frames.push((at, len)); } }
    fn sound_at(&mut self, at: u64, len: u64) { if self.audio.count() < MAX_CHUNKS { self.audio.push(at, len); } }

    /// Reads the pictures' and the sound's places from `idx1`. False if it does not fit the file.
    fn by_idx1(&mut self, file: &dyn Source, idx: (u64, u64), movi: u64, vt: Option<[u8; 2]>, at: Option<[u8; 2]>) -> Result<bool> {
        let count = ((idx.1 - idx.0) / 16) as usize;
        let mut base = None;
        for from in (0..count).step_by(4096) {
            let b = file.bytes(idx.0 + from as u64 * 16, (count - from).min(4096) * 16)?;
            for e in b.chunks_exact(16) {
                let (st, kind) = ([e[0], e[1]], &e[2..4]);
                let (video, sound) = (Some(st) == vt && matches!(kind, b"dc" | b"db"), Some(st) == at && kind == b"wb");
                if !video && !sound { continue; }
                let (off, len) = (le32(e, 8) as u64, le32(e, 12));
                // Places are counted from the list's name, or from the start of the file: the first one tells.
                let base = *match &mut base {
                    Some(b) => b,
                    none => {
                        let is = |at: u64| file.bytes(at + off, 8).is_ok_and(|h| h[..4] == e[..4] && le32(&h, 4) == len);
                        none.insert(if is(movi) { movi } else if is(0) { 0 } else { return Ok(false) })
                    }
                };
                let at = base + off + 8;
                if at + len as u64 > file.len() { return Ok(false); }
                if video { self.video(at, len) } else { self.sound_at(at, len as u64) }
            }
        }
        Ok(base.is_some())
    }
    /// Reads one stream's places from its `indx` chunk: a list of indexes, or one itself. False if it does not fit the file.
    fn by_indx(&mut self, file: &dyn Source, indx: (u64, u64), video: bool) -> Result<bool> {
        let head = |at: u64, end: u64| -> Result<Option<(Vec<u8>, usize)>> {
            if end.saturating_sub(at) < 24 { return Ok(None); }
            let h = file.bytes(at, 24)?;
            let (long, count) = (le16(&h, 0) as u64, le32(&h, 4) as u64);
            Ok((long > 0 && count <= (end - at - 24) / (long * 4)).then_some((h, count as usize)))
        };
        let standard = |a: &mut Avi, at: u64, end: u64| -> Result<bool> {
            let Some((h, count)) = head(at, end)? else { return Ok(false) };
            // Two words an entry (four with the second half of interlaced pictures, which is in the same chunk).
            let width = le16(&h, 0) as usize * 4;
            if h[3] != 1 || width < 8 { return Ok(false); }
            let base = u64::from_le_bytes(h[12..20].try_into().unwrap());
            for from in (0..count).step_by(4096) {
                let b = file.bytes(at + 24 + (from * width) as u64, (count - from).min(4096) * width)?;
                for e in b.chunks_exact(width) {
                    let (at, len) = (base.saturating_add(le32(e, 0) as u64), le32(e, 4) & 0x7FFF_FFFF);
                    if at.saturating_add(len as u64) > file.len() { return Ok(false); }
                    if video { a.video(at, len) } else { a.sound_at(at, len as u64) }
                }
            }
            Ok(true)
        };
        let Some((h, count)) = head(indx.0, indx.1)? else { return Ok(false) };
        if h[3] == 1 { return standard(self, indx.0, indx.1); }
        if h[3] != 0 || le16(&h, 0) != 4 { return Ok(false); }
        for i in 0..count as u64 {
            let e = file.bytes(indx.0 + 24 + i * 16, 16)?;
            let (at, len) = (u64::from_le_bytes(e[..8].try_into().unwrap()), le32(&e, 8) as u64);
            if at == 0 { continue; }
            // The place of the chunk with it: its name and length come first.
            if at.saturating_add(len.max(8)) > file.len() || !standard(self, at + 8, at + len)? { return Ok(false); }
        }
        Ok(count > 0)
    }
    fn by_walking(&mut self, file: &dyn Source, s: u64, e: u64, vt: Option<[u8; 2]>, at: Option<[u8; 2]>, depth: u32) -> Result<()> {
        for (id, body, stop) in chunks(file, s, e, 4 * MAX_CHUNKS)? {
            if &id == b"LIST" && depth < 2 && stop >= body + 4 && file.bytes(body, 4)? == b"rec " { self.by_walking(file, body + 4, stop, vt, at, depth + 1)?; continue; }
            let st = [id[0], id[1]];
            if Some(st) == vt && (&id[2..] == b"dc" || &id[2..] == b"db") { self.video(body, (stop - body) as u32); }
            else if Some(st) == at && &id[2..] == b"wb" { self.sound_at(body, stop - body); }
        }
        Ok(())
    }
}

pub fn parse(file: &dyn Source) -> Result<Avi> {
    let mut h = [0; 12];
    file.read(0, &mut h).map_err(|_| Error::Format("not an AVI file"))?;
    if &h[0..4] != b"RIFF" || &h[8..12] != b"AVI " { return Err(Error::Format("not an AVI file")); }
    let mut a = Avi { width: 0, height: 0, frame_us: 0, codec: [0; 4], frames: Vec::new(), audio_fmt: None, audio: Pieces::default() };
    let mut main_us = 0u64;
    let (mut vid, mut aud): (Option<u32>, Option<u32>) = (None, None);
    let (mut vid_index, mut aud_index) = (None, None);
    let mut movis: Vec<(u64, u64)> = Vec::new();
    let mut idx1 = None;
    // Top level: the AVI RIFF, then any OpenDML 'RIFF AVIX' continuations.
    let riffs: Vec<_> = chunks(file, 0, file.len(), HEADERS_MAX)?.into_iter().take_while(|c| &c.0 == b"RIFF").collect();
    let read = |c: &crate::wav::Chunk| file.bytes(c.1, (c.2 - c.1).min(FORMAT_MAX) as usize);
    for (ri, &(_, s, e)) in riffs.iter().enumerate() {
        if e < s + 4 { continue; }
        for c in chunks(file, s + 4, e, HEADERS_MAX)? {
            let (id, body, stop) = c;
            if &id == b"idx1" && ri == 0 { idx1 = Some((body, stop)); }
            if &id != b"LIST" || stop < body + 4 { continue; }
            match file.bytes(body, 4)?.as_slice() {
                b"hdrl" if ri == 0 => {
                    let mut n = 0u32;
                    for c in chunks(file, body + 4, stop, HEADERS_MAX)? {
                        let (id, cb, ce) = c;
                        if &id == b"avih" && ce - cb >= 40 { let b = read(&c)?; main_us = le32(&b, 0) as u64; a.width = le32(&b, 32); a.height = le32(&b, 36); }
                        if &id != b"LIST" || ce < cb + 4 || file.bytes(cb, 4)? != b"strl" { continue; }
                        let sub = chunks(file, cb + 4, ce, HEADERS_MAX)?;
                        let find = |id: &[u8; 4]| sub.iter().find(|c| &c.0 == id);
                        if let (Some(h), Some(f)) = (find(b"strh"), find(b"strf")) {
                            let (h, f, index) = (read(h)?, read(f)?, find(b"indx").map(|c| (c.1, c.2)));
                            if h.len() < 32 { n += 1; continue; }
                            if &h[..4] == b"vids" && vid.is_none() {
                                (vid, vid_index) = (Some(n), index);
                                a.codec = h[4..8].try_into().unwrap();
                                if f.len() >= 20 {
                                    a.width = le32(&f, 4); a.height = (le32(&f, 8) as i32).unsigned_abs();
                                    if f[16..20] != [0; 4] { a.codec = f[16..20].try_into().unwrap(); }
                                }
                                let (scale, rate) = (le32(&h, 20) as u64, le32(&h, 24) as u64);
                                if scale > 0 && rate > 0 { a.frame_us = scale * 1_000_000 / rate; }
                            } else if &h[..4] == b"auds" && aud.is_none() && f.len() >= 16 {
                                (aud, aud_index) = (Some(n), index);
                                a.audio_fmt = Some(f);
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
    if vid.is_none() && aud.is_none() { return Err(Error::Format("AVI without audio or video streams")); }
    if a.frame_us == 0 { a.frame_us = if main_us > 0 { main_us } else { 40_000 }; }
    let tag = |n: Option<u32>| n.filter(|&n| n < 100).map(|n| [b'0' + (n / 10) as u8, b'0' + (n % 10) as u8]);
    let (vt, at) = (tag(vid), tag(aud));
    // The index for the whole file, if every stream has one; else the one for the first part, if that is all.
    let mut known = (vid_index.is_some() || vid.is_none()) && (aud_index.is_some() || aud.is_none());
    for (index, video) in [(vid_index, true), (aud_index, false)] {
        if let (true, Some(i)) = (known, index) { known = a.by_indx(file, i, video)?; }
    }
    if !known {
        (a.frames, a.audio) = (Vec::new(), Pieces::default());
        if let (1, Some(i), [m]) = (riffs.len(), idx1, &movis[..]) { known = a.by_idx1(file, i, m.0 - 4, vt, at)?; }
    }
    if !known {
        (a.frames, a.audio) = (Vec::new(), Pieces::default());
        for (s, e) in movis { a.by_walking(file, s, e, vt, at, 0)?; }
    }
    Ok(a)
}
