use super::huffman::{self, HuffmanTable};
use super::reader::Reader;
use crate::CMapName;

/// The tables, not compressed (upstream: with brotli, whose decompressor alone is larger than what it saves).
static BUNDLE: &[u8] = include_bytes!("../../assets/cmaps.bin");

/// The two tables the cmaps are packed with, and what comes after them.
pub(super) fn tables() -> Option<(HuffmanTable, HuffmanTable)> {
    let mut reader = Reader::new(BUNDLE);
    let huff_size = reader.read_u32()? as usize;
    huffman::decode_tables(reader.read_bytes(huff_size)?)
}

fn entry(idx: usize) -> Option<&'static [u8]> {
    let mut reader = Reader::new(BUNDLE);
    let huff_size = reader.read_u32()? as usize;
    let mut at = 4 + huff_size;
    for _ in 0..idx { at += file_len(at)?; }
    BUNDLE.get(at..at + file_len(at)?)
}

fn file_len(at: usize) -> Option<usize> {
    let mut reader = Reader::new(BUNDLE.get(at..)?);
    reader.read_bytes(6)?;
    Some(reader.read_u32()? as usize)
}

/// Look up an embedded binary cmap by name.
pub fn load_embedded(name: CMapName<'_>) -> Option<&'static [u8]> {
    // Indices follow the alphabetical order of the cmaps in the bundle.
    let idx = match name {
        CMapName::N83pvRksjH => 0,
        CMapName::N90msRksjH => 1,
        CMapName::N90msRksjV => 2,
        CMapName::N90mspRksjH => 3,
        CMapName::N90mspRksjV => 4,
        CMapName::N90pvRksjH => 5,
        CMapName::AddRksjH => 6,
        CMapName::AddRksjV => 7,
        CMapName::AdobeCns1Ucs2 => 8,
        CMapName::AdobeGb1Ucs2 => 9,
        CMapName::AdobeJapan1Ucs2 => 10,
        CMapName::AdobeKorea1Ucs2 => 11,
        CMapName::B5pcH => 12,
        CMapName::B5pcV => 13,
        CMapName::CnsEucH => 14,
        CMapName::CnsEucV => 15,
        CMapName::ETenB5H => 16,
        CMapName::ETenB5V => 17,
        CMapName::ETenmsB5H => 18,
        CMapName::ETenmsB5V => 19,
        CMapName::EucH => 20,
        CMapName::EucV => 21,
        CMapName::ExtRksjH => 22,
        CMapName::ExtRksjV => 23,
        CMapName::GbEucH => 24,
        CMapName::GbEucV => 25,
        CMapName::GbkEucH => 26,
        CMapName::GbkEucV => 27,
        CMapName::Gbk2kH => 28,
        CMapName::Gbk2kV => 29,
        CMapName::GbkpEucH => 30,
        CMapName::GbkpEucV => 31,
        CMapName::GbpcEucH => 32,
        CMapName::GbpcEucV => 33,
        CMapName::H => 34,
        CMapName::HKscsB5H => 35,
        CMapName::HKscsB5V => 36,
        CMapName::IdentityH => 37,
        CMapName::IdentityV => 38,
        CMapName::KscEucH => 39,
        CMapName::KscEucV => 40,
        CMapName::KscmsUhcH => 41,
        CMapName::KscmsUhcHwH => 42,
        CMapName::KscmsUhcHwV => 43,
        CMapName::KscmsUhcV => 44,
        CMapName::KscpcEucH => 45,
        CMapName::UniCnsUcs2H => 46,
        CMapName::UniCnsUcs2V => 47,
        CMapName::UniCnsUtf16H => 48,
        CMapName::UniCnsUtf16V => 49,
        CMapName::UniGbUcs2H => 50,
        CMapName::UniGbUcs2V => 51,
        CMapName::UniGbUtf16H => 52,
        CMapName::UniGbUtf16V => 53,
        CMapName::UniJisUcs2H => 54,
        CMapName::UniJisUcs2HwH => 55,
        CMapName::UniJisUcs2HwV => 56,
        CMapName::UniJisUcs2V => 57,
        CMapName::UniJisUtf16H => 58,
        CMapName::UniJisUtf16V => 59,
        CMapName::UniKsUcs2H => 60,
        CMapName::UniKsUcs2V => 61,
        CMapName::UniKsUtf16H => 62,
        CMapName::UniKsUtf16V => 63,
        CMapName::V => 64,
        CMapName::Custom(_) => return None,
    };

    entry(idx)
}
