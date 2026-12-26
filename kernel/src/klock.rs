//! The kernel's spin lock. In production builds this is `spin::Mutex` itself. Test builds (`test-serial`) wrap
//! it with a count of the locks each CPU holds, so a rule that depends on holding none can be checked as it
//! runs: the kernel task must hold no spin lock when it lends CPU 0 to programs (`proc::doze`, `proc::lend`;
//! see docs/KERNEL-INVARIANTS.md §1). A program given CPU 0 may spin on such a lock, and the kernel task could
//! not run to release it.
//!
//! The same builds check the lock order against the scheduler lock: a lock made with `Mutex::new` is a leaf, and
//! taking SCHED (made with `sched`) while a leaf is held is counted and logged with its place. The few locks that
//! come before SCHED are made with `outer`.
//!
//! And they remember every pair of locks of which the second was waited for while the first was held. Two processors
//! that take two locks in opposite orders stop for good, but only if they do it at the same moment. Here it is enough that both
//! orders were taken at any time (also round three locks or more), so a test finds it without that moment.
#[cfg(not(feature = "test-serial"))]
pub use spin::Mutex;

#[cfg(feature = "test-serial")]
pub use tracked::Mutex;

/// A lock that comes before SCHED: used by the kernel task alone, never under SCHED.
pub const fn outer<T>(v: T) -> Mutex<T> {
    #[cfg(not(feature = "test-serial"))]
    { Mutex::new(v) }
    #[cfg(feature = "test-serial")]
    { Mutex::with(v, tracked::Order::Outer) }
}
/// The scheduler lock.
pub const fn sched<T>(v: T) -> Mutex<T> {
    #[cfg(not(feature = "test-serial"))]
    { Mutex::new(v) }
    #[cfg(feature = "test-serial")]
    { Mutex::with(v, tracked::Order::Sched) }
}

#[cfg(feature = "test-serial")]
mod tracked {
    use crate::arch::gdt::MAXCPU;
    use core::ops::{Deref, DerefMut};
    use core::panic::Location;
    use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

    static HELD: [AtomicU32; MAXCPU] = [const { AtomicU32::new(0) }; MAXCPU];
    /// Of those, the leaf locks.
    static LEAVES: [AtomicU32; MAXCPU] = [const { AtomicU32::new(0) }; MAXCPU];

    /// A lock's place in the order: SCHED may be taken under an `Outer` lock, never under a `Leaf`.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Order { Leaf, Outer, Sched }

    pub struct Mutex<T: ?Sized> { order: Order, lock: spin::Mutex<T> }
    /// Remembers the CPU that took the lock, in case the holder is moved before it lets go.
    pub struct Guard<'a, T: ?Sized + 'a> { inner: spin::MutexGuard<'a, T>, cpu: usize, leaf: bool, before: usize, slot: usize }

