//! Bounded flat ISO BMFF sample tables for AVC/HEVC and AAC-LC.
use crate::{Error, Kind, Result};
use alloc::{string::String, vec::Vec};
use core::ops::Range;

pub const MAX_SAMPLES: usize = 36_000;
pub const MAX_NALS: usize = 100_000;

fn invalid() -> Error { Error::Format("invalid MP4 sample tables") }
fn unsupported(s: &str) -> Error { Error::Unsupported(String::from(s)) }
fn be(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(b.get(i..i + 4).ok_or(Error::Truncated)?.try_into().unwrap()))
}
fn wide(b: &[u8], i: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(b.get(i..i + 8).ok_or(Error::Truncated)?.try_into().unwrap()))
}

#[derive(Clone, Copy)]
struct Span<'a> { at: usize, b: &'a [u8] }
impl<'a> Span<'a> {
    fn sub(self, start: usize, end: usize) -> Result<Self> {
        Ok(Self { at: self.at + start, b: self.b.get(start..end).ok_or(Error::Truncated)? })
    }
    fn from(self, start: usize) -> Result<Self> { self.sub(start, self.b.len()) }
    fn range(self) -> Range<usize> { self.at..self.at + self.b.len() }
    fn boxes(self) -> impl Iterator<Item = Result<([u8; 4], Span<'a>)>> {
        let mut pos = 0;
        core::iter::from_fn(move || {
            if pos >= self.b.len() { return None; }
            let r = (|| {
                let len = be(self.b, pos)?;
                let typ = self.b.get(pos + 4..pos + 8).ok_or(Error::Truncated)?.try_into().unwrap();
                let (head, len) = match len {
                    0 => (8, self.b.len() - pos),
                    1 => (16, usize::try_from(wide(self.b, pos + 8)?).map_err(|_| invalid())?),
                    n => (8, n as usize),
                };
                if len < head || len > self.b.len() - pos { return Err(invalid()); }
                let body = self.sub(pos + head, pos + len)?;
                pos += len;
                Ok((typ, body))
            })();
            if r.is_err() { pos = self.b.len(); }
            Some(r)
        })
    }
    fn find(self, tag: &[u8; 4]) -> Result<Option<Self>> {
        for item in self.boxes() {
            let (kind, span) = item?;
            if &kind == tag { return Ok(Some(span)); }
        }
        Ok(None)
    }
    fn child(self, tag: &[u8; 4]) -> Result<Self> { self.find(tag)?.ok_or_else(invalid) }
}

pub struct Track {
    pub kind: Kind,
    pub nals: Vec<Range<usize>>,
    pub pts: Vec<u64>,
    pub duration_us: u64,
    pub silent_track: bool,
    pub audio: Option<Audio>,
    /// Optional packet boundaries for the AVC hardware bring-up feed.
    pub access_units: Vec<Range<usize>>,
    pub config_nals: usize,
}

pub struct Audio {
    pub config: aurora_aac::config::StreamConfig,
    pub packets: Vec<Range<usize>>,
    pub trim: u64,
    pub frames: u64,
    pub delay48: u64,
}

fn timescale(b: &[u8]) -> Result<u32> {
    let scale = match b.first() {
        Some(0) => be(b, 12)?, Some(1) => be(b, 20)?, _ => return Err(invalid()),
    };
    if scale == 0 { return Err(invalid()); }
    Ok(scale)
}

// MPEG-4 Systems expandable descriptor length, bounded to four bytes.
fn descriptor(data: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    let (&tag, mut rest) = data.split_first().ok_or_else(invalid)?;
    let mut size = 0;
    for _ in 0..4 {
        let (&n, tail) = rest.split_first().ok_or_else(invalid)?;
        rest = tail;
        size = (size << 7) | usize::from(n & 127);
        if n & 128 == 0 {
            let (body, next) = rest.split_at_checked(size).ok_or_else(invalid)?;
            return Ok((tag, body, next));
        }
    }
    Err(invalid())
}

fn asc(esds: &[u8]) -> Result<&[u8]> {
    let (3, es, _) = descriptor(esds.get(4..).ok_or_else(invalid)?)? else { return Err(invalid()); };
    let flags = *es.get(2).ok_or_else(invalid)?;
    let mut at = 3 + if flags & 128 != 0 { 2 } else { 0 };
    if flags & 64 != 0 { at += 1 + usize::from(*es.get(at).ok_or_else(invalid)?); }
    if flags & 32 != 0 { at += 2; }
    let (4, dc, _) = descriptor(es.get(at..).ok_or_else(invalid)?)? else { return Err(invalid()); };
    if dc.first() != Some(&0x40) || dc.get(1).map(|b| b >> 2) != Some(5) { return Err(invalid()); }
    let (5, cfg, _) = descriptor(dc.get(13..).ok_or_else(invalid)?)? else { return Err(invalid()); };
    if !(2..=64).contains(&cfg.len()) { return Err(invalid()); }
    Ok(cfg)
}

