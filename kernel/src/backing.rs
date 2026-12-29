//! Which pages of an address space come from which part of which file (no dependencies, so it is host-tested on its
//! own with `rustc --test`): private file mappings, whose pages are read when they are touched. `paging::Space` keeps
//! one `Backing` and the page tables; `F` is the file (`filemap::HeldFile`).
use alloc::vec::Vec;
extern crate alloc;

pub const PAGE: u64 = 4096;
/// Pages a touch brings at first, and at most when the program reads on.
pub const FEW: u64 = 4;
pub const MOST: u64 = 32;

/// A run of pages that come from a file.
struct Part<F> { start: u64, end: u64, file: F,
    /// Where in the file `start` is.
    off: u64,
    /// The program could never write to them: what is in memory is in the file too, and needs no place in the swap.
    clean: bool,
    /// How many pages the last touch brought and which would be next: reading on from there brings more at a time.
    ahead: u64, next: u64 }

pub struct Backing<F>(Vec<Part<F>>);

impl<F: Clone> Backing<F> {
    pub const fn new() -> Backing<F> { Backing(Vec::new()) }
    /// Makes room for one more part, so that the next `add` or `cut` needs no memory. False: there is none.
    pub fn reserve(&mut self) -> bool { self.0.try_reserve(1).is_ok() }
    /// How many pieces of files there are.
    pub fn parts(&self) -> usize { self.0.len() }
    /// `pages` pages from `start` on are the first ones of `file`.
    pub fn add(&mut self, start: u64, pages: u64, file: F, clean: bool) {
        self.0.push(Part { start, end: start + pages * PAGE, file, off: 0, clean, ahead: 0, next: 0 });
    }
    fn at(&self, va: u64) -> Option<&Part<F>> { self.0.iter().find(|b| b.start <= va && va < b.end) }
    pub fn has(&self, va: u64) -> bool { self.at(va).is_some() }
    /// The file the page at `va` comes from, and where in it.
    pub fn from(&self, va: u64) -> Option<(&F, u64)> { self.at(va).map(|b| (&b.file, b.off + (va - b.start))) }
    /// Whether the page at `va` can be read from its file again: it was never writable.
    pub fn clean_at(&self, va: u64) -> bool { self.at(va).is_some_and(|b| b.clean) }
    /// The runs that can be read from their files again.
    pub fn clean(&self) -> impl Iterator<Item = (u64, u64)> + '_ { self.0.iter().filter(|b| b.clean).map(|b| (b.start, b.end)) }
    /// The program may write in `[addr, end)` from now on. All of a part counts as written then.
    pub fn writable(&mut self, addr: u64, end: u64) { for b in &mut self.0 { if b.start < end && b.end > addr { b.clean = false; } } }
    /// The pages in `[addr, end)` go: they come from no file any more.
    pub fn cut(&mut self, addr: u64, end: u64) {
        for i in (0..self.0.len()).rev() {
            let b = &mut self.0[i];
            if b.end <= addr || b.start >= end { continue; }
            let rest = (b.end > end).then(|| Part { start: end, end: b.end, file: b.file.clone(), off: b.off + (end - b.start), clean: b.clean, ahead: 0, next: 0 });
            if b.start >= addr { self.0.swap_remove(i); } else { b.end = addr; }
            if let Some(r) = rest { self.0.push(r); }
        }
    }
    /// How many pages to read from the one at `va` on, which is not there: the file, where in it, and the count. A
    /// program that reads on from where the last read ended gets twice as many, up to `MOST`; it ends before a page
    /// that is there (`missing` false) and with `room` pages nobody asked for.
    pub fn want(&mut self, va: u64, room: u64, mut missing: impl FnMut(u64) -> bool) -> Option<(F, u64, u64)> {
        let b = self.0.iter_mut().find(|b| b.start <= va && va < b.end)?;
        b.ahead = if va == b.next { (b.ahead * 2).clamp(FEW, MOST) } else { FEW };
        let most = b.ahead.min((b.end - va) / PAGE).min(room.saturating_add(1));
        let mut pages = 1;
        while pages < most && missing(va + pages * PAGE) { pages += 1; }
        b.next = va + pages * PAGE;
        Some((b.file.clone(), b.off + (va - b.start), pages))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    const A: u64 = 0x10_0000;
    fn page(n: u64) -> u64 { A + n * PAGE }

    #[test]
    fn reading_on_brings_more_each_time() {
        let mut b = Backing::new();
        b.add(A, 100, 'f', true);
        let mut at = 0;
        let mut got = Vec::new();
        while at < 100 {
            let (f, off, n) = b.want(page(at), 1000, |_| true).unwrap();
            assert_eq!((f, off), ('f', at * PAGE));
            got.push(n);
            at += n;
        }
        assert_eq!(got, [4, 8, 16, 32, 32, 8]);
        // Somewhere else it begins with few again; a page that is there, no room and the end stop it.
        assert_eq!(b.want(page(50), 1000, |_| true).unwrap().2, 4);
        assert_eq!(b.want(page(54), 1000, |va| va != page(57)).unwrap().2, 3);
        assert_eq!(b.want(page(57), 0, |_| true).unwrap().2, 1);
        assert_eq!(b.want(page(98), 1000, |_| true).unwrap().2, 2);
        assert!(b.want(page(100), 1000, |_| true).is_none());
        assert!(b.want(A - PAGE, 1000, |_| true).is_none());
    }

    #[test]
    fn what_munmap_leaves_keeps_its_place_in_the_file_and_the_last_part_lets_go() {
        let file = Rc::new(());
        let mut b = Backing::new();
        b.add(A, 20, file.clone(), true);
        b.add(page(30), 5, file.clone(), false);
        assert!(b.reserve());
        b.cut(page(5), page(8));
        assert!(b.has(page(4)) && !b.has(page(5)) && !b.has(page(7)));
        for n in [0, 4, 8, 19] { assert_eq!(b.from(page(n)).unwrap().1, n * PAGE); }
        // A part's end, its beginning, one inside, and more than one at once.
        b.cut(page(4), page(5));
        b.cut(page(8), page(9));
        assert_eq!((b.from(page(3)).unwrap().1, b.from(page(9)).unwrap().1), (3 * PAGE, 9 * PAGE));
        assert!(!b.has(page(4)) && !b.has(page(8)));
        b.cut(page(12), page(15));
        assert_eq!(b.from(page(15)).unwrap().1, 15 * PAGE);
        assert_eq!(b.from(page(31)).unwrap().1, PAGE);
        b.cut(page(2), page(31));
        assert!(b.has(page(1)) && !b.has(page(2)) && !b.has(page(18)) && !b.has(page(30)) && b.has(page(31)));
        assert_eq!(b.from(page(31)).unwrap().1, PAGE);
        assert!(Rc::strong_count(&file) > 1);
        b.cut(A, page(100));
        assert_eq!(Rc::strong_count(&file), 1);
        assert!(!b.has(A));
    }

    /// Against a plain table of pages, with random cuts and changes of protection.
    #[test]
    fn agrees_with_a_table_of_pages() {
        let mut seed = 7u64;
        let mut r = |n: u64| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) % n };
        for _ in 0..300 {
            let mut b = Backing::new();
            let mut t: Vec<Option<(u32, u64, bool)>> = vec![None; 60];
            for (f, start, n) in [(1u32, 0u64, 25u64), (2, 27, 10), (3, 40, 20)] {
                b.add(page(start), n, f, f != 2);
                for i in 0..n { t[(start + i) as usize] = Some((f, i * PAGE, f != 2)); }
            }
            for _ in 0..6 {
                let (lo, len) = (r(60), 1 + r(12));
                let hi = (lo + len).min(60);
                if r(3) == 0 {
                    b.writable(page(lo), page(hi));
                } else {
                    b.cut(page(lo), page(hi));
                    for x in &mut t[lo as usize..hi as usize] { *x = None; }
                }
                for (n, x) in t.iter().enumerate() {
                    let va = page(n as u64);
                    assert_eq!(b.from(va).map(|(f, o)| (*f, o)), x.map(|x| (x.0, x.1)));
                    assert_eq!(b.clean_at(va), b.clean().any(|(s, e)| s <= va && va < e));
                    if x.is_none_or(|x| !x.2) { assert!(!b.clean_at(va)); }
                }
            }
        }
    }
}
