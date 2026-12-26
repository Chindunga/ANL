//! Media files opened by the player and the preview: probe, open, the first frames of video and sound, and jumps to
//! places taken from the input. The file is read in parts, as from the decoder process, and may end or fail at any read.
#![no_main]
use libfuzzer_sys::fuzz_target;
use media::{source::Source, Error, Media};
use std::cell::Cell;

/// The file as the decoder process has it: `left` reads go well.
struct File<'a> { b: &'a [u8], left: Cell<u32> }
impl Source for File<'_> {
    fn len(&self) -> u64 { self.b.len() as u64 }
    fn read(&self, at: u64, buf: &mut [u8]) -> media::Result<()> {
        if self.left.get() == 0 { return Err(Error::Gone); }
        self.left.set(self.left.get() - 1);
        self.b.read(at, buf)
    }
}

fuzz_target!(|data: &[u8]| {
    // (What comes first says the name, as it always did in the collected inputs; the file's last byte says where to jump.)
    let [how, b @ .., to] = data else { return };
    let names = ["a.bin", "a.aac", "a.h264", "a.hevc", "a.mp3"];
    let name = names[*how as usize % names.len()];
    let _ = media::probe(b, name);
    let f = File { b, left: Cell::new(if how & 0x80 != 0 { *to as u32 * 16 } else { u32::MAX }) };
    let Ok(mut m) = Media::open(&f, name) else { return };
    let all = m.duration_ms();
    if let Some(v) = &m.video { for i in 0..v.frames.len().min(4) { let _ = v.frame(&f, i); } }
    let mut pcm = [0i16; 2048];
    for part in [0u64, *to as u64, 3, 255] {
        let us = all.min(1 << 40) * 1000 * part / 255;
        if let Some(v) = &mut m.native_video {
            if part != 0 { let _ = v.seek(&f, us, if part == 3 { u64::MAX } else { 0 }); }
            for _ in 0..8 { if v.pump(&f).is_err() || v.finished() { break; } let _ = v.present(u64::MAX, Vec::new()); }
        }
        if let Some(s) = &mut m.sound {
            if part != 0 { s.seek(us * 48 / 1000); }
            for _ in 0..8 {
                let at = s.position();
                let Ok(n) = s.read(&f, &mut pcm) else { break };
                assert!(n <= pcm.len() && s.position() >= at);
                if n == 0 { break; }
            }
        }
    }
});
