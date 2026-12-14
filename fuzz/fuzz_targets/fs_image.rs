//! A disk image from an untrusted device (USB stick, SD card, disk image file): the partition scan, file
//! system identification, and every file system AuraOS mounts, walked, checked and written to.
#![no_main]
use aurora_fuzz::{exercise, Disk};
use vfs::{open_volumes, part, Partition};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() { return; }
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
