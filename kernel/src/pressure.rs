//! Whose memory goes first when there is too little (no dependencies, so it is host-tested on its own with
//! `rustc --test`): the programs of sessions in the background before those of the person at the screen.

/// How much more a background session's pages count when a program has to be ended.
pub const BACKGROUND_WEIGHT: u64 = 4;

/// The pages people's programs may have together on a machine with `total` pages for programs and page tables: all but
/// a quarter, and at least 256 MiB, for the system's own (the desktop, media, documents, drivers, file systems); on a
/// small machine as many as on every machine before (48 MiB).
pub fn share(total: u64) -> u64 { total.saturating_sub((total / 4).max(65_536)).max(12_288) }
/// The most one program may map: a third of what all have together, and never less than 16 MiB.
pub fn one_program(all: u64) -> u64 { (all / 3).max(4096) }
/// Pages in use from which the system looks for some to swap out without being asked: three quarters of what
/// all have together, or 64 MiB below it on a large machine.
pub fn high_water(all: u64) -> u64 { all - (all / 4).min(16_384) }

/// Sorts spaces (background session, pages, the rest) for swapping out: background sessions first, as that costs
/// them only time, then the largest.
pub fn swap_order<T>(spaces: &mut [(bool, usize, T)]) { spaces.sort_by_key(|s| core::cmp::Reverse((s.0, s.1))); }

/// What ending a program with `pages` weighs: the heaviest is ended. A small program in the background does not
/// die for a huge one at the screen.
pub fn end_weight(background: bool, pages: u64) -> u64 { if background { pages.saturating_mul(BACKGROUND_WEIGHT) } else { pages } }

/// Goes once around the addresses of `regions` (start and end, in order; `None` after the last), from `hand` to the end
/// and then from the start to `hand`. `visit` looks at one and answers where to go on, or `None` to stop at it. The
/// answer is where the next round begins: a program's pages take turns, instead of its first ones going every time.
pub fn around(hand: u64, regions: impl Fn(usize) -> Option<(u64, u64)>, mut visit: impl FnMut(u64) -> Option<u64>) -> u64 {
    for (from, to) in [(hand, u64::MAX), (0, hand)] {
        for (start, end) in (0..).map_while(&regions) {
            let mut at = start.max(from);
            while at < end.min(to) { match visit(at) { Some(next) => at = next.max(at + 1), None => return at } }
        }
    }
    hand
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_hand_goes_once_around_and_on_from_where_it_stopped() {
        let regions = [(10, 13), (13, 13), (20, 24)];
        let of = |i: usize| regions.get(i).copied();
        let go = |hand, most: usize| { let mut seen = Vec::new(); let hand = around(hand, of, |at| { if seen.len() == most { return None; } seen.push(at); Some(at + 1) }); (seen, hand) };
        assert_eq!(go(0, 4), (vec![10, 11, 12, 20], 21));
        assert_eq!(go(21, 4), (vec![21, 22, 23, 10], 11));
        // All of them once, wherever it starts, also in a gap and past the end.
        for hand in [0, 10, 11, 15, 23, 24, 99] {
            let (mut seen, at) = go(hand, 50);
            seen.sort();
            assert_eq!((seen, at), (vec![10, 11, 12, 20, 21, 22, 23], hand));
        }
        // Steps over what cannot have pages, never back, and nothing at all without regions.
        let mut seen = Vec::new();
        around(0, of, |at| { seen.push(at); Some(if at == 10 { 22 } else { 0 }) });
        assert_eq!(seen, [10, 20, 21, 22, 23]);
        assert_eq!(around(7, |_| None, |_| panic!()), 7);
    }
    #[test]
    fn a_machine_with_more_memory_has_more_for_programs() {
        let mib = |n: u64| n * 256;
        assert_eq!((share(0), share(mib(290)), share(mib(304)), share(mib(320))), (mib(48), mib(48), mib(48), mib(64)));
        assert_eq!((share(mib(776)), share(mib(1024)), share(mib(2048)), share(mib(16_384))), (mib(520), mib(768), mib(1536), mib(12_288)));
        assert_eq!((one_program(mib(48)), one_program(mib(20)), one_program(mib(768))), (mib(16), mib(16), mib(256)));
        assert_eq!((high_water(mib(48)), high_water(mib(256)), high_water(mib(1024))), (mib(36), mib(192), mib(960)));
    }
    #[test]
    fn background_sessions_are_swapped_out_first() {
        let mut v = [(false, 900, 'a'), (true, 10, 'b'), (false, 50, 'c'), (true, 40, 'd')];
        swap_order(&mut v);
        assert_eq!(v.map(|x| x.2), ['d', 'b', 'a', 'c']);
    }
    #[test]
    fn a_background_program_is_ended_before_one_up_to_four_times_its_size() {
        assert!(end_weight(true, 300) > end_weight(false, 1100));
        assert!(end_weight(true, 300) < end_weight(false, 1300));
        assert_eq!(end_weight(true, u64::MAX), u64::MAX);
    }
}
