//! Bounded flat ISO BMFF sample tables for AVC/HEVC and AAC-LC. Only the tables are read when a file is opened (`moov`);
//! where each picture and each packet of sound lies is known from them, and they are read when they are due.
use crate::source::Source;
use crate::{Error, Kind, Result};
use alloc::{string::String, vec::Vec};
use core::ops::Range;

/// Pictures, or packets of sound: twelve hours at 24 pictures a second.
pub const MAX_SAMPLES: usize = 1 << 20;
/// The tables of a film with that many.
const MOOV_MAX: u64 = 20 << 20;
/// The longest film.
const LONGEST_US: u128 = 24 * 3600 * 1_000_000;
/// One picture, as it is coded.
const SAMPLE_MAX: u32 = 4 << 20;

fn invalid() -> Error { Error::Format("invalid MP4 sample tables") }
fn unsupported(s: &str) -> Error { Error::Unsupported(String::from(s)) }
fn be(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(b.get(i..i + 4).ok_or(Error::Truncated)?.try_into().unwrap()))
}
fn wide(b: &[u8], i: usize) -> Result<u64> {
    Ok(u64::from_be_bytes(b.get(i..i + 8).ok_or(Error::Truncated)?.try_into().unwrap()))
}

/// The inside of a box in `moov`.
#[derive(Clone, Copy)]
struct Span<'a> { b: &'a [u8] }
impl<'a> Span<'a> {
    fn sub(self, start: usize, end: usize) -> Result<Self> { Ok(Self { b: self.b.get(start..end).ok_or(Error::Truncated)? }) }
    fn from(self, start: usize) -> Result<Self> { self.sub(start, self.b.len()) }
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

/// Where the samples of a track are: they lie one after the other in chunks.
pub struct Samples {
    /// The first sample of a chunk, and where the chunk is in the file.
    first: Vec<u32>,
    chunk: Vec<u64>,
    /// How long each one is, or all.
    sizes: Vec<u32>,
    all: u32,
    count: usize,
    /// The one asked for last, and where it is.
    last: (usize, u64),
}
impl Samples {
    pub fn count(&self) -> usize { self.count }
    fn size(&self, i: usize) -> u32 { if self.sizes.is_empty() { self.all } else { self.sizes[i] } }
    /// Where a sample is in the file, and how long.
    pub fn get(&mut self, i: usize) -> Option<(u64, u32)> {
        if i >= self.count { return None; }
        let k = self.first.partition_point(|&f| f as usize <= i) - 1;
        // On from the one before, so that a chunk with very many of them is not gone through each time.
        let first = self.first[k] as usize;
        let (mut j, mut at) = if self.last.0 >= first && self.last.0 <= i && self.last.1 != 0 { self.last } else { (first, self.chunk[k]) };
        while j < i { at += self.size(j) as u64; j += 1; }
        self.last = (i, at);
        Some((at, self.size(i)))
    }
}

/// A picture that can be shown without any before it: its number as they are stored, its place as they are shown, and how many
/// stored after it are shown before it (they need earlier ones, and are left out if it begins with this one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry { pub sample: u32, pub rank: u32, pub lead: u32 }

pub struct Track {
    pub kind: Kind,
    /// Parameter sets.
    pub config: Vec<Vec<u8>>,
    /// Bytes of the length before each NAL unit.
    pub width: usize,
    pub samples: Samples,
    /// When each picture is shown, in that order, in 1/`scale` seconds.
    pub pts: Vec<u64>,
    pub scale: u64,
    pub entries: Vec<Entry>,
    pub duration_us: u64,
}

pub struct Audio {
    pub config: aurora_aac::config::StreamConfig,
    pub packets: Samples,
    pub trim: u64,
    pub frames: u64,
    pub delay48: u64,
}

pub struct Movie {
    pub video: Option<Track>,
    pub audio: Option<Audio>,
    /// There is sound that cannot be decoded.
    pub silent_track: bool,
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

fn audio(moov: Span<'_>, trak: Span<'_>, md: Span<'_>, mdat: &[Range<u64>]) -> Result<Audio> {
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
    let packets = samples(st, mdat, 8192)?;
    let count = packets.count();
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

/// The longest NAL unit, and the longest parameter set.
const NAL_MAX: usize = 2 << 20;
const SETS_MAX: usize = 128;

fn u16len(b: &[u8], i: usize) -> Result<usize> {
    Ok(u16::from_be_bytes(b.get(i..i + 2).ok_or(Error::Truncated)?.try_into().unwrap()) as usize)
}

fn config(c: Span<'_>, kind: Kind, sets: &mut Vec<Vec<u8>>) -> Result<usize> {
    if c.b.first() != Some(&1) || c.b.len() > 65_536 { return Err(invalid()); }
    fn take(c: Span<'_>, at: &mut usize, count: usize, sets: &mut Vec<Vec<u8>>) -> Result<()> {
        for _ in 0..count {
            let len = u16len(c.b, *at)?;
            *at += 2;
            if len == 0 || sets.len() >= SETS_MAX { return Err(invalid()); }
            sets.push(c.sub(*at, *at + len)?.b.to_vec());
            *at += len;
        }
        Ok(())
    }
    if kind == Kind::H264 {
        let width = usize::from(c.b.get(4).ok_or(Error::Truncated)? & 3) + 1;
        let n_sps = usize::from(c.b.get(5).ok_or(Error::Truncated)? & 31);
        let mut at = 6;
        take(c, &mut at, n_sps, sets)?;
        let n_pps = *c.b.get(at).ok_or(Error::Truncated)? as usize;
        at += 1;
        take(c, &mut at, n_pps, sets)?;
        Ok(width)
    } else {
        let width = usize::from(c.b.get(21).ok_or(Error::Truncated)? & 3) + 1;
        let arrays = *c.b.get(22).ok_or(Error::Truncated)?;
        let mut at = 23;
        for _ in 0..arrays {
            let count = u16len(c.b, at + 1)?;
            at += 3;
            take(c, &mut at, count, sets)?;
        }
        Ok(width)
    }
}

/// The NAL unit at `*at` of a sample, whose length stands before it in `width` bytes. None at the sample's end.
pub(crate) fn next_nal(sample: &[u8], at: &mut usize, width: usize) -> Result<Option<Range<usize>>> {
    if *at >= sample.len() { return Ok(None); }
    let len = sample.get(*at..*at + width).ok_or_else(invalid)?.iter().fold(0usize, |v, b| (v << 8) | usize::from(*b));
    let from = *at + width;
    let end = from.checked_add(len).filter(|&e| e <= sample.len()).ok_or_else(invalid)?;
    if len == 0 || len > NAL_MAX { return Err(invalid()); }
    *at = end;
    Ok(Some(from..end))
}

fn table(b: &[u8], width: usize) -> Result<usize> {
    let n = be(b, 4)? as usize;
    if n > MAX_SAMPLES || n > b.len().saturating_sub(8) / width { return Err(invalid()); }
    Ok(n)
}

/// When the pictures are shown: in that order, and which of them can come first.
fn times(st: Span<'_>, scale: u64, count: usize) -> Result<(Vec<u64>, Vec<Entry>, u64)> {
    let stts = st.child(b"stts")?.b;
    let ctts = st.find(b"ctts")?.map(|c| c.b);
    let version = match ctts { Some(b) => *b.first().ok_or_else(invalid)?, None => 0 };
    if version > 1 { return Err(invalid()); }
    let runs = ctts.map_or(Ok(0), |b| table(b, 8))?;
    let (mut run, mut in_run, mut shift) = (0, 0usize, 0i64);
    let (mut ticks, mut last) = (0i64, i64::MIN);
    let mut pts: Vec<i64> = Vec::with_capacity(count);
    for i in 0..table(stts, 8)? {
        let n = be(stts, 8 + i * 8)? as usize;
        let d = i64::from(be(stts, 12 + i * 8)?);
        if d == 0 || n > count - pts.len() { return Err(invalid()); }
        for _ in 0..n {
            if let Some(c) = ctts {
                while in_run == 0 {
                    if run == runs { return Err(invalid()); }
                    in_run = be(c, 8 + run * 8)? as usize;
                    let delta = be(c, 12 + run * 8)?;
                    shift = if version == 0 { i64::from(delta) } else { i64::from(delta as i32) };
                    run += 1;
                }
                in_run -= 1;
            }
            pts.push(ticks + shift);
            last = last.max(ticks + shift + d);
            ticks += d;
        }
    }
    if pts.len() != count || in_run != 0 || run != runs { return Err(invalid()); }
    // Which can come first: all of them if the file does not say.
    let mut entries: Vec<(u32, i64, u32)> = Vec::new();
    let mut enter = |k: usize| {
        let at = pts[k];
        let lead = pts[k + 1..].iter().take_while(|&&p| p < at).count() as u32;
        entries.push((k as u32, at, lead));
    };
    match st.find(b"stss")? {
        None => (0..count).for_each(&mut enter),
        Some(s) => {
            let mut before = 0;
            for i in 0..be(s.b, 4)? as usize {
                let k = be(s.b, 8 + i * 4)? as usize;
                if k <= before || k > count { return Err(invalid()); }
                before = k;
                enter(k - 1);
            }
        }
    }
    pts.sort_unstable();
    let first = pts[0];
    let us = |ticks: u64| ticks as u128 * 1_000_000 / u128::from(scale);
    let all = us(ticks.max(last - first) as u64);
    if all > LONGEST_US || all < count as u128 * 4000 { return Err(invalid()); }
    let entries = entries.into_iter().map(|(sample, at, lead)| Entry { sample, rank: pts.partition_point(|&p| p < at) as u32, lead }).collect();
    Ok((pts.into_iter().map(|p| (p - first) as u64).collect(), entries, all as u64))
}

fn samples(st: Span<'_>, permitted: &[Range<u64>], most: u32) -> Result<Samples> {
    let stsz = st.child(b"stsz")?.b;
    let all = be(stsz, 4)?;
    let count = be(stsz, 8)? as usize;
    if count == 0 || count > MAX_SAMPLES || all > most || (all == 0 && count > stsz.len().saturating_sub(12) / 4) {
        return Err(invalid());
    }
    let sizes: Vec<u32> = if all != 0 { Vec::new() } else { (0..count).map(|i| be(stsz, 12 + i * 4)).collect::<Result<_>>()? };
    if sizes.iter().any(|&n| n == 0 || n > most) { return Err(invalid()); }
    let stsc = st.child(b"stsc")?.b;
    let groups = table(stsc, 12)?;
    let (offsets, size) = match st.find(b"stco")? {
        Some(o) => (o.b, 4),
        None => (st.child(b"co64")?.b, 8),
    };
    let chunks = table(offsets, size)?;
    if groups == 0 || chunks == 0 { return Err(invalid()); }
    let mut s = Samples { first: Vec::with_capacity(chunks), chunk: Vec::with_capacity(chunks), sizes, all, count, last: (0, 0) };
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
            let at = if size == 4 { u64::from(be(offsets, pos)?) } else { wide(offsets, pos)? };
            if n > count - sample { return Err(invalid()); }
            let len: u64 = (sample..sample + n).map(|i| s.size(i) as u64).sum();
            let end = at.checked_add(len).ok_or_else(invalid)?;
            if at == 0 || !permitted.iter().any(|r| r.start <= at && end <= r.end) { return Err(invalid()); }
            s.first.push(sample as u32);
            s.chunk.push(at);
            sample += n;
        }
    }
    if sample != count { return Err(invalid()); }
    Ok(s)
}

/// The boxes of the file itself: `moov`, and where `mdat` are.
fn top(file: &dyn Source) -> Result<(Vec<u8>, Vec<Range<u64>>)> {
    let (mut moov, mut mdat) = (None, Vec::new());
    let (mut pos, len) = (0, file.len());
    let mut most = 10_000;
    while pos < len {
        most -= 1;
        if most == 0 || len - pos < 8 { return Err(invalid()); }
        let h = file.bytes(pos, 8)?;
        let (head, n) = match be(&h, 0)? {
            0 => (8, len - pos),
            1 => (16, wide(&file.bytes(pos + 8, 8)?, 0)?),
            n => (8, n as u64),
        };
        if n < head || n > len - pos { return Err(invalid()); }
        match &h[4..8] {
            b"moov" if moov.is_none() => {
                if n > MOOV_MAX { return Err(unsupported("a film as long as this one")); }
                moov = Some(file.bytes(pos + head, (n - head) as usize)?);
            }
            b"mdat" if mdat.len() < 64 => mdat.push(pos + head..pos + n),
            b"moof" => return Err(unsupported("fragmented MP4 video")),
            _ => {}
        }
        pos += n;
    }
    Ok((moov.ok_or_else(invalid)?, mdat))
}

pub fn parse(file: &dyn Source) -> Result<Movie> { parse_inner(file, false) }

/// AVC only, for the hardware bring-up feed.
pub(crate) fn avc_feed(file: &dyn Source) -> Result<Track> {
    parse_inner(file, true)?.video.ok_or_else(|| unsupported("expected a flat AVC MP4"))
}

fn parse_inner(file: &dyn Source, avc_feed: bool) -> Result<Movie> {
    let (moov, mdat) = top(file)?;
    let moov = Span { b: &moov };
    let mut movie = Movie { video: None, audio: None, silent_track: false };
    let mut sound = false;
    for item in moov.boxes() {
        let (tag, trak) = item?;
        if &tag != b"trak" { continue; }
        let md = trak.child(b"mdia")?;
        let hdlr = md.child(b"hdlr")?;
        match hdlr.b.get(8..12) {
            Some(b"soun") => {
                sound = true;
                if !avc_feed && movie.audio.is_none() { movie.audio = audio(moov, trak, md, &mdat).ok(); }
            }
            Some(b"vide") if movie.video.is_none() => {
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
                let scale = u64::from(timescale(md.child(b"mdhd")?.b)?);
                let mut sets = Vec::new();
                let width = config(c, kind, &mut sets)?;
                let samples = samples(st, &mdat, SAMPLE_MAX)?;
                let (pts, entries, duration_us) = times(st, scale, samples.count())?;
                movie.video = Some(Track { kind, config: sets, width, samples, pts, scale, entries, duration_us });
            }
            _ => {}
        }
    }
    movie.silent_track = sound && movie.audio.is_none();
    if movie.video.is_none() && movie.audio.is_none() { return Err(unsupported(if avc_feed { "expected a flat AVC MP4" } else { "MP4 has neither AVC or HEVC video nor AAC-LC sound" })); }
    Ok(movie)
}
