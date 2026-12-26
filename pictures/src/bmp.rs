//! BMP without packing: 1, 4 and 8 bits with a list of colours, 16, 24 and 32 bits. Rows are read one by one, from the end of the
//! file if the picture is stored from the bottom up, as most are.
use crate::{room, Bytes, Sink, Source, Why, SIDE_MAX};
use alloc::vec::Vec;

pub(crate) struct Bmp {
    pub w: u32, pub h: u32,
    down: bool, bits: u32,
    data: u64, stride: u64,
    palette: Vec<u32>,
    /// Where red, green and blue are in a pixel of 16 or 32 bits.
    masks: [u32; 3],
    y: u32,
    line: Vec<u32>, raw: Vec<u8>,
}

impl Bmp {
    /// The two bytes before are read.
    pub fn head<S: Source>(b: &mut Bytes<S>) -> Result<Bmp, Why> {
        let mut h = [0u8; 52];
        for v in &mut h { *v = b.byte()?; }
        let word = |at: usize| u32::from_le_bytes([h[at - 2], h[at - 1], h[at], h[at + 1]]);
        let (data, size) = (word(10) as u64, word(14));
        if size < 40 { return Err(Why::Kind("a kind of BMP that is not read (an old one)")); }
        let (w, height, bits, packing) = (word(18) as i32, word(22) as i32, word(26) >> 16, word(30));
        if w <= 0 || height == 0 || word(26) & 0xFFFF != 1 { return Err(Why::Damaged); }
        let (w, h2) = (w as u32, height.unsigned_abs());
        if w > SIDE_MAX || h2 > SIDE_MAX { return Err(Why::TooLarge); }
        let masks = match (packing, bits) {
            (0, 1 | 4 | 8 | 24 | 32) => [0xFF_0000, 0xFF00, 0xFF],
            (0, 16) => [0x7C00, 0x3E0, 0x1F],
            // Behind a header of 40 bytes, or in a longer one.
            (3 | 6, 16 | 32) => { let mut m = [0; 3]; for m in &mut m { *m = u32::from_le_bytes([b.byte()?, b.byte()?, b.byte()?, b.byte()?]); } m }
            _ => return Err(Why::Kind("a kind of BMP that is not read (packed)")),
        };
        let mut p = Bmp { w, h: h2, down: height < 0, bits, data, stride: (w as u64 * bits as u64).div_ceil(32) * 4, palette: Vec::new(), masks, y: 0, line: Vec::new(), raw: Vec::new() };
        if bits <= 8 {
            let n = match word(46) { 0 => 1 << bits, n => n.min(1 << bits) };
            b.seek(14 + size as u64);
            for _ in 0..n { let c = [b.byte()?, b.byte()?, b.byte()?, b.byte()?]; p.palette.push((c[2] as u32) << 16 | (c[1] as u32) << 8 | c[0] as u32); }
        }
        // Colours that are not in the list are black.
        p.palette.resize(256, 0);
        p.raw = room(p.stride as usize, 0)?;
        Ok(p)
    }

    pub fn step<S: Source>(&mut self, b: &mut Bytes<S>, sink: &mut Sink) -> Result<bool, Why> {
        for _ in 0..16 {
            if self.y >= sink.h { return Ok(true); }
            let y = sink.y0 + self.y;
            b.seek(self.data + self.stride * if self.down { y } else { self.h - 1 - y } as u64);
            for v in &mut self.raw { *v = b.byte()?; }
            let mut line = core::mem::take(&mut self.line);
            line.clear();
            line.extend((sink.x0..sink.x0 + sink.w).map(|x| self.pixel(x as usize)));
            sink.row(self.y, &line);
            self.line = line;
            self.y += 1;
        }
        Ok(self.y >= sink.h)
    }

    fn pixel(&self, x: usize) -> u32 {
        let r = &self.raw;
        match self.bits {
            1 => self.palette[(r[x / 8] >> (7 - x % 8) & 1) as usize],
            4 => self.palette[(r[x / 2] >> (4 - x % 2 * 4) & 15) as usize],
            8 => self.palette[r[x] as usize],
            24 => (r[x * 3 + 2] as u32) << 16 | (r[x * 3 + 1] as u32) << 8 | r[x * 3] as u32,
            n => {
                let v = if n == 16 { u16::from_le_bytes([r[x * 2], r[x * 2 + 1]]) as u32 } else { u32::from_le_bytes([r[x * 4], r[x * 4 + 1], r[x * 4 + 2], r[x * 4 + 3]]) };
                let c = |m: u32| if m == 0 { 0 } else { let s = m.trailing_zeros(); ((v & m) >> s) as u64 * 255 / (m >> s) as u64 };
                ((c(self.masks[0]) << 16 | c(self.masks[1]) << 8 | c(self.masks[2])) & 0xFF_FFFF) as u32
            }
        }
    }
}
