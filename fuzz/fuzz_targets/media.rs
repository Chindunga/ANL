//! Media files opened by the player and the preview: probe, open, and the first frames of video with their sound.
#![no_main]
use media::Media;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() { return; }
    let names = ["a.bin", "a.aac", "a.h264", "a.hevc", "a.mp3"];
    let (name, b) = (names[data[0] as usize % names.len()], &data[1..]);
    let _ = media::probe(b, name);
    let Ok(mut m) = Media::open(b, name) else { return };
    let _ = m.duration_ms();
    if let Some(v) = &m.video { for i in 0..v.frames.len().min(4) { let _ = v.frame(b, i); } }
    if let Some(v) = &mut m.native_video {
        for _ in 0..8 { if v.pump(b).is_err() || v.finished() { break; } }
        if let Some(a) = &mut v.audio {
            let mut pcm = [0i16; 2048];
            for _ in 0..16 { if !matches!(a.read(b, &mut pcm), Ok(1..)) { break; } }
        }
    }
});
