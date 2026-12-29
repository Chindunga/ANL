//! Several keyboards and several mice used as one (no dependencies, so it is host-tested on its own with `rustc --test`).
//! Each device only tells what is held on itself: what one says must not let go of what is held on another, and Shift
//! on one keyboard counts for a letter on the other.
extern crate alloc;
use alloc::vec::Vec;

/// The most devices remembered; the one heard of first makes room.
const MOST: usize = 64;

/// What is held on each device, by a number for the device. One on which nothing is held needs no place.
struct Table<T> { list: Vec<(u32, T)> }

impl<T: Copy + Default + PartialEq> Table<T> {
    /// `of` says `now`: what it said before.
    fn set(&mut self, of: u32, now: T) -> T {
        let at = self.list.iter().position(|d| d.0 == of);
        let before = at.map_or(T::default(), |i| self.list[i].1);
        match at {
            Some(i) if now == T::default() => { self.list.remove(i); }
            Some(i) => self.list[i].1 = now,
            None if now == T::default() => {}
            None => {
                if self.list.len() >= MOST { self.list.remove(0); }
                self.list.push((of, now));
            }
        }
        before
    }
    fn get(&self, of: u32) -> T { self.list.iter().find(|d| d.0 == of).map_or(T::default(), |d| d.1) }
}

/// Keyboards, by their boot protocol reports: the modifiers, an unused byte, six keys.
pub struct Boards(Table<[u8; 8]>);

/// What a report changed: keys that went down on its keyboard, and keys that no keyboard holds any more.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Change { pub down: Vec<u8>, pub up: Vec<u8> }

impl Boards {
    pub const fn new() -> Boards { Boards(Table { list: Vec::new() }) }

    pub fn report(&mut self, board: u32, r: &[u8; 8]) -> Change {
        let mut now = [r[0], 0, r[2], r[3], r[4], r[5], r[6], r[7]];
        // More keys at once than it can tell: it says 1 for each. What it told before still counts.
        if r[2..].iter().all(|&k| k == 1) { now[2..].copy_from_slice(&self.0.get(board)[2..]); }
        let before = self.0.set(board, now);
        let key = |k: &&u8| **k > 3;
        Change {
            down: now[2..].iter().filter(key).filter(|k| !before[2..].contains(k)).copied().collect(),
            up: before[2..].iter().filter(key).filter(|k| !self.0.list.iter().any(|b| b.1[2..].contains(k))).copied().collect(),
        }
    }

    /// The modifiers held on any of them.
    pub fn modifiers(&self) -> u8 { self.0.list.iter().fold(0, |m, b| m | b.1[0]) }

    /// The keyboards `these` are gone: the keys that are let go by that.
    pub fn gone(&mut self, these: impl Fn(u32) -> bool) -> Vec<u8> {
        let went: Vec<u32> = self.0.list.iter().map(|b| b.0).filter(|&b| these(b)).collect();
        went.into_iter().flat_map(|b| self.report(b, &[0; 8]).up).collect()
    }
}

/// Mice and tablets, by the buttons held.
pub struct Buttons(Table<u8>);

impl Buttons {
    pub const fn new() -> Buttons { Buttons(Table { list: Vec::new() }) }
    /// The buttons held on `mouse`: those held on any, now.
    pub fn report(&mut self, mouse: u32, held: u8) -> u8 { self.0.set(mouse, held); self.held() }
    pub fn held(&self) -> u8 { self.0.list.iter().fold(0, |h, m| h | m.1) }
    pub fn gone(&mut self, these: impl Fn(u32) -> bool) { self.0.list.retain(|m| !these(m.0)); }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn r(m: u8, keys: &[u8]) -> [u8; 8] { let mut r = [m, 0, 0, 0, 0, 0, 0, 0]; r[2..2 + keys.len()].copy_from_slice(keys); r }

    #[test]
    fn one_keyboard_does_not_let_go_of_anothers_keys() {
        let mut b = Boards::new();
        assert_eq!(b.report(1, &r(0, &[4])), Change { down: vec![4], up: vec![] });
        // The other types and lets go: the first still holds its key, which does not count as pressed again.
        assert_eq!(b.report(2, &r(0, &[5])), Change { down: vec![5], up: vec![] });
        assert_eq!(b.report(2, &r(0, &[])), Change { down: vec![], up: vec![5] });
        assert_eq!(b.report(1, &r(0, &[4, 6])), Change { down: vec![6], up: vec![] });
        // The same key on both is up when the last lets go.
        assert_eq!(b.report(2, &r(0, &[4])).down, [4]);
        assert_eq!(b.report(1, &r(0, &[])).up, [6]);
        assert_eq!(b.report(2, &r(0, &[])).up, [4]);
        assert!(b.0.list.is_empty());
    }

    #[test]
    fn modifiers_count_for_all() {
        let mut b = Boards::new();
        b.report(1, &r(0x02, &[]));
        b.report(2, &r(0, &[4]));
        assert_eq!(b.modifiers(), 0x02);
        b.report(2, &r(0x10, &[4]));
        assert_eq!(b.modifiers(), 0x12);
        b.report(1, &r(0, &[]));
        assert_eq!(b.modifiers(), 0x10);
    }

    #[test]
    fn too_many_keys_at_once_change_nothing() {
        let mut b = Boards::new();
        b.report(1, &r(0, &[4, 5, 6, 7, 8, 9]));
        assert_eq!(b.report(1, &r(0x02, &[1; 6])), Change::default());
        assert_eq!(b.modifiers(), 0x02);
        // Back to six: none of them was pressed again.
        assert_eq!(b.report(1, &r(0, &[4, 5, 6, 7, 8, 10])), Change { down: vec![10], up: vec![9] });
    }

    #[test]
    fn a_device_that_goes_lets_go() {
        let mut b = Boards::new();
        b.report(0x1_0001, &r(1, &[4, 5]));
        b.report(0x2_0001, &r(0, &[5]));
        assert_eq!(b.gone(|n| n >> 16 == 1), [4]);
        assert_eq!((b.modifiers(), b.gone(|n| n >> 16 == 1)), (0, vec![]));
        let mut m = Buttons::new();
        assert_eq!((m.report(1, 1), m.report(2, 0), m.report(2, 2), m.report(1, 0)), (1, 1, 3, 2));
        m.gone(|n| n == 2);
        assert_eq!(m.held(), 0);
    }

    #[test]
    fn many_devices_need_bounded_room() {
        let (mut b, mut m) = (Boards::new(), Buttons::new());
        for n in 0..1000 { b.report(n, &r(1, &[4])); m.report(n, 1); }
        assert_eq!((b.0.list.len(), m.0.list.len()), (MOST, MOST));
    }
}
