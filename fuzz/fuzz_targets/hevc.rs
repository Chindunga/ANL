//! HEVC video to its last picture, as the player and its decoder process take it: parameter sets, slices, prediction,
//! residuals, filters and the picture buffer. Small pictures only, for speed. Besides libFuzzer's own changes, whole
//! NAL units are repeated, dropped, moved or cut, and bits near a unit's start (where its headers are) are flipped.
#![no_main]
use libfuzzer_sys::{fuzz_mutator, fuzz_target, fuzzer_mutate};
use media::Media;

fn units(b: &[u8]) -> Vec<&[u8]> {
    let mut v = Vec::new();
    let mut from = None;
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i..i + 3] == [0, 0, 1] { if let Some(f) = from { v.push(&b[f..i]); } from = Some(i + 3); i += 3; } else { i += 1; }
    }
    if let Some(f) = from { v.push(&b[f..]); }
    v
}

fuzz_target!(|data: &[u8]| {
    for u in units(data) {
        if u.first().is_some_and(|h| h >> 1 & 63 == 33) {
            let Some(n) = aurora_hevc::nal::parse_nal(u) else { continue };
            if aurora_hevc::sps::parse_sps(&n.rbsp).is_ok_and(|s| s.pic_width_in_luma_samples as u64 * s.pic_height_in_luma_samples as u64 > 256 * 256) { return; }
        }
    }
    let Ok(mut m) = Media::open(&data, "a.hevc") else { return };
    let Some(v) = &mut m.native_video else { return };
    for _ in 0..256 { if v.pump(&data).is_err() || v.finished() { break; } if v.present(u64::MAX, Vec::new()).is_err() { break; } }
});

fuzz_mutator!(|data: &mut [u8], size: usize, max: usize, seed: u32| {
    let mut x = seed as usize | 1;
    let mut roll = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x % n.max(1) };
    if roll(2) == 0 { return fuzzer_mutate(data, size, max); }
    let mut v: Vec<Vec<u8>> = units(&data[..size]).into_iter().map(<[u8]>::to_vec).collect();
    if v.is_empty() { return fuzzer_mutate(data, size, max); }
    let i = roll(v.len());
    match roll(6) {
        0 => { let u = v[i].clone(); v.insert(roll(v.len() + 1), u); }
        1 if v.len() > 1 => { v.remove(i); }
        2 => { let u = v.remove(i); v.insert(roll(v.len() + 1), u); }
        3 => { let n = v[i].len(); v[i].truncate(1 + roll(n)); }
        _ => for _ in 0..1 + roll(3) { let n = v[i].len().min(24) * 8; if n > 0 { let b = roll(n); v[i][b / 8] ^= 128 >> (b % 8); } },
    }
    let out: Vec<u8> = v.iter().flat_map(|u| [0, 0, 1].iter().chain(u)).copied().collect();
    let n = out.len().min(max);
    data[..n].copy_from_slice(&out[..n]);
    n
});
