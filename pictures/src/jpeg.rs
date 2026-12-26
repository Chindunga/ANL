//! JPEG with Huffman codes and eight bits a sample: the plain kind and the progressive one, grey, colour and the four
//! colours of print, with any of the usual coarser colour planes.
//!
//! A picture that is wanted smaller is worked out smaller: each block of 8x8 becomes 4x4, 2x2 or one pixel, from the
//! coarse part of its numbers. Of a progressive file, which has the numbers of a block in many places, only the blocks of
//! the wanted part are kept, and of the others a note of which numbers are not zero, as the file relies on that.
use crate::{room, Bytes, Sink, Source, Turn, Want, Why};
use alloc::vec;
use alloc::vec::Vec;

/// Where the numbers of a block go, in the order the file has them.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63];
/// Notes for a progressive picture take eight bytes a block; no more than this in all.
const NOTES_MAX: usize = 3 << 20;
/// Numbers kept for a progressive picture.
const KEPT_MAX: usize = 3 << 19;
const SCANS_MAX: u32 = 1000;

/// cos(k * pi / 16) * 8192.
const COS: [i32; 9] = [8192, 8035, 7568, 6811, 5793, 4551, 3135, 1598, 0];
/// What each number of a line of `n` adds to each pixel, times 8192: half the cosine, and the first over the root of eight.
const fn waves(n: usize) -> [[i32; 8]; 8] {
    let mut t = [[0; 8]; 8];
    let mut x = 0;
    while x < n {
        t[x][0] = 2896;
        let mut u = 1;
        while u < n {
            let k = (2 * x + 1) * u * (8 / n) % 32;
            let k = if k > 16 { 32 - k } else { k };
            let c = if k > 8 { -COS[16 - k] } else { COS[k] };
            t[x][u] = c / 2;
            u += 1;
        }
        x += 1;
    }
    t
}
const WAVES: [[[i32; 8]; 8]; 4] = [waves(1), waves(2), waves(4), waves(8)];

struct Huff { /** For the next nine bits: length and value, or 0 for a longer code. */ fast: Vec<u16>, /** Past the last code of each length, and what leads from a code to its value. */ past: [i32; 18], lead: [i32; 17], values: Vec<u8> }
impl Huff {
    fn new(counts: &[u8; 16], values: Vec<u8>) -> Result<Huff, Why> {
        let mut h = Huff { fast: vec![0; 512], past: [0; 18], lead: [0; 17], values };
        let (mut code, mut k) = (0i32, 0i32);
        for len in 1..=16usize {
            h.lead[len] = k - code;
            for _ in 0..counts[len - 1] {
                if code >= 1 << len { return Err(Why::Damaged); }
                if len <= 9 { for f in 0..1usize << (9 - len) { h.fast[(code as usize) << (9 - len) | f] = (len as u16) << 8 | h.values[k as usize] as u16; } }
                (code, k) = (code + 1, k + 1);
            }
            h.past[len] = code;
            code <<= 1;
        }
        Ok(h)
    }
}

