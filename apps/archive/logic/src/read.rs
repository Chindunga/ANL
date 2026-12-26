//! Reading an archive: its list of contents, and one file of it after the other.
use crate::{crc, names, u16_at, u32_at, u64_at, Sink, Source, Why, MOST_ENTRIES, MOST_LIST, PIECE};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
use miniz_oxide::inflate::TINFLStatus;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// As it stands in the archive; [`crate::place`] says where it may go.
    pub name: String,
    pub dir: bool,
    /// Its length, and how much of the archive it takes.
    pub size: u64,
    pub packed: u64,
    /// It needs a passphrase, which this does not ask for.
    pub sealed: bool,
    method: u16,
    crc: u32,
    at: u64,
}

const END: u32 = 0x0605_4B50;
const END64: u32 = 0x0606_4B50;
const FIND64: u32 = 0x0706_4B50;
const LISTED: u32 = 0x0201_4B50;
const LOCAL: u32 = 0x0403_4B50;

/// The list of contents, which is at the end.
pub fn open(from: &mut dyn Source) -> Result<Vec<Entry>, Why> {
    let size = from.size();
    // The last record is 22 bytes, and a note of up to 64 KiB may follow it.
    let tail_at = size.saturating_sub(22 + 0xFFFF);
    let mut tail = alloc::vec![0u8; (size - tail_at) as usize];
    if tail.len() < 22 { return Err(Why::NotAnArchive); }
    if !from.read_at(tail_at, &mut tail) { return Err(Why::Io); }
    let end = (0..=tail.len() - 22).rev().find(|&i| u32_at(&tail, i) == END && i + 22 + u16_at(&tail, i + 20) as usize <= tail.len()).ok_or(Why::NotAnArchive)?;
    let e = &tail[end..];
    let end_at = tail_at + end as u64;
    let (mut disk, mut count, mut len, mut start) = (u16_at(e, 4) as u32 | u16_at(e, 6) as u32, u16_at(e, 10) as u64, u32_at(e, 12) as u64, u32_at(e, 16) as u64);
    let mut list_end = end_at;
    // Larger numbers are in a record before it, which another one points at.
    let find = end_at.checked_sub(20);
    let mut rec = [0u8; 56];
    if let Some(find) = find.filter(|_| count == 0xFFFF || len == 0xFFFF_FFFF || start == 0xFFFF_FFFF) {
        let mut f = [0u8; 20];
        if !from.read_at(find, &mut f) { return Err(Why::Io); }
        if u32_at(&f, 0) == FIND64 {
            let at = u64_at(&f, 8);
            if at.checked_add(56).is_none_or(|end| end > find) { return Err(Why::Damaged); }
            if !from.read_at(at, &mut rec) { return Err(Why::Io); }
            if u32_at(&rec, 0) != END64 { return Err(Why::Damaged); }
            (disk, count, len, start) = (u32_at(&rec, 16) | u32_at(&rec, 20), u64_at(&rec, 32), u64_at(&rec, 40), u64_at(&rec, 48));
            list_end = at;
        }
    }
    if disk != 0 { return Err(Why::Split); }
    if count > MOST_ENTRIES as u64 || len > MOST_LIST { return Err(Why::TooMuch); }
    if start.checked_add(len).is_none_or(|end| end > list_end) { return Err(Why::Damaged); }
    // Something may stand before the archive, such as a program that unpacks it: then every place counts from behind that.
    let before = list_end - (start + len);
    let mut list = alloc::vec![0u8; len as usize];
    if !from.read_at(before + start, &mut list) { return Err(Why::Io); }
    let (mut out, mut i, mut packed) = (Vec::with_capacity(count as usize), 0usize, 0u64);
    for _ in 0..count {
        let h = list.get(i..i + 46).ok_or(Why::Damaged)?;
        if u32_at(h, 0) != LISTED { return Err(Why::Damaged); }
        let (name, extra, note) = (u16_at(h, 28) as usize, u16_at(h, 30) as usize, u16_at(h, 32) as usize);
        let rest = list.get(i + 46..i + 46 + name + extra + note).ok_or(Why::Damaged)?;
        let mut e = Entry { name: names::read(&rest[..name]), dir: false, size: u32_at(h, 24) as u64, packed: u32_at(h, 20) as u64, sealed: u16_at(h, 8) & 0x41 != 0, method: u16_at(h, 10), crc: u32_at(h, 16), at: u32_at(h, 42) as u64 };
        larger(&mut e, &rest[name..name + extra])?;
        // A folder's name ends with a stroke; DOS has a mark for folders too.
        e.dir = e.name.ends_with(['/', '\\']) || u16_at(h, 4) >> 8 == 0 && u32_at(h, 38) & 0x10 != 0;
        if e.dir && e.size != 0 { return Err(Why::Damaged); }
        e.at = e.at.checked_add(before).filter(|a| a.checked_add(30 + e.packed).is_some_and(|end| end <= before + start)).ok_or(Why::Damaged)?;
        packed += 30 + e.packed;
        out.push(e);
        i += 46 + name + extra + note;
    }
    // Together they can't be longer than what is there: a small archive that would fill a disk uses its parts more than once.
    if packed > before + start { return Err(Why::Damaged); }
    Ok(out)
}

