//! AVC / HEVC software playback. Coded pictures are read when they are due and
//! decoded in bounded batches; only a bounded reorder window is retained.
use crate::mp4::{self, Entry};
use crate::source::Source;
use crate::{Error, Image, Kind, Result};
use alloc::{borrow::Cow, boxed::Box, collections::VecDeque, format, string::String, vec::Vec};
use core::ops::Range;
use rust_h264::{decoder::{Frame as AvcFrame, OrderedDecoder}, nal::{NalUnit, NalUnitType}};
use aurora_hevc::{Decoder as HevcDecoder, Frame as HevcFrame, PixelData};

/// The largest file that is nothing but NAL units (`.h264`, `.hevc`): it is searched through and kept whole.
pub const MAX_FILE: usize = 24 * 1024 * 1024;
const MAX_NALS: usize = 100_000;
/// Parameter sets given again after a jump in such a file.
const SETS: usize = 64;

fn bad(s: &'static str) -> Error { Error::Format(s) }
fn unsupported(s: &str) -> Error { Error::Unsupported(String::from(s)) }
fn codec_error(e: impl core::fmt::Display) -> Error { Error::Unsupported(format!("video decode: {e}")) }

fn annex_b(file: &[u8]) -> Result<Vec<Range<usize>>> {
    fn code(b: &[u8]) -> Option<usize> {
        b.windows(3).position(|v| v == [0, 0, 1])
    }
    let first = code(file).ok_or(bad("Annex B start code missing"))?;
    if file[..first].iter().any(|&b| b != 0) { return Err(bad("invalid Annex B prefix")); }
    let mut nals = Vec::new();
    let mut start = first + 3;
    loop {
        let next = code(&file[start..]).map(|n| n + start);
        let mut end = next.unwrap_or(file.len());
        while end > start && file[end - 1] == 0 { end -= 1; }
        if end <= start || end - start > 2 * 1024 * 1024 || nals.len() >= MAX_NALS {
            return Err(bad("invalid or oversized Annex B NAL"));
        }
        nals.push(start..end);
        if let Some(n) = next { start = n + 3; } else { break; }
    }
    Ok(nals)
}

pub(crate) fn avc_nal(bytes: &[u8]) -> Result<NalUnit<'_>> {
    let h = bytes[0];
    if h & 0x80 != 0 { return Err(bad("invalid AVC NAL header")); }
    if matches!(h & 31, 7 | 8) && bytes.len() > 4096 { return Err(bad("oversized AVC parameter set")); }
    let mut payload = &bytes[1..];
    let rbsp = if payload.windows(3).any(|w| w == [0, 0, 3]) {
        let mut out = Vec::with_capacity(payload.len());
        while let Some(at) = payload.windows(3).position(|w| w == [0, 0, 3]) {
            out.extend_from_slice(&payload[..at + 2]);
            payload = &payload[at + 3..];
        }
        out.extend_from_slice(payload);
        Cow::Owned(out)
    } else { Cow::Borrowed(payload) };
    Ok(NalUnit { nal_ref_idc: (h >> 5) & 3, nal_unit_type: NalUnitType::from(h & 31), rbsp })
}

fn hevc_nal(bytes: &[u8]) -> Result<aurora_hevc::NalUnit<'_>> {
    if matches!(bytes[0] >> 1, 32..=34) && bytes.len() > 4096 { return Err(bad("oversized HEVC parameter set")); }
    let nal = aurora_hevc::nal::parse_nal(bytes).ok_or(bad("invalid HEVC NAL header"))?;
    if nal.nuh_layer_id != 0 { return Err(unsupported("multilayer HEVC is not supported")); }
    Ok(nal)
}

#[derive(Clone, Copy)]
struct Shape {
    w: u32,
    h: u32,
    depth: u8,
    full_range: bool,
    hd_matrix: bool,
    reorder: usize,
    frame_us: u64,
}

fn dimensions(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 || w > 1280 || h > 736 || w & 1 != 0 || h & 1 != 0 {
        return Err(unsupported("video exceeds the 1280 × 736 coded limit or has invalid dimensions"));
    }
    Ok(())
}

pub(crate) fn avc_dimensions_8bit(n: &NalUnit<'_>) -> Result<(u32, u32)> {
    let s = avc_shape(n)?;
    if s.depth != 8 { return Err(unsupported("Intel AVC bring-up requires 8-bit 4:2:0")); }
    Ok((s.w, s.h))
}

