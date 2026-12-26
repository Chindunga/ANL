//! Making an archive, front to back: what it is written to need not go back.
use crate::{crc, Sink, Source, Why, MOST_ENTRIES, PIECE};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use miniz_oxide::deflate::core::{compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus};

/// The date and time an entry gets, by the clock on the wall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct When { pub year: u16, pub month: u8, pub day: u8, pub hour: u8, pub minute: u8, pub second: u8 }

impl When {
    /// Before a clock was set: the first day there is.
    pub const NONE: When = When { year: 1980, month: 1, day: 1, hour: 0, minute: 0, second: 0 };
    fn dos(&self) -> u32 {
        let y = self.year.clamp(1980, 2107) as u32 - 1980;
        y << 25 | (self.month as u32 & 15) << 21 | (self.day as u32 & 31) << 16 | (self.hour as u32 & 31) << 11 | (self.minute as u32 & 63) << 5 | (self.second as u32 & 63) / 2
    }
}

struct Made { name: String, dir: bool, crc: u32, packed: u32, size: u32, at: u32, when: u32 }

/// UTF-8 names, and lengths that come after the file.
const FLAGS: u16 = 0x0808;

pub struct Packer {
    made: Vec<Made>,
    at: u64,
    deflate: Box<CompressorOxide>,
    /// Where the file being packed goes on.
    next: u64,
    out: Vec<u8>,
}

impl Default for Packer { fn default() -> Packer { Packer::new() } }

impl Packer {
    pub fn new() -> Packer { Packer { made: Vec::new(), at: 0, deflate: Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(6, -15, 0))), next: 0, out: alloc::vec![0; PIECE] } }

    /// How much of the archive is written.
    pub fn written(&self) -> u64 { self.at }
    /// Whether an entry has this name already.
    pub fn has(&self, name: &str) -> bool { self.made.iter().any(|m| m.name.trim_end_matches('/') == name) }

    fn put(&mut self, to: &mut dyn Sink, data: &[u8]) -> Result<(), Why> {
        self.at += data.len() as u64;
        if self.at >= u32::MAX as u64 { return Err(Why::TooMuch); }
        if to.write(data) { Ok(()) } else { Err(Why::Io) }
    }

    fn start(&mut self, to: &mut dyn Sink, name: &str, dir: bool, when: When) -> Result<(), Why> {
        if self.made.len() >= MOST_ENTRIES || name.len() > 0xFFFF { return Err(Why::TooMuch); }
        let name = if dir { alloc::format!("{}/", name.trim_end_matches('/')) } else { String::from(name) };
        let m = Made { name, dir, crc: 0, packed: 0, size: 0, at: self.at as u32, when: when.dos() };
        let mut h = Vec::with_capacity(30 + m.name.len());
        h.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        for v in [20, if dir { 0x0800 } else { FLAGS }, if dir { 0 } else { 8u16 }] { h.extend_from_slice(&v.to_le_bytes()); }
        h.extend_from_slice(&m.when.to_le_bytes());
        h.extend_from_slice(&[0; 12]);
        h.extend_from_slice(&(m.name.len() as u16).to_le_bytes());
        h.extend_from_slice(&[0; 2]);
        h.extend_from_slice(m.name.as_bytes());
        self.made.push(m);
        self.put(to, &h)
    }

    pub fn folder(&mut self, to: &mut dyn Sink, name: &str, when: When) -> Result<(), Why> { self.start(to, name, true, when) }

    /// Begins a file: [`Packer::step`] until it says that it is done.
    pub fn file(&mut self, to: &mut dyn Sink, name: &str, when: When) -> Result<(), Why> {
        self.start(to, name, false, when)?;
        self.deflate.reset();
        self.next = 0;
        Ok(())
    }

    /// The next piece of the file `from`. True when that was the last.
    pub fn step(&mut self, from: &mut dyn Source, to: &mut dyn Sink) -> Result<bool, Why> {
        let left = from.size().saturating_sub(self.next);
        let mut piece = alloc::vec![0u8; left.min(PIECE as u64) as usize];
        if !from.read_at(self.next, &mut piece) { return Err(Why::Io); }
        self.next += piece.len() as u64;
        let last = piece.len() as u64 == left;
        if self.next >= u32::MAX as u64 { return Err(Why::TooMuch); }
        let mut out = core::mem::take(&mut self.out);
        let (mut used, mut made) = (0, 0u64);
        let end = loop {
            let (status, n, m) = compress(&mut self.deflate, &piece[used..], &mut out, if last { TDEFLFlush::Finish } else { TDEFLFlush::None });
            used += n;
            made += m as u64;
            self.put(to, &out[..m])?;
            match status {
                TDEFLStatus::Done => break true,
                TDEFLStatus::Okay if !last && used == piece.len() => break false,
                TDEFLStatus::Okay if n > 0 || m > 0 => {}
                _ => return Err(Why::Damaged),
            }
        };
        self.out = out;
        let m = self.made.last_mut().ok_or(Why::Damaged)?;
        (m.crc, m.packed, m.size) = (crc(m.crc, &piece), m.packed + made as u32, self.next as u32);
        if end {
            let mut d = Vec::with_capacity(16);
            for v in [0x0807_4B50, m.crc, m.packed, m.size] { d.extend_from_slice(&v.to_le_bytes()); }
            self.put(to, &d)?;
        }
        Ok(end)
    }

    /// The list of contents, which makes it an archive.
    pub fn finish(mut self, to: &mut dyn Sink) -> Result<u64, Why> {
        let start = self.at as u32;
        for m in core::mem::take(&mut self.made) {
            let mut h = Vec::with_capacity(46 + m.name.len());
            h.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            // Made on Unix, so that the rights below are read: files 644, folders 755.
            for v in [3 << 8 | 20, 20, if m.dir { 0x0800 } else { FLAGS }, if m.dir { 0 } else { 8u16 }] { h.extend_from_slice(&v.to_le_bytes()); }
            for v in [m.when, m.crc, m.packed, m.size] { h.extend_from_slice(&v.to_le_bytes()); }
            h.extend_from_slice(&(m.name.len() as u16).to_le_bytes());
            h.extend_from_slice(&[0; 8]);
            h.extend_from_slice(&(if m.dir { 0o040755u32 << 16 | 0x10 } else { 0o100644 << 16 }).to_le_bytes());
            h.extend_from_slice(&m.at.to_le_bytes());
            h.extend_from_slice(m.name.as_bytes());
            self.made.push(Made { name: String::new(), ..m });
            self.put(to, &h)?;
        }
        let mut e = Vec::with_capacity(22);
        e.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        e.extend_from_slice(&[0; 4]);
        for _ in 0..2 { e.extend_from_slice(&(self.made.len() as u16).to_le_bytes()); }
        for v in [self.at as u32 - start, start] { e.extend_from_slice(&v.to_le_bytes()); }
        e.extend_from_slice(&[0; 2]);
        self.put(to, &e)?;
        Ok(self.at)
    }
}
