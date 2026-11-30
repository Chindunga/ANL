//! Emit Aurora's bounded MP4 AVC input as an Annex B stream for host validation.
use std::{fs::File, io::{self, Read, Write}};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: avc-feed FILE.mp4")?;
    let mut data = Vec::new();
    File::open(path)?.take((media::native::MAX_FILE + 1) as u64).read_to_end(&mut data)?;
    let feed = media::avc_feed::Feed::open(&data).map_err(|e| format!("{e:?}"))?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    for nal in feed.config().chain(feed.access_units().flatten()) {
        output.write_all(&[0, 0, 0, 1])?;
        output.write_all(nal)?;
    }
    output.flush()?;
    let (w, h) = feed.dimensions();
    eprintln!("AVC_FEED {w} {h} {}", feed.frames());
    Ok(())
}