fn avc_shape(n: &NalUnit<'_>) -> Result<Shape> {
    let s = rust_h264::sps::parse_sps(&n.rbsp).map_err(codec_error)?;
    dimensions(s.pic_width_in_mbs_minus1.saturating_add(1).saturating_mul(16),
        s.pic_height_in_map_units_minus1.saturating_add(1).saturating_mul(16))?;
    dimensions(s.width(), s.height())?;
    if !s.frame_mbs_only_flag || s.chroma_format_idc != 1 || s.max_num_ref_frames > 8
        || s.bit_depth_luma_minus8 != s.bit_depth_chroma_minus8 || !matches!(s.bit_depth_luma_minus8, 0 | 2)
        || s.max_num_reorder_frames.unwrap_or(16) > 16 {
        return Err(unsupported("AVC requires progressive 8- or 10-bit 4:2:0, at most 8 reference frames"));
    }
    let frame_us = s.frame_rate().map(|(num, den)| u64::from(den) * 1_000_000 / u64::from(num))
        .filter(|u| (4_000..=1_000_000).contains(u)).unwrap_or(40_000);
    Ok(Shape { w: s.width(), h: s.height(), depth: (8 + s.bit_depth_luma_minus8) as u8,
        full_range: s.video_full_range_flag, hd_matrix: s.matrix_coefficients == 1
            || (s.matrix_coefficients == 2 && s.width() >= 1280),
        reorder: s.max_num_reorder_frames.unwrap_or(16) as usize, frame_us })
}

fn hevc_shape(n: &aurora_hevc::NalUnit<'_>) -> Result<Shape> {
    let s = aurora_hevc::sps::parse_sps(&n.rbsp).map_err(codec_error)?;
    dimensions(s.pic_width_in_luma_samples, s.pic_height_in_luma_samples)?;
    let min_block = 1 << s.min_cb_log2_size_y;
    if s.pic_width_in_luma_samples % min_block != 0 || s.pic_height_in_luma_samples % min_block != 0 {
        return Err(bad("invalid HEVC coding block alignment"));
    }
    if 2 * (u64::from(s.conf_win_left_offset) + u64::from(s.conf_win_right_offset)) >= u64::from(s.pic_width_in_luma_samples)
        || 2 * (u64::from(s.conf_win_top_offset) + u64::from(s.conf_win_bottom_offset)) >= u64::from(s.pic_height_in_luma_samples)
    { return Err(bad("invalid HEVC conformance window")); }
    dimensions(s.cropped_width(), s.cropped_height())?;
    if s.vui.field_sequence || !matches!(s.profile_tier_level.general_profile_idc, 1..=3)
        || s.chroma_format_idc != 1 || !matches!(s.bit_depth_luma, 8 | 10)
        || s.bit_depth_luma != s.bit_depth_chroma || s.sps_max_dec_pic_buffering_minus1 > 7
        || s.sps_max_num_reorder_pics > s.sps_max_dec_pic_buffering_minus1 {
        return Err(unsupported("HEVC requires progressive Main/Main 10 4:2:0 with at most 8 buffered pictures"));
    }
    Ok(Shape { w: s.cropped_width(), h: s.cropped_height(), depth: s.bit_depth_luma,
        full_range: s.vui.full_range, hd_matrix: s.vui.matrix_coefficients == 1
            || (s.vui.matrix_coefficients == 2 && s.cropped_width() >= 1280),
        reorder: s.sps_max_num_reorder_pics as usize, frame_us: s.vui.frame_us.unwrap_or(40_000) })
}

enum Picture { Avc(AvcFrame), Hevc(HevcFrame) }

