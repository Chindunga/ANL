//! The sound of a film: AAC packets as an MP4 file gives them to the decoder, with the configurations the player
//! accepts (low complexity, one or two channels, 44.1 or 48 kHz). The first byte picks the configuration, and whether
//! packets come as they are or as silence with the rest of the input as the bandwidth extension behind it, which
//! needs no Huffman-coded sound to be found first. Each packet has its length before it (two bytes).
#![no_main]
use aurora_aac::{config, decode::Decoder};
use libfuzzer_sys::fuzz_target;

/// Bits, the highest first.
struct Bits { b: Vec<u8>, n: usize }
impl Bits {
    fn put(&mut self, v: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.n % 8 == 0 { self.b.push(0); }
            *self.b.last_mut().unwrap() |= ((v >> i & 1) as u8) << (7 - self.n % 8);
            self.n += 1;
        }
    }
}

/// A silent channel (or two), then a fill element of `ext`.
fn silent(stereo: bool, ext: &[u8]) -> Vec<u8> {
    let mut w = Bits { b: Vec::new(), n: 0 };
    let channel = |w: &mut Bits| {
        w.put(100, 8); // the overall gain
        w.put(0, 11); // one long window with nothing in it
        w.put(0, 3); // no pulses, no noise shaping, no gain control
    };
    w.put(stereo as u32, 3);
    w.put(0, 4);
    if stereo { w.put(0, 1); channel(&mut w); }
    channel(&mut w);
    let ext = &ext[..ext.len().min(269)];
    w.put(6, 3);
    if ext.len() < 15 { w.put(ext.len() as u32, 4); } else { w.put(15, 4); w.put(ext.len() as u32 - 14, 8); }
    for &b in ext { w.put(b as u32, 8); }
    w.put(7, 3);
    w.b
}

fuzz_target!(|data: &[u8]| {
    let Some((&how, mut d)) = data.split_first() else { return };
    let (stereo, rate, short) = (how & 1 != 0, 3 + (how >> 1 & 1) as u16, (how >> 2 & 1) as u16);
    let asc = 2u16 << 11 | rate << 7 | (1 + stereo as u16) << 3 | short << 2;
    let c = config::parse(&asc.to_be_bytes()).expect("a configuration the player accepts");
    assert!(c.object_type == 2 && !c.sbr && !c.ps && matches!(c.channel_config, 1 | 2) && matches!(c.sample_rate, 44_100 | 48_000));
    let Ok(mut dec) = Decoder::with_stream_config(c) else { return };
    for _ in 0..32 {
        let Some((n, rest)) = d.split_first_chunk::<2>() else { break };
        let n = (u16::from_le_bytes(*n) as usize % 8193).min(rest.len());
        let (packet, rest) = rest.split_at(n);
        d = rest;
        let made;
        let packet = if how & 8 != 0 { made = silent(stereo, packet); &made } else { packet };
        // (The player stops at the first bad packet; a decoder that goes on must stay whole all the same.)
        if let Ok(pcm) = dec.decode(packet, None) { assert_eq!(pcm.samples.len(), pcm.frames() * pcm.channels as usize); }
    }
});
