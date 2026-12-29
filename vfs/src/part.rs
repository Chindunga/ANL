//! Partition tables (MBR and GPT) and file-system identification.
use crate::{FsError, Result, Sectors, SECTOR};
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
/// directly ("superfloppy", common on USB sticks). A malformed table exposes
/// no partitions; callers needing a diagnostic should use `scan_checked`.
pub fn scan(d: &mut dyn Sectors) -> Vec<Part> { scan_checked(d).unwrap_or_default() }

/// Check the entire partition table before exposing any writable view of it.
/// Individually bounded partitions can still alias if their ranges overlap;
/// reject all entries rather than choosing an arbitrary winner. This also
/// protects reserved/unsupported entries (such as MBR extended containers)
/// from accidentally being overwritten by a mount or swap partition.
pub fn scan_checked(d: &mut dyn Sectors) -> Result<Vec<Part>> {
    let mut s0 = vec![0u8; SECTOR];
    d.read_sectors(0, &mut s0)?;
    let count = d.sector_count();
    if count == 0 { return Err(FsError::Corrupt); }
    let whole = || Part { index: 0, start: 0, count, table: "whole disk", kind: "", name: String::new() };
    if s0[510] != 0x55 || s0[511] != 0xAA {
        // No partition table: the whole disk may hold ext4, APFS, ISO 9660, ...
        // or nothing at all (a blank disk, which `volumes encrypt` can use).
        let k = identify(d, 0);
        if k == "damaged GPT" { return Err(FsError::Corrupt); }
        return Ok(if k != "unknown" && k != "unreadable" { alloc::vec![whole()] } else { Vec::new() });
    }
    // A FAT/NTFS/exFAT boot sector at LBA 0 has a jump instruction and a
    // BPB; an MBR has neither.
    let boot = identify_boot(&s0).is_some();
    let ents: Vec<(u8, u64, u64)> = (0..4).map(|i| {
        let e = &s0[446 + i * 16..446 + i * 16 + 16];
        (e[4], le32(e, 8) as u64, le32(e, 12) as u64)
    }).collect();
    // The protective MBR and hybrid legacy entries aren't separate mounts.
    // A real protective entry starts at LBA 1; prefer it even if the MBR
    // also mimics a filesystem boot sector. On a superfloppy the entry
    // bytes can just be boot code, so don't treat arbitrary 0xEE as GPT.
    if ents.iter().any(|e| e.0 == 0xEE && (!boot || e.1 == 1)) { return gpt(d); }
    // A signed boot sector (or a non-protective MBR) can coexist with a
    // primary GPT header if the protective entry is lost or fabricated.
    // Don't reinterpret this malformed disk as another format.
    if count > 1 {
        let mut primary = [0u8; SECTOR];
        d.read_sectors(1, &mut primary)?;
        if &primary[..8] == b"EFI PART" { return Err(FsError::Corrupt); }
    }
    if boot { return Ok(alloc::vec![whole()]); }
    let mut out: Vec<Part> = ents.iter().enumerate().filter(|(_, e)| e.0 != 0)
        .map(|(i, e)| Part { index: i as u32 + 1, start: e.1, count: e.2, table: "mbr", kind: mbr_kind(e.0), name: String::new() })
        .collect();
    validate_ranges(&mut out, 1, count)?;
    // The occupied extent of an extended container was checked above, but
    // this scanner doesn't support walking its logical partitions.
    out.retain(|p| p.kind != "extended");
    Ok(out)
}

/// Validate nonempty half-open ranges and preserve the on-disk partition
/// numbers, even if the entries weren't listed in physical LBA order.
fn validate_ranges(parts: &mut [Part], first: u64, end: u64) -> Result<()> {
    parts.sort_unstable_by_key(|p| p.start);
    let mut prev_end = first;
    for p in parts.iter() {
        if p.count == 0 || p.start < prev_end { return Err(FsError::Corrupt); }
        prev_end = p.start.checked_add(p.count).filter(|&e| e <= end).ok_or(FsError::Corrupt)?;
    }
    parts.sort_unstable_by_key(|p| p.index);
    Ok(())
}