impl Picture {
    fn rgb(self, shape: Shape, mut px: Vec<u32>) -> Result<Image> {
        let w = shape.w as usize;
        let h = shape.h as usize;
        let sh = shape.depth - 8;
        match self {
            Self::Avc(f) if (f.width, f.height, f.bit_depth) == (shape.w, shape.h, shape.depth) => {
                let n = f.bytes_per_sample();
                let need = w * h * n;
                if f.y.len() != need || f.u.len() != need / 4 || f.v.len() != need / 4 {
                    return Err(bad("invalid AVC picture planes"));
                }
                let get = |p: &[u8], i: usize| (f.sample(p, i) >> sh) as i32;
                fill_rgb(&mut px, shape, |i| get(&f.y, i), |i| get(&f.u, i), |i| get(&f.v, i));
            }
            Self::Hevc(f) if (f.width, f.height, f.bit_depth) == (shape.w, shape.h, shape.depth) => {
                let len = |p: &PixelData| match p { PixelData::U8(v) => v.len(), PixelData::U16(v) => v.len() };
                if len(&f.y) != w * h || len(&f.u) != w * h / 4 || len(&f.v) != w * h / 4 {
                    return Err(bad("invalid HEVC picture planes"));
                }
                let get = |p: &PixelData, i: usize| match p { PixelData::U8(v) => i32::from(v[i]),
                    PixelData::U16(v) => i32::from(v[i] >> sh) };
                fill_rgb(&mut px, shape, |i| get(&f.y, i), |i| get(&f.u, i), |i| get(&f.v, i));
            }
            _ => return Err(unsupported("video changed picture format mid-stream")),
        }
        Ok(Image { w: shape.w, h: shape.h, px })
    }
}

fn fill_rgb(px: &mut Vec<u32>, s: Shape, y: impl Fn(usize) -> i32, u: impl Fn(usize) -> i32, v: impl Fn(usize) -> i32) {
    fill_rgb_with(px, s, y, u, v, cfg!(all(target_arch = "x86_64", target_feature = "sse2")));
}