/// The bits of a scan. At a marker it stops and gives zeros.
#[derive(Default)]
struct Bits { acc: u64, n: u32, marker: Option<u8>, /** Bits given that were not there. */ made_up: u32 }
impl Bits {
    #[inline]
    fn fill<S: Source>(&mut self, b: &mut Bytes<S>) -> Result<(), Why> {
        while self.n <= 48 {
            let byte = if self.marker.is_some() { self.made_up += 8; 0 } else {
                match b.next()? {
                    Some(0xFF) => {
                        let mut m = b.next()?;
                        while m == Some(0xFF) { m = b.next()?; }
                        match m { Some(0) => 0xFF, m => { self.marker = Some(m.unwrap_or(0xD9)); continue; } }
                    }
                    Some(v) => v,
                    None => { self.marker = Some(0xD9); continue; }
                }
            };
            self.acc = self.acc << 8 | byte as u64;
            self.n += 8;
        }
        Ok(())
    }
    /// More of the bits were made up than there can be in hand: the data is over.
    fn over(&self) -> bool { self.made_up > self.n }
    /// `n` bits, at most 16.
    #[inline]
    fn get<S: Source>(&mut self, b: &mut Bytes<S>, n: u32) -> Result<i32, Why> {
        if n == 0 { return Ok(0); }
        if self.n < n { self.fill(b)?; }
        self.n -= n;
        Ok((self.acc >> self.n) as i32 & ((1 << n) - 1))
    }
    /// A number of `n` bits as the file writes them: those that begin with 0 are negative.
    #[inline]
    fn number<S: Source>(&mut self, b: &mut Bytes<S>, n: u32) -> Result<i32, Why> {
        let v = self.get(b, n)?;
        Ok(if n != 0 && v < 1 << (n - 1) { v - (1 << n) + 1 } else { v })
    }
    #[inline]
    fn code<S: Source>(&mut self, b: &mut Bytes<S>, h: &Huff) -> Result<u8, Why> {
        if self.n < 16 { self.fill(b)?; }
        let f = h.fast[(self.acc >> (self.n - 9)) as usize & 511];
        if f != 0 { self.n -= f as u32 >> 8; return Ok(f as u8); }
        let next = (self.acc >> (self.n - 16)) as i32 & 0xFFFF;
        for len in 10..=16 {
            let code = next >> (16 - len);
            if code < h.past[len] {
                self.n -= len as u32;
                return h.values.get((code + h.lead[len]) as usize).copied().ok_or(Why::Damaged);
            }
        }
        Err(Why::Damaged)
    }
}

struct Comp {
    id: u8, h: u32, v: u32, table: usize,
    /// Pixels a block gets each way: more in a coarser plane, so that nothing of it is lost in a smaller picture.
    n: u32,
    dc: usize, ac: usize, before: i32,
    /// Blocks across and down, and with those that fill up the last units.
    bw: u32, bh: u32, full_w: u32, full_h: u32,
    /// Of a picture whose numbers are kept: those of the wanted blocks, and which are not zero in each block there is.
    kept: Vec<i16>, notes: Vec<u64>,
    /// Pixels of one row of units, and that row spread to the picture's width.
    strip: Vec<u8>, stride: usize, line: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Scan { comps: [usize; 4], n: usize, from: usize, to: usize, high: u32, low: u32 }

enum At { Scan(Scan), Markers, Out }

pub(crate) struct Jpeg {
    pub w: u32, pub h: u32, pub turn: Turn, pub damaged: bool,
    progressive: bool, keep: bool,
    comps: Vec<Comp>, hmax: u32, vmax: u32,
    tables: [Option<[u16; 64]>; 4], dc: [Option<Huff>; 4], ac: [Option<Huff>; 4],
    every: u32,
    adobe: Option<u8>, jfif: bool,
    bits: Bits,
    at: At, scans: u32,
    /// The next unit of the scan, and the zeros it still has from a run over many blocks.
    unit: u32, run: u32,
    /// Units until the next restart, and those before it are lost.
    until: u32, lost: bool,
    /// Pixels a block of the finest plane gets each way, and the wanted units: across, down.
    n: u32, ux: (u32, u32), uy: (u32, u32),
    /// The next row of units for the result.
    out_row: u32,
    row: Vec<u32>,
}

impl Jpeg {
    /// Up to the first scan. The two bytes before are read.
    pub fn head<S: Source>(b: &mut Bytes<S>) -> Result<Jpeg, Why> {
        let mut j = Jpeg { w: 0, h: 0, turn: Turn::NONE, damaged: false, progressive: false, keep: false, comps: Vec::new(), hmax: 1, vmax: 1, tables: [None; 4], dc: [const { None }; 4], ac: [const { None }; 4],
                           every: 0, adobe: None, jfif: false, bits: Bits::default(), at: At::Markers, scans: 0, unit: 0, run: 0, until: 0, lost: false, n: 8, ux: (0, 0), uy: (0, 0), out_row: 0, row: Vec::new() };
        if !j.markers(b, None)? { return Err(Why::Damaged); }
        // One scan with all there is needs nothing kept.
        if let At::Scan(s) = &j.at { j.keep = j.progressive || s.n != j.comps.len(); }
        Ok(j)
    }

