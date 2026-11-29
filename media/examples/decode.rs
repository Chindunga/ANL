//! Decodes a WAV, MP3 or AVI file to raw 48 kHz stereo s16le on stdout
//! (the exact samples the kernel feeds the sound card).
use std::io::Write;
fn main() {
    let path = std::env::args().nth(1).expect("usage: decode FILE");
    let b = std::fs::read(&path).unwrap();
    let m = media::Media::open(&b, &path).unwrap_or_else(|e| panic!("{:?}", e));
    let mut out = Vec::with_capacity(m.audio.len() * 2);
    for s in &m.audio { out.extend_from_slice(&s.to_le_bytes()); }
    std::io::stdout().write_all(&out).unwrap();
}
