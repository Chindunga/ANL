//! Bounded SPIR-V binary ingestion for the future AGX Vulkan shader path.
//!
//! This checks framing, the header, and entry-point metadata. It deliberately
//! does not claim semantic validation, Vulkan environment validation, pipeline
//! compilation, or shader execution. A full validator must precede any GPU
//! submission. The wire format is specified by the Khronos SPIR-V specification.
use alloc::{string::String, vec::Vec};

pub const MAGIC: u32 = 0x0723_0203;
pub const MAX_BYTES: usize = 1 << 20;
pub const MAX_IDS: u32 = 1 << 20;
pub const MAX_ENTRY_POINTS: usize = 128;
pub const MAX_ENTRY_NAME: usize = 256;
const HEADER_WORDS: usize = 5;
const OP_ENTRY_POINT: u16 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Size, Magic, Version, Bound, Schema, Allocation,
    Instruction { word: usize },
    EntryPoint { word: usize },
    EntryLimit,
}

/// Core execution models. Other models are retained, not treated as supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex, TessellationControl, TessellationEvaluation, Geometry, Fragment, Compute, Other(u32),
}
impl Stage {
    pub const fn from_model(model: u32) -> Self {
        match model {
            0 => Self::Vertex, 1 => Self::TessellationControl, 2 => Self::TessellationEvaluation,
            3 => Self::Geometry, 4 => Self::Fragment, 5 => Self::Compute,
            other => Self::Other(other),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryPoint {
    pub stage: Stage,
    pub function_id: u32,
    pub name: String,
    /// The variables it takes from outside and gives.
    pub interface: Vec<u32>,
}

/// An owned framed binary. A caller cannot mutate the words after inspection.
#[derive(Debug)]
pub struct Module {
    words: Vec<u32>,
    entries: Vec<EntryPoint>,
}

impl Module {
    /// Accept either byte order, normalizing to host-order words. Limit the
    /// allocation before reading any caller-controlled lengths.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_WORDS * 4 || bytes.len() > MAX_BYTES || !bytes.len().is_multiple_of(4) {
            return Err(Error::Size);
        }
        let magic = u32::from_le_bytes(bytes[..4].try_into().map_err(|_| Error::Size)?);
        let little = match magic {
            MAGIC => true,
            m if m == MAGIC.swap_bytes() => false,
            _ => return Err(Error::Magic),
        };
        let mut words = Vec::new();
        words.try_reserve_exact(bytes.len() / 4).map_err(|_| Error::Allocation)?;
        for chunk in bytes.chunks_exact(4) {
            let word: [u8; 4] = chunk.try_into().map_err(|_| Error::Size)?;
            words.push(if little { u32::from_le_bytes(word) } else { u32::from_be_bytes(word) });
        }
        // 1.0 through 1.6; the high and low bytes are reserved.
        if words[1] & 0xff00_00ff != 0 || words[1] >> 16 != 1 || (words[1] >> 8) & 0xff > 6 {
            return Err(Error::Version);
        }
        let bound = words[3];
        if bound == 0 || bound > MAX_IDS { return Err(Error::Bound); }
        if words[4] != 0 { return Err(Error::Schema); }

        let mut at = HEADER_WORDS;
        let mut entries = Vec::new();
        while at < words.len() {
            let head = words[at];
            let count = (head >> 16) as usize;
            if count == 0 || count > words.len() - at { return Err(Error::Instruction { word: at }); }
            if head as u16 == OP_ENTRY_POINT {
                if entries.len() == MAX_ENTRY_POINTS { return Err(Error::EntryLimit); }
                let entry = entry_point(&words[at + 1..at + count], bound, at)?;
                if entries.iter().any(|other: &EntryPoint| other.stage == entry.stage && other.name == entry.name) {
                    return Err(Error::EntryPoint { word: at });
                }
                entries.try_reserve(1).map_err(|_| Error::Allocation)?;
                entries.push(entry);
            }
            at += count;
        }
        Ok(Self { words, entries })
    }

    pub fn words(&self) -> &[u32] { &self.words }
    pub fn version(&self) -> (u8, u8) { ((self.words[1] >> 16) as u8, (self.words[1] >> 8) as u8) }
    pub fn id_bound(&self) -> u32 { self.words[3] }
    /// Whether the module says that it needs this capability. (Those come first in a module.)
    pub fn needs(&self, capability: u32) -> bool {
        self.words[HEADER_WORDS..].as_chunks::<2>().0.iter().take_while(|w| w[0] == 2 << 16 | 17).any(|w| w[1] == capability)
    }
    pub fn entry_points(&self) -> &[EntryPoint] { &self.entries }
    pub fn entry(&self, stage: Stage, name: &str) -> Option<&EntryPoint> {
        self.entries.iter().find(|entry| entry.stage == stage && entry.name == name)
    }
}

fn entry_point(operands: &[u32], bound: u32, at: usize) -> Result<EntryPoint, Error> {
    let invalid = Error::EntryPoint { word: at };
    if operands.len() < 3 || operands[1] == 0 || operands[1] >= bound { return Err(invalid); }
    let mut name = Vec::new();
    name.try_reserve_exact(MAX_ENTRY_NAME).map_err(|_| Error::Allocation)?;
    for (i, word) in operands[2..].iter().enumerate() {
        let bytes = word.to_le_bytes();
        for (j, &b) in bytes.iter().enumerate() {
            if b == 0 {
                // Padding inside the final string word must be zero. The
                // subsequent words are interface IDs, not part of the name.
                if bytes[j..].iter().any(|&b| b != 0) ||
                    operands[i + 3..].iter().any(|&id| id == 0 || id >= bound) {
                    return Err(invalid);
                }
                let name = String::from_utf8(name).map_err(|_| invalid)?;
                let mut interface = Vec::new();
                interface.try_reserve_exact(operands.len() - i - 3).map_err(|_| Error::Allocation)?;
                interface.extend_from_slice(&operands[i + 3..]);
                return Ok(EntryPoint { stage: Stage::from_model(operands[0]), function_id: operands[1], name, interface });
            }
            if name.len() == MAX_ENTRY_NAME { return Err(invalid); }
            name.push(b);
        }
    }
    Err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn bytes(words: &[u32], little: bool) -> Vec<u8> {
        words.iter().flat_map(|w| if little { w.to_le_bytes() } else { w.to_be_bytes() }).collect()
    }
    fn sample() -> Vec<u32> {
        // Header and two framed OpEntryPoint declarations only. This is NOT a
        // complete, executable shader; framing tests intentionally isolate it.
        vec![MAGIC, 0x0001_0600, 0, 9, 0, (6 << 16) | 15, 0, 1, 0x6e69_616d, 0, 2,
            (5 << 16) | 15, 4, 3, 0x006d_756c, 4]
    }
    #[test]
    fn endian_and_entry_point_roundtrip() {
        for little in [true, false] {
            let w = sample();
            let m = Module::parse(&bytes(&w, little)).unwrap();
            assert_eq!(m.words(), w);
            assert_eq!(m.version(), (1, 6));
            assert_eq!(m.id_bound(), 9);
            assert_eq!(m.entry(Stage::Vertex, "main").unwrap().function_id, 1);
            assert_eq!(m.entry(Stage::Vertex, "main").unwrap().interface, [2]);
            assert_eq!(m.entry(Stage::Fragment, "lum").unwrap().function_id, 3);
            assert!(m.entry(Stage::Compute, "main").is_none());
        }
    }
    #[test]
    fn malformed_modules_refused_before_use() {
        let w = sample();
        for n in 0..w.len() {
            // Removing an entire trailing instruction may leave valid framing.
            if n == HEADER_WORDS || n == 11 { continue; }
            assert!(Module::parse(&bytes(&w[..n], true)).is_err(), "{n}");
        }
        for (i, bad) in [(0, 0), (1, 0x0001_0700), (1, 0x0101_0000), (3, 0), (3, MAX_IDS + 1), (4, 1),
            (5, 15), (5, (u32::from(u16::MAX) << 16) | 15), (7, 9), (9, 0x100), (10, 0), (14, 0xffff_ffff), (15, 9)] {
            let mut bad_words = w.clone();
            bad_words[i] = bad;
            assert!(Module::parse(&bytes(&bad_words, true)).is_err(), "{i}: {bad:08x}");
        }
        let mut repeated = w.clone();
        repeated.extend_from_slice(&w[5..11]);
        assert!(matches!(Module::parse(&bytes(&repeated, true)), Err(Error::EntryPoint { .. })));
        assert!(matches!(Module::parse(&vec![0; MAX_BYTES + 4]), Err(Error::Size)));
    }
    #[test]
    fn random_streams_never_escape_the_input() {
        let mut seed = 0x1234_5678u32;
        for n in 0..512 {
            let mut words = vec![MAGIC, 0x0001_0000, 0, 1024, 0];
            for _ in 0..n % 73 {
                seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5;
                words.push(seed);
            }
            if let Ok(m) = Module::parse(&bytes(&words, true)) { assert_eq!(m.words(), words); }
        }
    }
}
