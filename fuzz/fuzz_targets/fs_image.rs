//! A disk image from an untrusted device (USB stick, SD card, disk image file): the partition scan, file
//! system identification, and every file system AuraOS mounts, walked, checked and written to.
#![no_main]
use aurora_fuzz::{exercise, Disk};
use vfs::{open_volumes, part, Partition};
use libfuzzer_sys::fuzz_target;
#[path = "../../abi/fsipc.rs"]
#[allow(dead_code)]
mod fsipc;

fn broker(data: &[u8]) {
    let mut at = 0;
    while let Some((name, _, _, _)) = fsipc::take_entry(data, &mut at) {
        assert!(name.len() <= 1024 && at <= data.len());
        // Valid decoded names must remain one component at every VFS join.
        if let Ok(name) = core::str::from_utf8(name) {
            if vfs::valid_leaf_name(name) { assert!(!name.contains('/') && name != "." && name != ".."); }
        }
    }
    let n = |off: usize| data.get(off..off + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
    let (lba, count, sectors, total, offset, len) = (n(0), n(8), n(16), n(24), n(32), n(40) as u32);
    if fsipc::valid_sector_span(lba, count, sectors, data.first().is_some_and(|b| b & 1 != 0)) {
        assert!(count != 0 && lba.checked_add(count).is_some_and(|end| end <= sectors));
    }
    if fsipc::valid_response(total, offset, len, 2 * fsipc::FILE_MAX as u64) {
        assert!(offset <= total && offset.checked_add(u64::from(len)).is_some_and(|end| end <= total));
        assert_eq!(u64::from(len), (total - offset).min(fsipc::RESP_MAX as u64));
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() { return; }
    broker(data);
    // The first byte picks a file system to force, so each mounter is reached even when the image does not
    // identify as it; 0 means scan the partition table as the kernel does when a disk appears.
    let (sel, img) = (data[0], &data[1..]);
    let mut disk = Disk::new(img);
    let kinds = ["FAT12", "FAT16", "FAT32", "exFAT", "ext4", "NTFS", "ISO 9660", "AuraFS", "APFS"];
    let mut notes = Vec::new();
    if sel as usize % 10 == 0 {
        for p in part::scan(&mut disk).into_iter().take(8) {
            let sub = Partition { disk: disk.clone(), start: p.start, count: p.count };
            if !vfs::readable(p.kind) { continue; }
            if let Ok(vols) = open_volumes(sub, p.kind, false, &mut notes) {
                for mut v in vols.into_iter().take(4) { exercise(v.as_mut()); }
            }
        }
    } else {
        let kind = kinds[sel as usize % 10 - 1];
        if let Ok(vols) = open_volumes(disk, kind, sel & 0x80 != 0, &mut notes) {
            for mut v in vols.into_iter().take(4) { exercise(v.as_mut()); }
        }
    }
});
