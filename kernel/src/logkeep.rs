//! What the kernel log keeps when it is full (no dependencies, so it is host-tested on its own with `rustc --test`).

#[cfg(not(test))]
use alloc::vec::Vec;

/// Lines from the start of the log that are never dropped: they tell how the machine started, which is what a
/// report made days later is asked for.
pub const KEEP: usize = 512;

/// Makes room in `lines` once they reach `max`: a quarter goes, the oldest after the first [`KEEP`]. Returns how
/// many went.
pub fn trim<T>(lines: &mut Vec<T>, max: usize) -> usize {
    if lines.len() < max { return 0; }
    let from = KEEP.min(lines.len());
    let to = (from + max / 4).min(lines.len());
    lines.drain(from..to);
    to - from
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_start_and_the_newest_lines_stay() {
        let (mut v, mut dropped) = (Vec::new(), 0);
        for i in 0..10_000 { dropped += trim(&mut v, 2048); v.push(i); assert!(v.len() <= 2048); }
        assert_eq!(v[..KEEP], (0..KEEP).collect::<Vec<_>>());
        assert_eq!(v[KEEP], KEEP + dropped);
        assert_eq!(v.last(), Some(&9_999));
        assert_eq!(v.len() + dropped, 10_000);
    }
}