fn audio_edit(trak: Span<'_>, moov: Span<'_>, rate: u64, total: u64) -> Result<(u64, u64, u64)> {
    let Some(edts) = trak.find(b"edts")? else { return Ok((0, total, 0)); };
    let b = edts.child(b"elst")?.b;
    let width = match b.first() { Some(0) => 12, Some(1) => 20, _ => return Err(invalid()) };
    let n = table(b, width)?;
    if !(1..=2).contains(&n) { return Err(invalid()); }
    let scale = u64::from(timescale(moov.child(b"mvhd")?.b)?);
    let mut delay = 0;
    for i in 0..n {
        let at = 8 + i * width;
        let (duration, start) = if width == 12 {
            (u64::from(be(b, at)?), i64::from(be(b, at + 4)? as i32))
        } else { (wide(b, at)?, wide(b, at + 8)? as i64) };
        let units = |r| duration.checked_mul(r).ok_or_else(invalid).map(|v| v / scale);
        if be(b, at + width - 4)? != 0x10000 || duration == 0 { return Err(invalid()); }
        if start == -1 && i == 0 && n == 2 {
            delay = units(48_000)?;
            if delay > 48_000 * 3600 { return Err(invalid()); }
        } else if i + 1 == n && start >= 0 {
            let trim = start as u64;
            // Only ordinary encoder priming here, not arbitrary movie edits.
            if trim >= total || trim > 8192 { return Err(invalid()); }
            let frames = units(rate)?.min(total - trim);
            if frames == 0 { return Err(invalid()); }
            return Ok((trim, frames, delay));
        } else { return Err(invalid()); }
    }
    Err(invalid())
}

fn audio(file: Span<'_>, moov: Span<'_>, trak: Span<'_>, md: Span<'_>, mdat: &[Range<usize>]) -> Result<Audio> {
    let st = md.child(b"minf")?.child(b"stbl")?;
    let sd = st.child(b"stsd")?;
    if be(sd.b, 4)? != 1 { return Err(invalid()); }
    let (tag, entry) = sd.from(8)?.boxes().next().ok_or_else(invalid)??;
    if &tag != b"mp4a" || u16len(entry.b, 8)? != 0 { return Err(invalid()); }
    let config = aurora_aac::config::parse(asc(entry.from(28)?.child(b"esds")?.b)?)
        .map_err(|_| invalid())?;
    if config.object_type != 2 || config.sbr || config.ps || config.depends_on_core_coder
        || !(1..=2).contains(&config.channel_config) || !matches!(config.sample_rate, 44_100 | 48_000)
        || config.sample_rate != timescale(md.child(b"mdhd")?.b)? || st.find(b"ctts")?.is_some()
    { return Err(invalid()); }
    let mut packets = Vec::new();
    let count = samples(file, st, mdat, |sample| {
        if !(1..=8192).contains(&sample.b.len()) { return Err(invalid()); }
        packets.push(sample.range());
        Ok(())
    })?;
    let stts = st.child(b"stts")?.b;
    let mut seen = 0;
    let mut total = 0;
    for i in 0..table(stts, 8)? {
        let n = be(stts, 8 + i * 8)? as usize;
        let d = be(stts, 12 + i * 8)? as usize;
        if n == 0 || n > count - seen || d == 0 || d > config.frame_length
            || (d != config.frame_length && (n != 1 || seen + n != count)) { return Err(invalid()); }
        seen += n;
        total += (n * d) as u64;
    }
    if seen != count { return Err(invalid()); }
    let (trim, frames, delay48) = audio_edit(trak, moov, config.sample_rate.into(), total)?;
    Ok(Audio { config, packets, trim, frames, delay48 })
}

fn push_nal(nals: &mut Vec<Range<usize>>, nal: Span<'_>) -> Result<()> {
    if nal.b.is_empty() || nal.b.len() > 2 * 1024 * 1024 || nals.len() >= MAX_NALS { return Err(invalid()); }
    nals.push(nal.range());
    Ok(())
}

fn u16len(b: &[u8], i: usize) -> Result<usize> {
    Ok(u16::from_be_bytes(b.get(i..i + 2).ok_or(Error::Truncated)?.try_into().unwrap()) as usize)
}

