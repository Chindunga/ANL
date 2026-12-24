//! The kernel's spin lock. In production builds this is `spin::Mutex` itself. Test builds (`test-serial`) wrap
//! it with a count of the locks each CPU holds, so a rule that depends on holding none can be checked as it
//! runs: the kernel task must hold no spin lock when it lends CPU 0 to programs (`proc::doze`, `proc::lend`;
//! see docs/KERNEL-INVARIANTS.md §1). A program given CPU 0 may spin on such a lock, and the kernel task could
//! not run to release it.
//!
//! The same builds check the lock order against the scheduler lock: a lock made with `Mutex::new` is a leaf, and
//! taking SCHED (made with `sched`) while a leaf is held is counted and logged with its place. The few locks that
//! come before SCHED are made with `outer`.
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
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

    static HELD: [AtomicU32; MAXCPU] = [const { AtomicU32::new(0) }; MAXCPU];
    /// Of those, the leaf locks.
    static LEAVES: [AtomicU32; MAXCPU] = [const { AtomicU32::new(0) }; MAXCPU];

    /// A lock's place in the order: SCHED may be taken under an `Outer` lock, never under a `Leaf`.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Order { Leaf, Outer, Sched }

    pub struct Mutex<T: ?Sized> { order: Order, lock: spin::Mutex<T> }
    /// Remembers the CPU that took the lock, in case the holder is moved before it lets go.
    pub struct Guard<'a, T: ?Sized + 'a> { inner: spin::MutexGuard<'a, T>, cpu: usize, leaf: bool, before: usize }

    impl<T> Mutex<T> {
        pub const fn new(v: T) -> Self { Self::with(v, Order::Leaf) }
        pub const fn with(v: T, order: Order) -> Self { Mutex { order, lock: spin::Mutex::new(v) } }
    }
    impl<T: ?Sized> Mutex<T> {
        #[inline]
        #[track_caller]
        pub fn lock(&self) -> Guard<'_, T> {
            if self.order == Order::Sched { check_leaves(core::panic::Location::caller()); }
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
            Guard { inner, cpu, leaf, before }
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
