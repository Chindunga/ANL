//! PNG: every kind the standard has, also interlaced ones. Two rows and the 32 KiB that the packing looks back on are kept.
use crate::{Bytes, Sink, Source, Why, SIDE_MAX};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
use miniz_oxide::inflate::TINFLStatus;

/// What is unpacked at once, and what the packing may look back on. A power of two.
const WINDOW: usize = 32 << 10;
/// Where the seven passes of an interlaced picture start, and how far their pixels are apart: x, y, across, down.
const PASSES: [(u32, u32, u32, u32); 7] = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];

pub(crate) struct Png {
    pub w: u32, pub h: u32,
    pub behind: [u8; 3],
    depth: u8, colour: u8,
    interlaced: bool,
    palette: Vec<[u8; 4]>,
    /// The colour that is not there, as stored.
    clear: Option<[u16; 3]>,
    /// Bytes left of the data chunk.
    left: u32,
    inflate: Box<DecompressorOxide>,
    window: Vec<u8>, at: usize,
    /// The row that is being put together (its filter first), and the one above it.
    row: Vec<u8>, have: usize, above: Vec<u8>,
    pass: usize, y: u32,
    line: Vec<u32>,
}

fn known(name: &[u8; 4]) -> bool { matches!(name, b"IHDR" | b"PLTE" | b"IDAT" | b"IEND") }

impl Png {
    /// Up to the data. The eight bytes before are read.
    pub fn head<S: Source>(b: &mut Bytes<S>) -> Result<Png, Why> {
        if (b.u32()?, b.u32()?) != (13, u32::from_be_bytes(*b"IHDR")) { return Err(Why::Damaged); }
        let (w, h) = (b.u32()?, b.u32()?);
        let (depth, colour, pack, filter, lace) = (b.byte()?, b.byte()?, b.byte()?, b.byte()?, b.byte()?);
        b.skip(4);
        if w == 0 || h == 0 || pack != 0 || filter != 0 || lace > 1 { return Err(Why::Damaged); }
        let depths: &[u8] = match colour { 0 => &[1, 2, 4, 8, 16], 3 => &[1, 2, 4, 8], 2 | 4 | 6 => &[8, 16], _ => &[] };
        if !depths.contains(&depth) { return Err(Why::Damaged); }
        if w > SIDE_MAX || h > SIDE_MAX { return Err(Why::TooLarge); }
        let mut p = Png { w, h, behind: [0; 3], depth, colour, interlaced: lace == 1, palette: Vec::new(), clear: None, left: 0, inflate: Box::default(), window: vec![0; WINDOW], at: 0,
                          row: Vec::new(), have: 0, above: Vec::new(), pass: 0, y: 0, line: Vec::new() };
        loop {
            let len = b.u32()?;
            let name = b.u32()?.to_be_bytes();
            match &name {
                b"IDAT" => { p.left = len; break; }
                b"PLTE" => {
                    if len > 768 || len % 3 != 0 || !p.palette.is_empty() { return Err(Why::Damaged); }
                    for _ in 0..len / 3 { p.palette.push([b.byte()?, b.byte()?, b.byte()?, 255]); }
                }
                b"tRNS" if colour == 3 => {
                    if len as usize > p.palette.len() { return Err(Why::Damaged); }
                    for c in &mut p.palette[..len as usize] { c[3] = b.byte()?; }
                }
                b"tRNS" if (colour, len) == (0, 2) => { let v = b.u16()?; p.clear = Some([v; 3]); }
                b"tRNS" if (colour, len) == (2, 6) => p.clear = Some([b.u16()?, b.u16()?, b.u16()?]),
                // A capital letter first: nobody who does not know it may go on.
                n if known(n) || n[0] & 0x20 == 0 => return Err(Why::Damaged),
                _ => { if len > i32::MAX as u32 { return Err(Why::Damaged); } b.skip(len as u64); }
            }
            b.skip(4);
        }
        if colour == 3 && p.palette.is_empty() { return Err(Why::Damaged); }
        // Colours that are not in the list are black.
        p.palette.resize(256, [0, 0, 0, 255]);
        p.next_pass();
        Ok(p)
    }

    fn bits(&self) -> usize { self.depth as usize * match self.colour { 2 => 3, 4 => 2, 6 => 4, _ => 1 } }
    /// The pixels of the present pass.
    fn pass_size(&self) -> (u32, u32) {
        if !self.interlaced { return (self.w, self.h); }
        let (x, y, dx, dy) = PASSES[self.pass];
        (self.w.saturating_sub(x).div_ceil(dx), self.h.saturating_sub(y).div_ceil(dy))
    }
    /// Gets ready for the present pass, or the next one that has pixels. Says whether there is one.
    fn next_pass(&mut self) -> bool {
        let last = if self.interlaced { PASSES.len() } else { 1 };
        while self.pass < last {
            let (w, h) = self.pass_size();
            if w != 0 && h != 0 {
                let n = 1 + (w as usize * self.bits()).div_ceil(8);
                (self.row, self.above) = (vec![0; n], vec![0; n]);
                (self.have, self.y) = (0, 0);
                self.line = Vec::with_capacity(w as usize);
                return true;
            }
            self.pass += 1;
        }
        false
    }

