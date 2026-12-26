//! Zip archives (the Archive app's `archive-logic`). The first byte says which: an archive as it is, or files to pack, which
//! must come back as they were.
#![no_main]
use archive_logic::{open, place, Packer, Unpacker, When};
use libfuzzer_sys::fuzz_target;

fn unpack(mut zip: &[u8], e: &archive_logic::Entry, most: usize) -> Option<Vec<u8>> {
    let (mut out, mut u) = (Vec::new(), Unpacker::new(&mut zip, e).ok()?);
    loop {
        let end = u.step(&mut zip, &mut out).ok()?;
        assert!(out.len() as u64 <= e.size && u.done() == out.len() as u64);
        if end { break; }
        // A small archive can hold very much; what a person waits for is not what this looks for.
        if out.len() > most { return None; }
    }
    assert_eq!(out.len() as u64, e.size);
    Some(out)
}

fuzz_target!(|data: &[u8]| {
    let Some((&how, data)) = data.split_first() else { return };
    if how & 1 == 0 {
        let Ok(list) = open(&mut &data[..]) else { return };
        let mut left = 4 << 20;
        for e in &list {
            if let Some(p) = place(&e.name) {
                // Never out of the folder it is unpacked into, whatever the name was.
                assert!(!p.starts_with('/') && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..") && !p.contains('\0'), "{p:?}");
            }
            if e.dir || left == 0 { continue; }
            left -= unpack(data, e, left).map_or(left.min(64 << 10), |d| d.len().min(left));
        }
        return;
    }
    let when = When { year: 1970 + how as u16, month: 1 + how % 12, day: 1 + how % 28, hour: how % 24, minute: how % 60, second: how % 60 };
    // Files split at the bytes that say so, each repeated so that there is something to pack.
    let files: Vec<Vec<u8>> = data.split(|b| *b == 0xA5).take(20).map(|f| f.repeat(1 + how as usize % 9)).collect();
    let (mut p, mut zip) = (Packer::new(), Vec::new());
    for (i, f) in files.iter().enumerate() {
        p.file(&mut zip, &format!("f/{i}"), when).unwrap();
        while !p.step(&mut f.as_slice(), &mut zip).unwrap() {}
    }
    assert_eq!(p.finish(&mut zip), Ok(zip.len() as u64));
    let list = open(&mut zip.as_slice()).unwrap();
    assert_eq!(list.len(), files.len());
    for (e, f) in list.iter().zip(&files) { assert!(unpack(&zip, e, usize::MAX).unwrap() == *f); }
});
