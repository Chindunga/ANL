//! Futexes: waiting on and waking a word of user memory, and priority-inheritance locks.
use super::*;

/// Set while a thread waits on a priority-inheritance lock; the timer pass then keeps the owners' boosts current.
pub(super) static PI_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Recomputes inherited classes: each owner of a priority-inheritance lock runs at least at the class of its
/// waiters, through chains of up to 8 owners. A waiter that timed out or was interrupted no longer counts.
pub(super) fn pi_boost(s: &mut Sched) {
    for t in s.tasks.iter_mut().flatten() { t.boost = 0; }
    let mut any = false;
    for _ in 0..8 {
        let mut changed = false;
        // No list of them on the heap: this runs in the timer interrupt, which may have stopped the kernel task
        // inside the allocator.
        for i in 0..s.tasks.len() {
            let Some((owner, cr3, c)) = s.tasks[i].as_ref().filter(|t| matches!(t.state, State::Futex(_)) && t.req.1 == 1).map(|t| (t.req.2 as u32, t.cr3, class(t))) else { continue };
            any = true;
            if let Some(o) = s.tasks.iter_mut().flatten().find(|t| t.pid == owner && t.cr3 == cr3) {
                if class(o) < c { o.boost = c; changed = true; }
            }
        }
        if !changed { break; }
    }
    if !any { PI_ACTIVE.store(false, Ordering::Relaxed); }
}

/// Wakes the threads waiting on a priority-inheritance lock owned by `pid`, which has ended: they try again.
pub(super) fn pi_owner_gone(s: &mut Sched, pid: u32) {
    for t in s.tasks.iter_mut().flatten() {
        if matches!(t.state, State::Futex(_)) && t.req.1 == 1 && t.req.2 == pid as u64 && t.on == NONE {
            t.set_return(1);
            t.state = State::Ready; t.cuntil = 0; woke();
        }
    }
}

/// The futex word at `addr` (4-byte aligned, so it lies in one page). With `write`, the program itself must be able
/// to write there: a copy-on-write page is copied first, and a read-only one is refused.
fn futex_word(sp: &mut Space, addr: u64, write: bool) -> Option<&AtomicU32> {
    if !sp.user_buffer(addr, 4, write) { return None; }
    sp.word(addr, write)
}