    /// Reads on to the next scan, which is then the present one. False at the end of the picture.
    fn markers<S: Source>(&mut self, b: &mut Bytes<S>, mut first: Option<u8>) -> Result<bool, Why> {
        loop {
            let m = match first.take() {
                Some(m) => m,
                None => {
                    while b.byte()? != 0xFF {}
                    let mut m = b.byte()?;
                    while m == 0xFF { m = b.byte()?; }
                    m
                }
            };
            match m {
                0 | 1 | 0xD0..=0xD8 => continue,
                0xD9 => return Ok(false),
                _ => {}
            }
            let mut len = b.u16()?.checked_sub(2).ok_or(Why::Damaged)? as usize;
            match m {
                0xC0..=0xC2 => { self.frame(b, len, m == 0xC2)?; len = 0; }
                0xC3 | 0xC5..=0xC7 => return Err(Why::Kind("a kind of JPEG that is not read (lossless)")),
                0xC9..=0xCB | 0xCD..=0xCF => return Err(Why::Kind("a kind of JPEG that is not read (arithmetic codes)")),
                0xC4 => while len > 0 {
                    let kind = b.byte()?;
                    let mut counts = [0u8; 16];
                    for c in &mut counts { *c = b.byte()?; }
                    let n: usize = counts.iter().map(|c| *c as usize).sum();
                    if kind & 0xEC != 0 || n > 256 || len < 17 + n { return Err(Why::Damaged); }
                    let mut values = Vec::with_capacity(n);
                    for _ in 0..n { values.push(b.byte()?); }
                    len -= 17 + n;
                    (if kind >> 4 == 0 { &mut self.dc } else { &mut self.ac })[kind as usize & 3] = Some(Huff::new(&counts, values)?);
                },
                0xDB => while len > 0 {
                    let kind = b.byte()?;
                    let size = if kind >> 4 == 0 { 65 } else { 129 };
                    if kind & 0xEC != 0 || len < size { return Err(Why::Damaged); }
                    let mut t = [0u16; 64];
                    for z in ZIGZAG { t[z as usize] = if kind >> 4 == 0 { b.byte()? as u16 } else { b.u16()? }; }
                    self.tables[kind as usize & 3] = Some(t);
                    len -= size;
                },
                0xDD if len >= 2 => { self.every = b.u16()? as u32; len -= 2; }
                0xDA => { self.scan(b, len)?; return Ok(true); }
                0xE0 if len >= 5 => { let mut id = [0; 5]; for c in &mut id { *c = b.byte()?; } self.jfif |= &id == b"JFIF\0"; len -= 5; }
                0xE1 => { let n = len.min(1024); let mut data = Vec::with_capacity(n); for _ in 0..n { data.push(b.byte()?); } if let Some(o) = held(&data) { self.turn = Turn::from_exif(o); } len -= n; }
                0xEE if len >= 12 => { let mut id = [0; 12]; for c in &mut id { *c = b.byte()?; } if id.starts_with(b"Adobe") { self.adobe = Some(id[11]); } len -= 12; }
                _ => {}
            }
            b.skip(len as u64);
        }
    }

    fn frame<S: Source>(&mut self, b: &mut Bytes<S>, len: usize, progressive: bool) -> Result<(), Why> {
        if !self.comps.is_empty() || len < 6 { return Err(Why::Damaged); }
        let bits = b.byte()?;
        (self.h, self.w) = (b.u16()? as u32, b.u16()? as u32);
        let n = b.byte()? as usize;
        if len != 6 + 3 * n || self.w == 0 { return Err(Why::Damaged); }
        if bits != 8 { return Err(Why::Kind("a kind of JPEG that is not read (more than 8 bits)")); }
        if self.h == 0 { return Err(Why::Kind("a kind of JPEG that is not read (no height)")); }
        if !matches!(n, 1 | 3 | 4) { return Err(Why::Kind("a kind of JPEG that is not read (its colours)")); }
        self.progressive = progressive;
        for _ in 0..n {
            let (id, hv, table) = (b.byte()?, b.byte()?, b.byte()?);
            let (h, v) = (hv as u32 >> 4, hv as u32 & 15);
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) || table > 3 { return Err(Why::Damaged); }
            // A single plane is as fine as the picture, whatever it says.
            let (h, v) = if n == 1 { (1, 1) } else { (h, v) };
            self.comps.push(Comp { id, h, v, table: table as usize, n: 8, dc: 0, ac: 0, before: 0, bw: 0, bh: 0, full_w: 0, full_h: 0, kept: Vec::new(), notes: Vec::new(), strip: Vec::new(), stride: 0, line: Vec::new() });
        }
        (self.hmax, self.vmax) = (self.comps.iter().map(|c| c.h).max().unwrap_or(1), self.comps.iter().map(|c| c.v).max().unwrap_or(1));
        let (ux, uy) = self.units();
        let (w, h, hmax, vmax) = (self.w, self.h, self.hmax, self.vmax);
        for c in &mut self.comps {
            (c.bw, c.bh) = ((w * c.h).div_ceil(hmax).div_ceil(8), (h * c.v).div_ceil(vmax).div_ceil(8));
            (c.full_w, c.full_h) = (ux * c.h, uy * c.v);
        }
        Ok(())
    }
    /// Units across and down.
    fn units(&self) -> (u32, u32) { (self.w.div_ceil(8 * self.hmax), self.h.div_ceil(8 * self.vmax)) }

