//! Partition tables (MBR and GPT) and file-system identification.
use crate::{Sectors, SECTOR};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// 1-based partition number (0 = the whole disk holds one file system).
    pub index: u32,
    pub start: u64,
    pub count: u64,
    /// "mbr", "gpt" or "whole disk".
    pub table: &'static str,
    /// Partition type, e.g. "EFI System", "Basic data", "FAT32 (LBA)".
    pub kind: &'static str,
    /// GPT partition name (empty for MBR).
    pub name: String,
}

const ESP: [u8; 16] = guid(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
const BASIC: [u8; 16] = guid(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]);
const LINUX: [u8; 16] = guid(0x0FC63DAF, 0x8483, 0x4772, [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]);
const APFS: [u8; 16] = guid(0x7C3457EF, 0x0000, 0x11AA, [0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC]);
const HFS: [u8; 16] = guid(0x48465300, 0x0000, 0x11AA, [0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC]);
const MSR: [u8; 16] = guid(0xE3C9E316, 0x0B5C, 0x4DB8, [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE]);
const SWAP: [u8; 16] = guid(0x0657FD6D, 0xA4AB, 0x43C4, [0x84, 0xE5, 0x09, 0x33, 0xC8, 0x4B, 0x4F, 0x4F]);

/// GUIDs are stored mixed-endian on disk.
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let (b, c) = (b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

use crate::util::{le32, le64};

fn mbr_kind(t: u8) -> &'static str {
    match t {
        0x01 => "FAT12", 0x04 | 0x06 | 0x0E => "FAT16", 0x0B | 0x0C => "FAT32", 0x07 => "NTFS / exFAT",
        0x83 => "Linux", 0x82 => "Linux swap", 0xEF => "EFI System", 0xAF => "HFS+", 0x05 | 0x0F | 0x85 => "extended",
        _ => "unknown",
    }
}

/// Every partition on the disk, or the whole disk if it holds a file system
/// directly ("superfloppy", common on USB sticks).
pub fn scan(d: &mut dyn Sectors) -> Vec<Part> {
    let mut s0 = vec![0u8; SECTOR];
    if d.read_sectors(0, &mut s0).is_err() { return Vec::new(); }
    let count = d.sector_count();
    let whole = || Part { index: 0, start: 0, count, table: "whole disk", kind: "", name: String::new() };
    if s0[510] != 0x55 || s0[511] != 0xAA {
        // No partition table: the whole disk may hold ext4, APFS, ISO 9660, ...
        // or nothing at all (a blank disk, which `volumes encrypt` can use).
        let k = identify(d, 0);
        return if k != "unknown" && k != "unreadable" { alloc::vec![whole()] } else { Vec::new() };
    }
    // A FAT/NTFS/exFAT boot sector at LBA 0 has a jump instruction and a
    // BPB; an MBR has neither.
    if identify_boot(&s0).is_some() { return alloc::vec![whole()]; }
    let ents: Vec<(u8, u64, u64)> = (0..4).map(|i| {
        let e = &s0[446 + i * 16..446 + i * 16 + 16];
        (e[4], le32(e, 8) as u64, le32(e, 12) as u64)
    }).collect();
    if ents.iter().any(|e| e.0 == 0xEE) { return gpt(d); }
    ents.iter().enumerate().filter(|(_, e)| e.0 != 0 && e.2 > 0 && !matches!(e.0, 0x05 | 0x0F | 0x85))
        .map(|(i, e)| Part { index: i as u32 + 1, start: e.1, count: e.2, table: "mbr", kind: mbr_kind(e.0), name: String::new() })
        .collect()
}

