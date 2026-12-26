//! Pictures from files that nobody vouches for (docs/PICTURES.md). A file is read as a stream, and of the picture only
//! the part that is wanted is kept, in the size it is wanted in. So the memory used depends on what is shown, not on the
//! file: a photo of 50 million pixels takes no more than a small one.
//!
//! `look` says what a file is; a `Job` works on it in short steps, so that whoever waits can do something else between them.
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::vec;
use alloc::vec::Vec;

mod bmp;
pub mod cover;
mod jpeg;
pub mod page;
mod png;
mod turn;
pub mod view;
pub use turn::Turn;

/// Where the bytes come from.
pub trait Source {
    /// Fills `buf` from `off` on. Fewer than asked for only at the end; `None` if it cannot be read any more.
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Option<usize>;
}
impl Source for &[u8] {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Option<usize> {
        let from = self.get(usize::try_from(off).unwrap_or(usize::MAX)..).unwrap_or(&[]);
        let n = from.len().min(buf.len());
        buf[..n].copy_from_slice(&from[..n]);
        Some(n)
    }
}

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Neither PNG nor JPEG nor BMP.
    Unknown,
    /// One of those, but of a kind that is not read here.
    Kind(&'static str),
    Damaged,
    TooLarge,
    /// The file cannot be read any more.
    Gone,
}
impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::Unknown => "not a picture that can be shown",
            Why::Kind(k) => k,
            Why::Damaged => "the file is damaged",
            Why::TooLarge => "the picture is too large",
            Why::Gone => "the file can no longer be read",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { Png, Jpeg, Bmp }
