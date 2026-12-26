//! Zip archives (PKWARE's APPNOTE 6.3), read and written a piece at a time: neither an archive nor a file in it has to fit in
//! memory. What is in an archive comes from strangers, so nothing in it is believed: names that would lead out of the folder
//! chosen are refused, lengths and checksums must be right, and no part may be used twice.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
mod names;
mod read;
mod write;
pub use names::{base, common_top, joined, new_name, place};
pub use read::{open, Entry, Unpacker};
pub use write::{Packer, When};
use alloc::vec::Vec;

/// Where an archive is read from.
pub trait Source {
    fn size(&self) -> u64;
    /// Fills `buf` from `off` on. False when it could not all be read.
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool;
}

/// Where what is written goes. False when it did not take it (then it is over).
pub trait Sink { fn write(&mut self, data: &[u8]) -> bool; }

impl Source for &[u8] {
    fn size(&self) -> u64 { self.len() as u64 }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let Some(from) = usize::try_from(off).ok().and_then(|o| self.get(o..)?.get(..buf.len())) else { return false };
        buf.copy_from_slice(from);
        true
    }
}
impl Sink for Vec<u8> { fn write(&mut self, data: &[u8]) -> bool { self.extend_from_slice(data); true } }

/// Why it does not go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// It could not be read or written.
    Io,
    NotAnArchive,
    /// It contradicts itself, or something in it has another checksum than it should.
    Damaged,
    /// A part of an archive in several files.
    Split,
    /// The file in it needs a passphrase.
    Encrypted,
    /// Packed in a way this does not know.
    Method(u16),
    /// More than [`MOST_ENTRIES`], or larger than a zip archive without the 64-bit extension may be.
    TooMuch,
}

/// The most files and folders of one archive.
pub const MOST_ENTRIES: usize = 20_000;
/// The longest list of contents read into memory.
const MOST_LIST: u64 = 4 << 20;
/// Read, unpacked and packed at one time.
pub(crate) const PIECE: usize = 32 * 1024;

/// CRC-32 (IEEE), over what came before.
pub(crate) fn crc(before: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let (mut c, mut k) = (i as u32, 0);
            while k < 8 { c = if c & 1 == 1 { 0xEDB8_8320 ^ c >> 1 } else { c >> 1 }; k += 1; }
            t[i] = c;
            i += 1;
        }
        t
    };
    !data.iter().fold(!before, |c, b| TABLE[(c as u8 ^ b) as usize] ^ c >> 8)
}

pub(crate) fn u16_at(b: &[u8], at: usize) -> u16 { b.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]])) }
pub(crate) fn u32_at(b: &[u8], at: usize) -> u32 { b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) }
pub(crate) fn u64_at(b: &[u8], at: usize) -> u64 { u32_at(b, at) as u64 | (u32_at(b, at + 4) as u64) << 32 }

#[cfg(test)]
mod tests {
    #[test]
    fn the_checksum() { assert_eq!((super::crc(0, b"123456789"), super::crc(super::crc(0, b"1234"), b"56789"), super::crc(0, b"")), (0xCBF43926, 0xCBF43926, 0)); }
}