fn config(c: Span<'_>, kind: Kind, nals: &mut Vec<Range<usize>>) -> Result<usize> {
    if c.b.first() != Some(&1) || c.b.len() > 65_536 { return Err(invalid()); }
    fn take(c: Span<'_>, at: &mut usize, count: usize, nals: &mut Vec<Range<usize>>) -> Result<()> {
        for _ in 0..count {
            let len = u16len(c.b, *at)?;
            *at += 2;
            push_nal(nals, c.sub(*at, *at + len)?)?;
            *at += len;
        }
        Ok(())
    }
    if kind == Kind::H264 {
        let width = usize::from(c.b.get(4).ok_or(Error::Truncated)? & 3) + 1;
        let n_sps = usize::from(c.b.get(5).ok_or(Error::Truncated)? & 31);
        let mut at = 6;
        take(c, &mut at, n_sps, nals)?;
        let n_pps = *c.b.get(at).ok_or(Error::Truncated)? as usize;
        at += 1;
        take(c, &mut at, n_pps, nals)?;
        Ok(width)
    } else {
        let width = usize::from(c.b.get(21).ok_or(Error::Truncated)? & 3) + 1;
        let arrays = *c.b.get(22).ok_or(Error::Truncated)?;
        let mut at = 23;
        for _ in 0..arrays {
            let count = u16len(c.b, at + 1)?;
            at += 3;
            take(c, &mut at, count, nals)?;
        }
        Ok(width)
    }
}

fn table(b: &[u8], width: usize) -> Result<usize> {
    let n = be(b, 4)? as usize;
    if n > MAX_SAMPLES || n > b.len().saturating_sub(8) / width { return Err(invalid()); }
    Ok(n)
}

fn times(st: Span<'_>, timescale: u64, count: usize) -> Result<(Vec<u64>, u64)> {
    let stts = st.child(b"stts")?.b;
    let mut ticks = 0i64;
    let mut pts = Vec::with_capacity(count);
    for i in 0..table(stts, 8)? {
        let n = be(stts, 8 + i * 8)? as usize;
        let d = i64::from(be(stts, 12 + i * 8)?);
        if d == 0 || n > count - pts.len() { return Err(invalid()); }
        for _ in 0..n { pts.push((ticks, d)); ticks += d; }
    }
    if pts.len() != count { return Err(invalid()); }
    if let Some(c) = st.find(b"ctts")? {
        let mut at = 0;
        let version = *c.b.first().ok_or_else(invalid)?;
        if version > 1 { return Err(invalid()); }
        for i in 0..table(c.b, 8)? {
            let n = be(c.b, 8 + i * 8)? as usize;
            let delta = be(c.b, 12 + i * 8)?;
            let delta = if version == 0 { i64::from(delta) } else { i64::from(delta as i32) };
            let end = at + n;
            for p in pts.get_mut(at..end).ok_or_else(invalid)? { p.0 += delta; }
            at = end;
        }
        if at != count { return Err(invalid()); }
    }
    pts.sort_unstable_by_key(|p| p.0);
    let first = pts[0].0;
    let last = pts.iter().map(|&(p, d)| p + d).max().ok_or_else(invalid)?;
    let to_us = |ticks: i64| -> Result<u64> {
        u64::try_from((ticks as u128 * 1_000_000) / u128::from(timescale)).map_err(|_| invalid())
    };
    let duration = to_us(ticks.max(last - first))?;
    if duration > 3_600_000_000 || duration < count as u64 * 4000 { return Err(invalid()); }
    let pts = pts.into_iter().map(|(p, _)| to_us(p - first)).collect::<Result<Vec<_>>>()?;
    Ok((pts, duration))
}