/// The field with 64-bit numbers for those that did not fit.
fn larger(e: &mut Entry, mut extra: &[u8]) -> Result<(), Why> {
    while extra.len() >= 4 {
        let (id, n) = (u16_at(extra, 0), u16_at(extra, 2) as usize);
        let Some(mut field) = extra.get(4..4 + n) else { return Ok(()) };
        if id == 1 {
            for v in [&mut e.size, &mut e.packed, &mut e.at] {
                if *v != 0xFFFF_FFFF { continue; }
                if field.len() < 8 { return Err(Why::Damaged); }
                *v = u64_at(field, 0);
                field = &field[8..];
            }
        }
        extra = &extra[4 + n..];
    }
    Ok(())
}

/// Unpacks one file, a piece at a time.
pub struct Unpacker {
    /// None for a file that is only stored.
    inflate: Option<Box<DecompressorOxide>>,
    /// The last 32 KiB that came out, which what follows may repeat, and what comes out next.
    window: Vec<u8>,
    at_window: usize,
    input: Vec<u8>,
    /// What of `input` is not yet used, and where the archive goes on.
    have: (usize, usize),
    next: u64,
    left: u64,
    done: u64,
    size: u64,
    crc: u32,
    want: u32,
}

impl Unpacker {
    pub fn new(from: &mut dyn Source, e: &Entry) -> Result<Unpacker, Why> {
        if e.sealed { return Err(Why::Encrypted); }
        let inflate = match e.method { 0 => None, 8 => Some(Box::<DecompressorOxide>::default()), m => return Err(Why::Method(m)) };
        let mut h = [0u8; 30];
        if !from.read_at(e.at, &mut h) { return Err(Why::Io); }
        if u32_at(&h, 0) != LOCAL || u16_at(&h, 8) != e.method { return Err(Why::Damaged); }
        let next = e.at + 30 + u16_at(&h, 26) as u64 + u16_at(&h, 28) as u64;
        if next.checked_add(e.packed).is_none_or(|end| end > from.size()) || inflate.is_none() && e.packed != e.size { return Err(Why::Damaged); }
        Ok(Unpacker { inflate, window: alloc::vec![0; 2 * PIECE], at_window: 0, input: alloc::vec![0; PIECE], have: (0, 0), next, left: e.packed, done: 0, size: e.size, crc: 0, want: e.crc })
    }

    /// How much came out so far.
    pub fn done(&self) -> u64 { self.done }

    /// The next piece. True when that was all, and it is what was packed.
    pub fn step(&mut self, from: &mut dyn Source, to: &mut dyn Sink) -> Result<bool, Why> {
        if self.have.0 == self.have.1 && self.left > 0 {
            let n = self.left.min(PIECE as u64) as usize;
            if !from.read_at(self.next, &mut self.input[..n]) { return Err(Why::Io); }
            (self.have, self.next, self.left) = ((0, n), self.next + n as u64, self.left - n as u64);
        }
        let input = &self.input[self.have.0..self.have.1];
        let (out, all) = match &mut self.inflate {
            None => { let out = input; self.have.0 = self.have.1; (out, self.left == 0) }
            Some(r) => {
                let more = if self.left > 0 { inflate_flags::TINFL_FLAG_HAS_MORE_INPUT } else { 0 };
                let (status, used, made) = decompress(r, input, &mut self.window, self.at_window, more);
                self.have.0 += used;
                let out = &self.window[self.at_window..self.at_window + made];
                self.at_window = (self.at_window + made) % (2 * PIECE);
                match status {
                    TINFLStatus::Done => (out, true),
                    TINFLStatus::HasMoreOutput => (out, false),
                    TINFLStatus::NeedsMoreInput if self.left > 0 => (out, false),
                    _ => return Err(Why::Damaged),
                }
            }
        };
        self.done += out.len() as u64;
        // More than it said: it stops here, and not when the disk is full.
        if self.done > self.size { return Err(Why::Damaged); }
        self.crc = crc(self.crc, out);
        if !out.is_empty() && !to.write(out) { return Err(Why::Io); }
        if all && (self.done != self.size || self.crc != self.want || self.left > 0 || self.have.0 != self.have.1) { return Err(Why::Damaged); }
        Ok(all)
    }
}