    impl<T> Mutex<T> {
        pub const fn new(v: T) -> Self { Self::with(v, Order::Leaf) }
        pub const fn with(v: T, order: Order) -> Self { Mutex { order, lock: spin::Mutex::new(v) } }
    }
    impl<T: ?Sized> Mutex<T> {
        #[inline]
        #[track_caller]
        pub fn lock(&self) -> Guard<'_, T> {
            if self.order == Order::Sched { check_leaves(core::panic::Location::caller()); }
            check_order(self.id(), core::panic::Location::caller());
            let inner = self.lock.lock();
            self.guard(inner, core::panic::Location::caller())
        }
        #[inline]
        #[track_caller]
        pub fn try_lock(&self) -> Option<Guard<'_, T>> {
            let inner = self.lock.try_lock()?;
            Some(self.guard(inner, core::panic::Location::caller()))
        }
        #[inline]
        fn guard<'a>(&self, inner: spin::MutexGuard<'a, T>, at: &'static core::panic::Location<'static>) -> Guard<'a, T> {
            let cpu = crate::smp::cpu().min(MAXCPU - 1);
            let leaf = self.order == Order::Leaf;
            HELD[cpu].fetch_add(1, Relaxed);
            let mut before = 0;
            if leaf { LEAVES[cpu].fetch_add(1, Relaxed); before = LAST[cpu].swap(at as *const _ as usize, Relaxed); }
            // A handler that interrupts between the two steps lets go of what it took before it returns.
            let slot = NOW[cpu].iter().position(|s| s.0.load(Relaxed) == 0).unwrap_or(DEEP);
            if let Some(s) = NOW[cpu].get(slot) { s.1.store(at as *const _ as usize, Relaxed); s.0.store(self.id(), Relaxed); }
            Guard { inner, cpu, leaf, before, slot }
        }
        /// Its address in the kernel image, where all of them are (the lower half tells them apart).
        fn id(&self) -> u32 { &self.lock as *const _ as *const u8 as usize as u32 }
    }

    /// Locks a CPU holds at once, at most, that are kept track of.
    const DEEP: usize = 12;
    /// What each CPU holds now: which lock (0: none), and where it took it.
    static NOW: [[(AtomicU32, AtomicUsize); DEEP]; MAXCPU] = [const { [const { (AtomicU32::new(0), AtomicUsize::new(0)) }; DEEP] }; MAXCPU];
    /// A pair of locks: the first held (upper half) while the second was waited for, and where each was taken.
    struct Pair { locks: AtomicU64, held: AtomicUsize, taken: AtomicUsize }
    const PAIRS: usize = 512;
    static ORDER: [Pair; PAIRS] = [const { Pair { locks: AtomicU64::new(0), held: AtomicUsize::new(0), taken: AtomicUsize::new(0) } }; PAIRS];

    /// Before `lock` is waited for at `at`: each lock this CPU holds comes before it. Said once for each pair.
    #[inline]
    fn check_order(lock: u32, at: &'static Location<'static>) {
        let cpu = crate::smp::cpu().min(MAXCPU - 1);
        if HELD[cpu].load(Relaxed) == 0 { return; }
        for (held, place) in &NOW[cpu] {
            let first = held.load(Relaxed);
            if first != 0 { pair(first, lock, place.load(Relaxed), at); }
        }
    }
    fn pair(first: u32, second: u32, held: usize, at: &'static Location<'static>) {
        let key = (first as u64) << 32 | second as u64;
        let start = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 55) as usize;
        for i in 0..PAIRS {
            let p = &ORDER[(start + i) % PAIRS];
            match p.locks.compare_exchange(0, key, Relaxed, Relaxed) {
                Err(k) if k == key => return,
                Err(_) => continue,
                Ok(_) => {}
            }
            p.held.store(held, Relaxed);
            p.taken.store(at as *const _ as usize, Relaxed);
            // Known from now on, so of two processors that add the two halves of a circle at once, one finds the other's.
            if first == second {
                crate::serial::write_line(&alloc::format!("lockcheck: circle: the lock taken at {} is waited for again at {}", place(held), at));
            } else if let Some(back) = way_back(second, first) {
                crate::serial::write_line(&alloc::format!("lockcheck: circle: the lock taken at {} is held while another is waited for at {}, and the other way round: {} held, {} waited for",
                    place(held), at, place(back.held.load(Relaxed)), place(back.taken.load(Relaxed))));
            }
            return;
        }
        crate::serial::write_line("lockcheck: more pairs of locks than there is room for (klock.rs, PAIRS)");
    }
    fn place(p: usize) -> &'static Location<'static> {
        static NONE: &Location<'static> = Location::caller();
        // SAFETY: only 0 or a `&'static Location` is ever stored (`guard`, `pair`).
        unsafe { (p as *const Location<'static>).as_ref() }.unwrap_or(NONE)
    }
    /// The last pair on a way from lock `from` to lock `to`, each waited for while the one before it was held.
    fn way_back(from: u32, to: u32) -> Option<&'static Pair> {
        let mut seen = [0u64; PAIRS / 64];
        let mut at = from;
        let (mut todo, mut n) = ([0u32; 64], 0);
        loop {
            for (i, p) in ORDER.iter().enumerate() {
                let k = p.locks.load(Relaxed);
                if (k >> 32) as u32 != at || k == 0 || seen[i / 64] >> (i % 64) & 1 != 0 { continue; }
                if k as u32 == to { return Some(p); }
                seen[i / 64] |= 1 << (i % 64);
                if n < todo.len() { todo[n] = k as u32; n += 1; }
            }
            if n == 0 { return None; }
            n -= 1;
            at = todo[n];
        }
    }
    /// Where each CPU took the innermost leaf lock it holds (a `&'static Location`), to name the holder in a report.
    static LAST: [core::sync::atomic::AtomicUsize; MAXCPU] = [const { core::sync::atomic::AtomicUsize::new(0) }; MAXCPU];
    /// Pairs already logged (mixed locations).
    static SEEN: [core::sync::atomic::AtomicUsize; 32] = [const { core::sync::atomic::AtomicUsize::new(0) }; 32];
    /// Waiting for SCHED while this CPU holds a leaf lock breaks the order. Each pair of places is logged once.
    fn check_leaves(at: &'static core::panic::Location<'static>) {
        let c = crate::smp::cpu().min(MAXCPU - 1);
        if LEAVES[c].load(Relaxed) == 0 { return; }
        super::SCHED_UNDER_LEAF.fetch_add(1, Relaxed);
        let last = LAST[c].load(Relaxed);
        let key = (at as *const _ as usize).rotate_left(20) ^ last;
        for s in SEEN.iter() {
            match s.compare_exchange(0, key, Relaxed, Relaxed) {
                Err(k) if k == key => return,
                Err(_) => continue,
                Ok(_) => {}
            }
            // SAFETY: LAST holds only 0 or a `&'static Location` stored by `guard`.
            let held = unsafe { (last as *const core::panic::Location<'static>).as_ref() };
            let (file, line) = held.map_or(("?", 0), |l| (l.file(), l.line()));
            crate::serial::write_line(&alloc::format!("lockcheck: SCHED taken at {}:{} under the leaf lock taken at {}:{}", at.file(), at.line(), file, line));
            return;
        }
    }
    impl<T: ?Sized> Drop for Guard<'_, T> {
        fn drop(&mut self) {
            if let Some(s) = NOW[self.cpu].get(self.slot) { s.0.store(0, Relaxed); }
            HELD[self.cpu].fetch_sub(1, Relaxed);
            if self.leaf { LEAVES[self.cpu].fetch_sub(1, Relaxed); LAST[self.cpu].store(self.before, Relaxed); }
        }
    }
    impl<T: ?Sized> Deref for Guard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T { &self.inner }
    }
    impl<T: ?Sized> DerefMut for Guard<'_, T> {
        fn deref_mut(&mut self) -> &mut T { &mut self.inner }
    }
    impl<T: ?Sized + core::fmt::Display> core::fmt::Display for Guard<'_, T> {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { (**self).fmt(f) }
    }
    impl<T: ?Sized + core::fmt::Debug> core::fmt::Debug for Guard<'_, T> {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { (**self).fmt(f) }
    }
    /// Spin locks held on this CPU right now.
    pub fn held_here() -> u32 { HELD[crate::smp::cpu().min(MAXCPU - 1)].load(Relaxed) }
}

/// Spin locks held on this CPU (test builds; None otherwise).
pub fn held_here() -> Option<u32> {
    #[cfg(feature = "test-serial")]
    { Some(tracked::held_here()) }
    #[cfg(not(feature = "test-serial"))]
    { None }
}

/// Times CPU 0 was about to be lent while a spin lock was held (test builds; always 0 otherwise).
pub static LEND_WITH_LOCK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Times SCHED was waited for while a leaf lock was held on the same CPU (test builds; always 0 otherwise).
pub static SCHED_UNDER_LEAF: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Checks the lending rule; `site` names the caller for the one-time log line.
#[inline]
pub fn check_none_held(site: &str) {
    #[cfg(feature = "test-serial")]
    {
        let n = tracked::held_here();
        if n != 0 && LEND_WITH_LOCK.fetch_add(1, core::sync::atomic::Ordering::Relaxed) == 0 {
            crate::serial::write_line(&alloc::format!("lockcheck: {} with {} spin lock(s) held", site, n));
        }
    }
    #[cfg(not(feature = "test-serial"))]
    let _ = site;
}
