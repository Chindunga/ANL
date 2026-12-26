//! Where the sound for the card is in its ring: how much was written, how much the card has played, and how many more
//! pages there is room for. Only the counting, so that the host can test it (`scripts/kernel-unit-tests.sh`);
//! `usnd` has the ring itself.

const PAGE: u64 = 4096;

/// Counts in bytes that only grow until `rewind`; the ring holds `pages` pages, of which the card's sound takes all but one.
#[derive(Clone, Copy)]
pub struct Place {
    pages: u64,
    pub written: u64,
    pub played: u64,
    /// The card's position in the ring when it was read last.
    last: u32,
    pub underruns: u32,
    /// Bytes of sound to throw away after an underrun, which keeps the rest on the clock.
    pub skip: u64,
}

impl Place {
    pub const fn new(pages: usize) -> Place { Place { pages: pages as u64, written: 0, played: 0, last: 0, underruns: 0, skip: 0 } }
    pub fn rewind(&mut self) { *self = Place::new(self.pages as usize); }

    /// The card stands at `at` in the ring now. To be told at least once per half ring, so that a wrap can be told from a
    /// stale or backward reading, which there can be around a restart of the stream.
    pub fn stands(&mut self, at: u32) {
        let ring = (self.pages * PAGE) as u32;
        let d = (at + ring - self.last) % ring;
        if d >= ring / 2 { return; }
        self.last = at;
        self.played += d as u64;
        // The card read past what was written. The write position goes ahead of it, so that new sound lands there.
        if self.played > self.written {
            self.underruns += 1;
            let w = self.played.next_multiple_of(PAGE);
            self.skip += w - self.written;
            self.written = w;
        }
    }

    /// Pages written and not yet played; one that is partly played counts.
    pub fn queued(&self) -> usize { self.written.saturating_sub(self.played).div_ceil(PAGE) as usize }

    /// How many pages more can be written, `most` at most.
    ///
    /// A caller that has sound for so many pages says that number. It used to say how long the queue should be with
    /// them, counted from where the card was before; when the card had passed the end of a page since then, one page
    /// more was asked for than there was sound, and 21 ms of silence went into the middle of it (seen on 2026-12-26).
    pub fn room(&self, most: usize) -> usize { ((self.pages - 1) as usize).saturating_sub(self.queued()).min(most) }
    pub fn wrote_page(&mut self) { self.written += PAGE; }
    /// The page of the ring that is written next.
    pub fn next_page(&self) -> usize { ((self.written / PAGE) % self.pages) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_more_pages_than_there_is_sound_for() {
        // Whatever the card plays between counting and writing.
        for on in [0u32, 1, 4095, 4096, 9000] {
            let mut p = Place::new(128);
            for _ in 0..10 { p.wrote_page(); }
            p.stands(4000);
            assert_eq!(p.queued(), 10);
            p.stands(4000 + on);
            assert_eq!(p.room(3), 3, "{on} bytes on");
        }
    }

    #[test]
    fn one_page_of_the_ring_stays_free() {
        let mut p = Place::new(128);
        assert_eq!(p.room(500), 127);
        for _ in 0..127 { p.wrote_page(); }
        assert_eq!((p.room(500), p.next_page()), (0, 127));
        p.stands(4095);
        assert_eq!(p.room(500), 0, "that page is still being played");
        p.stands(4096);
        assert_eq!(p.room(500), 1);
        p.wrote_page();
        assert_eq!((p.queued(), p.next_page()), (127, 0));
    }

    #[test]
    fn the_card_goes_round_and_runs_ahead() {
        let mut p = Place::new(8);
        for _ in 0..7 { p.wrote_page(); }
        p.stands(3 * 4096);
        // A stale reading is no lap.
        p.stands(2 * 4096);
        assert_eq!(p.played, 3 * 4096);
        p.stands(6 * 4096);
        for _ in 0..5 { p.wrote_page(); }
        p.stands(100);
        assert_eq!((p.played, p.underruns), (8 * 4096 + 100, 0));
        p.stands(3 * 4096);
        p.stands(4 * 4096 + 10);
        assert_eq!((p.underruns, p.skip, p.queued()), (1, 4096, 1), "new sound goes behind the page the card is in");
        assert_eq!(p.next_page(), 5);
        p.rewind();
        assert_eq!((p.written, p.played, p.skip, p.room(9)), (0, 0, 0, 7));
    }
}
