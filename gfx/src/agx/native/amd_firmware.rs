//! Strict, read-only AMD SDMA firmware envelope inspection.
//!
//! This parses only SDMA 5.2 header revision 1.0. No firmware is fetched,
//! authenticated, written, decrypted or executed. In particular CRC field
//! presence is not a signature, compatibility proof or load permission.
//! A future privileged firmware loader must check device/revision, package
//! signature, expected digest, vendor firmware requirements and rollback policy.
//! Reference: Linux v6.12 amdgpu_ucode.h, common_firmware_header and
//! sdma_firmware_header_v1_0. See gfx/licenses/native-copy-MIT.txt.

pub const MAX_FILE_BYTES: usize = 2 << 20;
const MIN_HEADER: usize = 48; // 32 common + 16 SDMA 1.0
const MAX_HEADER: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Size, Version, Ip, Header, Payload }

#[derive(Debug, PartialEq, Eq)]
pub struct Sdma52<'a> {
    pub ucode_version: u32,
    pub feature_version: u32,
    pub change_version: u32,
    /// Reported checksum field only; no integrity or authenticity is established.
    pub declared_crc32: u32,
    /// Version 1.0 jump-table metadata, deliberately not used as a pointer.
    pub jump_table_offset: u32,
    pub jump_table_size: u32,
    payload: &'a [u8],
}
impl<'a> Sdma52<'a> {
    /// Return exactly the declared contiguous microcode bytes for offline inspection.
    /// This does not validate or select a PSP loading/signature path.
    pub const fn payload(&self) -> &'a [u8] { self.payload }
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Accept only the explicitly decoded v1.0 layout and declared IP 5.2.
/// Other headers (including 1.1 with digest metadata) need separate review.
/// All header reads follow a minimum-length check. Offsets and lengths are
/// checked before a payload borrow; no allocation or unchecked cast.
pub fn inspect(blob: &[u8]) -> Result<Sdma52<'_>, Error> {
    if !(MIN_HEADER..=MAX_FILE_BYTES).contains(&blob.len()) || le32(blob, 0) as usize != blob.len() {
        return Err(Error::Size);
    }
    if (le16(blob, 8), le16(blob, 10)) != (1, 0) { return Err(Error::Version); }
    if (le16(blob, 12), le16(blob, 14)) != (5, 2) { return Err(Error::Ip); }
    let header = le32(blob, 4) as usize;
    if !(MIN_HEADER..=MAX_HEADER).contains(&header) || header > blob.len() || header % 4 != 0 {
        return Err(Error::Header);
    }
    let size = le32(blob, 20) as usize;
    let offset = le32(blob, 24) as usize;
    if size == 0 || size % 4 != 0 || offset < header || offset % 4 != 0 {
        return Err(Error::Payload);
    }
    let end = offset.checked_add(size).ok_or(Error::Payload)?;
    let payload = blob.get(offset..end).ok_or(Error::Payload)?;
    Ok(Sdma52 {
        ucode_version: le32(blob, 16), declared_crc32: le32(blob, 28),
        feature_version: le32(blob, 32), change_version: le32(blob, 36),
        jump_table_offset: le32(blob, 40), jump_table_size: le32(blob, 44),
        payload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn write(blob: &mut [u8], at: usize, word: u32) {
        blob[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    fn sample() -> alloc::vec::Vec<u8> {
        let mut b = vec![0; 264];
        write(&mut b, 0, 264);
        write(&mut b, 4, 48);
        write(&mut b, 8, 1);
        write(&mut b, 12, (2 << 16) | 5);
        write(&mut b, 16, 70);
        write(&mut b, 20, 8);
        write(&mut b, 24, 256);
        write(&mut b, 28, 0x1234_5678);
        write(&mut b, 32, 3);
        write(&mut b, 36, 4);
        write(&mut b, 256, 0xfeed_beef);
        write(&mut b, 260, 0x0102_0304);
        b
    }

    #[test]
    fn v1_envelope_and_exact_borrow() {
        let b = sample();
        let h = inspect(&b).unwrap();
        assert_eq!((h.ucode_version, h.feature_version, h.change_version, h.declared_crc32), (70, 3, 4, 0x1234_5678));
        assert_eq!(h.payload(), &[0xef, 0xbe, 0xed, 0xfe, 4, 3, 2, 1]);
        assert_eq!(h.payload().as_ptr(), b[256..].as_ptr());
    }

    #[test]
    fn single_byte_mutations_stay_bounded() {
        let original = sample();
        for at in 0..original.len() {
            for mask in [1u8, 0x80, 0xff] {
                let mut candidate = original.clone();
                candidate[at] ^= mask;
                if let Ok(parsed) = inspect(&candidate) {
                    assert!(!parsed.payload().is_empty());
                    assert_eq!(parsed.payload().len() % 4, 0);
                    assert!(parsed.payload().len() <= candidate.len());
                }
            }
        }
    }

    #[test]
    fn truncation_bad_versions_and_ranges() {
        let good = sample();
        for n in 0..good.len() { assert_eq!(inspect(&good[..n]), Err(Error::Size)); }
        for (at, value, error) in [
            (0, 263, Error::Size), (4, 44, Error::Header), (4, 257, Error::Header),
            (4, 52 + 1, Error::Header), (8, 0x0001_0001, Error::Version),
            (8, 2, Error::Version), (12, 0x0003_0005, Error::Ip),
            (20, 0, Error::Payload), (20, 7, Error::Payload),
            (20, u32::MAX - 3, Error::Payload), (24, 4, Error::Payload),
            (24, 257, Error::Payload), (24, u32::MAX - 3, Error::Payload),
            (24, 264, Error::Payload),
        ] {
            let mut b = good.clone();
            write(&mut b, at, value);
            assert_eq!(inspect(&b), Err(error), "{at}, {value}");
        }
        assert_eq!(inspect(&vec![0; MAX_FILE_BYTES + 1]), Err(Error::Size));
    }
}