impl Format { pub fn name(self) -> &'static str { match self { Format::Png => "PNG", Format::Jpeg => "JPEG", Format::Bmp => "BMP" } } }

/// What a file says about itself. The size is that of the picture as it is stored; `turn` is how it is meant to be seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info { pub format: Format, pub w: u32, pub h: u32, pub turn: Turn }

/// A part of the stored picture (all of it: 0, 0, w, h), and how many pixels it becomes: never more than it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want { pub x: u32, pub y: u32, pub w: u32, pub h: u32, pub to_w: u32, pub to_h: u32 }

/// More pixels than this are not given at once.
pub const PIXELS_MAX: u64 = 4 << 20;
/// The largest width and height.
pub const SIDE_MAX: u32 = 100_000;

/// So much memory, or word that there is not so much.
pub(crate) fn room<T: Clone>(n: usize, v: T) -> Result<Vec<T>, Why> {
    let mut r = Vec::new();
    r.try_reserve_exact(n).map_err(|_| Why::TooLarge)?;
    r.resize(n, v);
    Ok(r)
}

/// Whether a file with this name is taken for a picture.
pub fn is_picture(name: &str) -> bool {
    let end = name.rsplit_once('.').map_or("", |n| n.1);
    ["png", "jpg", "jpeg", "bmp"].iter().any(|e| end.eq_ignore_ascii_case(e))
}

/// The file's bytes one after the other.
pub(crate) struct Bytes<S> { src: S, buf: Vec<u8>, at: usize, end: usize, off: u64 }
impl<S: Source> Bytes<S> {
    fn new(src: S) -> Self { Bytes { src, buf: vec![0; 32 << 10], at: 0, end: 0, off: 0 } }
    #[cold]
    fn fill(&mut self) -> Result<bool, Why> {
        let n = self.src.read_at(self.off, &mut self.buf).ok_or(Why::Gone)?;
        (self.at, self.end) = (0, n.min(self.buf.len()));
        self.off += self.end as u64;
        Ok(self.end != 0)
    }
    /// What is there now, without going on: empty at the end.
    pub fn some(&mut self) -> Result<&[u8], Why> {
        if self.at == self.end { self.fill()?; }
        Ok(&self.buf[self.at..self.end])
    }
    pub fn used(&mut self, n: usize) { self.at = (self.at + n).min(self.end); }
    #[inline]
    pub fn next(&mut self) -> Result<Option<u8>, Why> {
        if self.at == self.end && !self.fill()? { return Ok(None); }
        let b = self.buf[self.at];
        self.at += 1;
        Ok(Some(b))
    }
    /// The next byte, which has to be there.
    pub fn byte(&mut self) -> Result<u8, Why> { self.next()?.ok_or(Why::Damaged) }
    pub fn u16(&mut self) -> Result<u16, Why> { Ok(u16::from_be_bytes([self.byte()?, self.byte()?])) }
    pub fn u32(&mut self) -> Result<u32, Why> { Ok((self.u16()? as u32) << 16 | self.u16()? as u32) }
    /// On from there. What is in hand is used if it can be.
    pub fn seek(&mut self, off: u64) {
        let first = self.off - self.end as u64;
        if off >= first && off <= self.off { self.at = (off - first) as usize; } else { (self.at, self.end, self.off) = (0, 0, off); }
    }
    pub fn skip(&mut self, n: u64) {
        let here = (self.end - self.at) as u64;
        if n <= here { self.at += n as usize; } else { self.at = self.end; self.off = self.off.saturating_add(n - here); }
    }
}

/// Takes the rows of a part of a picture and makes each pixel of the result the average of what it covers, a pixel that
/// it covers partly counting for that part.
pub(crate) struct Sink {
    /// The part, in the pixels the decoder makes (which may be fewer than the file has).
    pub x0: u32, pub y0: u32, pub w: u32, pub h: u32,
    to_w: usize, to_h: usize,
    out: Vec<u8>,
    /// The row that came, made as wide as the result, sixteen times each value; and the row of the result being added up.
    line: Vec<[u32; 3]>, sum: Vec<[u32; 3]>, row: usize,
}
impl Sink {
    fn new(x0: u32, y0: u32, w: u32, h: u32, want: &Want, behind: u32) -> Result<Sink, Why> {
        let mut out = room(want.to_w as usize * want.to_h as usize * 3, 0)?;
        for o in out.chunks_exact_mut(3) { o.copy_from_slice(&rgb(behind)); }
        let line = || vec![[0; 3]; want.to_w as usize];
        Ok(Sink { x0, y0, w, h, to_w: want.to_w as usize, to_h: want.to_h as usize, out, line: line(), sum: line(), row: 0 })
    }
    /// Row `y` of the part (from 0), 0x00RRGGBB from its left edge on. They come in order, each once.
    pub fn row(&mut self, y: u32, px: &[u32]) {
        let (w, h) = (self.w as usize, self.h as usize);
        if self.row >= self.to_h || px.len() < w { return; }
        if (w, h) == (self.to_w, self.to_h) {
            let at = self.row * w * 3;
            for (o, p) in self.out[at..at + w * 3].chunks_exact_mut(3).zip(px) { o.copy_from_slice(&rgb(*p)); }
            self.row += 1;
            return;
        }
        if w == self.to_w { for (o, p) in self.line.iter_mut().zip(px) { *o = rgb(*p).map(|c| c as u32 * 16); } } else {
            // On a ruler of `w` x `to_w`, a pixel that came is `to_w` long and one of the result `w`.
            let (mut i, mut left) = (0, self.to_w);
            for o in &mut self.line {
                let (mut c, mut need) = ([0u32; 3], w);
                while need > 0 {
                    let n = left.min(need);
                    for (c, v) in c.iter_mut().zip(rgb(px[i])) { *c += v as u32 * n as u32; }
                    (need, left) = (need - n, left - n);
                    if left == 0 { (i, left) = (i + 1, self.to_w); }
                }
                *o = c.map(|c| (c as u64 * 16 / w as u64) as u32);
            }
        }
        // The same downwards, where this row may belong to two of the result.
        let (from, to) = (y as u64 * self.to_h as u64, (y as u64 + 1) * self.to_h as u64);
        while self.row < self.to_h {
            let (a, b) = (self.row as u64 * h as u64, (self.row as u64 + 1) * h as u64);
            if a >= to { break; }
            let n = (b.min(to) - a.max(from).min(to)) as u32;
            for (s, l) in self.sum.iter_mut().zip(&self.line) { for i in 0..3 { s[i] += l[i] * n; } }
            if b > to { break; }
            let at = self.row * self.to_w * 3;
            for (o, s) in self.out[at..at + self.to_w * 3].chunks_exact_mut(3).zip(&mut self.sum) {
                for i in 0..3 { o[i] = ((s[i] as u64 + h as u64 * 8) / (h as u64 * 16)).min(255) as u8; }
                *s = [0; 3];
            }
            self.row += 1;
        }
    }
    /// One pixel of the part, in any order: the last one that comes for a place stays.
    pub fn put(&mut self, x: u32, y: u32, px: u32) {
        if x >= self.w || y >= self.h { return; }
        let (ox, oy) = ((x as u64 * self.to_w as u64 / self.w as u64) as usize, (y as u64 * self.to_h as u64 / self.h as u64) as usize);
        let at = (oy * self.to_w + ox) * 3;
        self.out[at..at + 3].copy_from_slice(&rgb(px));
    }
}
#[inline]
fn rgb(p: u32) -> [u8; 3] { [(p >> 16) as u8, (p >> 8) as u8, p as u8] }

enum Decoder { Png(png::Png), Jpeg(jpeg::Jpeg), Bmp(bmp::Bmp) }

fn head<S: Source>(b: &mut Bytes<S>) -> Result<(Info, Decoder), Why> {
    let first = [b.next()?.ok_or(Why::Unknown)?, b.next()?.ok_or(Why::Unknown)?];
    if first == [0xFF, 0xD8] {
        let j = jpeg::Jpeg::head(b)?;
        return Ok((Info { format: Format::Jpeg, w: j.w, h: j.h, turn: j.turn }, Decoder::Jpeg(j)));
    }
    if first == *b"BM" {
        let p = bmp::Bmp::head(b)?;
        return Ok((Info { format: Format::Bmp, w: p.w, h: p.h, turn: Turn::NONE }, Decoder::Bmp(p)));
    }
    if first != [0x89, b'P'] { return Err(Why::Unknown); }
    for want in b"NG\r\n\x1a\n" { if b.next()? != Some(*want) { return Err(Why::Unknown); } }
    let p = png::Png::head(b)?;
    Ok((Info { format: Format::Png, w: p.w, h: p.h, turn: Turn::NONE }, Decoder::Png(p)))
}

/// What the file is.
pub fn look<S: Source>(src: S) -> Result<Info, Why> { head(&mut Bytes::new(src)).map(|h| h.0) }

/// A picture on its way.
pub struct Job<S> { bytes: Bytes<S>, dec: Decoder, sink: Sink, pub info: Info, pub want: Want, damaged: bool, done: bool }
impl<S: Source> Job<S> {
    /// `want` gets the file's description and says what part of it to make. `behind` (0x00RRGGBB) shows through what is not opaque.
    pub fn new(src: S, behind: u32, want: impl FnOnce(&Info) -> Want) -> Result<Job<S>, Why> {
        let mut bytes = Bytes::new(src);
        let (info, mut dec) = head(&mut bytes)?;
        let mut t = want(&info);
        (t.x, t.y) = (t.x.min(info.w - 1), t.y.min(info.h - 1));
        (t.w, t.h) = (t.w.clamp(1, info.w - t.x), t.h.clamp(1, info.h - t.y));
        (t.to_w, t.to_h) = (t.to_w.clamp(1, t.w), t.to_h.clamp(1, t.h));
        if t.to_w as u64 * t.to_h as u64 > PIXELS_MAX { return Err(Why::TooLarge); }
        let sink = match &mut dec {
            Decoder::Png(_) | Decoder::Bmp(_) => Sink::new(t.x, t.y, t.w, t.h, &t, behind)?,
            Decoder::Jpeg(j) => { let (x, y, w, h) = j.scale_for(&t)?; Sink::new(x, y, w, h, &t, behind)? }
        };
        if let Decoder::Png(p) = &mut dec { p.behind = rgb(behind); }
        Ok(Job { bytes, dec, sink, info, want: t, damaged: false, done: false })
    }
    /// Goes on a little. True once there is no more to do. What can be read of a damaged file is kept.
    pub fn step(&mut self) -> Result<bool, Why> {
        if self.done { return Ok(true); }
        let r = match &mut self.dec {
            Decoder::Png(p) => p.step(&mut self.bytes, &mut self.sink),
            Decoder::Jpeg(j) => j.step(&mut self.bytes, &mut self.sink),
            Decoder::Bmp(p) => p.step(&mut self.bytes, &mut self.sink),
        };
        match r {
            Ok(done) => self.done = done,
            Err(Why::Damaged) => (self.damaged, self.done) = (true, true),
            Err(e) => return Err(e),
        }
        if self.done { if let Decoder::Jpeg(j) = &self.dec { self.damaged |= j.damaged; } }
        Ok(self.done)
    }
    /// Part of the file could not be read, and shows as what is behind the picture, or wrong.
    pub fn damaged(&self) -> bool { self.damaged }
    /// `want.to_w` x `want.to_h` pixels, three bytes each: red, green, blue.
    pub fn take(self) -> Vec<u8> { self.sink.out }
}