    fn scan<S: Source>(&mut self, b: &mut Bytes<S>, len: usize) -> Result<(), Why> {
        let n = b.byte()? as usize;
        if self.comps.is_empty() || !(1..=self.comps.len()).contains(&n) || len != 4 + 2 * n { return Err(Why::Damaged); }
        let mut s = Scan { comps: [0; 4], n, from: 0, to: 63, high: 0, low: 0 };
        for k in 0..n {
            let (id, t) = (b.byte()?, b.byte()?);
            let i = self.comps.iter().position(|c| c.id == id).ok_or(Why::Damaged)?;
            if s.comps[..k].contains(&i) || t & 0xCC != 0 { return Err(Why::Damaged); }
            s.comps[k] = i;
            (self.comps[i].dc, self.comps[i].ac, self.comps[i].before) = (t as usize >> 4, t as usize & 3, 0);
        }
        let (from, to, hl) = (b.byte()? as usize, b.byte()? as usize, b.byte()? as u32);
        if self.progressive {
            (s.from, s.to, s.high, s.low) = (from, to, hl >> 4, hl & 15);
            let fits = if from == 0 { to == 0 } else { to < 64 && from <= to && n == 1 };
            if !fits || s.low > 13 || (s.high != 0 && s.high != s.low + 1) { return Err(Why::Damaged); }
        }
        for &i in &s.comps[..n] {
            let c = &self.comps[i];
            let dc = s.from == 0 && s.high == 0;
            if (dc && self.dc[c.dc].is_none()) || (s.to > 0 && self.ac[c.ac].is_none()) { return Err(Why::Damaged); }
        }
        self.scans += 1;
        if self.scans > SCANS_MAX { return Err(Why::Damaged); }
        (self.bits, self.unit, self.run, self.until, self.lost) = (Bits::default(), 0, 0, self.every, false);
        self.at = At::Scan(s);
        Ok(())
    }

    /// Settles how small the blocks become for `want`, and gives the wanted part in those pixels.
    pub fn scale_for(&mut self, want: &Want) -> Result<(u32, u32, u32, u32), Why> {
        self.n = [1, 2, 4].into_iter().find(|n| want.w * n >= want.to_w * 8 && want.h * n >= want.to_h * 8).unwrap_or(8);
        let n = self.n;
        let whole = |v: u32| (v * n).div_ceil(8);
        let cut = |at: u32, len: u32, all: u32| { let a = at * n / 8; (a, ((at + len) * n).div_ceil(8).min(whole(all)).max(a + 1)) };
        let ((x0, x1), (y0, y1)) = (cut(want.x, want.w, self.w), cut(want.y, want.h, self.h));
        let (across, down) = (self.hmax * n, self.vmax * n);
        (self.ux, self.uy) = ((x0 / across, x1.div_ceil(across)), (y0 / down, y1.div_ceil(down)));
        self.out_row = self.uy.0;
        let (ux, uy) = (self.ux.1 - self.ux.0, self.uy.1 - self.uy.0);
        for c in &mut self.comps {
            c.n = n;
            while c.n < 8 && across % (c.h * c.n * 2) == 0 && down % (c.v * c.n * 2) == 0 { c.n *= 2; }
        }
        if self.keep {
            let blocks = |c: &Comp| c.full_w as usize * c.full_h as usize;
            let kept = |c: &Comp| (ux * c.h) as usize * (uy * c.v) as usize * (c.n * c.n) as usize;
            if self.comps.iter().map(blocks).sum::<usize>() * 8 > NOTES_MAX || self.comps.iter().map(kept).sum::<usize>() > KEPT_MAX { return Err(Why::TooLarge); }
            for c in &mut self.comps { (c.notes, c.kept) = (room(blocks(c), 0)?, room(kept(c), 0)?); }
        }
        for c in &mut self.comps {
            c.stride = (ux * c.h * c.n) as usize;
            // Grey in the middle, for what is lost.
            c.strip = room(c.stride * (c.v * c.n) as usize, 128)?;
            c.line = vec![0; (ux * across) as usize];
        }
        Ok((x0, y0, x1 - x0, y1 - y0))
    }

