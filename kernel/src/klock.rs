//! The kernel's spin lock. In production builds this is `spin::Mutex` itself. Test builds (`test-serial`) wrap
//! it with a count of the locks each CPU holds, so a rule that depends on holding none can be checked as it
//! runs: the kernel task must hold no spin lock when it lends CPU 0 to programs (`proc::doze`, `proc::lend`;
//! see docs/KERNEL-INVARIANTS.md §1). A program given CPU 0 may spin on such a lock, and the kernel task could
//! not run to release it.
#[cfg(not(feature = "test-serial"))]
pub use spin::Mutex;

#[cfg(feature = "test-serial")]
pub use tracked::Mutex;

#[cfg(feature = "test-serial")]
mod tracked {
    use crate::arch::gdt::MAXCPU;
    use core::ops::{Deref, DerefMut};
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

    static HELD: [AtomicU32; MAXCPU] = [const { AtomicU32::new(0) }; MAXCPU];

    pub struct Mutex<T: ?Sized>(spin::Mutex<T>);
    /// Remembers the CPU that took the lock, in case the holder is moved before it lets go.
    pub struct Guard<'a, T: ?Sized + 'a> { inner: spin::MutexGuard<'a, T>, cpu: usize }

    impl<T> Mutex<T> {
        pub const fn new(v: T) -> Self { Mutex(spin::Mutex::new(v)) }
    }
    impl<T: ?Sized> Mutex<T> {
        #[inline]
        pub fn lock(&self) -> Guard<'_, T> {
            let inner = self.0.lock();
            Guard { inner, cpu: note() }
        }
        #[inline]
        pub fn try_lock(&self) -> Option<Guard<'_, T>> {
            let inner = self.0.try_lock()?;
            Some(Guard { inner, cpu: note() })
        }
    }
    fn note() -> usize {
        let c = crate::smp::cpu().min(MAXCPU - 1);
        HELD[c].fetch_add(1, Relaxed);
        c
    }
    impl<T: ?Sized> Drop for Guard<'_, T> {
        fn drop(&mut self) { HELD[self.cpu].fetch_sub(1, Relaxed); }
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