fn samples(file: Span<'_>, st: Span<'_>, permitted: &[Range<usize>],
    mut take: impl FnMut(Span<'_>) -> Result<()>) -> Result<usize> {
    let stsz = st.child(b"stsz")?.b;
    let fixed = be(stsz, 4)? as usize;
    let count = be(stsz, 8)? as usize;
    if count == 0 || count > MAX_SAMPLES || (fixed == 0 && count > stsz.len().saturating_sub(12) / 4) {
        return Err(invalid());
    }
    let stsc = st.child(b"stsc")?.b;
    let groups = table(stsc, 12)?;
    let (offsets, size) = match st.find(b"stco")? {
        Some(o) => (o.b, 4),
        None => (st.child(b"co64")?.b, 8),
    };
    let chunks = table(offsets, size)?;
    if groups == 0 || chunks == 0 { return Err(invalid()); }
    let mut sample = 0;
    let mut prev_chunk = 0;
    for group in 0..groups {
        let row = 8 + 12 * group;
        let first = be(stsc, row)? as usize;
        let n = be(stsc, row + 4)? as usize;
        let end = if group + 1 == groups { chunks + 1 } else { be(stsc, row + 12)? as usize };
        if first == 0 || (group == 0 && first != 1) || first <= prev_chunk || end <= first
            || end > chunks + 1 || n == 0 || be(stsc, row + 8)? != 1 { return Err(invalid()); }
        prev_chunk = first;
        for chunk in first - 1..end - 1 {
            let pos = 8 + chunk * size;
            let off = if size == 4 { u64::from(be(offsets, pos)?) } else { wide(offsets, pos)? };
            let mut at = usize::try_from(off).map_err(|_| invalid())?;
            let data = permitted.iter().find(|r| r.contains(&at)).ok_or_else(invalid)?;
            for _ in 0..n {
                if sample >= count { return Err(invalid()); }
                let len = if fixed == 0 { be(stsz, 12 + sample * 4)? as usize } else { fixed };
                let end = at.checked_add(len).filter(|e| *e <= data.end).ok_or_else(invalid)?;
                take(file.sub(at, end)?)?;
                at = end;
                sample += 1;
            }
        }
    }
    if sample != count { return Err(invalid()); }
    Ok(count)
}

pub fn parse(b: &[u8]) -> Result<Track> { parse_inner(b, false) }

pub(crate) fn avc_feed(b: &[u8]) -> Result<Track> { parse_inner(b, true) }

fn parse_inner(b: &[u8], avc_feed: bool) -> Result<Track> {
    let file = Span { at: 0, b };
    let mut moov = None;
    let mut mdat = Vec::new();
    for item in file.boxes() {
        let (tag, span) = item?;
        match &tag {
            b"moov" if moov.is_none() => moov = Some(span),
            b"mdat" if mdat.len() < 64 => mdat.push(span.range()),
            b"moof" => return Err(unsupported("fragmented MP4 video")),
            _ => {}
        }
    }
    let moov = moov.ok_or_else(invalid)?;
    let mut selected = None;
    let mut silent_track = false;
    let mut sound = None;
    for item in moov.boxes() {
        let (tag, trak) = item?;
        if &tag != b"trak" { continue; }
        let md = trak.child(b"mdia")?;
        let hdlr = md.child(b"hdlr")?;
        match hdlr.b.get(8..12) {
            Some(b"soun") => {
                silent_track = true;
                if !avc_feed && sound.is_none() { sound = audio(file, moov, trak, md, &mdat).ok(); }
            }
            Some(b"vide") if selected.is_none() => {
                let st = md.child(b"minf")?.child(b"stbl")?;
                let description = st.child(b"stsd")?;
                if be(description.b, 4)? != 1 { continue; }
                let Some(entry) = description.from(8)?.boxes().next() else { return Err(invalid()); };
                let (tag, entry) = entry?;
                let (kind, cfg) = match &tag {
                    b"avc1" | b"avc3" => (Kind::H264, b"avcC"),
                    b"hvc1" | b"hev1" if !avc_feed => (Kind::Hevc, b"hvcC"),
                    _ => continue,
                };
                let c = entry.from(78)?.child(cfg)?;
                let timescale = timescale(md.child(b"mdhd")?.b)?;
                let mut nals = Vec::new();
                let width = config(c, kind, &mut nals)?;
                let config_nals = nals.len();
                let mut access_units = Vec::new();
                let count = samples(file, st, &mdat, |s| {
                    let mut at = 0;
                    let first = nals.len();
                    if s.b.len() <= width { return Err(invalid()); }
                    while at < s.b.len() {
                        let bytes = s.b.get(at..at + width).ok_or_else(invalid)?;
                        let len = bytes.iter().fold(0usize, |v, b| (v << 8) | usize::from(*b));
                        at += width;
                        let next = at.checked_add(len).ok_or_else(invalid)?;
                        push_nal(&mut nals, s.sub(at, next)?)?;
                        at = next;
                    }
                    if avc_feed { access_units.push(first..nals.len()); }
                    Ok(())
                })?;
                let (pts, duration_us) = times(st, u64::from(timescale), count)?;
                selected = Some(Track { kind, nals, pts, duration_us, silent_track: false, audio: None,
                    config_nals, access_units });
            }
            _ => {}
        }
    }
    let mut track = selected.ok_or_else(|| unsupported(if avc_feed { "expected a flat AVC MP4" }
        else { "MP4 video must contain an AVC or HEVC track" }))?;
    track.silent_track = silent_track && sound.is_none();
    track.audio = sound;
    Ok(track)
}