    /// Goes on by a row of units. True once the wanted part is there.
    pub fn step<S: Source>(&mut self, b: &mut Bytes<S>, sink: &mut Sink) -> Result<bool, Why> {
        match self.at {
            At::Scan(s) => {
                let one = s.n == 1 && (self.keep || self.comps.len() == 1);
                let (across, down) = if one { let c = &self.comps[s.comps[0]]; (c.bw, c.bh) } else { self.units() };
                let y = self.unit / across;
                if y >= down || self.bits.over() {
                    // What is missing of the last scan of a plain picture is gone.
                    if y < down { self.damaged = true; }
                    if !self.keep { while self.out_row < self.uy.1 { self.show(sink); } return Ok(true); }
                    let m = self.bits.marker.take().filter(|m| !(0xD0..=0xD7).contains(m));
                    match self.markers(b, m) {
                        Ok(true) => {}
                        Ok(false) => self.at = At::Out,
                        Err(Why::Gone) => return Err(Why::Gone),
                        Err(_) => { self.damaged = true; self.at = At::Out; }
                    }
                    return Ok(false);
                }
                for x in 0..across { self.unit(b, &s, one, x, y)?; }
                self.unit += across;
                if !self.keep && y >= self.uy.0 { self.show(sink); }
                Ok(!self.keep && self.out_row >= self.uy.1)
            }
            // `scale_for` was called, and `head` ended at a scan.
            At::Markers => Err(Why::Damaged),
            At::Out => {
                if self.out_row < self.uy.1 { self.blocks(self.out_row); self.show(sink); }
                Ok(self.out_row >= self.uy.1)
            }
        }
    }

    /// One unit of the scan.
    fn unit<S: Source>(&mut self, b: &mut Bytes<S>, s: &Scan, one: bool, x: u32, y: u32) -> Result<(), Why> {
        if self.every != 0 {
            if self.until == 0 { self.restart(b, s)?; }
            self.until -= 1;
        }
        if self.lost { return Ok(()); }
        for &i in &s.comps[..s.n] {
            let (h, v) = if one { (1, 1) } else { (self.comps[i].h, self.comps[i].v) };
            for k in 0..h * v {
                let (bx, by) = (x * h + k % h, y * v + k / h);
                let r = if self.progressive { self.part(b, s, i, bx, by) } else { self.block(b, i, bx, by) };
                match r {
                    Ok(()) => {}
                    Err(Why::Gone) => return Err(Why::Gone),
                    // On from the next restart, if there are any.
                    Err(_) => { (self.lost, self.damaged) = (true, true); return Ok(()); }
                }
            }
        }
        Ok(())
    }

    /// The numbers start afresh after a restart marker, and what was lost before it ends there.
    fn restart<S: Source>(&mut self, b: &mut Bytes<S>, s: &Scan) -> Result<(), Why> {
        // Fewer than eight bits are left before the marker, so this comes to it.
        self.bits.fill(b)?;
        let mut m = self.bits.marker;
        while m.is_none() {
            // More than was asked for: on to the marker.
            self.damaged = true;
            match b.next()? { None => m = Some(0xD9), Some(0xFF) => m = b.next()?.filter(|m| *m != 0 && *m != 0xFF), _ => {} }
        }
        self.until = self.every;
        for &i in &s.comps[..s.n] { self.comps[i].before = 0; }
        self.run = 0;
        if m.is_some_and(|m| (0xD0..=0xD7).contains(&m)) { (self.bits, self.lost) = (Bits::default(), false); }
        // Another marker: the scan is over too soon.
        else { self.bits = Bits { marker: m, made_up: 1 << 20, ..Bits::default() }; (self.lost, self.damaged) = (true, true); }
        Ok(())
    }

