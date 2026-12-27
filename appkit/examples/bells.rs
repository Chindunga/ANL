//! Writes what `appkit::sound::bells` makes of the notes (`<ms>:<Hz>` each) as raw 16-bit stereo: a test looks for it in what the
//! emulated sound card played.
use std::io::Write;
fn main() {
    let notes: Vec<_> = std::env::args().skip(1).filter_map(|a| {
        let (at, hz) = a.split_once(':')?;
        Some(appkit::sound::Note { at_ms: at.parse().ok()?, hz: hz.parse().ok()? })
    }).collect();
    let raw: Vec<u8> = appkit::sound::bells(&notes).iter().flat_map(|v| v.to_le_bytes()).collect();
    std::io::stdout().write_all(&raw).unwrap();
}
