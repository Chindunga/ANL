//! Small helpers shared by the file system drivers.
use crate::{FsError, Result, Sectors, SECTOR};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// Readers of on-disk fields. Disks are untrusted, so a field past the end of its buffer reads as zero
// instead of stopping the kernel; the callers' own checks then reject the structure.
fn at<const N: usize>(b: &[u8], o: usize) -> [u8; N] { o.checked_add(N).and_then(|e| b.get(o..e)).and_then(|s| s.try_into().ok()).unwrap_or([0; N]) }
pub fn le16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes(at(b, o)) }
pub fn le32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(at(b, o)) }
pub fn le64(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(at(b, o)) }
pub fn put16(b: &mut [u8], o: usize, v: u16) { b[o..o + 2].copy_from_slice(&v.to_le_bytes()); }
pub fn put32(b: &mut [u8], o: usize, v: u32) { b[o..o + 4].copy_from_slice(&v.to_le_bytes()); }
pub fn put64(b: &mut [u8], o: usize, v: u64) { b[o..o + 8].copy_from_slice(&v.to_le_bytes()); }

/// A folder, an attribute list or another table of the file system itself is refused beyond this. The largest a
/// real volume needs is a few MiB, and a sparse one can claim any size without having the blocks.
pub const TABLE_MAX: u64 = 16 << 20;

/// A file that is read whole is refused beyond this: what a request to the file server can carry (`FILE_MAX` in
/// `abi/fsipc.rs`). The server asks for a file's size first, but the size it gets for a symbolic link is the link's own,
/// and a sparse file can say any size without having the blocks. Longer ones are held and read in parts (parts.rs).
pub const FILE_MAX: u64 = 24 << 20;

/// `len` bytes that the disk says something holds, as a size to reserve: never more than the disk itself has.
pub fn held(d: &dyn Sectors, len: u64) -> Result<usize> {
    if len > d.sector_count().saturating_mul(SECTOR as u64) { return Err(FsError::Corrupt); }
    usize::try_from(len).map_err(|_| FsError::TooLarge)
}

/// Reads `len` bytes at byte offset `off` (any alignment). Both often come from the disk, so a range that is not
/// on it is refused before any memory is reserved for it.
pub fn read_at(d: &mut dyn Sectors, off: u64, len: usize) -> Result<Vec<u8>> {
    let end = off.checked_add(len as u64).ok_or(FsError::Io)?;
    if end.div_ceil(SECTOR as u64) > d.sector_count() { return Err(FsError::Io); }
    let first = off / SECTOR as u64;
    let skip = (off % SECTOR as u64) as usize;
    let n = (skip + len + SECTOR - 1) / SECTOR;
    let mut b = vec![0u8; n * SECTOR];
    d.read_sectors(first, &mut b)?;
    b.drain(..skip);
    b.truncate(len);
    Ok(b)
}

/// `n` units of `size` bytes, both from the disk, as a number of bytes.
pub fn times(n: u64, size: u64) -> Result<u64> { n.checked_mul(size).ok_or(FsError::Corrupt) }

/// Writes `data` at byte offset `off`; partial sectors are read first.
pub fn write_at(d: &mut dyn Sectors, off: u64, data: &[u8]) -> Result<()> {
    let first = off / SECTOR as u64;
    let skip = (off % SECTOR as u64) as usize;
    let n = (skip + data.len() + SECTOR - 1) / SECTOR;
    let mut b = vec![0u8; n * SECTOR];
    if skip != 0 || data.len() % SECTOR != 0 { d.read_sectors(first, &mut b)?; }
    b[skip..skip + data.len()].copy_from_slice(data);
    d.write_sectors(first, &b)
}

/// ("/a/b", "c") for "/a/b/c".
pub fn split(path: &str) -> (String, String) {
    let p = path.trim_end_matches('/');
    match p.rsplit_once('/') { Some((a, b)) => (if a.is_empty() { String::from("/") } else { a.to_string() }, b.to_string()), None => (String::from("/"), p.to_string()) }
}

/// Path components, ignoring empty ones.
pub fn parts(path: &str) -> Vec<&str> { path.split('/').filter(|s| !s.is_empty() && *s != ".").collect() }

pub fn utf16le(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    char::decode_utf16(u).map(|r| r.unwrap_or('\u{FFFD}')).collect()
}
pub fn utf16be(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    char::decode_utf16(u).map(|r| r.unwrap_or('\u{FFFD}')).collect()
}

/// Case-insensitive name comparison (Unicode simple lower case).
pub fn same_name(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b) || a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// A name Aurora accepts for a new file on a foreign volume (control characters: see `aurafs`).
pub fn valid_name(n: &str) -> Result<()> {
    if n.is_empty() || n == "." || n == ".." || n.len() > 255 || n.contains('/') || n.chars().any(char::is_control) { return Err(FsError::InvalidName); }
    Ok(())
}

// ---- CRC32C (Castagnoli), as used by ext4 metadata checksums

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 { c = if c & 1 != 0 { 0x82F6_3B78 ^ (c >> 1) } else { c >> 1 }; k += 1; }
        t[i] = c;
        i += 1;
    }
    t
}
static CRC32C: [u32; 256] = crc_table();

/// Raw CRC32C update without pre/post inversion (Linux `crc32c_le`).
pub fn crc32c(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data { crc = CRC32C[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8); }
    crc
}

/// CRC-16 (ANSI, reflected 0xA001), as used by ext4 `gdt_csum`.
pub fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 { crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 }; }
    }
    crc
}

/// Seconds since 1970 from a calendar date and time (UTC).
pub fn epoch(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> u64 {
    let days = crate::fat::days_from_civil(y, mo.clamp(1, 12), d.clamp(1, 31));
    (days * 86_400 + h as i64 * 3600 + mi as i64 * 60 + s as i64).max(0) as u64
}

/// Windows FILETIME (100 ns since 1601) to Unix seconds.
pub fn filetime(t: u64) -> u64 { (t / 10_000_000).saturating_sub(11_644_473_600) }

/// Where a symbolic link at `path` with contents `target` points, as an
/// absolute path within the same volume ("." and ".." resolved).
pub fn link_target(path: &str, target: &[u8]) -> String {
    let t = String::from_utf8_lossy(target);
    let base = if t.starts_with('/') { String::new() } else { split(path).0 };
    let mut out: Vec<String> = Vec::new();
    for c in base.split('/').chain(t.split('/')) {
        match c { "" | "." => {}, ".." => { out.pop(); }, c => out.push(String::from(c)) }
    }
    let mut s = String::new();
    for c in out { s.push('/'); s.push_str(&c); }
    if s.is_empty() { s.push('/'); }
    s
}