    /// Whether block `bx`, `by` of plane `i` is wanted, and where among those.
    fn wanted(&self, i: usize, bx: u32, by: u32) -> Option<(u32, u32)> {
        let c = &self.comps[i];
        let (x0, x1, y0, y1) = (self.ux.0 * c.h, self.ux.1 * c.h, self.uy.0 * c.v, self.uy.1 * c.v);
        (bx >= x0 && bx < x1 && by >= y0 && by < y1).then(|| (bx - x0, by - y0))
    }

    /// A whole block.
    fn block<S: Source>(&mut self, b: &mut Bytes<S>, i: usize, bx: u32, by: u32) -> Result<(), Why> {
        let at = self.wanted(i, bx, by);
        let n = self.comps[i].n as usize;
        let c = &mut self.comps[i];
        let (Some(dc), Some(ac)) = (&self.dc[c.dc], &self.ac[c.ac]) else { return Err(Why::Damaged) };
        let bits = &mut self.bits;
        let len = bits.code(b, dc)? as u32;
        if len > 15 { return Err(Why::Damaged); }
        c.before = c.before.wrapping_add(bits.number(b, len)?);
        let mut v = [0i16; 64];
        v[0] = c.before as i16;
        let mut k = 1;
        while k < 64 {
            let code = bits.code(b, ac)?;
            let (zeros, len) = (code as usize >> 4, code as u32 & 15);
            if len == 0 { if zeros != 15 { break; } k += 16; continue; }
            k += zeros;
            if k > 63 { return Err(Why::Damaged); }
            v[ZIGZAG[k] as usize] = bits.number(b, len)? as i16;
            k += 1;
        }
        if bits.over() { return Err(Why::Damaged); }
        let Some((x, y)) = at else { return Ok(()) };
        if self.keep {
            let c = &mut self.comps[i];
            let across = c.stride / n;
            let to = (y as usize * across + x as usize) * n * n;
            for (r, row) in c.kept[to..to + n * n].chunks_exact_mut(n).enumerate() { row.copy_from_slice(&v[r * 8..r * 8 + n]); }
            return Ok(());
        }
        let Some(table) = &self.tables[c.table] else { return Err(Why::Damaged) };
        let from = (y % c.v) as usize * n * c.stride + x as usize * n;
        pixels(|u, w| v[w * 8 + u] as i32 * table[w * 8 + u] as i32, n, &mut c.strip[from..], c.stride);
        Ok(())
    }