fn fill_rgb_with(px: &mut Vec<u32>, s: Shape, y: impl Fn(usize) -> i32, u: impl Fn(usize) -> i32,
    v: impl Fn(usize) -> i32, simd: bool) {
    let w = s.w as usize;
    px.resize(w * s.h as usize, 0);
    let (scale, offset, rv, gu, gv, bu) = match (s.full_range, s.hd_matrix) {
        (false, false) => (298, 16, 409, 100, 208, 516),
        (false, true) => (298, 16, 459, 55, 136, 541),
        (true, false) => (256, 0, 359, 88, 183, 454),
        (true, true) => (256, 0, 403, 48, 120, 475),
    };
    let clip = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u32;
    for (row, dst) in px.chunks_exact_mut(w).enumerate() {
        let mut start = 0;
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if simd {
            for out in dst.chunks_exact_mut(4) {
                let i = row * w + start;
                let j = row / 2 * (w / 2) + start / 2;
                let luma = core::array::from_fn(|k| (y(i + k) - offset) as i16);
                rgb4(out, luma, [(u(j) - 128) as i16, (u(j + 1) - 128) as i16],
                    [(v(j) - 128) as i16, (v(j + 1) - 128) as i16], [scale, rv, gu, gv, bu].map(|x| x as i16));
                start += 4;
            }
        }
        let _ = simd;
        for (col, p) in dst.iter_mut().enumerate().skip(start) {
            let i = (row / 2) * (w / 2) + col / 2;
            let l = (y(row * w + col) - offset) * scale;
            let (cb, cr) = (u(i) - 128, v(i) - 128);
            *p = clip(l + rv * cr) << 16 | clip(l - gu * cb - gv * cr) << 8 | clip(l + bu * cb);
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
fn rgb4(dst: &mut [u32], [y0, y1, y2, y3]: [i16; 4],
    [u0, u1]: [i16; 2], [v0, v1]: [i16; 2], [scale, rv, gu, gv, bu]: [i16; 5]) {
    use core::arch::x86_64::*;
    debug_assert_eq!(dst.len(), 4);
    // SSE2 is enabled for this target. Store is unaligned and writes exactly four pixels.
    unsafe {
        let weights = |a, b| _mm_setr_epi16(a, b, a, b, a, b, a, b);
        let l = _mm_madd_epi16(_mm_setr_epi16(y0, 1, y1, 1, y2, 1, y3, 1), weights(scale, 128));
        let uv = _mm_setr_epi16(u0, v0, u0, v0, u1, v1, u1, v1);
        let zero = _mm_setzero_si128();
        let channel = |a, b| {
            let n = _mm_srai_epi32::<8>(_mm_add_epi32(l, _mm_madd_epi16(uv, weights(a, b))));
            _mm_packus_epi16(_mm_packs_epi32(n, zero), zero)
        };
        let bg = _mm_unpacklo_epi8(channel(bu, 0), channel(-gu, -gv));
        let ra = _mm_unpacklo_epi8(channel(0, rv), zero);
        _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_unpacklo_epi16(bg, ra));
    }
}

enum Codec {
    Avc(Box<OrderedDecoder>),
    Hevc(Box<HevcDecoder>),
}

impl Codec {
    fn new(kind: Kind, s: Shape) -> Self {
        if kind == Kind::H264 { Self::Avc(Box::new(OrderedDecoder::with_max_depth(s.reorder))) }
        else { Self::Hevc(Box::new(HevcDecoder::with_limits(aurora_hevc::DecodeLimits {
            max_picture_pixels: 1280 * 736,
            max_picture_memory_bytes: 16 * 1024 * 1024,
        }).with_display_order())) }
    }
}

/// The video of a film as the decoder takes it: NAL units in the order they are stored.
struct Feed {
    /// Parameter sets, given first and again after each jump, and how many of them have been given.
    sets: Vec<Vec<u8>>,
    given: usize,
    from: From,
}
enum From {
    /// A file that is nothing but NAL units, all of it in memory.
    Units { data: Vec<u8>, nals: Vec<Range<usize>>, next: usize },
    /// Samples of an MP4 file, read one after the other (but for those in `skip`): `at` is where in `buf` the next unit is.
    Samples { list: mp4::Samples, width: usize, next: usize, skip: Range<usize>, buf: Vec<u8>, at: usize },
}
impl Feed {
    fn next(&mut self, file: &dyn Source) -> Result<Option<&[u8]>> {
        if self.given < self.sets.len() { self.given += 1; return Ok(Some(&self.sets[self.given - 1])); }
        match &mut self.from {
            From::Units { data, nals, next } => { *next += 1; Ok(nals.get(*next - 1).map(|r| &data[r.clone()])) }
            From::Samples { list, width, next, skip, buf, at } => loop {
                if let Some(r) = mp4::next_nal(buf, at, *width)? { return Ok(Some(&buf[r])); }
                while skip.contains(next) { *next += 1; }
                let Some((from, len)) = list.get(*next) else { return Ok(None) };
                buf.resize(len as usize, 0);
                file.read(from, buf)?;
                (*next, *at) = (*next + 1, 0);
            },
        }
    }
    /// The units of the first picture or so, for what describes the film.
    fn begin(&mut self, file: &dyn Source, mut look: impl FnMut(&[u8]) -> bool) -> Result<()> {
        for _ in 0..128 { match self.next(file)? { Some(b) if !look(b) => {} _ => break } }
        self.go(0, 0..0);
        Ok(())
    }
    fn go(&mut self, to: usize, leave: Range<usize>) {
        self.given = 0;
        match &mut self.from {
            From::Units { next, .. } => *next = to,
            From::Samples { next, skip, buf, at, .. } => { (*next, *skip, *at) = (to, leave, 0); buf.clear(); }
        }
    }
}

/// When pictures are shown, in that order.
enum Times {
    /// One after the other, this many microseconds each.
    Even(usize, u64),
    /// In 1/`.1` seconds.
    Listed(Vec<u64>, u64),
}
impl Times {
    fn count(&self) -> usize { match self { Times::Even(n, _) => *n, Times::Listed(l, _) => l.len() } }
    fn us(&self, i: usize) -> u64 { match self { Times::Even(_, us) => i as u64 * us, Times::Listed(l, scale) => (l[i] as u128 * 1_000_000 / *scale as u128) as u64 } }
}

pub struct Video {
    kind: Kind,
    shape: Shape,
    feed: Feed,
    times: Times,
    entries: Vec<Entry>,
    pub duration_us: u64,
    codec: Codec,
    eof: bool,
    queue: VecDeque<Picture>,
    shown: usize,
    pub presented: u64,
    pub dropped: u64,
    pub max_skew_us: u64,
    /// The picture that was presented latest (index in presentation order).
    pub latest_frame: usize,
}

fn first_slice(kind: Kind, b: &[u8]) -> bool {
    let h = b[0];
    if kind == Kind::H264 { matches!(h & 31, 1 | 5) && b.get(1).is_some_and(|b| b & 0x80 != 0) }
    else { (h >> 1) <= 31 && b.get(2).is_some_and(|b| b & 0x80 != 0) }
}
/// A slice of a picture after which nothing needs what came before it (but for pictures that are shown earlier).
fn fresh(kind: Kind, b: &[u8]) -> bool { if kind == Kind::H264 { b[0] & 31 == 5 } else { matches!(b[0] >> 1, 16..=21) } }
fn parameter_set(kind: Kind, b: &[u8]) -> bool { if kind == Kind::H264 { matches!(b[0] & 31, 7 | 8 | 13 | 15) } else { matches!(b[0] >> 1, 32..=34) } }

/// Pictures kept decoded ahead (the one waiting to be shown and the next).
const AHEAD: usize = 2;
/// Pictures looked at for one that a jump can begin with, on each side of where it is to go.
const TRIES: usize = 32;

impl Video {
    /// The film in an MP4 file.
    pub(crate) fn from_track(file: &dyn Source, t: mp4::Track) -> Result<Self> {
        let feed = Feed { sets: t.config, given: 0, from: From::Samples { list: t.samples, width: t.width, next: 0, skip: 0..0, buf: Vec::new(), at: 0 } };
        Self::new(file, t.kind, feed, Times::Listed(t.pts, t.scale), t.entries, t.duration_us)
    }
    /// A file that is nothing but the coded video.
    pub(crate) fn from_units(file: &dyn Source, kind: Kind) -> Result<Self> {
        if file.len() > MAX_FILE as u64 { return Err(unsupported("native video input exceeds 24 MiB")); }
        let data = file.bytes(0, file.len() as usize)?;
        let nals = annex_b(&data)?;
        let (mut entries, mut count) = (Vec::new(), 0u32);
        for (k, r) in nals.iter().enumerate().filter(|(_, r)| first_slice(kind, &data[(*r).clone()])) {
            // (Pictures shown before one that can come first are stored before it, except after a CRA picture.)
            if fresh(kind, &data[r.clone()]) && data[r.start] >> 1 != 21 { entries.push(Entry { sample: k as u32, rank: count, lead: 0 }); }
            count += 1;
        }
        if count == 0 { return Err(bad("invalid Annex B picture count")); }
        let feed = Feed { sets: Vec::new(), given: 0, from: From::Units { data, nals, next: 0 } };
        let mut v = Self::new(file, kind, feed, Times::Even(count as usize, 0), entries, 0)?;
        (v.times, v.duration_us) = (Times::Even(count as usize, v.shape.frame_us), count as u64 * v.shape.frame_us);
        Ok(v)
    }
    fn new(file: &dyn Source, kind: Kind, mut feed: Feed, times: Times, entries: Vec<Entry>, duration_us: u64) -> Result<Self> {
        let mut shape = None;
        feed.begin(file, |b| {
            if kind == Kind::H264 && b[0] & 31 == 7 { shape = Some(avc_nal(b).and_then(|n| avc_shape(&n))) }
            else if kind == Kind::Hevc && b[0] >> 1 == 33 { shape = Some(hevc_nal(b).and_then(|n| hevc_shape(&n))) }
            shape.is_some()
        })?;
        let shape = shape.ok_or(bad("missing AVC or HEVC sequence header"))??;
        let codec = Codec::new(kind, shape);
        Ok(Self { kind, shape, feed, times, entries, duration_us, codec, eof: false,
            queue: VecDeque::new(), shown: 0, presented: 0, dropped: 0, max_skew_us: 0, latest_frame: 0 })
    }

    pub fn description(&self) -> String {
        let label = if self.kind == Kind::H264 { "H.264 / AVC" } else { "H.265 / HEVC" };
        format!("{label} {}x{}, {}-bit", self.shape.w, self.shape.h, self.shape.depth)
    }

    pub fn rewind(&mut self) {
        self.go(0, 0, 0..0);
        self.presented = 0;
        self.dropped = 0;
        self.max_skew_us = 0;
        self.latest_frame = 0;
    }
    fn go(&mut self, to: usize, rank: usize, leave: Range<usize>) {
        self.codec = Codec::new(self.kind, self.shape);
        self.feed.go(to, leave);
        self.eof = false;
        self.queue.clear();
        self.shown = rank;
    }

    fn entry(&self, i: usize) -> Entry { self.entries.get(i).copied().unwrap_or(Entry { sample: i as u32, rank: i as u32, lead: 0 }) }
    /// Whether a jump can really begin with this one: the file says so of pictures that need earlier ones, too.
    fn fits(&mut self, file: &dyn Source, i: usize) -> Result<bool> {
        let e = self.entry(i);
        if e.sample == 0 { return Ok(true); }
        let From::Samples { list, width, .. } = &mut self.feed.from else { return Ok(true) };
        let Some((from, len)) = list.get(e.sample as usize) else { return Ok(false) };
        let b = file.bytes(from, len as usize)?;
        let (mut at, kind) = (0, self.kind);
        while let Some(r) = mp4::next_nal(&b, &mut at, *width)? { if first_slice(kind, &b[r.clone()]) { return Ok(fresh(kind, &b[r])); } }
        Ok(false)
    }
    /// Goes to a picture that needs none before it: the last one up to `to`, or, if that would not be a step forward from
    /// `now` although `to` is, the first one after it. Says when it is shown; none if there is no such picture.
    pub fn seek(&mut self, file: &dyn Source, to: u64, now: u64) -> Result<Option<u64>> {
        let n = if self.entries.is_empty() { self.times.count() } else { self.entries.len() };
        let (mut a, mut b) = (0, n);
        while a < b { let m = (a + b) / 2; if self.times.us(self.entry(m).rank as usize) <= to { a = m + 1 } else { b = m } }
        let back = (a.saturating_sub(TRIES)..a).rev();
        let mut found = None;
        for i in back { if self.fits(file, i)? { found = Some(i); break; } }
        if to > now && found.is_none_or(|i| self.times.us(self.entry(i).rank as usize) <= now) {
            found = None;
            for i in a..n.min(a + TRIES) { if self.fits(file, i)? { found = Some(i); break; } }
            if found.is_none() { return Ok(None); }
        }
        // (The first picture can always come first.)
        let e = self.entry(found.unwrap_or(0));
        let k = e.sample as usize;
        if let From::Units { data, nals, .. } = &self.feed.from {
            // What was said before this picture counts.
            let mut sets: Vec<Vec<u8>> = nals[..k].iter().rev().map(|r| &data[r.clone()]).filter(|b| parameter_set(self.kind, b)).take(SETS).map(<[u8]>::to_vec).collect();
            sets.reverse();
            self.feed.sets = sets;
        }
        self.go(k, e.rank as usize, k + 1..k + 1 + e.lead as usize);
        Ok(Some(self.times.us(e.rank as usize)))
    }

    pub fn ready(&self) -> bool { !self.queue.is_empty() }
    pub fn finished(&self) -> bool { self.eof && self.queue.is_empty() }

    /// Keep decoder work per desktop tick bounded, even before first output. One picture is decoded ahead of
    /// the one waiting to be shown, so a picture that falls due is presented at once instead of waiting for its
    /// own decode (and the sound refill of the same step).
    pub fn pump(&mut self, file: &dyn Source) -> Result<()> {
        if self.eof || self.queue.len() >= AHEAD { return Ok(()); }
        for _ in 0..4 {
            let Some(b) = self.feed.next(file)? else {
                match &mut self.codec {
                    Codec::Avc(d) => self.queue.extend(d.flush().into_iter().map(Picture::Avc)),
                    Codec::Hevc(d) => self.queue.extend(core::iter::from_fn(|| d.flush()).map(Picture::Hevc)),
                }
                self.eof = true;
                if self.shown + self.queue.len() != self.times.count() { return Err(bad("decoded picture count differs from video timeline")); }
                return Ok(());
            };
            let shape = self.shape;
            let check = |actual: Shape| {
                if (actual.w, actual.h, actual.depth, actual.reorder, actual.full_range, actual.hd_matrix, actual.frame_us)
                    != (shape.w, shape.h, shape.depth, shape.reorder, shape.full_range, shape.hd_matrix, shape.frame_us) {
                    Err(unsupported("sequence format changed during playback"))
                } else { Ok(()) }
            };
            match &mut self.codec {
                Codec::Avc(d) => {
                    let n = avc_nal(b)?;
                    if n.nal_unit_type == NalUnitType::Sps { check(avc_shape(&n)?)?; }
                    self.queue.extend(d.decode_nal(&n).map_err(codec_error)?.into_iter().map(Picture::Avc));
                }
                Codec::Hevc(d) => {
                    let n = hevc_nal(b)?;
                    if n.nal_unit_type == aurora_hevc::NalUnitType::Sps { check(hevc_shape(&n)?)?; }
                    d.decode_nal(&n).map_err(codec_error)?;
                    self.queue.extend(core::iter::from_fn(|| d.next_output()).map(Picture::Hevc));
                }
            }
            if self.shown + self.queue.len() > self.times.count() { return Err(bad("extra decoded picture")); }
            if self.queue.len() >= AHEAD { break; }
        }
        Ok(())
    }

    pub fn due(&self, clock: u64) -> bool { self.ready() && self.shown < self.times.count() && self.times.us(self.shown) <= clock }

    pub fn present(&mut self, clock: u64, pixels: Vec<u32>) -> Result<Option<Image>> {
        let mut latest = None;
        while self.due(clock) {
            if latest.is_some() { self.dropped += 1; }
            latest = self.queue.pop_front();
            self.shown += 1;
        }
        if let Some(p) = latest {
            self.presented += 1;
            let late = clock.saturating_sub(self.times.us(self.shown - 1));
            if late > self.max_skew_us { self.max_skew_us = late; self.latest_frame = self.shown - 1; }
            p.rgb(self.shape, pixels).map(Some)
        } else { Ok(None) }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn native_video_matches_reference_in_display_order() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let out = root.join("target/media-tests/native");
        assert!(Command::new("bash").arg(root.join("scripts/native-video-fixtures.sh")).arg(&out)
            .env("REFERENCES", "1").status().unwrap().success());

        for (name, stem, depth) in [
            ("avc.mp4", "avc", 8), ("avc.h264", "avc", 8), ("hevc.mp4", "hevc", 8),
            ("hevc.hevc", "hevc", 8), ("main10.mp4", "main10", 10),
            ("open-gop.mp4", "open-gop", 8), ("vfr.mp4", "vfr", 8),
        ] {
            let data = fs::read(out.join(name)).unwrap();
            let yuv = fs::read(out.join(format!("{stem}.yuv"))).unwrap();
            let mut m = crate::Media::open(&data, name).unwrap();
            let vfr = name == "vfr.mp4";
            assert_eq!(m.duration_ms(), if vfr { 1150 } else { 900 }, "{name}");
            assert!(!m.mute);
            let v = m.native_video.as_mut().unwrap();
            assert_eq!((v.shape.w, v.shape.h, v.shape.depth), (96, 64, depth));
            let pts_at = |i: u64| (i + if vfr { i / 3 } else { 0 }) * 50_000;
            assert_eq!((0..v.times.count()).map(|i| v.times.us(i)).collect::<Vec<_>>(), (0..18).map(pts_at).collect::<Vec<_>>(), "{name}");
            let ylen = 96 * 64;
            let plane_len = ylen * usize::from(if depth == 10 { 2u8 } else { 1 });
            assert_eq!(yuv.len(), 18 * plane_len * 3 / 2);
            for i in 0..18 {
                for _ in 0..100 {
                    v.pump(&data).unwrap();
                    if v.ready() { break; }
                }
                let pts = pts_at(i as u64);
                if pts > 0 { assert!(!v.due(pts - 1), "{name} frame {i} early"); }
                let img = v.present(pts, Vec::new()).unwrap().expect("decoded frame");
                let start = i * plane_len * 3 / 2;
                let sample = |j: usize| {
                    if depth == 10 {
                        i32::from(u16::from_le_bytes([yuv[start + 2 * j], yuv[start + 2 * j + 1]]) >> 2)
                    } else { i32::from(yuv[start + j]) }
                };
                let mut expected = Vec::new();
                fill_rgb_with(&mut expected, v.shape, sample, |j| sample(ylen + j),
                    |j| sample(ylen + ylen / 4 + j), false);
                let channel_error = |a: u32, b: u32| [0u32, 8, 16].into_iter()
                    .map(|s| ((a >> s) & 255).abs_diff((b >> s) & 255)).sum::<u32>();
                let sum: u32 = expected.iter().zip(&img.px).map(|(&a, &b)| channel_error(a, b)).sum();
                assert!(sum <= 2 * 3 * ylen as u32, "{name} picture {i}: mean RGB error {}", sum as f64 / (3 * ylen) as f64);
            }
            for _ in 0..100 {
                v.pump(&data).unwrap();
                if v.finished() { break; }
            }
            assert!(v.finished());
            assert_eq!((v.presented, v.dropped, v.max_skew_us), (18, 0, 0));
            v.rewind();
            assert!(!v.finished());
            assert_eq!(v.presented, 0);
            for _ in 0..100 {
                v.pump(&data).unwrap();
                if v.ready() { break; }
            }
            assert!(v.present(0, Vec::new()).unwrap().is_some());

            if name.ends_with(".mp4") {
                assert!(crate::Media::open(&&data[..data.len() - 11], name).is_err(), "{name} truncated");
            }
        }
        let f = fs::read(out.join("fragment.mp4")).unwrap();
        assert!(matches!(crate::Media::open(&f, "fragment.mp4"), Err(Error::Unsupported(_))));
        assert!(crate::Media::open(&&b"\0\0\x01\x67\x01"[..], "broken.h264").is_err());
        assert!(crate::Media::open(&&b"\0\0\x01\x42\x01\x80"[..], "broken.hevc").is_err());

        for (name, rate, ch, min_snr) in [("avc.mp4", 44_100, 1, 45.0), ("hevc-aac.mp4", 48_000, 2, 65.0)] {
            let file = fs::read(out.join(name)).unwrap();
            let mut m = crate::Media::open(&file, name).unwrap();
            let stream = m.sound.as_mut().expect("AAC track");
            assert_eq!(stream.source(), (rate, ch, "AAC-LC"));
            let mut samples = Vec::new();
            let mut buf = [0; 1186]; // Deliberately not a multiple of the AAC frame length.
            loop {
                let n = stream.read(&file, &mut buf).unwrap();
                if n == 0 { break; }
                samples.extend_from_slice(&buf[..n]);
            }
            assert_eq!(samples.len(), 43_200 * 2);
            let reference = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(out.join(name))
                .args(["-map", "0:a:0", "-c:a", "pcm_s16le", "-f", "s16le", "-"]).output().unwrap();
            assert!(reference.status.success());
            let decoded = reference.stdout.chunks_exact(2).map(|x| i16::from_le_bytes([x[0], x[1]])).collect::<Vec<_>>();
            assert!(decoded.len() >= (rate * 9 / 10 * u32::from(ch)) as usize);
            let both: Vec<i16> = decoded.chunks(ch as usize).flat_map(|c| [c[0], c[c.len() - 1]]).collect();
            let stereo = crate::tests::to_48k(rate, &both);
            let (power, error) = samples.iter().zip(&stereo).fold((0f64, 0f64), |(s, e), (&a, &b)| {
                (s + f64::from(b).powi(2), e + (f64::from(a) - f64::from(b)).powi(2))
            });
            let snr = 10.0 * (power / error.max(1.0)).log10();
            std::eprintln!("{name}: {snr:.1} dB against FFmpeg");
            assert!(snr > min_snr, "{name} SNR {snr}");
            stream.seek(0);
            assert_eq!(stream.read(&file, &mut buf).unwrap(), buf.len());
            assert_eq!(buf, samples[..buf.len()]);
            // Simulate refilling DMA from a point in the already decoded buffer.
            assert!(stream.resume_at(123));
            assert_eq!(stream.read(&file, &mut buf).unwrap(), buf.len());
            assert_eq!(buf, samples[246..246 + buf.len()]);
            stream.seek(0);
            assert!(stream.read(&&file[..32], &mut buf).is_err());
        }
        let file = fs::read(out.join("alac.mp4")).unwrap();
        let m = crate::Media::open(&file, "alac.mp4").unwrap();
        assert!(m.mute && m.sound.is_none() && m.native_video.is_some());
        let file = fs::read(out.join("delayed.mp4")).unwrap();
        let mut stream = crate::Media::open(&file, "delayed.mp4").unwrap().sound.unwrap();
        let mut buf = alloc::vec![0i16; 24_000];
        assert_eq!(stream.read(&file, &mut buf).unwrap(), buf.len());
        // FFmpeg may absorb the priming frames into the delayed media interval.
        assert!(buf[..16_000].iter().all(|&x| x == 0));
        assert!(buf[20_000..].iter().any(|&x| x.abs() > 100));
    }
}
    #[test]
    fn simd_color_matches_scalar_including_row_tail() {
        for full_range in [false, true] {
            for hd_matrix in [false, true] {
                let s = Shape { w: 14, h: 12, depth: 8, full_range, hd_matrix, frame_us: 40_000, reorder: 0 };
                let y = |i: usize| ((i * 179 + i / 3) % 256) as i32;
                let u = |i: usize| ((i * 67) % 256) as i32;
                let v = |i: usize| ((i * 101 + 253) % 256) as i32;
                let (mut scalar, mut simd) = (Vec::new(), Vec::new());
                fill_rgb_with(&mut scalar, s, y, u, v, false);
                fill_rgb(&mut simd, s, y, u, v);
                assert_eq!(scalar, simd);
            }
        }
    }
