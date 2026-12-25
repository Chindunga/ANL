//! Whose memory goes first when there is too little (no dependencies, so it is host-tested on its own with
//! `rustc --test`): the programs of sessions in the background before those of the person at the screen.

/// How much more a background session's pages count when a program has to be ended.
pub const BACKGROUND_WEIGHT: u64 = 4;

/// Sorts spaces (background session, pages, the rest) for swapping out: background sessions first, as that costs
/// them only time, then the largest.
pub fn swap_order<T>(spaces: &mut [(bool, usize, T)]) { spaces.sort_by_key(|s| core::cmp::Reverse((s.0, s.1))); }

/// What ending a program with `pages` weighs: the heaviest is ended. A small program in the background does not
/// die for a huge one at the screen.
pub fn end_weight(background: bool, pages: u64) -> u64 { if background { pages.saturating_mul(BACKGROUND_WEIGHT) } else { pages } }

#[cfg(test)]
mod tests {
    use super::*;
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