fn gpt(d: &mut dyn Sectors) -> Result<Vec<Part>> {
    let mut h = vec![0u8; SECTOR];
    d.read_sectors(1, &mut h)?;
    if &h[0..8] != b"EFI PART" { return Err(FsError::Corrupt); }
    let (lba, n, sz) = (le64(&h, 72), le32(&h, 80) as usize, le32(&h, 84) as usize);
    // The UEFI spec allows entries of 128 * 2^k bytes; anything past 1 KiB is not a real table.
    if !(128..=1024).contains(&sz) || !sz.is_power_of_two() || n == 0 || n > 1024 { return Err(FsError::Corrupt); }
    let bytes = (n * sz).div_ceil(SECTOR) * SECTOR;
    let table_end = lba.checked_add((bytes / SECTOR) as u64).ok_or(FsError::Corrupt)?;
    let (first, last) = (le64(&h, 40), le64(&h, 48));
    // Do not allow a partition to cover the MBR/header or primary entry
    // array. Honour the GPT usable range and leave room for its backup array
    // and header, even if an untrusted header claims these sectors are usable.
    let disk_end = d.sector_count();
    let backup_limit = disk_end.checked_sub((bytes / SECTOR) as u64 + 1).ok_or(FsError::Corrupt)?;
    if lba < 2 || table_end > first || first > last || last >= backup_limit { return Err(FsError::Corrupt); }
    let mut t = vec![0u8; bytes];
    d.read_sectors(lba, &mut t)?;
    let mut out = Vec::new();
    for i in 0..n {
        let e = &t[i * sz..i * sz + sz];
        if e[0..16].iter().all(|&b| b == 0) { continue; }
        let (first, last) = (le64(e, 32), le64(e, 40));
        if last < first || last == u64::MAX { return Err(FsError::Corrupt); }
        let ty: [u8; 16] = e[0..16].try_into().unwrap();
        let kind = match ty { ESP => "EFI System", BASIC => "Basic data", LINUX => "Linux", APFS => "APFS", HFS => "HFS+", MSR => "Microsoft reserved", SWAP => "Linux swap", _ => "unknown" };
        let units: Vec<u16> = (0..36).map(|k| u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]])).take_while(|&u| u != 0).collect();
        let name: String = char::decode_utf16(units).map(|r| r.unwrap_or('?')).collect();
        out.push(Part { index: i as u32 + 1, start: first, count: last - first + 1, table: "gpt", kind, name });
    }
    validate_ranges(&mut out, first, last + 1)?;
    Ok(out)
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
    // A primary GPT header without a recognised protective MBR must not be
    // treated as a whole-disk filesystem or as blank install/encryption media.
    if start == 0 && &b[SECTOR..SECTOR + 8] == b"EFI PART"
        && (b[510] != 0x55 || b[511] != 0xAA || !(0..4).any(|i| b[446 + i * 16 + 4] == 0xEE))
    { return "damaged GPT"; }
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
    if b.iter().all(|&x| x == 0) {
        // A wiped primary GPT can leave the backup header at the end. Check
        // the tail when given a complete disk/partition (not just an offset
        // into a larger device): these media are not blank.
        if start == 0 {
            let mut tail = [0u8; SECTOR];
            let Some(end) = d.sector_count().checked_sub(1) else { return "unreadable" };
            if d.read_sectors(end, &mut tail).is_err() { return "unreadable"; }
            if &tail[..8] == b"EFI PART" { return "damaged GPT"; }
        }
        return "blank";
    }
    "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemDisk;

    fn mbr(entries: &[(u8, u32, u32)]) -> MemDisk {
        let mut b = vec![0; 256 * SECTOR];
        b[510..512].copy_from_slice(&[0x55, 0xAA]);
        for (i, &(ty, start, count)) in entries.iter().enumerate() {
            let e = &mut b[446 + i * 16..462 + i * 16];
            e[4] = ty;
            e[8..12].copy_from_slice(&start.to_le_bytes());
            e[12..16].copy_from_slice(&count.to_le_bytes());
        }
        MemDisk(b)
    }

    fn gpt_disk(entries: &[([u8; 16], u64, u64)]) -> MemDisk {
        let mut d = mbr(&[(0xEE, 1, 255)]);
        let h = &mut d.0[SECTOR..2 * SECTOR];
        h[0..8].copy_from_slice(b"EFI PART");
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&222u64.to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        for (i, &(ty, start, last)) in entries.iter().enumerate() {
            let e = &mut d.0[2 * SECTOR + i * 128..2 * SECTOR + (i + 1) * 128];
            e[0..16].copy_from_slice(&ty);
            e[32..40].copy_from_slice(&start.to_le_bytes());
            e[40..48].copy_from_slice(&last.to_le_bytes());
        }
        d
    }

    fn rejected(mut disk: MemDisk) {
        assert_eq!(scan_checked(&mut disk), Err(FsError::Corrupt));
        assert!(scan(&mut disk).is_empty()); // compatibility API must also fail closed
    }

    #[test]
    fn mbr_rejects_every_partition_if_any_ranges_alias() {
        for entries in [
            [(0x0C, 32, 64), (0x83, 95, 20), (0x83, 160, 24)], // overlap by one sector
            [(0x83, 32, 64), (0x83, 32, 64), (0x83, 160, 24)], // identical
            [(0x83, 32, 64), (0x82, 40, 8), (0x83, 160, 24)], // swap contained in a data partition
            [(0x0F, 32, 64), (0x0C, 40, 8), (0x83, 160, 24)], // extended container counts, though unmounted
            [(0x99, 32, 64), (0x83, 40, 8), (0x83, 160, 24)], // unknown types count
        ] {
            rejected(mbr(&entries));
        }
        for (start, count) in [(0, 32), (32, 0), (255, 2), (u32::MAX, 1)] {
            rejected(mbr(&[(0x83, start, count), (0x83, 160, 24)]));
        }
    }

    #[test]
    fn mbr_accepts_adjacent_extents_and_preserves_index_order() {
        let mut disk = mbr(&[(0x83, 200, 56), (0x83, 16, 16), (0x0F, 32, 16), (0x0C, 48, 16)]);
        let out = scan_checked(&mut disk).unwrap();
        assert_eq!(out.iter().map(|p| (p.index, p.start, p.count)).collect::<Vec<_>>(),
            vec![(1, 200, 56), (2, 16, 16), (4, 48, 16)]);
    }

    #[test]
    fn gpt_rejects_every_partition_if_any_ranges_alias_or_escape_usable_area() {
        for entries in [
            [(BASIC, 34, 95), (LINUX, 95, 120), (LINUX, 190, 200)],
            [(BASIC, 34, 95), (BASIC, 34, 95), (LINUX, 190, 200)],
            [(BASIC, 34, 95), (SWAP, 40, 50), (LINUX, 190, 200)],
            [(BASIC, 34, 95), (MSR, 40, 50), (LINUX, 190, 200)],
        ] {
            rejected(gpt_disk(&entries));
        }
        for (first, last) in [(0, 16), (33, 40), (222, 223), (255, 256), (80, 79), (80, u64::MAX)] {
            rejected(gpt_disk(&[(BASIC, first, last), (LINUX, 190, 200)]));
        }
    }

    #[test]
    fn gpt_accepts_adjacent_extents_and_rejects_invalid_table_geometry() {
        let mut disk = gpt_disk(&[(LINUX, 120, 222), (BASIC, 34, 119)]);
        let out = scan_checked(&mut disk).unwrap();
        assert_eq!(out.iter().map(|p| (p.index, p.start, p.count)).collect::<Vec<_>>(),
            vec![(1, 120, 103), (2, 34, 86)]);
        // A corrupt header cannot redefine its own or backup table's sectors as usable data.
        let mut primary = gpt_disk(&[]);
        primary.0[SECTOR + 40..SECTOR + 48].copy_from_slice(&33u64.to_le_bytes());
        rejected(primary);
        let mut backup = gpt_disk(&[]);
        backup.0[SECTOR + 48..SECTOR + 56].copy_from_slice(&223u64.to_le_bytes());
        rejected(backup);
        let mut overflow = gpt_disk(&[]);
        overflow.0[SECTOR + 72..SECTOR + 80].copy_from_slice(&u64::MAX.to_le_bytes());
        rejected(overflow);
    }
    #[test]
    fn damaged_gpt_cannot_fall_back_to_whole_or_blank_disk() {
        let mut primary_only = gpt_disk(&[]);
        primary_only.0[0..SECTOR].fill(0);
        assert_eq!(identify(&mut primary_only, 0), "damaged GPT");
        rejected(primary_only);

        let mut backup_only = MemDisk(vec![0; 256 * SECTOR]);
        backup_only.0[255 * SECTOR..255 * SECTOR + 8].copy_from_slice(b"EFI PART");
        assert_eq!(identify(&mut backup_only, 0), "damaged GPT");
        rejected(backup_only);

        let mut misleading_boot = gpt_disk(&[(BASIC, 34, 95), (LINUX, 95, 120)]);
        misleading_boot.0[3..11].copy_from_slice(b"EXFAT   ");
        rejected(misleading_boot);

        // The signature can survive even when the protective entry is gone.
        // A fabricated legacy MBR entry or filesystem BPB must not win.
        for fake_boot in [false, true] {
            let mut lost_protective = gpt_disk(&[(BASIC, 34, 95)]);
            lost_protective.0[446..462].fill(0);
            lost_protective.0[450] = 0x0C;
            lost_protective.0[454..458].copy_from_slice(&34u32.to_le_bytes());
            lost_protective.0[458..462].copy_from_slice(&62u32.to_le_bytes());
            if fake_boot { lost_protective.0[3..11].copy_from_slice(b"EXFAT   "); }
            rejected(lost_protective);
        }

        let mut blank = MemDisk(vec![0; 256 * SECTOR]);
        assert_eq!(identify(&mut blank, 0), "blank");
        assert_eq!(scan_checked(&mut blank).unwrap()[0].index, 0);
    }

}