/// `SYS_FUTEX`: wait, wake, and the priority-inheritance lock and unlock (ABI 1.13). Returns the stack to run on.
pub(super) fn sys_futex(s: &mut Sched, cpu: usize, cur: usize, f: &mut Frame, rsp: u64) -> u64 {
    let (addr, op, val, to) = (f.rdi, f.rsi, f.rdx, f.r10);
    let (pid, cr3) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.cr3) };
    if pid == 0 || s.tasks[cur].as_ref().unwrap().idle || crate::udrv::granted(pid) { f.rax = Errno::Perm.ret(); return rsp; }
    match op {
        sysabi::FUTEX_WAIT => {
            if addr & 3 != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(a) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).and_then(|sp| futex_word(sp, addr, false)) else { f.rax = Errno::Fault.ret(); return rsp; };
            if a.load(Ordering::SeqCst) != val as u32 || to == 0 { f.rax = Errno::Again.ret(); return rsp; }
            let until = if to == sysabi::WAIT_FOREVER { u64::MAX } else { TICKS.load(Ordering::Relaxed).saturating_add(to.div_ceil(10).max(1)) };
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (addr, 0, 0, 0);
            t.state = State::Futex(until);
            f.rax = Errno::Again.ret();
            switch(s, cpu, rsp)
        }
        sysabi::FUTEX_WAKE => {
            let mut left = val.min(64);
            let mut woken = 0u64;
            for t in s.tasks.iter_mut().flatten() {
                if left == 0 { break; }
                if matches!(t.state, State::Futex(_)) && t.cr3 == cr3 && t.req.0 == addr && t.req.1 == 0 && t.on == NONE {
                    t.set_return(0);
                    t.state = State::Ready; woke();
                    left -= 1; woken += 1;
                }
            }
            f.rax = woken;
            rsp
        }
        sysabi::FUTEX_LOCK_PI => {
            if addr & 3 != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(w) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).and_then(|sp| futex_word(sp, addr, true)) else { f.rax = Errno::Fault.ret(); return rsp; };
            let me = pid as u32 & sysabi::FUTEX_TID_MASK;
            // The word is the program's: another of its threads could change it without end and keep the kernel here
            // with the scheduler lock held, so there is a limit.
            let mut tries = 0;
            let owner = loop {
                tries += 1;
                if tries > 64 { f.rax = Errno::Again.ret(); return rsp; }
                let v = w.load(Ordering::SeqCst);
                let o = v & sysabi::FUTEX_TID_MASK;
                if o == me { f.rax = Errno::Inval.ret(); return rsp; }
                // Free, or its owner has ended: take it.
                let live = o != 0 && s.tasks.iter().flatten().any(|t| t.pid == o && t.cr3 == cr3 && t.state != State::Dead);
                if !live {
                    if w.compare_exchange(v, me | (v & sysabi::FUTEX_WAITERS), Ordering::SeqCst, Ordering::SeqCst).is_ok() { f.rax = 0; return rsp; }
                    continue;
                }
                if v & sysabi::FUTEX_WAITERS != 0 || w.compare_exchange(v, v | sysabi::FUTEX_WAITERS, Ordering::SeqCst, Ordering::SeqCst).is_ok() { break o; }
            };
            if to == 0 { f.rax = Errno::Again.ret(); return rsp; }
            let until = if to == sysabi::WAIT_FOREVER { u64::MAX } else { TICKS.load(Ordering::Relaxed).saturating_add(to.div_ceil(10).max(1)) };
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (addr, 1, owner as u64, 0);
            t.state = State::Futex(until);
            f.rax = Errno::Again.ret();
            PI_ACTIVE.store(true, Ordering::Relaxed);
            pi_boost(s);
            switch(s, cpu, rsp)
        }
        sysabi::FUTEX_UNLOCK_PI => {
            if addr & 3 != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(w) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).and_then(|sp| futex_word(sp, addr, true)) else { f.rax = Errno::Fault.ret(); return rsp; };
            let me = pid as u32 & sysabi::FUTEX_TID_MASK;
            if w.load(Ordering::SeqCst) & sysabi::FUTEX_TID_MASK != me { f.rax = Errno::Perm.ret(); return rsp; }
            // The waiter of the highest class (then the longest waiting) gets the lock directly.
            let waiting = |t: &Task| matches!(t.state, State::Futex(_)) && t.cr3 == cr3 && t.req.0 == addr && t.req.1 == 1 && t.on == NONE;
            let count = s.tasks.iter().flatten().filter(|t| waiting(t)).count();
            let next = s.tasks.iter().enumerate().filter_map(|(i, t)| t.as_ref().filter(|t| waiting(t)).map(|t| (i, class(t), t.wait)))
                .max_by_key(|&(_, c, w)| (c, w)).map(|(i, _, _)| i);
            match next {
                None => w.store(0, Ordering::SeqCst),
                Some(i) => {
                    let np = s.tasks[i].as_ref().unwrap().pid;
                    w.store(np & sysabi::FUTEX_TID_MASK | if count > 1 { sysabi::FUTEX_WAITERS } else { 0 }, Ordering::SeqCst);
                    for t in s.tasks.iter_mut().flatten() { if waiting(t) { t.req.2 = np as u64; } }
                    let t = s.tasks[i].as_mut().unwrap();
                    t.set_return(0);
                    t.state = State::Ready; t.cuntil = 0; woke();
                }
            }
            pi_boost(s);
            f.rax = 0;
            rsp
        }
        _ => { f.rax = Errno::Inval.ret(); rsp }
    }
}
