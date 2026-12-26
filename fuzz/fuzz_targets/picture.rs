//! Pictures from the disk (`pictures`): PNG, JPEG and BMP, any part in any size. The first ten bytes say which.
#![no_main]
use libfuzzer_sys::fuzz_target;
use pictures::{Job, Turn, Want};

fuzz_target!(|data: &[u8]| {
    let Some((w, file)) = data.split_at_checked(10) else { return };
    let n = |i: usize| u16::from_le_bytes([w[i], w[i + 1]]) as u32;
    let _ = pictures::look(file);
    // As a wallpaper: for some files only, since it reads all of them. (One that claims to be large is slow to fill.)
    if w[8] & 6 == 6 && pictures::look(file).is_ok_and(|i| i.w as u64 * i.h as u64 <= 1 << 20) {
        let (aw, ah) = (1 + n(4) % 200, 1 + n(6) % 200);
        let mut out = vec![0xFF00_0000u32; aw as usize * ah as usize];
        if pictures::cover::cover(file, aw, ah, &mut out).is_ok() { assert!(out.iter().all(|p| p >> 24 == 0)); }
    }
    let Ok(mut j) = Job::new(file, 0x808080, |i| {
        // All of it as often as a part.
        if w[8] & 1 == 0 { Want { x: 0, y: 0, w: i.w, h: i.h, to_w: 1 + n(0) % 300, to_h: 1 + n(2) % 300 } } else { Want { x: n(0) % i.w, y: n(2) % i.h, w: n(4), h: n(6), to_w: 1 + n(4) % 300, to_h: 1 + n(6) % 300 } }
    }) else { return };
    // A large size costs a small file nothing: as many steps as its rows, and what a person would wait for.
    for _ in 0..3000 { match j.step() { Ok(false) => {} Ok(true) => break, Err(_) => return } }
    let (t, want) = (Turn::from_exif(w[9] as u16 % 9), j.want);
    let px = j.take();
    assert_eq!(px.len(), want.to_w as usize * want.to_h as usize * 3);
    assert_eq!(t.apply(px, want.to_w, want.to_h).len(), want.to_w as usize * want.to_h as usize * 3);
    let (sw, sh) = t.size(want.w, want.h);
    assert_eq!(t.part((0, 0, sw, sh), want.w, want.h), (0, 0, want.w, want.h));
});
