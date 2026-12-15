//! AVC / HEVC software playback. Compressed NALs are indexed once, then
//! decoded in bounded batches; only a bounded reorder window is retained.
use crate::{mp4, Error, Image, Kind, Result};
use alloc::{borrow::Cow, boxed::Box, collections::VecDeque, format, string::String, vec::Vec};
use core::ops::Range;
use rust_h264::{decoder::{Frame as AvcFrame, OrderedDecoder}, nal::{NalUnit, NalUnitType}};
use aurora_hevc::{Decoder as HevcDecoder, Frame as HevcFrame, PixelData};

pub const MAX_FILE: usize = 24 * 1024 * 1024;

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
        if end <= start || end - start > 2 * 1024 * 1024 || nals.len() >= mp4::MAX_NALS {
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

pub struct Video {
    kind: Kind,
    pub has_muted_audio: bool,
    pub audio: Option<crate::mp4audio::Stream>,
    shape: Shape,
    nals: Vec<Range<usize>>,
    pts: Vec<u64>,
    pub duration_us: u64,
    codec: Codec,
    next: usize,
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

/// Pictures kept decoded ahead (the one waiting to be shown and the next).
const AHEAD: usize = 2;

impl Video {
    pub fn open(file: &[u8], format: Kind) -> Result<Self> {
        if !matches!(format, Kind::IsoBmff | Kind::H264 | Kind::Hevc) {
            return Err(unsupported("not an AVC or HEVC video"));
        }
        if file.len() > MAX_FILE { return Err(unsupported("native video input exceeds 24 MiB")); }
        let track = if format == Kind::IsoBmff { Some(mp4::parse(file)?) } else { None };
        let (kind, nals, mut pts, mut duration_us, has_muted_audio, audio) = match track {
            Some(t) => (t.kind, t.nals, t.pts, t.duration_us, t.silent_track, t.audio.map(crate::mp4audio::Stream::new)),
            None => (format, annex_b(file)?, Vec::new(), 0, false, None),
        };
        let shape = nals.iter().take(128).find_map(|r| {
            let b = &file[r.clone()];
            if kind == Kind::H264 && b[0] & 31 == 7 { Some(avc_nal(b).and_then(|n| avc_shape(&n))) }
            else if kind == Kind::Hevc && b[0] >> 1 == 33 { Some(hevc_nal(b).and_then(|n| hevc_shape(&n))) }
            else { None }
        }).ok_or(bad("missing AVC or HEVC sequence header"))??;
        if pts.is_empty() {
            let count = nals.iter().filter(|r| first_slice(kind, &file[(*r).clone()])).count();
            if count == 0 || count > mp4::MAX_SAMPLES { return Err(bad("invalid Annex B picture count")); }
            pts = (0..count as u64).map(|i| i * shape.frame_us).collect();
            duration_us = count as u64 * shape.frame_us;
        }
        let codec = Codec::new(kind, shape);
        Ok(Self { kind, has_muted_audio, audio, shape, nals, pts, duration_us, codec, next: 0, eof: false,
            queue: VecDeque::new(), shown: 0, presented: 0, dropped: 0, max_skew_us: 0, latest_frame: 0 })
    }

    pub fn description(&self) -> String {
        let label = if self.kind == Kind::H264 { "H.264 / AVC" } else { "H.265 / HEVC" };
        format!("{label} {}x{}, {}-bit", self.shape.w, self.shape.h, self.shape.depth)
    }

    pub fn rewind(&mut self) {
        self.codec = Codec::new(self.kind, self.shape);
        self.next = 0;
        self.eof = false;
        self.queue.clear();
        self.shown = 0;
        self.presented = 0;
        self.dropped = 0;
        self.max_skew_us = 0;
        self.latest_frame = 0;
    }

    pub fn ready(&self) -> bool { !self.queue.is_empty() }
    pub fn finished(&self) -> bool { self.eof && self.queue.is_empty() }

    /// Keep decoder work per desktop tick bounded, even before first output. One picture is decoded ahead of
    /// the one waiting to be shown, so a picture that falls due is presented at once instead of waiting for its
    /// own decode (and the sound refill of the same step).
    pub fn pump(&mut self, file: &[u8]) -> Result<()> {
        if self.eof || self.queue.len() >= AHEAD { return Ok(()); }
        for _ in 0..4 {
            let Some(r) = self.nals.get(self.next) else {
                match &mut self.codec {
                    Codec::Avc(d) => self.queue.extend(d.flush().into_iter().map(Picture::Avc)),
                    Codec::Hevc(d) => self.queue.extend(core::iter::from_fn(|| d.flush()).map(Picture::Hevc)),
                }
                self.eof = true;
                if self.shown + self.queue.len() != self.pts.len() { return Err(bad("decoded picture count differs from video timeline")); }
                return Ok(());
            };
            let b = file.get(r.clone()).ok_or(Error::Truncated)?;
            self.next += 1;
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
            if self.shown + self.queue.len() > self.pts.len() { return Err(bad("extra decoded picture")); }
            if self.queue.len() >= AHEAD { break; }
        }
        Ok(())
    }

    pub fn due(&self, clock: u64) -> bool {
        self.ready() && self.pts.get(self.shown).is_some_and(|&p| p <= clock)
    }

    pub fn present(&mut self, clock: u64, pixels: Vec<u32>) -> Result<Option<Image>> {
        let mut latest = None;
        while self.due(clock) {
            if latest.is_some() { self.dropped += 1; }
            latest = self.queue.pop_front();
            self.shown += 1;
        }
        if let Some(p) = latest {
            self.presented += 1;
            let late = clock.saturating_sub(self.pts[self.shown - 1]);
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
            assert!(m.audio.is_empty());
            let v = m.native_video.as_mut().unwrap();
            assert!(!v.has_muted_audio);
            assert_eq!((v.shape.w, v.shape.h, v.shape.depth), (96, 64, depth));
            let pts_at = |i: u64| (i + if vfr { i / 3 } else { 0 }) * 50_000;
            assert_eq!(v.pts, (0..18).map(pts_at).collect::<Vec<_>>(), "{name}");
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
                assert!(crate::Media::open(&data[..data.len() - 11], name).is_err(), "{name} truncated");
            }
        }
        let f = fs::read(out.join("fragment.mp4")).unwrap();
        assert!(matches!(crate::Media::open(&f, "fragment.mp4"), Err(Error::Unsupported(_))));
        assert!(crate::Media::open(b"\0\0\x01\x67\x01", "broken.h264").is_err());
        assert!(crate::Media::open(b"\0\0\x01\x42\x01\x80", "broken.hevc").is_err());

        for (name, rate, ch, min_snr) in [("avc.mp4", 44_100, 1, 45.0), ("hevc-aac.mp4", 48_000, 2, 65.0)] {
            let file = fs::read(out.join(name)).unwrap();
            let mut m = crate::Media::open(&file, name).unwrap();
            let stream = m.native_video.as_mut().unwrap().audio.as_mut().expect("AAC track");
            assert_eq!(stream.source(), (rate, ch));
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
            let stereo = crate::resample::to_stereo48(&crate::Pcm { rate, channels: ch, samples: decoded });
            let (power, error) = samples.iter().zip(&stereo).fold((0f64, 0f64), |(s, e), (&a, &b)| {
                (s + f64::from(b).powi(2), e + (f64::from(a) - f64::from(b)).powi(2))
            });
            let snr = 10.0 * (power / error.max(1.0)).log10();
            std::eprintln!("{name}: {snr:.1} dB against FFmpeg");
            assert!(snr > min_snr, "{name} SNR {snr}");
            stream.rewind();
            assert_eq!(stream.read(&file, &mut buf).unwrap(), buf.len());
            assert_eq!(buf, samples[..buf.len()]);
            // Simulate refilling DMA from a point in the already decoded buffer.
            assert!(stream.resume_at(123));
            assert_eq!(stream.read(&file, &mut buf).unwrap(), buf.len());
            assert_eq!(buf, samples[246..246 + buf.len()]);
            stream.rewind();
            assert!(stream.read(&file[..32], &mut buf).is_err());
        }
        let file = fs::read(out.join("alac.mp4")).unwrap();
        let v = crate::Media::open(&file, "alac.mp4").unwrap().native_video.unwrap();
        assert!(v.has_muted_audio && v.audio.is_none());
        let file = fs::read(out.join("delayed.mp4")).unwrap();
        let mut stream = crate::Media::open(&file, "delayed.mp4").unwrap().native_video.unwrap().audio.unwrap();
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