    /// What a scan of a progressive picture has for a block.
    fn part<S: Source>(&mut self, b: &mut Bytes<S>, s: &Scan, i: usize, bx: u32, by: u32) -> Result<(), Why> {
        let n = self.comps[i].n as usize;
        let at = self.wanted(i, bx, by).map(|(x, y)| (y as usize * (self.comps[i].stride / n) + x as usize) * n * n);
        let c = &mut self.comps[i];
        let bits = &mut self.bits;
        let kept = &mut c.kept;
        // Where number `k` is kept, if it is.
        let place = |k: usize| { let z = ZIGZAG[k] as usize; at.filter(|_| z / 8 < n && z % 8 < n).map(|a| a + z / 8 * n + z % 8) };
        let one = 1i32 << s.low;
        if s.from == 0 {
            if s.high != 0 {
                if bits.get(b, 1)? != 0 { if let Some(p) = place(0) { kept[p] |= one as i16; } }
            } else {
                let Some(dc) = &self.dc[c.dc] else { return Err(Why::Damaged) };
                let len = bits.code(b, dc)? as u32;
                if len > 15 { return Err(Why::Damaged); }
                c.before = c.before.wrapping_add(bits.number(b, len)?);
                if let Some(p) = place(0) { kept[p] = c.before.wrapping_shl(s.low) as i16; }
            }
            return if bits.over() { Err(Why::Damaged) } else { Ok(()) };
        }
        let Some(ac) = &self.ac[c.ac] else { return Err(Why::Damaged) };
        let note = c.notes.get_mut((by * c.full_w + bx) as usize).ok_or(Why::Damaged)?;
        let mut k = s.from;
        if s.high == 0 {
            if self.run > 0 { self.run -= 1; return Ok(()); }
            while k <= s.to {
                let code = bits.code(b, ac)?;
                let (zeros, len) = (code as usize >> 4, code as u32 & 15);
                if len == 0 {
                    if zeros != 15 { self.run = (1 << zeros) - 1 + bits.get(b, zeros as u32)? as u32; break; }
                    k += 16;
                    continue;
                }
                k += zeros;
                if k > s.to { return Err(Why::Damaged); }
                let v = bits.number(b, len)? << s.low;
                *note |= 1 << k;
                if let Some(p) = place(k) { kept[p] = v as i16; }
                k += 1;
            }
            return if bits.over() { Err(Why::Damaged) } else { Ok(()) };
        }
        // One bit more for each number that is not zero yet, and new ones between them.
        let mut finer = |bits: &mut Bits, b: &mut Bytes<S>, k: usize, v: Option<i32>| -> Result<(), Why> {
            if let Some(v) = v { if let Some(p) = place(k) { kept[p] = v as i16; } return Ok(()); }
            if bits.get(b, 1)? != 0 { if let Some(p) = place(k) { let o = kept[p]; if o as i32 & one == 0 { kept[p] = o.wrapping_add(if o < 0 { -one } else { one } as i16); } } }
            Ok(())
        };
        if self.run == 0 {
            while k <= s.to {
                let code = bits.code(b, ac)?;
                let (mut zeros, len) = (code as u32 >> 4, code & 15);
                let new = match len {
                    0 if zeros != 15 => { self.run = (1 << zeros) + bits.get(b, zeros)? as u32; break; }
                    0 => None,
                    1 => Some(if bits.get(b, 1)? != 0 { one } else { -one }),
                    _ => return Err(Why::Damaged),
                };
                while k <= s.to {
                    if *note >> k & 1 != 0 { finer(bits, b, k, None)?; }
                    else if zeros == 0 { break; }
                    else { zeros -= 1; }
                    k += 1;
                }
                if let (Some(v), true) = (new, k <= s.to) { *note |= 1 << k; finer(bits, b, k, Some(v))?; }
                k += 1;
            }
        }
        if self.run > 0 {
            while k <= s.to { if *note >> k & 1 != 0 { finer(bits, b, k, None)?; } k += 1; }
            self.run -= 1;
        }
        if bits.over() { Err(Why::Damaged) } else { Ok(()) }
    }

    /// Row `u` of units from the numbers that were kept.
    fn blocks(&mut self, u: u32) {
        for c in &mut self.comps {
            let n = c.n as usize;
            let Some(table) = &self.tables[c.table] else { self.damaged = true; continue };
            let across = c.stride / n;
            for v in 0..c.v as usize {
                let first = ((u - self.uy.0) as usize * c.v as usize + v) * across;
                for x in 0..across {
                    let k = &c.kept[(first + x) * n * n..][..n * n];
                    pixels(|u, w| k[w * n + u] as i32 * table[w * 8 + u] as i32, n, &mut c.strip[v * n * c.stride + x * n..], c.stride);
                }
            }
        }
    }

