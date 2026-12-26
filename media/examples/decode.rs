//! Decodes the sound of a file to raw 48 kHz stereo s16le on stdout
//! (the exact samples the kernel feeds the sound card).
use std::io::Write;
fn main() {
    let path = std::env::args().nth(1).expect("usage: decode FILE");
    let b = std::fs::read(&path).unwrap();
    let m = media::Media::open(&b, &path).unwrap_or_else(|e| panic!("{:?}", e));
    let mut sound = m.sound.expect("no sound track");
    let (mut out, mut buf) = (std::io::BufWriter::new(std::io::stdout().lock()), [0i16; 4096]);
    loop {
        let n = sound.read(&b, &mut buf).unwrap_or_else(|e| panic!("{:?}", e));
        if n == 0 { break; }
        for s in &buf[..n] { out.write_all(&s.to_le_bytes()).unwrap(); }
    }
}
