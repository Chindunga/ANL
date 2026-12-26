//! Read-only AVC bitstream feed shared by bring-up tools and future device clients.
//! Preserves container access-unit boundaries and decode order without decoding pixels.
use crate::{mp4, native, Error, Result};
use alloc::vec::Vec;
use core::ops::Range;
use rust_h264::nal::NalUnitType;

pub struct Feed<'a> {
    src: &'a [u8],
    config: Vec<Vec<u8>>,
    /// Bytes of the length before each NAL unit, and where each access unit is.
    width: usize,
    units: Vec<Range<usize>>,
    dimensions: (u32, u32),
}

impl<'a> Feed<'a> {
    /// Narrow first milestone: progressive 8-bit 4:2:0, fixed SPS/PPS,
    /// starts at an IDR, and one primary picture per MP4 sample.
    pub fn open(src: &'a [u8]) -> Result<Self> {
        if src.len() > native::MAX_FILE { return Err(Error::Format("AVC input exceeds 24 MiB")); }
        let mut track = mp4::avc_feed(&src)?;
        let units: Vec<Range<usize>> = (0..track.samples.count()).filter_map(|i| track.samples.get(i)).map(|(at, len)| at as usize..at as usize + len as usize).collect();
        // Lengths first: the iterators below only end at one that is wrong.
        for u in &units { let mut at = 0; while mp4::next_nal(&src[u.clone()], &mut at, track.width)?.is_some() {} }
        let (mut sps, mut pps, mut dimensions) = (None, None, (0, 0));
        for raw in &track.config {
            let n = native::avc_nal(raw)?;
            match n.nal_unit_type {
                NalUnitType::Sps if sps.is_none() => {
                    dimensions = native::avc_dimensions_8bit(&n)?;
                    sps = Some(raw);
                }
                NalUnitType::Pps if pps.is_none() => pps = Some(raw),
                _ => return Err(Error::Format("expected one AVC SPS and one PPS")),
            }
        }
        let (Some(sps), Some(pps)) = (sps, pps) else { return Err(Error::Format("missing AVC SPS or PPS")); };
        let (sps, pps) = (sps.clone(), pps.clone());
        let feed = Self { src, config: track.config, width: track.width, units, dimensions };
        for (idx, nals) in feed.access_units().enumerate() { check_unit(nals, &sps, &pps, idx == 0)?; }
        Ok(feed)
    }

    pub fn dimensions(&self) -> (u32, u32) { self.dimensions }
    pub fn frames(&self) -> usize { self.units.len() }
    pub fn config(&self) -> impl Iterator<Item = &[u8]> + '_ { self.config.iter().map(Vec::as_slice) }

    pub fn access_units(&self) -> impl Iterator<Item = impl Iterator<Item = &'a [u8]> + '_> + '_ {
        let (src, width) = (self.src, self.width);
        self.units.iter().map(move |r| {
            let (b, mut at) = (&src[r.clone()], 0);
            core::iter::from_fn(move || mp4::next_nal(b, &mut at, width).ok().flatten().map(|n| &b[n]))
        })
    }
}

// Structural checks only; the reference decoder validates the full AVC syntax.
fn check_unit<'a>(nals: impl Iterator<Item = &'a [u8]>, sps: &[u8], pps: &[u8], first: bool) -> Result<()> {
    let mut picture = None;
    for nal in nals {
        let header = *nal.first().ok_or(Error::Format("empty AVC NAL"))?;
        if header & 0x80 != 0 { return Err(Error::Format("invalid AVC NAL header")); }
        let kind = header & 31;
        match kind {
            1 | 5 => {
                let prefix = *nal.get(1).ok_or(Error::Format("empty AVC slice"))?;
                let primary = prefix & 0x80 != 0; // Exp-Golomb first_mb_in_slice == 0.
                match picture {
                    None if primary && (!first || kind == 5) => picture = Some(kind),
                    Some(k) if !primary && kind == k => {}
                    _ => return Err(Error::Format("expected one AVC picture per sample and a leading IDR")),
                }
            }
            7 if nal == sps => {}
            8 if nal == pps => {}
            6 | 9..=12 => {}
            _ => return Err(Error::Format("AVC NAL or parameter-set change outside bring-up profile")),
        }
    }
    picture.ok_or(Error::Format("AVC sample contains no picture")).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(nals: &[&[u8]], first: bool) -> Result<()> {
        check_unit(nals.iter().copied(), &[0x67, 1], &[0x68, 2], first)
    }

    #[test]
    fn access_unit_starts_with_picture_and_sequence_with_idr() {
        assert!(unit(&[&[0x67, 1], &[0x68, 2], &[0x65, 0x80], &[0x65, 0x40]], true).is_ok());
        assert!(unit(&[&[0x41, 0x80]], false).is_ok());
        assert!(unit(&[&[0x41, 0x80]], true).is_err());
        assert!(unit(&[&[0x65, 0x40], &[0x65, 0x80]], true).is_err());
        assert!(unit(&[&[0x68, 2]], true).is_err());
    }

    #[test]
    fn access_unit_rejects_mixed_or_multiple_pictures_and_parameter_set_changes() {
        assert!(unit(&[&[0x65, 0x80], &[0x41, 0x40]], true).is_err());
        assert!(unit(&[&[0x65, 0x80], &[0x65, 0x80]], true).is_err());
        assert!(unit(&[&[0x65, 0x80], &[0x68, 3]], true).is_err());
        assert!(unit(&[&[0xe5, 0x80]], true).is_err());
        assert!(unit(&[&[0x65]], true).is_err());
        assert!(Feed::open(&[]).is_err());
    }
}