fn gpt(d: &mut dyn Sectors) -> Vec<Part> {
    let mut h = vec![0u8; SECTOR];
    if d.read_sectors(1, &mut h).is_err() || &h[0..8] != b"EFI PART" { return Vec::new(); }
    let (lba, n, sz) = (le64(&h, 72), le32(&h, 80) as usize, le32(&h, 84) as usize);
    // The UEFI spec allows entries of 128 * 2^k bytes; anything past 1 KiB is not a real table.
    if !(128..=1024).contains(&sz) || !sz.is_power_of_two() || n == 0 || n > 1024 { return Vec::new(); }
    let bytes = (n * sz + SECTOR - 1) / SECTOR * SECTOR;
    let mut t = vec![0u8; bytes];
    if d.read_sectors(lba, &mut t).is_err() { return Vec::new(); }
    let mut out = Vec::new();
    for i in 0..n {
        let e = &t[i * sz..i * sz + sz];
        if e[0..16].iter().all(|&b| b == 0) { continue; }
        let (first, last) = (le64(e, 32), le64(e, 40));
        if last < first || last == u64::MAX { continue; }
        let ty: [u8; 16] = e[0..16].try_into().unwrap();
        let kind = match ty { ESP => "EFI System", BASIC => "Basic data", LINUX => "Linux", APFS => "APFS", HFS => "HFS+", MSR => "Microsoft reserved", SWAP => "Linux swap", _ => "unknown" };
        let units: Vec<u16> = (0..36).map(|k| u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]])).take_while(|&u| u != 0).collect();
        let name: String = char::decode_utf16(units).map(|r| r.unwrap_or('?')).collect();
        out.push(Part { index: i as u32 + 1, start: first, count: last - first + 1, table: "gpt", kind, name });
    }
    out
}

/// Names a boot-sector file system (FAT, exFAT, NTFS) from sector 0.
pub fn identify_boot(s: &[u8]) -> Option<&'static str> {
    if s.len() < 512 { return None; }
    if &s[3..11] == b"EXFAT   " { return Some("exFAT"); }
    if &s[3..11] == b"NTFS    " { return Some("NTFS"); }
    if !(s[0] == 0xEB || s[0] == 0xE9) { return None; }
    let bps = u16::from_le_bytes([s[11], s[12]]);
    let spc = s[13];
    let reserved = u16::from_le_bytes([s[14], s[15]]);
    if !matches!(bps, 512 | 1024 | 2048 | 4096) || spc == 0 || !spc.is_power_of_two() || !matches!(s[16], 1 | 2) || reserved == 0 { return None; }
    if !(s[21] == 0xF0 || s[21] >= 0xF8) { return None; }
    Some(match crate::fat::kind_of(s) { Some(k) => k.name(), None => "FAT" })
}

/// Best guess at what a partition holds, including file systems Aurora
/// cannot open yet ("ext4", "NTFS", "APFS", ...).
pub fn identify(d: &mut dyn Sectors, start: u64) -> &'static str {
    let mut b = vec![0u8; SECTOR * 8];
    if d.read_sectors(start, &mut b).is_err() { return "unreadable"; }
    if &b[0..8] == b"AURASWAP" { return "AuroraOS swap"; }
    if aurafs::fde::probe(&b) { return "AuraFS encrypted"; }
    if aurafs::probe(&b) { return "AuraFS"; }
    if &b[4086..4096] == b"SWAPSPACE2" { return "Linux swap area"; }
    if let Some(k) = identify_boot(&b[..SECTOR]) { return k; }
    // ext2/3/4: superblock at byte 1024, magic 0xEF53 at +56.
    if b[1024 + 56] == 0x53 && b[1024 + 57] == 0xEF {
        let compat = le32(&b, 1024 + 92);
        let incompat = le32(&b, 1024 + 96);
        return if incompat & 0x40 != 0 || incompat & 0x80 != 0 { "ext4" } else if compat & 0x4 != 0 { "ext3" } else { "ext2" };
    }
    if &b[32..36] == b"NXSB" { return "APFS"; }
    if &b[1024..1026] == b"H+" || &b[1024..1026] == b"HX" { return "HFS+"; }
    if &b[0..4] == b"XFSB" { return "XFS"; }
    let mut iso = vec![0u8; SECTOR];
    if d.read_sectors(start + 64, &mut iso).is_ok() && &iso[1..6] == b"CD001" { return "ISO 9660"; }
    let mut bt = vec![0u8; SECTOR];
    if d.read_sectors(start + 128, &mut bt).is_ok() && &bt[64..72] == b"_BHRfS_M" { return "Btrfs"; }
    if b.iter().all(|&x| x == 0) { return "blank"; }
    "unknown"
}