    /// Gives the rows of pixels of the present row of units to the result.
    fn show(&mut self, sink: &mut Sink) {
        let (across, down) = (self.hmax * self.n, self.vmax * self.n);
        let x0 = (sink.x0 - self.ux.0 * across) as usize;
        let mut row = core::mem::take(&mut self.row);
        for y in 0..down {
            let at = self.out_row * down + y;
            if at < sink.y0 || at >= sink.y0 + sink.h { continue; }
            for c in &mut self.comps {
                // The plane's pixels in a unit, across and down.
                let (h, v) = (c.h * c.n, c.v * c.n);
                let from = &c.strip[(y * v / down) as usize * c.stride..][..c.stride];
                if h == across { c.line.copy_from_slice(from); }
                else if across % h == 0 { for (o, p) in c.line.chunks_exact_mut((across / h) as usize).zip(from) { o.fill(*p); } }
                else { for (x, o) in c.line.iter_mut().enumerate() { *o = from[x * h as usize / across as usize]; } }
            }
            row.clear();
            let to = x0 + sink.w as usize;
            let line = |i: usize| &self.comps[i].line[x0..to];
            let straight = match (self.adobe, self.jfif) { (Some(t), _) => t == 0, (None, true) => false, _ => self.comps.len() == 4 || self.comps.iter().map(|c| c.id).eq(*b"RGB") };
            match self.comps.len() {
                1 => row.extend(line(0).iter().map(|&g| g as u32 * 0x01_0101)),
                3 if straight => row.extend(line(0).iter().zip(line(1)).zip(line(2)).map(|((&r, &g), &b)| (r as u32) << 16 | (g as u32) << 8 | b as u32)),
                3 => row.extend(line(0).iter().zip(line(1)).zip(line(2)).map(|((&y, &cb), &cr)| colour(y, cb, cr))),
                _ => {
                    // Adobe writes how much light is left, not how much ink there is.
                    let light = self.adobe.is_some();
                    row.extend(line(0).iter().zip(line(1)).zip(line(2)).zip(line(3)).map(|(((&a, &b), &c), &k)| {
                        let p = if straight { (a as u32) << 16 | (b as u32) << 8 | c as u32 } else { colour(a, b, c) ^ 0xFF_FFFF };
                        let k = if light { k as u32 } else { 255 - k as u32 };
                        let p = if light { p } else { p ^ 0xFF_FFFF };
                        let by = |shift: u32| ((p >> shift & 255) * k + 127) / 255;
                        by(16) << 16 | by(8) << 8 | by(0)
                    }));
                }
            }
            sink.row(at - sink.y0, &row);
        }
        self.row = row;
        self.out_row += 1;
        // What does not come is grey.
        if !self.keep { for c in &mut self.comps { c.strip.fill(128); } }
    }
}

#[inline]
fn colour(y: u8, cb: u8, cr: u8) -> u32 {
    let (y, cb, cr) = ((y as i32) << 16 | 0x8000, cb as i32 - 128, cr as i32 - 128);
    let c = |v: i32| (v >> 16).clamp(0, 255) as u32;
    c(y + 91881 * cr) << 16 | c(y - 22554 * cb - 46802 * cr) << 8 | c(y + 116130 * cb)
}

/// The `n` x `n` pixels of a block, whose number `u` across and `w` down is `of(u, w)`.
#[inline]
fn pixels(of: impl Fn(usize, usize) -> i32, n: usize, out: &mut [u8], stride: usize) {
    let t = &WAVES[n.trailing_zeros() as usize & 3];
    let mut mid = [[0i32; 8]; 8];
    // Down each column first; those that are all zero stay so.
    for u in 0..n {
        for w in 0..n {
            let v = of(u, w);
            if v != 0 { for y in 0..n { mid[y][u] = mid[y][u].wrapping_add(v.wrapping_mul(t[y][w])); } }
        }
    }
    for (y, line) in mid.iter().take(n).enumerate() {
        let line = line.map(|v| v.wrapping_add(256) >> 9);
        let o = &mut out[y * stride..y * stride + n];
        for (x, o) in o.iter_mut().enumerate() {
            let s = line.iter().zip(&t[x]).fold(0i32, |s, (a, b)| s.wrapping_add(a.wrapping_mul(*b)));
            *o = ((s.wrapping_add(1 << 16) >> 17).wrapping_add(128)).clamp(0, 255) as u8;
        }
    }
}

/// How the camera was held, from what it wrote into the file (Exif).
fn held(d: &[u8]) -> Option<u16> {
    let t = d.strip_prefix(b"Exif\0\0")?;
    let little = match t.get(..4)? { b"II*\0" => true, b"MM\0*" => false, _ => return None };
    let u16 = |at: usize| t.get(at..at.checked_add(2)?).map(|b| if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let u32 = |at: usize| Some(if little { u16(at)? as u32 | (u16(at + 2)? as u32) << 16 } else { (u16(at)? as u32) << 16 | u16(at + 2)? as u32 });
    let dir = u32(4)? as usize;
    (0..u16(dir)? as usize).map(|k| dir + 2 + k * 12).find(|&e| u16(e) == Some(0x112)).and_then(|e| u16(e + 8))
}