    /// Unpacks up to 32 KiB. True once the picture is whole.
    pub fn step<S: Source>(&mut self, b: &mut Bytes<S>, sink: &mut Sink) -> Result<bool, Why> {
        while self.left == 0 {
            // The data goes on in the chunk that follows.
            b.skip(4);
            self.left = b.u32()?;
            if b.u32()? != u32::from_be_bytes(*b"IDAT") { return Err(Why::Damaged); }
        }
        let data = b.some()?;
        let data = &data[..data.len().min(self.left as usize)];
        if data.is_empty() { return Err(Why::Damaged); }
        let (status, took, made) = decompress(&mut self.inflate, data, &mut self.window, self.at, inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT);
        b.used(took);
        self.left -= took as u32;
        let (from, to) = (self.at, self.at + made);
        self.at = to % WINDOW;
        if self.take(from, to, sink) { return Ok(true); }
        match status {
            TINFLStatus::NeedsMoreInput | TINFLStatus::HasMoreOutput if took + made != 0 => Ok(false),
            _ => Err(Why::Damaged),
        }
    }

    /// Bytes `from..to` of the window belong to the rows. True once there are no more rows.
    fn take(&mut self, mut from: usize, to: usize, sink: &mut Sink) -> bool {
        while from < to {
            let n = (self.row.len() - self.have).min(to - from);
            self.row[self.have..self.have + n].copy_from_slice(&self.window[from..from + n]);
            (self.have, from) = (self.have + n, from + n);
            if self.have < self.row.len() { return false; }
            let bpp = self.bits().div_ceil(8);
            unfilter(&mut self.row, &self.above, bpp);
            self.show(sink);
            core::mem::swap(&mut self.row, &mut self.above);
            (self.have, self.y) = (0, self.y + 1);
            if self.y == self.pass_size().1 {
                self.pass += 1;
                if !self.next_pass() { return true; }
            } else if !self.interlaced && self.y >= sink.y0 + sink.h { return true; }
        }
        false
    }

    /// Gives the row to the result.
    fn show(&mut self, sink: &mut Sink) {
        if !self.interlaced {
            if self.y < sink.y0 { return; }
            let mut line = core::mem::take(&mut self.line);
            line.clear();
            line.extend((sink.x0..sink.x0 + sink.w).map(|x| self.pixel(x as usize)));
            sink.row(self.y - sink.y0, &line);
            self.line = line;
            return;
        }
        let (x0, y0, dx, dy) = PASSES[self.pass];
        let y = y0 + self.y * dy;
        if y < sink.y0 || y >= sink.y0 + sink.h { return; }
        for x in 0..self.pass_size().0 {
            let at = x0 + x * dx;
            if at >= sink.x0 && at < sink.x0 + sink.w { sink.put(at - sink.x0, y - sink.y0, self.pixel(x as usize)); }
        }
    }

    /// Pixel `x` of the row, over what is behind the picture.
    #[inline]
    fn pixel(&self, x: usize) -> u32 {
        let row = &self.row[1..];
        let wide = self.depth == 16;
        // A sample as stored, and as eight bits.
        let sample = |k: usize| -> (u16, u8) {
            match self.depth {
                16 => (u16::from_be_bytes([row[k * 2], row[k * 2 + 1]]), row[k * 2]),
                8 => (row[k] as u16, row[k]),
                d => {
                    let d = d as usize;
                    let v = row[k * d / 8] >> (8 - d - k * d % 8) & ((1 << d) - 1) as u8;
                    (v as u16, (v as u32 * 255 / ((1 << d) - 1)) as u8)
                }
            }
        };
        let (c, a) = match self.colour {
            0 => { let (v, g) = sample(x); ([g; 3], if self.clear.is_some_and(|c| c[0] == v) { 0 } else { 255 }) }
            2 => {
                let s = [sample(x * 3), sample(x * 3 + 1), sample(x * 3 + 2)];
                (s.map(|s| s.1), if self.clear == Some(s.map(|s| s.0)) { 0 } else { 255 })
            }
            3 => { let [r, g, b, a] = self.palette[sample(x).0 as usize & 255]; ([r, g, b], a) }
            4 => ([sample(x * 2).1; 3], sample(x * 2 + 1).1),
            _ => { let k = if wide { 8 } else { 4 } * x; let s = |n: usize| if wide { row[k + n * 2] } else { row[k + n] }; ([s(0), s(1), s(2)], s(3)) }
        };
        let mix = |i: usize| if a == 255 { c[i] as u32 } else { (c[i] as u32 * a as u32 + self.behind[i] as u32 * (255 - a as u32) + 127) / 255 };
        mix(0) << 16 | mix(1) << 8 | mix(2)
    }
}

/// Takes the row's filter off. `bpp`: how many bytes back the pixel before is.
fn unfilter(row: &mut [u8], above: &[u8], bpp: usize) {
    let (kind, row) = row.split_first_mut().expect("a row has its filter");
    let up = &above[1..];
    match kind {
        1 => for i in bpp..row.len() { row[i] = row[i].wrapping_add(row[i - bpp]); },
        2 => for (r, u) in row.iter_mut().zip(up) { *r = r.wrapping_add(*u); },
        3 => for i in 0..row.len() { let l = if i >= bpp { row[i - bpp] as u16 } else { 0 }; row[i] = row[i].wrapping_add(((l + up[i] as u16) / 2) as u8); },
        4 => for i in 0..row.len() {
            let (l, u, c) = if i >= bpp { (row[i - bpp], up[i], up[i - bpp]) } else { (0, up[i], 0) };
            let p = l as i16 + u as i16 - c as i16;
            let (dl, du, dc) = ((p - l as i16).abs(), (p - u as i16).abs(), (p - c as i16).abs());
            row[i] = row[i].wrapping_add(if dl <= du && dl <= dc { l } else if du <= dc { u } else { c });
        },
        _ => {}
    }
}
