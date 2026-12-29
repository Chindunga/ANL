//! The words of a stream of calls, and of what comes back.
use alloc::vec::Vec;

/// A stream being written. Once something did not fit, it stays unusable: half a call is never sent.
pub struct Stream { bytes: Vec<u8>, most: usize, over: bool }
/// The stream would be longer than it may be, or there is no memory for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

impl Stream {
    pub const fn new(most: usize) -> Self { Self { bytes: Vec::new(), most, over: false } }
    /// Bytes that come in whole words: what is missing of the last one is zeros.
    pub fn raw(&mut self, b: &[u8]) {
        let whole = b.len().next_multiple_of(4);
        if self.over || self.most - self.bytes.len() < whole || self.bytes.try_reserve(whole).is_err() { self.over = true; return; }
        self.bytes.extend_from_slice(b);
        self.bytes.resize(self.bytes.len() + whole - b.len(), 0);
    }
    pub fn u32(&mut self, v: u32) { self.raw(&v.to_le_bytes()) }
    pub fn i32(&mut self, v: i32) { self.raw(&v.to_le_bytes()) }
    pub fn u64(&mut self, v: u64) { self.raw(&v.to_le_bytes()) }
    pub fn f32(&mut self, v: f32) { self.u32(v.to_bits()) }
    /// A pointer to something that follows.
    pub fn some(&mut self) { self.u64(1) }
    pub fn none(&mut self) { self.u64(0) }
    /// So many things follow.
    pub fn count(&mut self, n: usize) { self.u64(n as u64) }
    /// A list that is counted twice: as the member before the pointer, and by the pointer.
    pub fn list<T>(&mut self, all: &[T], mut each: impl FnMut(&mut Self, &T)) { self.u32(all.len() as u32); self.array(all, &mut each) }
    /// A list whose length is said elsewhere, or once for several.
    pub fn array<T>(&mut self, all: &[T], mut each: impl FnMut(&mut Self, &T)) { self.count(all.len()); for x in all { each(self, x) } }
    /// Text, with the zero at its end.
    pub fn text(&mut self, t: &str) {
        self.count(t.len() + 1);
        let whole = (t.len() + 1).next_multiple_of(4);
        self.raw(&t.as_bytes()[..t.len() & !3]);
        let mut last = [0; 4];
        last[..t.len() & 3].copy_from_slice(&t.as_bytes()[t.len() & !3..]);
        self.raw(&last);
        debug_assert_eq!(whole, (t.len() & !3) + 4);
    }
    /// The head of a structure with nothing chained to it.
    pub fn plain(&mut self, kind: i32) { self.i32(kind); self.none() }

    pub fn is_empty(&self) -> bool { self.bytes.is_empty() }
    pub fn len(&self) -> usize { self.bytes.len() }
    pub fn clear(&mut self) { self.bytes.clear(); self.over = false; }
    pub fn done(&self) -> Result<&[u8], TooLong> { if self.over { Err(TooLong) } else { Ok(&self.bytes) } }
}

/// What came back is not an answer to what was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Garbled;

/// Reads what came back. It was written by another machine: every step may fail, and nothing is taken on trust.
#[derive(Clone, Copy)]
pub struct Reply<'a>(&'a [u8]);
impl<'a> Reply<'a> {
    pub const fn new(b: &'a [u8]) -> Self { Self(b) }
    pub fn raw(&mut self, n: usize) -> Result<&'a [u8], Garbled> {
        let whole = n.checked_next_multiple_of(4).ok_or(Garbled)?;
        if self.0.len() < whole { return Err(Garbled); }
        let (a, b) = self.0.split_at(whole);
        self.0 = b;
        Ok(&a[..n])
    }
    fn word<const N: usize>(&mut self) -> Result<[u8; N], Garbled> { self.raw(N)?.try_into().map_err(|_| Garbled) }
    pub fn u32(&mut self) -> Result<u32, Garbled> { self.word().map(u32::from_le_bytes) }
    pub fn i32(&mut self) -> Result<i32, Garbled> { self.word().map(i32::from_le_bytes) }
    pub fn u64(&mut self) -> Result<u64, Garbled> { self.word().map(u64::from_le_bytes) }
    pub fn skip(&mut self, words: usize) -> Result<(), Garbled> { self.raw(words.checked_mul(4).ok_or(Garbled)?).map(|_| ()) }
    /// Just so many things must follow.
    pub fn exactly(&mut self, n: usize) -> Result<(), Garbled> { if self.u64()? == n as u64 { Ok(()) } else { Err(Garbled) } }
    pub fn some(&mut self) -> Result<(), Garbled> { self.exactly(1) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_of_it_is_whole_words() {
        let mut s = Stream::new(1 << 10);
        s.raw(&[1, 2, 3, 4, 5]);
        assert_eq!(s.done().unwrap(), [1, 2, 3, 4, 5, 0, 0, 0]);
        for (t, words) in [("", 1), ("abc", 1), ("abcd", 2), ("abcde", 2)] {
            s.clear();
            s.text(t);
            let mut r = Reply::new(s.done().unwrap());
            r.exactly(t.len() + 1).unwrap();
            let b = r.raw(t.len() + 1).unwrap();
            assert_eq!((&b[..t.len()], b[t.len()]), (t.as_bytes(), 0));
            assert_eq!((s.len(), r.u32()), (8 + 4 * words, Err(Garbled)));
        }
    }
    #[test]
    fn what_does_not_fit_is_not_sent() {
        let mut s = Stream::new(12);
        s.u64(1);
        assert_eq!(s.done().unwrap().len(), 8);
        s.u64(2);
        s.u32(3);
        assert_eq!(s.done(), Err(TooLong));
        s.clear();
        s.u32(3);
        assert_eq!(s.done().unwrap(), [3, 0, 0, 0]);
    }
    #[test]
    fn a_short_answer_is_no_answer() {
        assert_eq!(Reply::new(&[1, 0, 0]).u32(), Err(Garbled));
        assert_eq!(Reply::new(&[0; 12]).raw(usize::MAX), Err(Garbled));
        assert_eq!(Reply::new(&[0; 12]).skip(usize::MAX), Err(Garbled));
        assert_eq!(Reply::new(&[2, 0, 0, 0, 0, 0, 0, 0]).some(), Err(Garbled));
    }
}
