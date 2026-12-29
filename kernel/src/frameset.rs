//! Which program owns which page frame, noted in a table beside the frames themselves (no dependencies, so it is
//! host-tested on its own with `rustc --test`). Every frame of the pool has a note of twelve bytes: the set it is in and
//! its neighbours there. So a frame is put into a set, found in it and taken out of it at the same cost however many
//! there are, and a set needs no memory of its own. (Each program had a list of its frames before, searched from the
//! start for every page swapped out, copied or protected, and with room set aside in the kernel's heap for all it mapped.)
//!
//! Frames are named by their number (address / 4096); 0 is no frame. The notes are atomics so that they can be shared,
//! not to make one set safe for two processors: whoever changes a set holds the lock that guards it, and the notes of
//! a frame that is in no set belong to whoever owns the frame.
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// What is noted of one frame: the set it is in (0: none), and the frames before and after it there. All zero at first.
#[repr(C)]
pub struct Note { set: AtomicU32, before: AtomicU32, after: AtomicU32 }

/// Where the notes are kept. `None` for a frame that has none (it is not one of the pool).
pub trait Notes { fn of(&self, frame: u32) -> Option<&Note>; }

/// The next set's number. 0 is none; after four thousand million sets it starts again.
static NEXT: AtomicU32 = AtomicU32::new(1);

/// A set of frames. It must be emptied before it is dropped: it does not own the frames, its user does.
pub struct Set { id: u32, first: u32, len: usize }

impl Set {
    pub fn new() -> Set {
        let mut id = NEXT.fetch_add(1, Relaxed);
        while id == 0 { id = NEXT.fetch_add(1, Relaxed); }
        Set { id, first: 0, len: 0 }
    }
    pub fn len(&self) -> usize { self.len }
    pub fn has(&self, notes: &impl Notes, frame: u32) -> bool { frame != 0 && notes.of(frame).is_some_and(|n| n.set.load(Relaxed) == self.id) }
    /// Puts a frame in. False, and nothing changed, if it has no note or is in a set already.
    #[must_use]
    pub fn put(&mut self, notes: &impl Notes, frame: u32) -> bool {
        let Some(n) = notes.of(frame).filter(|n| frame != 0 && n.set.load(Relaxed) == 0) else { return false };
        n.set.store(self.id, Relaxed);
        n.before.store(0, Relaxed);
        n.after.store(self.first, Relaxed);
        if let Some(f) = notes.of(self.first) { f.before.store(frame, Relaxed); }
        self.first = frame;
        self.len += 1;
        true
    }
    /// Takes a frame out. False if it is not in this set.
    #[must_use]
    pub fn take(&mut self, notes: &impl Notes, frame: u32) -> bool {
        let Some(n) = notes.of(frame).filter(|n| frame != 0 && n.set.load(Relaxed) == self.id) else { return false };
        let (before, after) = (n.before.load(Relaxed), n.after.load(Relaxed));
        n.set.store(0, Relaxed);
        if before == 0 { self.first = after; } else if let Some(b) = notes.of(before) { b.after.store(after, Relaxed); }
        if after != 0 { if let Some(a) = notes.of(after) { a.before.store(before, Relaxed); } }
        self.len -= 1;
        true
    }
    /// Takes out any one.
    pub fn pop(&mut self, notes: &impl Notes) -> Option<u32> {
        let f = self.first;
        self.take(notes, f).then_some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Notes for the frames 100 to 199.
    struct Table(Vec<Note>);
    impl Table { fn new() -> Table { Table((0..100).map(|_| Note { set: AtomicU32::new(0), before: AtomicU32::new(0), after: AtomicU32::new(0) }).collect()) } }
    impl Notes for Table { fn of(&self, f: u32) -> Option<&Note> { self.0.get(f.checked_sub(100)? as usize) } }

    fn drained(set: &mut Set, t: &Table) -> Vec<u32> { let mut v: Vec<u32> = std::iter::from_fn(|| set.pop(t)).collect(); v.sort(); v }

    #[test]
    fn a_frame_is_in_one_set_at_most() {
        let (t, mut a, mut b) = (Table::new(), Set::new(), Set::new());
        assert!(a.put(&t, 100) && a.put(&t, 150) && b.put(&t, 199));
        assert!(!a.put(&t, 100) && !b.put(&t, 100), "it is in one");
        assert!(!a.put(&t, 0) && !a.put(&t, 99) && !a.put(&t, 200), "no such frames");
        assert!(a.has(&t, 100) && !b.has(&t, 100) && !a.has(&t, 199) && !a.has(&t, 101) && !a.has(&t, 0) && !a.has(&t, 7));
        assert!(!b.take(&t, 100) && !a.take(&t, 101) && !a.take(&t, 0));
        assert!(a.take(&t, 100) && !a.take(&t, 100) && !a.has(&t, 100));
        assert!(b.put(&t, 100), "free for another set now");
        assert_eq!((a.len(), b.len()), (1, 2));
        assert_eq!((drained(&mut a, &t), drained(&mut b, &t)), (vec![150], vec![100, 199]));
        assert_eq!((a.len(), a.pop(&t)), (0, None));
    }

    #[test]
    fn sets_hold_what_was_put_in_in_whatever_order_it_goes() {
        let t = Table::new();
        let mut sets = [(Set::new(), BTreeSet::new()), (Set::new(), BTreeSet::new()), (Set::new(), BTreeSet::new())];
        let mut x = 12345u32;
        for _ in 0..200_000 {
            x ^= x << 13; x ^= x >> 17; x ^= x << 5;
            let (which, f) = ((x >> 8) as usize % 3, 100 + (x >> 16) % 100);
            let elsewhere = sets.iter().any(|s| s.1.contains(&f));
            let (set, want) = &mut sets[which];
            if x & 1 == 0 { assert_eq!(set.put(&t, f), !elsewhere); if !elsewhere { want.insert(f); } } else { assert_eq!(set.take(&t, f), want.remove(&f)); }
            assert_eq!((set.len(), set.has(&t, f)), (want.len(), want.contains(&f)));
        }
        for (mut set, want) in sets { assert_eq!(drained(&mut set, &t), want.into_iter().collect::<Vec<_>>()); }
    }
}
