//! Where a file's bytes come from: memory, or a file that is brought in parts while it plays.
use crate::{Error, Result};
use alloc::vec::Vec;

pub trait Source {
    /// How long the file is, in bytes.
    fn len(&self) -> u64;
    /// Fills `buf` with what is at `at`. [`Error::Truncated`] if the file ends before that, or cannot be read there.
    fn read(&self, at: u64, buf: &mut [u8]) -> Result<()>;

    fn is_empty(&self) -> bool { self.len() == 0 }
    /// `n` bytes from `at`; the file has them, or nothing is allocated for them.
    fn bytes(&self, at: u64, n: usize) -> Result<Vec<u8>> {
        if at.checked_add(n as u64).is_none_or(|end| end > self.len()) { return Err(Error::Truncated); }
        let mut v = alloc::vec![0; n];
        self.read(at, &mut v)?;
        Ok(v)
    }
}

impl Source for &[u8] {
    fn len(&self) -> u64 { <[u8]>::len(self) as u64 }
    fn read(&self, at: u64, buf: &mut [u8]) -> Result<()> {
        let at = usize::try_from(at).map_err(|_| Error::Truncated)?;
        let end = at.checked_add(buf.len()).ok_or(Error::Truncated)?;
        buf.copy_from_slice(self.get(at..end).ok_or(Error::Truncated)?);
        Ok(())
    }
}
impl Source for Vec<u8> {
    fn len(&self) -> u64 { self.as_slice().len() as u64 }
    fn read(&self, at: u64, buf: &mut [u8]) -> Result<()> { self.as_slice().read(at, buf) }
}

/// A track that lies in the file in pieces, as if it were whole.
#[derive(Clone, Debug, Default)]
pub struct Pieces {
    /// Where a piece begins in the track, and where in the file.
    list: Vec<(u64, u64)>,
    len: u64,
}

impl Pieces {
    pub fn one(at: u64, len: u64) -> Pieces { let mut p = Pieces::default(); p.push(at, len); p }
    pub fn push(&mut self, at: u64, len: u64) {
        if len == 0 { return; }
        // Pieces that follow each other are one.
        if self.list.last().is_none_or(|&(from, file)| file + (self.len - from) != at) { self.list.push((self.len, at)); }
        self.len += len;
    }
    pub fn len(&self) -> u64 { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }
    pub fn count(&self) -> usize { self.list.len() }
    /// Fills `buf` from `at` of the track, and says how much of it: less at the track's end.
    pub fn read(&self, file: &dyn Source, at: u64, buf: &mut [u8]) -> Result<usize> {
        let n = self.len.saturating_sub(at).min(buf.len() as u64) as usize;
        let mut done = 0;
        let mut k = self.list.partition_point(|p| p.0 <= at);
        while done < n {
            let here = at + done as u64;
            let (from, begins) = self.list[k - 1];
            let end = self.list.get(k).map_or(self.len, |p| p.0);
            let part = ((end - here) as usize).min(n - done);
            file.read(begins + (here - from), &mut buf[done..done + part])?;
            done += part;
            k += 1;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_in_pieces_reads_like_a_whole_one() {
        let file: Vec<u8> = (0..=255).collect();
        let mut p = Pieces::default();
        for (at, n) in [(10, 5), (15, 5), (100, 0), (200, 56), (0, 3)] { p.push(at, n); }
        assert_eq!((p.len(), p.count()), (69, 3));
        let whole: Vec<u8> = (10..20).chain(200..=255).chain(0..3).collect();
        for at in 0..70 {
            for n in [0, 1, 7, 60, 90] {
                let mut buf = alloc::vec![9; n];
                let got = p.read(&file, at, &mut buf).unwrap();
                assert_eq!(buf[..got], whole[(at as usize).min(69)..(at as usize + n).min(69)], "{at} {n}");
            }
        }
        let mut p = Pieces::one(250, 10);
        assert_eq!(p.read(&file, 0, &mut [0; 6]), Ok(6));
        assert_eq!(p.read(&file, 0, &mut [0; 7]), Err(Error::Truncated));
        p.push(u64::MAX - 1, 1);
        assert!(p.read(&file, 10, &mut [0]).is_err());
        assert_eq!(file.bytes(250, 6).unwrap(), [250, 251, 252, 253, 254, 255]);
        assert!(file.bytes(250, 7).is_err() && file.bytes(u64::MAX, usize::MAX).is_err());
    }
}
