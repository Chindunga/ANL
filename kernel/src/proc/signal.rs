//! Signals: posting, stopping and continuing, and running handlers.
use super::*;

/// Posts signal `sig` to the process whose leader is at index `i`: the default action ends it (code -sig),
/// an ignored one is dropped, a handled one is marked pending and interrupts a blocking wait.
pub(super) fn post_signal(s: &mut Sched, i: usize, sig: u64) {
    let now = TICKS.load(Ordering::Relaxed);
    let group = s.tasks[i].as_ref().unwrap().group;
    // CONT continues at once, blocked or not; STOP cannot be caught, ignored or blocked.
    if sig == sysabi::SIGCONT { set_stopped(s, group, false, sig); }
    if sig == sysabi::SIGSTOP { set_stopped(s, group, true, sig); return; }
    let t = s.tasks[i].as_mut().unwrap();
    let h = t.sig_handlers[sig as usize];
    let bit = 1u32 << sig;
    // A blocked signal waits, default action and all, until it is unblocked (`sigmask`).
    if sig != sysabi::SIGKILL && t.sig_mask & bit != 0 { t.sig_pending |= bit; return; }
    if sig == sysabi::SIGTSTP && h == sysabi::SIG_DFL { set_stopped(s, group, true, sig); return; }
    if sig == sysabi::SIGKILL || (h == sysabi::SIG_DFL && sig != sysabi::SIGCHLD && sig != sysabi::SIGCONT) {
        t.state = State::Dead;
        t.code = -(sig as i64);
        t.died = now;
        let (g, own, code) = (t.group, !t.thread, t.code);
        if own { end_group(s, g, code); }
        return;
    }
    if h == sysabi::SIG_IGN || h == sysabi::SIG_DFL { return; }
    t.sig_pending |= bit;
    interrupt_wait(t);
}

/// Stops or continues every thread of the process `group`. A thread running on another CPU is asked to switch.
pub(super) fn set_stopped(s: &mut Sched, group: u32, stop: bool, sig: u64) {
    let mut ask = [false; MAXCPU];
    let mut changed = false;
    for t in s.tasks.iter_mut().flatten() {
        if t.group != group || t.pid == 0 || t.idle || t.state == State::Dead || t.stopped == stop { continue; }
        t.stopped = stop;
        changed = true;
        if stop && t.on != NONE && (t.on as usize) < MAXCPU { ask[t.on as usize] = true; }
    }
    // The parent hears of it: `wait` with WUNTRACED or WCONTINUED reports it, and a CHLD handler runs.
    let parent = if changed { s.tasks.iter_mut().flatten().find(|t| t.pid == group && !t.thread).map(|l| { l.stop_note = sig as u8; l.parent }) } else { None };
    if let Some(p) = parent.filter(|p| *p != 0 && *p != u32::MAX).and_then(|p| s.tasks.iter_mut().flatten().find(|t| t.pid == p && t.state != State::Dead && !t.idle)) {
        if p.sig_handlers[sysabi::SIGCHLD as usize] > sysabi::SIG_IGN { p.sig_pending |= 1 << sysabi::SIGCHLD; interrupt_wait(p); }
    }
    let me = smp::cpu();
    for (c, a) in ask.iter().enumerate() {
        if *a && c != me && c != 0 { PREEMPT_ASK[c].store(true, Ordering::Release); smp::resched(c); }
    }
    if !stop { woke(); }
}

/// A process waiting in sleep, msg_recv, futex or wait returns `Intr` when a handled signal arrives.
pub(super) fn interrupt_wait(t: &mut Task) {
    if let State::Sleeping(_) | State::MsgWait(_) | State::Futex(_) | State::ChanWait(_) | State::WaitChild(_) = t.state {
        unsafe { (*(t.rsp as *mut Frame)).rax = Errno::Intr.ret(); }
        t.state = State::Ready; t.cuntil = 0; woke();
    }
}

/// If the process at `i` has a pending handled signal and is not already in a handler, saves its user
/// frame `f` on its stack and makes it enter the trampoline: `trampoline(sig, handler, frame)`.
/// When the stack cannot take the frame now (a page swapped out), the signal stays pending.
pub(super) fn deliver(s: &mut Sched, i: usize, f: &mut Frame) {
    let t = s.tasks[i].as_mut().unwrap();
    let ready = t.sig_pending & !t.sig_mask;
    if ready == 0 || t.in_handler || f.cs & 3 != 3 || t.sig_tramp == 0 { return; }
    let sig = ready.trailing_zeros() as u64;
    let h = t.sig_handlers[sig as usize];
    if h <= sysabi::SIG_IGN { t.sig_pending &= !(1 << sig); return; }
    let Some(sp) = t.sp_mut(&mut s.spaces) else { return };
    let size = sysabi::SIGFRAME_BYTES;
    // Below the red zone, 16-byte aligned, with a zero return address under it.
    let Some(base) = f.rsp.checked_sub(128 + size).map(|b| b & !15) else { return };
    if base < USER_BASE + 8 || !sp.user_buffer(base - 8, size + 8, true) { return; }
    let bytes = unsafe { core::slice::from_raw_parts(f as *const Frame as *const u8, size as usize) };
    for (k, b) in bytes.iter().enumerate() { unsafe { *(sp.translate_w(base + k as u64).unwrap() as *mut u8) = *b; } }
    for k in 0..8 { unsafe { *(sp.translate_w(base - 8 + k).unwrap() as *mut u8) = 0; } }
    t.sig_pending &= !(1 << sig);
    t.in_handler = true;
    f.rip = t.sig_tramp; f.rsp = base - 8; f.rdi = sig; f.rsi = h; f.rdx = base;
    f.rflags &= !(1 << 10); // the direction flag is clear on function entry
}

/// Ctrl+C in the Terminal: SIGINT to each of `pids` that still runs as `uid` (not threads, drivers or initd).
/// Returns how many were signalled.
pub fn interrupt(pids: &[u32], uid: u32) -> usize { signal_jobs(pids, uid, sysabi::SIGINT) }

/// Sends `sig` to the processes of `uid` among `pids` (the Terminal's jobs); returns how many got it.
pub fn signal_jobs(pids: &[u32], uid: u32, sig: u64) -> usize {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let mut n = 0;
        for i in 0..MAX {
            let Some(t) = s.tasks[i].as_ref() else { continue };
            if t.idle || t.pid == 0 || t.thread || t.state == State::Dead || t.uid != uid || !pids.contains(&t.pid) { continue; }
            if is_init(t.pid) || crate::udrv::granted(t.pid) || t.service { continue; }
            // Continuing reaches only stopped programs (and is counted only for them).
            if sig == sysabi::SIGCONT && !t.stopped { continue; }
            post_signal(s, i, sig);
            n += 1;
        }
        n
    })
}

/// Test images: stops (`SIGSTOP`) or continues any process, drivers included, to simulate a hung one.
#[cfg(feature = "test-serial")]
pub fn freeze(pid: u32, stop: bool) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(i) = (0..MAX).find(|&i| s.tasks[i].as_ref().is_some_and(|t| t.pid == pid && !t.idle && t.state != State::Dead)) else { return false };
        post_signal(s, i, if stop { sysabi::SIGSTOP } else { sysabi::SIGCONT });
        true
    })
}
