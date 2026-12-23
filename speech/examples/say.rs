//! Writes what the synthesizer says to a WAV file (48 kHz, 16-bit mono):
//! `cargo run -p aurora-speech --example say -- out.wav "Files, button, 1 of 6"`.
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 { eprintln!("usage: say <out.wav> <text>..."); std::process::exit(2); }
    let mut pcm: Vec<i16> = Vec::new();
    for t in &args[2..] {
        pcm.extend(speech::speak(t, &speech::Voice::default()));
        pcm.extend(std::iter::repeat(0).take(speech::RATE as usize / 2));
    }
    let data = (pcm.len() * 2) as u32;
    let mut f = std::fs::File::create(&args[1]).expect("create");
    let mut h = Vec::new();
    h.extend(b"RIFF"); h.extend((36 + data).to_le_bytes()); h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes()); h.extend(1u16.to_le_bytes()); h.extend(1u16.to_le_bytes());
    h.extend(speech::RATE.to_le_bytes()); h.extend((speech::RATE * 2).to_le_bytes()); h.extend(2u16.to_le_bytes()); h.extend(16u16.to_le_bytes());
    h.extend(b"data"); h.extend(data.to_le_bytes());
    f.write_all(&h).expect("write");
    for s in pcm { f.write_all(&s.to_le_bytes()).expect("write"); }
    println!("{} ms", (data / 2) * 1000 / speech::RATE);
}
