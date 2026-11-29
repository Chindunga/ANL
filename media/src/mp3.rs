//! MPEG audio (MP3, MP2, MP1) through nanomp3, a safe pure-Rust port of
//! minimp3 (MIT OR Apache-2.0, https://github.com/robbie01/nanomp3).
use crate::{Error, Pcm, Result};

pub fn decode(b: &[u8]) -> Result<Pcm> {
    let d = nanomp3::decode_all::<i16>(b);
    let channels = match d.channels { Some(c) => c.num() as u16, None => return Err(Error::Format("no MPEG audio frames")) };
    if d.sample_rate == 0 || d.samples.is_empty() { return Err(Error::Format("no MPEG audio frames")); }
    Ok(Pcm { rate: d.sample_rate, channels, samples: d.samples })
}
