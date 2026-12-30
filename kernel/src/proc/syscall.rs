//! The system-call gate: every call's arguments, checks and result, and call tracing.
use super::*;

/// Collects one finished child of `me` (`target` 0 = any): writes its exit code to `status` and returns its pid,
/// `Srch` if `me` has no such child, or `None` if a child exists but is still running.
pub(super) fn collect_child(s: &mut Sched, me: u32, target: u32, status: u64, flags: u64) -> Option<u64> {
    let mut any = false;
    let mut done = None;
    let mut change = None;
    for (i, c) in s.tasks.iter().enumerate() {
        let Some(c) = c else { continue };
        if c.idle || c.parent != me || me == 0 || (target != 0 && c.pid != target) { continue; }
        any = true;
        // Counted as ended once its handles are closed too, so the parent then sees every end it held as closed.
        if c.state == State::Dead && (c.thread || c.hclosed) && done.is_none() { done = Some(i); }
        let n = c.stop_note as u64;
        let wanted = (n == sysabi::SIGCONT && flags & sysabi::WCONTINUED != 0) || ((n == sysabi::SIGSTOP || n == sysabi::SIGTSTP) && flags & sysabi::WUNTRACED != 0);
        if c.state != State::Dead && !c.thread && wanted && change.is_none() { change = Some(i); }
    }
    // Children already cleared away, whose exit records wait for this parent.
    let record = if me == 0 { None } else { s.exits.iter().position(|e| e.0 == me && (target == 0 || e.1 == target)) };
    if record.is_some() { any = true; }
    if !any { return Some(Errno::Srch.ret()); }
    if done.is_none() {
        if let Some(k) = record {
            let (_, pid, code) = s.exits.remove(k);
            write_status(s, me, status, code);
            return Some(pid as u64);
        }
        if let Some(i) = change {
            let c = s.tasks[i].as_mut().unwrap();
            let (pid, sig) = (c.pid, core::mem::take(&mut c.stop_note) as i64);
            write_status(s, me, status, sig);
            return Some(pid as u64 | if sig as u64 == sysabi::SIGCONT { sysabi::WAIT_CONTINUED } else { sysabi::WAIT_STOPPED });
        }
    }
    let i = done?;
    let (pid, code) = { let c = s.tasks[i].as_ref().unwrap(); (c.pid, c.code) };
    let told = { let c = s.tasks[i].as_mut().unwrap(); c.parent = u32::MAX; core::mem::replace(&mut c.exit_told, true) };
    // A parent that reaps the child before collect() runs still gets its SIGCHLD.
    if !told {
        if let Some(p) = s.tasks.iter_mut().flatten().find(|t| t.pid == me) {
            if p.sig_handlers[sysabi::SIGCHLD as usize] > sysabi::SIG_IGN { p.sig_pending |= 1 << sysabi::SIGCHLD; }
        }
    }
    write_status(s, me, status, code);
    Some(pid as u64)
}

/// Writes a `wait` status to the waiting process's buffer (none when `status` is 0).
pub(super) fn write_status(s: &mut Sched, me: u32, status: u64, code: i64) {
    if status == 0 { return; }
    let owner = s.tasks.iter_mut().flatten().find(|t| t.pid == me).and_then(|t| t.sp_mut(&mut s.spaces));
    if let Some(sp) = owner {
        if !sp.user_buffer(status, 8, true) { return; }
        sp.write(status, &code.to_le_bytes());
    }
}

/// System-call traces (ABI 1.14): the traced process (its group), the tracer's group, the recorded calls, how
/// many were lost to a full ring, and whether the traced process has ended. Lock order: `SCHED`, then `TRACES`.
pub(super) struct Trace { pub(super) target: u32, pub(super) tracer: u32, pub(super) ring: alloc::collections::VecDeque<sysabi::TraceRecord>, pub(super) lost: u64, pub(super) ended: bool }

pub(super) static TRACES: crate::klock::Mutex<Vec<Trace>> = crate::klock::Mutex::new(Vec::new());

/// Traces running, so untraced calls pay one load.
pub(super) static TRACING: AtomicUsize = AtomicUsize::new(0);

/// The calling thread and its process, if that process is traced.
pub(super) fn traced_caller() -> Option<(u32, u32)> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let t = s.tasks[s.cur[smp::cpu()]].as_ref()?;
        if t.pid == 0 || t.idle { return None; }
        let (tid, group) = (t.pid, t.group);
        TRACES.lock().iter().any(|x| x.target == group && !x.ended).then_some((tid, group))
    })
}

/// Allocates nothing (the ring has its full size from the start): see the end of [`syscall_rust`].
pub(super) fn trace_push(group: u32, r: sysabi::TraceRecord) {
    without_interrupts(|| {
        let mut tr = TRACES.lock();
        if let Some(x) = tr.iter_mut().find(|x| x.target == group && !x.ended) {
            if x.ring.len() >= sysabi::TRACE_RING { x.ring.pop_front(); x.lost += 1; }
            x.ring.push_back(r);
        }
    })
}

/// The calling thread, if its process is the one `ipc trace` follows.
pub(super) fn ipc_traced() -> Option<u32> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let t = s.tasks[s.cur[smp::cpu()]].as_ref()?;
        (t.pid != 0 && !t.idle && t.group == crate::chan::TRACE.load(Ordering::Relaxed)).then_some(t.pid)
    })
}

/// A process ended: its trace keeps the records until they are read; the traces it ran end.
pub(super) fn trace_ended(group: u32) {
    if TRACING.load(Ordering::Relaxed) == 0 { return; }
    without_interrupts(|| {
        let mut tr = TRACES.lock();
        for x in tr.iter_mut() { if x.target == group { x.ended = true; } }
        let before = tr.len();
        tr.retain(|x| x.tracer != group);
        TRACING.fetch_sub(before - tr.len(), Ordering::Relaxed);
    })
}

/// Gate entry. A call whose buffer lies on a page that is swapped out to disk is restarted once the kernel
/// task has fetched the page, instead of failing.
pub(super) fn syscall_rust(rsp: u64) -> u64 {
    // SAFETY: the stub passes the address of the frame it has just saved on the caller's kernel stack. This task is
    // on the CPU, so nobody else uses the frame until the call returns.
    let f = unsafe { &mut *(rsp as *mut Frame) };
    let nr = f.rax;
    let _ = crate::swap::take_want();
    // System-call tracing (ABI 1.14): the call and its arguments now, its result when it returns at once.
    let traced = if TRACING.load(Ordering::Relaxed) > 0 && nr != sysabi::SYS_TRACE { traced_caller() } else { None };
    let args = (f.rdi, f.rsi, f.rdx);
    // IPC tracing (`ipc trace <pid>`): the IPC calls of one process, with their results, to the serial log.
    let ipc = if crate::chan::TRACE.load(Ordering::Relaxed) != 0 { sysabi::lookup(nr).filter(|x| x.class == sysabi::Class::Ipc).and_then(|x| ipc_traced().map(|t| (x.name, t))) } else { None };
    let out = syscall_inner(rsp);
    // When another task goes on (`out != rsp`), a processor that was given this one may be waiting, with the
    // scheduler's lock held, for this stack to be left (`scheduler::run`): what is done here then takes no lock that
    // could be held around a wait for that one, the heap's above all.
    if let Some((name, tid)) = ipc {
        let mut line = crate::log::heapless_fmt::Buf::new();
        let _ = core::fmt::write(&mut line, format_args!("ipc: pid {} {}({:#x}, {:#x}, {:#x}) = ", tid, name, args.0, args.1, args.2));
        let _ = if out != rsp { core::fmt::write(&mut line, format_args!("blocked")) }
            else if let Some(e) = sysabi::Errno::from_ret(f.rax) { core::fmt::write(&mut line, format_args!("{:?}", e)) }
            else { core::fmt::write(&mut line, format_args!("{}", f.rax)) };
        crate::serial::write_line(line.as_str());
    }
    if let Some((tid, group)) = traced {
        let r = sysabi::TraceRecord { tid, nr: nr as u32, a0: args.0, a1: args.1, a2: args.2, ret: if out == rsp { f.rax } else { sysabi::TRACE_BLOCKED }, ms: TICKS.load(Ordering::Relaxed) * 10 };
        trace_push(group, r);
    }
    // The caller continues: a signal posted to it (by itself or meanwhile) runs its handler first.
    if out == rsp {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let cur = s.cur[smp::cpu()];
        if s.tasks[cur].as_ref().is_some_and(|t| t.sig_pending != 0 && t.pid != 0 && !t.idle && !t.thread && t.state == State::Ready) {
            deliver(s, cur, f);
        }
    }
    // Another task goes on: the pass that chose it has seen to what this call woke, and this stack is to be left.
    if out != rsp { return out; }
    // A task this call woke may wait for an idle CPU.
    flush_kick();
    if f.rax == Errno::Fault.ret() {
        let va = crate::swap::take_want();
        if va != 0 {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let cpu = smp::cpu();
            let cur = s.cur[cpu];
            let now = TICKS.load(Ordering::Relaxed);
            let t = s.tasks[cur].as_mut().unwrap();
            if pagein_wait(t, va, now) {
                t.pagein = va;
                f.rax = nr;
                f.rip -= 2;
                // It sleeps until the page is there, then makes the call again.
                if t.state == State::Ready { sleep_for_page(t); return switch(s, cpu, rsp); }
            }
        }
    }
    out
}

pub(super) fn syscall_inner(rsp: u64) -> u64 {
    // SAFETY: the stub passes the address of the frame it has just saved on the caller's kernel stack. This task is
    // on the CPU, so nobody else uses the frame until the call returns.
    let f = unsafe { &mut *(rsp as *mut Frame) };
    let cpu = smp::cpu();
    let mut lock = SCHED.lock(); let s = &mut *lock;
    let cur = s.cur[cpu];
    // Ended from another CPU while it ran user code (`end`, a group signal, out of memory): it must not make the
    // call, which would set a new state over Dead and bring it back when the call completes.
    if s.tasks[cur].as_ref().is_some_and(|t| t.state == State::Dead && t.pid != 0 && !t.idle) { return switch(s, cpu, rsp); }
    // The system-call filter (ABI 1.7): a group the process gave up is refused before anything else runs.
    {
        let t = s.tasks[cur].as_mut().unwrap();
        let need = sysabi::needs(f.rax, f.rdx, f.r10);
        if need != 0 && t.allow & need != need {
            if !t.strict { f.rax = Errno::Perm.ret(); return rsp; }
            let now = TICKS.load(Ordering::Relaxed);
            t.state = State::Dead;
            t.died = now;
            t.code = sysabi::EXIT_SYSCALL_DENIED;
            let g = t.group;
            end_group(s, g, sysabi::EXIT_SYSCALL_DENIED);
            return switch(s, cpu, rsp);
        }
    }
    match f.rax {
        sysabi::SYS_RESTRICT => {
            if f.rsi & !sysabi::RESTRICT_KILL != 0 || f.rdi > u32::MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
            let t = s.tasks[cur].as_ref().unwrap();
            let (g, allow, strict) = (t.group, t.allow & f.rdi as u32, t.strict || f.rsi & sysabi::RESTRICT_KILL != 0);
            // The whole process: every thread, now and later (new threads copy the leader).
            for x in s.tasks.iter_mut().flatten() { if x.group == g { x.allow = allow; x.strict = strict; } }
            f.rax = allow as u64;
            rsp
        }
        sysabi::SYS_TRACE => {
            let (me, uid, mine) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid, t.group) };
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let pid = f.rsi as u32;
            match f.rdi {
                sysabi::TRACE_START => {
                    let Some(t) = s.tasks.iter().flatten().find(|t| t.pid == pid && pid != 0 && !t.idle && t.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
                    // The same rule as signals: own processes (admin: any user process); never initd, drivers or servers.
                    if is_init(t.pid) || crate::udrv::granted(t.pid) || t.service || (uid != 0 && t.uid != uid) { f.rax = Errno::Perm.ret(); return rsp; }
                    let group = t.group;
                    if group == mine { f.rax = Errno::Inval.ret(); return rsp; }
                    let mut tr = TRACES.lock();
                    tr.retain(|x| !(x.target == group && x.ended));
                    if tr.iter().any(|x| x.target == group) { f.rax = Errno::Exist.ret(); }
                    else if tr.len() >= sysabi::TRACE_MAX { f.rax = Errno::Again.ret(); }
                    else {
                        tr.push(Trace { target: group, tracer: mine, ring: alloc::collections::VecDeque::with_capacity(sysabi::TRACE_RING), lost: 0, ended: false });
                        TRACING.fetch_add(1, Ordering::Relaxed);
                        f.rax = 0;
                    }
                }
                sysabi::TRACE_STOP | sysabi::TRACE_READ => {
                    let group = s.tasks.iter().flatten().find(|t| t.pid == pid && pid != 0).map_or(pid, |t| t.group);
                    let mut tr = TRACES.lock();
                    let Some(i) = tr.iter().position(|x| x.target == group && x.tracer == mine) else { f.rax = Errno::Srch.ret(); return rsp; };
                    if f.rdi == sysabi::TRACE_STOP {
                        tr.remove(i);
                        TRACING.fetch_sub(1, Ordering::Relaxed);
                        f.rax = 0;
                        return rsp;
                    }
                    let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let n = (f.r10 as usize / sysabi::TRACE_RECORD).min(sysabi::TRACE_RING + 1);
                    if n == 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    if !sp.user_buffer(f.rdx, (n * sysabi::TRACE_RECORD) as u64, true) { f.rax = Errno::Fault.ret(); return rsp; }
                    let x = &mut tr[i];
                    let mut done = 0;
                    if x.lost > 0 {
                        let r = sysabi::TraceRecord { nr: sysabi::TRACE_LOST, a0: x.lost, ms: TICKS.load(Ordering::Relaxed) * 10, ..Default::default() };
                        if !copy_out(sp, f.rdx, &r.to_bytes()) { f.rax = Errno::Fault.ret(); return rsp; }
                        x.lost = 0;
                        done = 1;
                    }
                    while done < n {
                        let Some(r) = x.ring.pop_front() else { break };
                        if !copy_out(sp, f.rdx + (done * sysabi::TRACE_RECORD) as u64, &r.to_bytes()) { f.rax = Errno::Fault.ret(); return rsp; }
                        done += 1;
                    }
                    // Ended: reaped, or every thread dead while its parent has yet to collect it.
                    let gone = x.ended || !s.tasks.iter().flatten().any(|t| t.group == group && !t.idle && t.state != State::Dead);
                    if done == 0 && gone {
                        tr.remove(i);
                        TRACING.fetch_sub(1, Ordering::Relaxed);
                        f.rax = Errno::Srch.ret();
                    } else { f.rax = done as u64; }
                }
                _ => f.rax = Errno::Inval.ret(),
            }
            rsp
        }
        sysabi::SYS_POWER => {
            let t = s.tasks[cur].as_mut().unwrap();
            // The process (its leader's pid) is the client; the kernel and drivers are not clients.
            let (g, admin) = (t.group, t.uid == 0);
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let sp = t.sp_mut(&mut s.spaces).unwrap();
            if f.rdi == sysabi::POWER_STATUS {
                let (ptr, cap) = (f.rsi, f.rdx.min(crate::pwrport::ipc::STATUS_MAX as u64));
                let mut buf = alloc::vec![0u8; cap as usize];
                let n = crate::pwrport::status_bytes(&mut buf);
                if n > 0 && !sp.user_buffer(ptr, n as u64, true) { f.rax = Errno::Fault.ret(); return rsp; }
                if !sp.write_all(ptr, &buf[..n]) { f.rax = Errno::Fault.ret(); return rsp; }
                f.rax = n as u64;
                return rsp;
            }
            let mut name = [0u8; crate::pwrport::ipc::NAME];
            if matches!(f.rdi, sysabi::POWER_ASSERT | sysabi::POWER_SET) {
                let ptr = f.r10;
                if !sp.user_buffer(ptr, name.len() as u64, false) || !sp.read_all(ptr, &mut name) { f.rax = Errno::Fault.ret(); return rsp; }
                // Always a terminated, printable name.
                name[crate::pwrport::ipc::NAME - 1] = 0;
                if crate::pwrport::ipc::name_text(&name).is_empty() && name[0] != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            }
            f.rax = crate::pwrport::call(g, admin, f.rdi, f.rsi, f.rdx, name);
            rsp
        }
        sysabi::SYS_SETUID => {
            let t = s.tasks[cur].as_ref().unwrap();
            let (g, pid) = (t.group, t.pid);
            if pid == 0 || t.idle || crate::udrv::granted(pid) || is_init(pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let Ok(target) = u32::try_from(f.rsi) else { f.rax = Errno::Inval.ret(); return rsp; };
            let held = [(t.uid, t.user), (t.ruid, t.ruser), (t.suid, t.suser)];
            let name = match held.iter().find(|(u, _)| *u == target) {
                Some((_, n)) => Some(*n),
                // With admin rights, any account the system knows.
                None if t.uid == 0 => ACCOUNTS.lock().iter().find(|(u, _)| *u == target).map(|(_, n)| *n),
                None => { f.rax = Errno::Perm.ret(); return rsp; }
            };
            let Some(name) = name else { f.rax = Errno::Inval.ret(); return rsp; };
            let all = match f.rdi { sysabi::SETUID_EFFECTIVE => false, sysabi::SETUID_ALL => true, _ => { f.rax = Errno::Inval.ret(); return rsp; } };
            for x in s.tasks.iter_mut().flatten() {
                if x.group != g { continue; }
                x.uid = target; x.user = name;
                if all { x.ruid = target; x.ruser = name; x.suid = target; x.suser = name; }
            }
            f.rax = 0;
            rsp
        }
        sysabi::SYS_UNVEIL => {
            let t = s.tasks[cur].as_mut().unwrap();
            let g = t.group;
            let mut v = t.veil.as_deref().cloned().unwrap_or_default();
            let r = if f.rdi == 0 && f.rsi == 0 && f.rdx == 0 { if v.locked { Err(Errno::Perm) } else { v.locked = true; Ok(()) } }
            else if f.rsi == 0 || f.rsi > apppkg::VEIL_PATH_MAX as u64 || f.rdx > u8::MAX as u64 { Err(Errno::Inval) }
            else {
                let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
                if !sp.user_buffer(f.rdi, f.rsi, false) { f.rax = Errno::Fault.ret(); return rsp; }
                let Some(b) = user_copy(sp, f.rdi, f.rsi) else { f.rax = Errno::Fault.ret(); return rsp; };
                match core::str::from_utf8(&b) {
                    Err(_) => Err(Errno::Inval),
                    Ok(path) => v.add(path, f.rdx as u8).map_err(|e| match e {
                        apppkg::VeilError::Locked => Errno::Perm, apppkg::VeilError::Full => Errno::TooBig, _ => Errno::Inval }),
                }
            };
            f.rax = match r {
                Ok(()) => {
                    let v = Some(alloc::sync::Arc::new(v));
                    for x in s.tasks.iter_mut().flatten() { if x.group == g { x.veil = v.clone(); } }
                    0
                }
                Err(e) => e.ret(),
            };
            rsp
        }
        SYS_SAY => {
            let (ptr, len) = (f.rdi, f.rsi.min(4096));
            let t = s.tasks[cur].as_mut().unwrap();
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = u64::MAX; return rsp; };
            if !sp.user_buffer(ptr, len, false) { f.rax = u64::MAX; return rsp; }
            let mut said = [0u8; 4096];
            let len = sp.read(ptr, &mut said[..len as usize]) as u64;
            let mut n = 0;
            while n < len {
                let next = (t.head + 1) % OUT;
                if next == t.tail { break; }
                t.out[t.head] = said[n as usize];
                t.head = next;
                n += 1;
            }
            // Each `say` of a driver is one kernel log line, newline or not.
            if n == len && n > 0 && t.out[(t.head + OUT - 1) % OUT] != b'\n' && crate::udrv::granted(t.pid) {
                let next = (t.head + 1) % OUT;
                if next != t.tail { t.out[t.head] = b'\n'; t.head = next; }
            }
            f.rax = n;
            rsp
        }
        SYS_UP => { f.rax = TICKS.load(Ordering::Relaxed) * 10; rsp }
        SYS_PID => { f.rax = s.tasks[cur].as_ref().unwrap().pid as u64; rsp }
        SYS_CPU => { f.rax = cpu as u64; rsp }
        // The kernel's own ABI version, so a program can never be told an older one than the calls it may use.
        SYS_CONSOLE_ABI => { f.rax = (CONSOLE_ABI.major as u64) << 32 | sysabi::ABI_MINOR as u64; rsp }
        sysabi::SYS_CALL_ASYNC => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let (ptr, len, h, tag) = (f.rdi, f.rsi, f.rdx as u32, f.r10 as u32);
            if len == 0 || len > sysabi::CALL_ASYNC_MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if !sp.user_buffer(ptr, len, false) { f.rax = Errno::Fault.ret(); return rsp; }
            let g = t.group;
            if !crate::chan::is_message(g, h) { f.rax = (if crate::chan::chan_of(g, h).is_some() { Errno::Inval } else { Errno::BadF }).ret(); return rsp; }
            if aio_outstanding(g) >= sysabi::AIO_MAX { f.rax = Errno::Again.ret(); return rsp; }
            let Some(data) = user_copy(sp, ptr, len) else { f.rax = Errno::Fault.ret(); return rsp; };
            let token = AIO_TOKEN.fetch_add(1, Ordering::Relaxed);
            let tgt = AioTarget { group: g, uid: t.uid, handle: h, tag, at: TICKS.load(Ordering::Relaxed), class: t.prio, nice: t.nice };
            AIO.lock().push((token, tgt, data));
            f.rax = 0;
            rsp
        }
        sysabi::SYS_CALL_CANCEL => {
            let g = s.tasks[cur].as_ref().unwrap().group;
            f.rax = match cancel_async(g, f.rdi as u32, f.rsi as u32) {
                // Whoever queued behind a withdrawn lock request may have its turn now.
                Ok(waited) => { if waited { ask_kernel(); } 0 }
                Err(e) => e.ret(),
            };
            rsp
        }
        sysabi::SYS_ABI_QUERY => {
            f.rax = match sysabi::since(f.rdi) { Some(v) => v as u64 | (sysabi::needs(f.rdi, 0, 0) as u64) << 32, None => Errno::NoSys.ret() };
            rsp
        }
        SYS_YIELD => { f.rax = 0; switch(s, cpu, rsp) }
        SYS_SLEEP => {
            f.rax = 0;
            let until = TICKS.load(Ordering::Relaxed).saturating_add(f.rdi.div_ceil(10).max(1));
            let t = s.tasks[cur].as_mut().unwrap();
            // Woken while it was awake: the sleep it is entering is already over.
            if core::mem::take(&mut t.nudged) { crate::uirq::on_sleep(t.pid); return rsp; }
            if t.pid != 0 && !t.idle { t.state = State::Sleeping(until); }
            // A driver that sleeps has dealt with its device: a legacy line it waits on is unmasked again.
            crate::uirq::on_sleep(t.pid);
            switch(s, cpu, rsp)
        }
        SYS_READ | SYS_CALL => {
            let t = s.tasks[cur].as_mut().unwrap();
            // Drivers get no console and no file system: only their device.
            if t.pid == 0 || crate::udrv::granted(t.pid) { f.rax = u64::MAX; return rsp; }
            let valid = t.sp_mut(&mut s.spaces).is_some_and(|sp| {
                if f.rax == SYS_READ {
                    f.rsi != 0 && f.rsi <= REPLY_MAX && sp.user_buffer(f.rdi, f.rsi, true)
                } else {
                    f.rsi != 0 && f.rsi <= REQUEST_MAX && f.r10 <= REPLY_MAX
                        && sp.user_buffer(f.rdi, f.rsi, false)
                        && sp.user_buffer(f.rdx, f.r10, true)
                }
            });
            // Fault, so a buffer swapped to disk is fetched and the call restarted (see `syscall_rust`).
            if !valid { f.rax = Errno::Fault.ret(); return rsp; }
            t.req = (f.rdi, f.rsi, f.rdx, f.r10);
            t.taken = false;
            t.call_at = TICKS.load(Ordering::Relaxed);
            t.state = if f.rax == SYS_READ { State::Input } else { State::Call };
            // A call is served by the kernel task: wake it (a console read waits for a key anyway).
            if f.rax == SYS_CALL { ask_kernel(); }
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        SYS_DEV | SYS_MAP | SYS_DMA | SYS_SCREEN | SYS_PROBE_READ | SYS_VCS_PROBE | SYS_NIC | SYS_BLK | SYS_SND | SYS_USB if !(f.rax == SYS_SCREEN && f.rdi != 0 && f.rdi != 6 && f.rdi != 10 && f.rdi != 12) => {
            // Setup work allocates, so the kernel task does it (it owns the heap).
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || !crate::udrv::granted(t.pid) { f.rax = u64::MAX; return rsp; }
            t.req = (f.rax, f.rdi, f.rsi, f.rdx);
            t.taken = false;
            t.state = State::Driver;
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        SYS_CFG | SYS_PHYS | SYS_SCREEN | SYS_PIO | sysabi::SYS_DRV_PM => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = match f.rax {
                SYS_CFG => crate::udrv::cfg(t.pid, f.rdi, f.rsi),
                sysabi::SYS_DRV_PM => crate::udrv::pm_call(t.pid, f.rdi, f.rsi, f.rdx),
                SYS_PIO => crate::udrv::pio(t.pid, f.rdi, f.rsi, f.rdx),
                // Something is done for the GPU worker of this slot.
                SYS_SCREEN if f.rdi == 13 => { if let Some(w) = crate::gpuport::worker_at(t.pid, f.rsi) { wake_sleeper(s, w); } 0 }
                SYS_SCREEN => crate::udrv::screen(t.pid, f.rdi, f.rsi),
                _ => if crate::udrv::dma_granted(t.pid) {
                    let va = f.rdi;
                    if va >= DMA_BASE && va < USER_BASE + 0x40_0000_0000 { t.sp(&s.spaces).and_then(|sp| sp.dma_address(va)).unwrap_or(0) } else { 0 }
                } else { u64::MAX },
            };
            rsp
        }
        sysabi::SYS_GETID => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = match f.rdi {
                sysabi::ID_PID => t.pid as u64,
                sysabi::ID_UID => t.uid as u64,
                sysabi::ID_DECLARED => t.declared as u64,
                sysabi::ID_PARENT => if t.parent == u32::MAX { 0 } else { t.parent as u64 },
                sysabi::ID_GROUP => t.group as u64,
                sysabi::ID_PGID | sysabi::ID_SID => {
                    let g = t.group;
                    let l = s.tasks.iter().flatten().find(|l| l.pid == g).unwrap_or(t);
                    if f.rdi == sysabi::ID_PGID { l.pgid as u64 } else { l.sid as u64 }
                }
                sysabi::ID_TICKS => t.ticks,
                sysabi::ID_NICE => (t.nice as i64 + 20) as u64,
                sysabi::ID_CLASS => class(t) as u64,
                sysabi::ID_ALLOW => t.allow as u64 | (t.strict as u64) << 63,
                sysabi::ID_VEIL => t.veil.as_ref().map_or(0, |v| v.entries.len() as u64 | 1 << 62 | (v.locked as u64) << 63),
                sysabi::ID_TIME_PAGE => t.sp(&s.spaces).map_or(0, |sp| sp.time_page),
                sysabi::ID_RUID => t.ruid as u64,
                sysabi::ID_SUID => t.suid as u64,
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        sysabi::SYS_CLOCK => {
            let ticks = TICKS.load(Ordering::Relaxed);
            f.rax = match f.rdi {
                sysabi::CLOCK_MONOTONIC_MS => ticks * 10,
                sysabi::CLOCK_UNIX_S => unix_at(ticks),
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        sysabi::SYS_MEM_GROW => {
            // Mapping pages allocates, so the kernel task does it (see `serve_memory`).
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || t.thread || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi == 0 || f.rdi > 256 || t.heap + f.rdi > sysabi::HEAP_MAX_PAGES { f.rax = Errno::NoMem.ret(); return rsp; }
            if t.mem_limit != 0 && t.heap + f.rdi + t.sp(&s.spaces).map_or(0, |sp| sp.mapped_pages()) > t.mem_limit { f.rax = Errno::NoMem.ret(); return rsp; }
            t.req = (f.rdi, 0, 0, 0);
            t.svc = 0;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_MEM_INFO => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = (t.heap << 32) | t.sp(&s.spaces).map(|p| p.pages() as u64).unwrap_or(0);
            rsp
        }
        sysabi::SYS_MSG_SEND => {
            let (to, ptr, len) = (f.rdi as u32, f.rsi, f.rdx);
            let (from, uid, ok, driver) = {
                let t = s.tasks[cur].as_ref().unwrap();
                let driver = crate::udrv::granted(t.pid);
                (t.pid, t.uid, t.pid != 0 && !t.idle && (!driver || to == 0), driver)
            };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if len == 0 || len > sysabi::MSG_MAX as u64 { f.rax = Errno::MsgSize.ret(); return rsp; }
            if to == 0 {
                // The kernel's doorbell: only servers it started and drivers may ring it. It carries no data.
                if !driver && !s.tasks[cur].as_ref().unwrap().service { f.rax = Errno::Perm.ret(); return rsp; }
                BELL.store(true, Ordering::Release);
                BELLS.fetch_add(1, Ordering::Relaxed);
                kernel_wants_cpu0();
                smp::wake_bsp();
                f.rax = 0;
                // Rung from CPU 0 itself (a program lent it): the kernel takes it back now.
                if cpu == 0 && cur != 0 { return switch(s, cpu, rsp); }
                return rsp;
            }
            let mut buf = [0u8; sysabi::MSG_MAX];
            {
                let sp = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).unwrap();
                if !sp.user_buffer(ptr, len, false) || !sp.read_all(ptr, &mut buf[..len as usize]) { f.rax = Errno::Fault.ret(); return rsp; }
            }
            let Some(dst) = s.tasks.iter_mut().flatten().find(|t| t.pid == to && !t.idle && t.pid != 0) else { f.rax = Errno::Srch.ret(); return rsp; };
            if dst.state == State::Dead { f.rax = Errno::Srch.ret(); return rsp; }
            // A process may message its own user's processes, the admin anyone, and init what it started, whose accounts
            // are others: that is how a service is asked to stop.
            if uid != 0 && dst.uid != uid && !(is_init(from) && dst.parent == from) { f.rax = Errno::Perm.ret(); return rsp; }
            if !queue_message(dst, &s.spaces, from, &buf[..len as usize]) { f.rax = Errno::Again.ret(); return rsp; }
            f.rax = 0;
            rsp
        }
        sysabi::SYS_MSG_RECV => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            // (Room for more than a message and its sender is not looked at: that could be hundreds of megabytes, with the lock held.)
            let cap = f.rsi.min(sysabi::MSG_MAX as u64 + 4);
            if !sp.user_buffer(f.rdi, cap.max(1), true) { f.rax = Errno::Fault.ret(); return rsp; }
            if t.mcount == 0 {
                if f.rdx == 0 { f.rax = Errno::Again.ret(); return rsp; }
                // Block until a message arrives or the timeout (milliseconds) passes.
                let until = if f.rdx == sysabi::MSG_FOREVER { u64::MAX } else { TICKS.load(Ordering::Relaxed).saturating_add(f.rdx.div_ceil(10).max(1)) };
                t.req = (f.rdi, cap, 0, 0);
                t.state = State::MsgWait(until);
                f.rax = Errno::Again.ret();
                return switch(s, cpu, rsp);
            }
            f.rax = pop_message(t, &s.spaces, f.rdi, cap);
            rsp
        }
        sysabi::SYS_CHAN_CREATE | sysabi::SYS_CHAN_WRITE | sysabi::SYS_CHAN_READ | sysabi::SYS_CHAN_WAIT | sysabi::SYS_HANDLE_CLOSE
        | sysabi::SYS_PIPE_CREATE | sysabi::SYS_SOCK_LISTEN | sysabi::SYS_SOCK_CONNECT | sysabi::SYS_SOCK_ACCEPT => {
            let nr = f.rax;
            let (group, ok, pid, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.group, t.pid != 0 && !t.idle && (matches!(nr, sysabi::SYS_CHAN_WRITE | sysabi::SYS_CHAN_READ | sysabi::SYS_HANDLE_CLOSE) || !crate::udrv::granted(t.pid)), t.group, t.uid) };
            // (A driver uses the channel the kernel gave it, see `usbprn`; it makes none itself.)
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            match nr {
                sysabi::SYS_CHAN_CREATE | sysabi::SYS_PIPE_CREATE => {
                    if !sp.user_buffer(f.rdi, 8, true) { f.rax = Errno::Fault.ret(); return rsp; }
                    let made = if nr == sysabi::SYS_PIPE_CREATE { crate::chan::pipe(group, uid) } else { crate::chan::create(group, uid) };
                    f.rax = match made {
                        Ok((a, b)) => {
                            let mut out = [0u8; 8];
                            out[..4].copy_from_slice(&a.to_le_bytes()); out[4..].copy_from_slice(&b.to_le_bytes());
                            if copy_out(sp, f.rdi, &out) { 0 } else { let _ = crate::chan::close(group, a); let _ = crate::chan::close(group, b); Errno::Fault.ret() }
                        }
                        Err(e) => e.ret(),
                    };
                }
                sysabi::SYS_CHAN_WRITE => {
                    let (h, ptr, mut len, hptr, hn) = (f.rdi as u32, f.rsi, f.rdx, f.r10, f.r8);
                    // A byte stream takes at most one message's worth per call; the caller writes the rest after.
                    let stream = crate::chan::is_stream(group, h);
                    if stream { len = len.min(sysabi::CHAN_MSG_MAX as u64); }
                    if len > sysabi::CHAN_MSG_MAX as u64 || hn > sysabi::CHAN_HANDLES_MAX as u64 { f.rax = Errno::MsgSize.ret(); return rsp; }
                    if (len > 0 && !sp.user_buffer(ptr, len, false)) || (hn > 0 && !sp.user_buffer(hptr, hn * 4, false)) { f.rax = Errno::Fault.ret(); return rsp; }
                    let (Some(data), Some(hb)) = (user_copy(sp, ptr, len), user_copy(sp, hptr, hn * 4)) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let hs: Vec<u32> = hb.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                    let uid = s.tasks[cur].as_ref().unwrap().uid;
                    f.rax = match crate::chan::write(group, h, &data, &hs, uid) {
                        Ok((c, n)) => {
                            if hs.is_empty() { wake_chan(s, c); } else { wake_chan_waiters(s); }
                            if stream { n as u64 } else { 0 }
                        }
                        Err(e) => e.ret(),
                    };
                }
                sysabi::SYS_CHAN_READ => {
                    let (h, ptr, cap, hptr, hcap) = (f.rdi as u32, f.rsi, f.rdx, f.r10, f.r8);
                    let cap = cap.min(sysabi::CHAN_MSG_MAX as u64);
                    let hcap = hcap.min(sysabi::CHAN_HANDLES_MAX as u64);
                    if (cap > 0 && !sp.user_buffer(ptr, cap, true)) || (hcap > 0 && !sp.user_buffer(hptr, hcap * 4, true)) { f.rax = Errno::Fault.ret(); return rsp; }
                    f.rax = match crate::chan::read(group, h, cap as usize, hcap as usize) {
                        Ok(crate::chan::Read::Msg(data, hs)) => {
                            let mut hb = [0u8; sysabi::CHAN_HANDLES_MAX * 4];
                            for (i, h) in hs.iter().enumerate() { hb[i * 4..i * 4 + 4].copy_from_slice(&h.to_le_bytes()); }
                            let copied = copy_out(sp, ptr, &data) && copy_out(sp, hptr, &hb[..hs.len() * 4]);
                            // Room was made: a writer waiting on a full pipe or queue may go on.
                            if let Some(c) = crate::chan::chan_of(group, h) { wake_chan(s, c); }
                            if copied { data.len() as u64 | (hs.len() as u64) << 32 } else {
                                // No received handle may be left hidden in the table on a failed copy-out.
                                for h in hs { if let Ok(cs) = crate::chan::close(group, h) { for c in cs { wake_chan(s, c); } } }
                                Errno::Fault.ret()
                            }
                        }
                        Ok(crate::chan::Read::Empty) => Errno::Again.ret(),
                        Ok(crate::chan::Read::Closed) => Errno::Pipe.ret(),
                        Err(e) => e.ret(),
                    };
                }
                sysabi::SYS_HANDLE_CLOSE => {
                    f.rax = match crate::chan::close(group, f.rdi as u32) { Ok(cs) => { for c in cs { wake_chan(s, c); } 0 } Err(e) => e.ret() };
                }
                sysabi::SYS_SOCK_LISTEN | sysabi::SYS_SOCK_CONNECT => {
                    let (ptr, len) = (f.rdi, f.rsi);
                    if len == 0 || len > sysabi::SOCK_NAME_MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
                    if !sp.user_buffer(ptr, len, false) { f.rax = Errno::Fault.ret(); return rsp; }
                    let Some(name) = user_copy(sp, ptr, len) else { f.rax = Errno::Fault.ret(); return rsp; };
                    f.rax = if nr == sysabi::SYS_SOCK_LISTEN {
                        if f.rdx & !sysabi::SOCK_PUBLIC != 0 { f.rax = Errno::Inval.ret(); return rsp; }
                        match crate::chan::listen(group, uid, &name, f.rdx & sysabi::SOCK_PUBLIC != 0) { Ok(h) => h as u64, Err(e) => e.ret() }
                    } else {
                        match crate::chan::connect(group, pid, uid, &name) { Ok((h, l)) => { wake_chan(s, l); h as u64 } Err(e) => e.ret() }
                    };
                }
                sysabi::SYS_SOCK_ACCEPT => {
                    if f.rsi != 0 && !sp.user_buffer(f.rsi, 8, true) { f.rax = Errno::Fault.ret(); return rsp; }
                    f.rax = match crate::chan::accept(group, f.rdi as u32) {
                        Ok((h, p, u)) => {
                            let mut out = [0u8; 8];
                            out[..4].copy_from_slice(&p.to_le_bytes()); out[4..].copy_from_slice(&u.to_le_bytes());
                            if f.rsi == 0 || copy_out(sp, f.rsi, &out) { h as u64 } else { let _ = crate::chan::close(group, h); Errno::Fault.ret() }
                        }
                        Err(e) => e.ret(),
                    };
                }
                _ => {
                    // chan_wait: the first ready source, else block until one is (restarted) or the deadline passes.
                    let (hptr, n, ms) = (f.rdi, f.rsi, f.rdx);
                    if n == 0 || n > sysabi::WAIT_MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
                    if !sp.user_buffer(hptr, n * 4, false) { f.rax = Errno::Fault.ret(); return rsp; }
                    let Some(hb) = user_copy(sp, hptr, n * 4) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let hs: Vec<u32> = hb.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                    let mail = s.tasks[cur].as_ref().unwrap().mcount > 0;
                    let mut chans = [0u32; sysabi::WAIT_MAX];
                    let mut found = None;
                    for (k, &h) in hs.iter().enumerate() {
                        if h == sysabi::WAIT_MAILBOX { if mail && found.is_none() { found = Some(k); } continue; }
                        match (crate::chan::ready(group, h), crate::chan::chan_of(group, h)) {
                            (Some(r), Some(c)) => { chans[k] = c; if r && found.is_none() { found = Some(k); } }
                            _ => { s.tasks[cur].as_mut().unwrap().cuntil = 0; f.rax = Errno::BadF.ret(); return rsp; }
                        }
                    }
                    let t = s.tasks[cur].as_mut().unwrap();
                    if let Some(k) = found { t.cuntil = 0; f.rax = k as u64; return rsp; }
                    let now = TICKS.load(Ordering::Relaxed);
                    let until = if t.cuntil != 0 { t.cuntil } else if ms == sysabi::MSG_FOREVER { u64::MAX } else { now.saturating_add(ms.div_ceil(10)) };
                    if ms == 0 || now >= until { t.cuntil = 0; f.rax = Errno::Again.ret(); return rsp; }
                    t.cwait = chans;
                    t.cmail = hs.contains(&sysabi::WAIT_MAILBOX);
                    t.cuntil = until;
                    t.state = State::ChanWait(until);
                    f.rax = Errno::Again.ret();
                    return switch(s, cpu, rsp);
                }
            }
            rsp
        }
        sysabi::SYS_GETRANDOM => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rsi == 0 || f.rsi > sysabi::RANDOM_MAX { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if !sp.user_buffer(f.rdi, f.rsi, true) { f.rax = Errno::Fault.ret(); return rsp; }
            // From the kernel's ChaCha20 generator, seeded from the CPU generator and the entropy pool.
            let mut buf = [0u8; sysabi::RANDOM_MAX as usize];
            aurora_crypto::rng::fill(&mut buf[..f.rsi as usize]);
            let whole = sp.write_all(f.rdi, &buf[..f.rsi as usize]);
            buf.fill(0);
            f.rax = if whole { f.rsi } else { Errno::Fault.ret() };
            rsp
        }
        sysabi::SYS_KILL => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            let pid = f.rdi as u32;
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rsi & !(0xFF | sysabi::KILL_GROUP) != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let to_group = f.rsi & sysabi::KILL_GROUP != 0;
            let sig = match f.rsi & 0xFF { 0 => sysabi::SIGKILL, n => n };
            if sig >= 32 || sysabi::SIG_KNOWN & (1 << sig) == 0 { f.rax = Errno::Inval.ret(); return rsp; }
            // System servers (file systems, media, desktop) are the kernel's own helpers: nobody signals them.
            // initd may signal the port daemons it started (its own children, under their own accounts), to stop
            // them in order.
            let init_child = |t: &Task| is_init(me) && t.parent == me && INIT_PORTS.iter().any(|n| name_is(&t.name, n));
            let may = |t: &Task| !is_init(t.pid) && (init_child(t) || (!crate::udrv::granted(t.pid) && !t.service && (uid == 0 || t.uid == uid)));
            if to_group {
                // Every process of the group the caller may signal; no allocation on this path.
                let (mut found, mut sent) = (false, 0);
                for i in 0..MAX {
                    let Some(t) = s.tasks[i].as_ref() else { continue };
                    if t.idle || t.pid == 0 || t.thread || t.state == State::Dead || t.pgid != pid { continue; }
                    found = true;
                    if may(t) { post_signal(s, i, sig); sent += 1; }
                }
                f.rax = if sent > 0 { 0 } else if found { Errno::Perm.ret() } else { Errno::Srch.ret() };
            } else {
                let Some(i) = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == pid && !t.idle && t.state != State::Dead)) else { f.rax = Errno::Srch.ret(); return rsp; };
                let t = s.tasks[i].as_ref().unwrap();
                if pid == 0 || !may(t) { f.rax = Errno::Perm.ret(); return rsp; }
                // A thread id: ending it ends that thread (as before); other signals go to its process.
                let i = if t.thread && sig != sysabi::SIGKILL {
                    let g = t.group;
                    match s.tasks.iter().position(|l| l.as_ref().is_some_and(|l| l.pid == g && l.state != State::Dead)) { Some(l) => l, None => { f.rax = Errno::Srch.ret(); return rsp; } }
                } else { i };
                post_signal(s, i, sig);
                f.rax = 0;
            }
            // Ending or stopping oneself must not return to the caller.
            if s.tasks[cur].as_ref().is_some_and(|t| t.state == State::Dead || t.stopped) { return switch(s, cpu, rsp); }
            rsp
        }
        sysabi::SYS_ARGS => {
            // Clone the leader's argument block before taking the exclusive address-space borrow.
            let (thread, group, own) = { let t = s.tasks[cur].as_ref().unwrap(); (t.thread, t.group, t.args.clone()) };
            let args = if thread { s.tasks.iter().flatten().find(|l| l.pid == group && !l.thread).map(|l| l.args.clone()).unwrap_or_default() } else { own };
            let n = args.len().min(f.rsi as usize);
            if n > 0 {
                let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
                if !sp.user_buffer(f.rdi, n as u64, true) || !sp.write_all(f.rdi, &args[..n]) { f.rax = Errno::Fault.ret(); return rsp; }
            }
            f.rax = args.len() as u64;
            rsp
        }
        sysabi::SYS_SIGMASK => {
            let (how, mask) = (f.rdi, f.rsi);
            if how > sysabi::SIG_SETMASK || mask > u32::MAX as u64 || (mask as u32) & !sysabi::SIG_KNOWN != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let (pid, group) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.group) };
            if pid == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let Some(li) = s.tasks.iter().position(|l| l.as_ref().is_some_and(|l| l.pid == group && l.state != State::Dead)) else { f.rax = Errno::Srch.ret(); return rsp; };
            let l = s.tasks[li].as_mut().unwrap();
            let old = l.sig_mask;
            let m = mask as u32;
            let new = match how { sysabi::SIG_BLOCK => old | m, sysabi::SIG_UNBLOCK => old & !m, _ => m };
            l.sig_mask = new & !((1 << sysabi::SIGKILL) | (1 << sysabi::SIGSTOP));
            // Signals unblocked now take effect: default actions (end, stop) here, handlers on the way out.
            let freed = l.sig_pending & old & !l.sig_mask;
            for sig in 1..32u64 {
                if freed & (1 << sig) == 0 { continue; }
                let l = s.tasks[li].as_mut().unwrap();
                if l.sig_handlers[sig as usize] > sysabi::SIG_IGN { interrupt_wait(l); continue; }
                l.sig_pending &= !(1 << sig);
                post_signal(s, li, sig);
            }
            f.rax = old as u64;
            if s.tasks[cur].as_ref().is_some_and(|t| t.state == State::Dead || t.stopped) { return switch(s, cpu, rsp); }
            rsp
        }
        sysabi::SYS_SIGACTION => {
            let (sig, h, tramp) = (f.rdi, f.rsi, f.rdx);
            if sig >= 32 || sysabi::SIG_KNOWN & (1 << sig) == 0 || sig == sysabi::SIGKILL || sig == sysabi::SIGSTOP { f.rax = Errno::Inval.ret(); return rsp; }
            if h > sysabi::SIG_IGN && (!(USER_BASE..USER_END).contains(&h) || !(USER_BASE..USER_END).contains(&tramp)) { f.rax = Errno::Fault.ret(); return rsp; }
            let (pid, group) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.group) };
            if pid == 0 || crate::udrv::granted(pid) { f.rax = Errno::Perm.ret(); return rsp; }
            // Handlers belong to the process (its leader), whichever thread sets them.
            let Some(l) = s.tasks.iter_mut().flatten().find(|l| l.pid == group && l.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
            let old = l.sig_handlers[sig as usize];
            l.sig_handlers[sig as usize] = h;
            if h > sysabi::SIG_IGN { l.sig_tramp = tramp; } else { l.sig_pending &= !(1 << sig); }
            f.rax = old;
            rsp
        }
        sysabi::SYS_SIGRETURN => {
            let t = s.tasks[cur].as_mut().unwrap();
            if !t.in_handler || t.thread { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            let (addr, size) = (f.rdi, sysabi::SIGFRAME_BYTES);
            if !sp.user_buffer(addr, size, false) { f.rax = Errno::Fault.ret(); return rsp; }
            let mut raw = [0u8; sysabi::SIGFRAME_BYTES as usize];
            if !sp.read_all(addr, &mut raw) { f.rax = Errno::Fault.ret(); return rsp; }
            let mut saved: Frame = plain(&raw);
            // The program wrote this memory: only user addresses and user flags come back from it.
            if !(USER_BASE..USER_END).contains(&saved.rip) || !(USER_BASE..=USER_END).contains(&saved.rsp) { f.rax = Errno::Inval.ret(); return rsp; }
            saved.cs = f.cs; saved.ss = f.ss;
            saved.rflags = (saved.rflags & USER_RFLAGS) | 0x202;
            // MXCSR bits the CPU does not support would fault in the kernel's fxrstor.
            let mask = match u32::from_le_bytes([f.fx[28], f.fx[29], f.fx[30], f.fx[31]]) { 0 => 0xFFBF, m => m };
            let mx = u32::from_le_bytes([saved.fx[24], saved.fx[25], saved.fx[26], saved.fx[27]]) & mask;
            saved.fx[24..28].copy_from_slice(&mx.to_le_bytes());
            saved.fx[28..32].copy_from_slice(&f.fx[28..32]);
            t.in_handler = false;
            *f = saved;
            rsp
        }
        sysabi::SYS_SETPGID => {
            let (me, my_sid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.sid) };
            let target = if f.rdi == 0 { me } else { f.rdi as u32 };
            let pg = if f.rsi == 0 { target } else { f.rsi as u32 };
            let Some(ti) = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == target && !t.thread && !t.idle && t.state != State::Dead)) else { f.rax = Errno::Srch.ret(); return rsp; };
            let (tparent, tsid) = { let t = s.tasks[ti].as_ref().unwrap(); (t.parent, t.sid) };
            if target != me && tparent != me { f.rax = Errno::Srch.ret(); return rsp; }
            if tsid != my_sid || tsid == target { f.rax = Errno::Perm.ret(); return rsp; }
            if pg != target && !s.tasks.iter().flatten().any(|t| t.pgid == pg && t.sid == my_sid && !t.thread && t.state != State::Dead) { f.rax = Errno::Perm.ret(); return rsp; }
            s.tasks[ti].as_mut().unwrap().pgid = pg;
            f.rax = 0;
            rsp
        }
        sysabi::SYS_SETSID => {
            let (me, thread) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.thread) };
            if thread { f.rax = Errno::Inval.ret(); return rsp; }
            // A group leader (or a process whose id names someone's group) cannot start a session.
            if s.tasks.iter().flatten().any(|t| t.pgid == me && !t.thread && t.state != State::Dead) { f.rax = Errno::Perm.ret(); return rsp; }
            let t = s.tasks[cur].as_mut().unwrap();
            t.sid = me; t.pgid = me;
            f.rax = me as u64;
            rsp
        }
        sysabi::SYS_SVC_REPORT => {
            let (pid, thread, agent) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.thread, t.agent) };
            // initd, and a person's agentd about its own units; only initd leaves something for the one after it.
            let may = is_init(pid) || agent && matches!(f.rdx, sysabi::SVC_TABLE | sysabi::SVC_DETAIL);
            if !may || thread { f.rax = Errno::Perm.ret(); return rsp; }
            let most = match f.rdx {
                sysabi::SVC_TABLE => sysabi::SVC_REPORT_MAX,
                sysabi::SVC_DETAIL => sysabi::SVC_DETAIL_MAX,
                sysabi::SVC_KEEP | sysabi::SVC_KEPT => sysabi::SVC_KEEP_MAX,
                _ => { f.rax = Errno::Inval.ret(); return rsp; }
            };
            if f.rsi as usize > most { f.rax = Errno::TooBig.ret(); return rsp; }
            // An agentd's own place, or that of one that has ended.
            let place = if !agent { 0 } else {
                let mine = AGENT_REPORTS.lock().iter().enumerate().fold(None, |best, (i, r)| if r.pid == pid { Some((i, true)) }
                    else if best.is_none() && !s.tasks.iter().flatten().any(|t| t.pid == r.pid && t.agent && t.state != State::Dead) { Some((i, false)) } else { best });
                let Some((i, mine)) = mine else { f.rax = Errno::Again.ret(); return rsp; };
                if !mine { let mut a = AGENT_REPORTS.lock(); (a[i].pid, a[i].table.1, a[i].detail.1) = (pid, 0, 0); }
                i
            };
            let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if f.rsi != 0 && !sp.user_buffer(f.rdi, f.rsi, f.rdx == sysabi::SVC_KEPT) { f.rax = Errno::Fault.ret(); return rsp; }
            // The scheduler lock is held, so these spin locks are only ever taken in this order.
            let n = f.rsi as usize;
            f.rax = 0;
            match f.rdx {
                sysabi::SVC_TABLE if agent => { let r = &mut AGENT_REPORTS.lock()[place].table; sp.read(f.rdi, &mut r.0[..n]); r.1 = n; }
                sysabi::SVC_DETAIL if agent => { let r = &mut AGENT_REPORTS.lock()[place].detail; sp.read(f.rdi, &mut r.0[..n]); r.1 = n; }
                sysabi::SVC_TABLE => { let mut r = SVC_REPORT.lock(); sp.read(f.rdi, &mut r.0[..n]); r.1 = n; }
                sysabi::SVC_DETAIL => { let mut r = SVC_DETAIL.lock(); sp.read(f.rdi, &mut r.0[..n]); r.1 = n; }
                sysabi::SVC_KEEP => { let mut r = SVC_KEEP.lock(); sp.read(f.rdi, &mut r.0[..n]); r.1 = n; }
                _ => { let r = SVC_KEEP.lock(); sp.write(f.rdi, &r.0[..n.min(r.1)]); f.rax = r.1 as u64; }
            }
            rsp
        }
        sysabi::SYS_MEM_SHRINK => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || t.thread || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi == 0 || f.rdi > t.heap { f.rax = Errno::Inval.ret(); return rsp; }
            t.req = (f.rdi, 1, 0, 0);
            t.svc = 1;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_SPAWN | sysabi::SYS_EXEC => {
            let exec = f.rax == sysabi::SYS_EXEC;
            let path = f.rdx & sysabi::SPAWN_PATH != 0;
            let max = if path { sysabi::PATH_MAX } else { 16 };
            if f.rdx & !(sysabi::SPAWN_PATH | sysabi::SPAWN_HANDLE | sysabi::SPAWN_ARGS | sysabi::SPAWN_STOPPED) != 0 || (exec && f.rdx & (sysabi::SPAWN_HANDLE | sysabi::SPAWN_STOPPED) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
            let with_args = f.rdx & sysabi::SPAWN_ARGS != 0;
            if with_args && f.r9 > sysabi::ARGS_MAX { f.rax = Errno::TooBig.ret(); return rsp; }
            if with_args && f.r9 > 0 && !s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(f.r8, f.r9, false)) { f.rax = Errno::Fault.ret(); return rsp; }
            let handle = if f.rdx & sysabi::SPAWN_HANDLE != 0 {
                let Some(ticket) = u32::try_from(f.r10).ok().and_then(|h| crate::chan::handle_ticket(s.tasks[cur].as_ref().unwrap().group, h)) else { f.rax = Errno::BadF.ret(); return rsp; };
                ticket
            } else { f.r10 };
            let (me, ok, bad) = { let t = s.tasks[cur].as_mut().unwrap(); (t.pid, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid), t.sp_mut(&mut s.spaces).map_or(true, |sp| f.rsi == 0 || f.rsi > max || !sp.user_buffer(f.rdi, f.rsi, false))) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if bad { f.rax = Errno::Fault.ret(); return rsp; }
            if exec {
                // The kernel's own helpers and initd stay what they are; a process with threads cannot be replaced.
                let t = s.tasks[cur].as_ref().unwrap();
                if is_init(me) || t.service || t.thread { f.rax = Errno::Perm.ret(); return rsp; }
                let g = t.group;
                if space_has_peer(s, g, me) { f.rax = Errno::Again.ret(); return rsp; }
            } else {
                let limit = if is_init(me) { sysabi::INIT_MAX_CHILDREN } else { sysabi::MAX_CHILDREN };
                if s.tasks.iter().flatten().filter(|c| c.parent == me && !c.idle).count() >= limit { f.rax = Errno::Again.ret(); return rsp; }
            }
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (f.rdi, f.rsi, f.rdx, handle);
            t.req2 = if with_args { (f.r8, f.r9) } else { (0, 0) };
            t.svc = if exec { 20 } else { 2 };
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_WAIT => {
            let (me, ok, bad) = { let t = s.tasks[cur].as_mut().unwrap(); (t.pid, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid), f.rsi != 0 && !t.sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(f.rsi, 8, true))) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdx & !(sysabi::WNOHANG | sysabi::WNOTIFY | sysabi::WUNTRACED | sysabi::WCONTINUED) != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            if f.rdx & sysabi::WNOTIFY != 0 { s.tasks[cur].as_mut().unwrap().notify_exit = true; f.rax = 0; return rsp; }
            if bad { f.rax = Errno::Fault.ret(); return rsp; }
            match collect_child(s, me, f.rdi as u32, f.rsi, f.rdx) {
                Some(r) => { f.rax = r; rsp }
                None if f.rdx & sysabi::WNOHANG != 0 => { f.rax = Errno::Again.ret(); rsp }
                None => {
                    let t = s.tasks[cur].as_mut().unwrap();
                    t.req = (f.rsi, f.rdx, 0, 0);
                    t.state = State::WaitChild(f.rdi as u32);
                    f.rax = Errno::Again.ret();
                    switch(s, cpu, rsp)
                }
            }
        }
        sysabi::SYS_THREAD => {
            let (me, group, ok, good) = { let t = s.tasks[cur].as_mut().unwrap(); (t.pid, t.group, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid),
                t.sp_mut(&mut s.spaces).is_some_and(|sp| sp.mapped_at(f.rdi) && f.rsi >= 64 && sp.user_buffer(f.rsi - 64, 64, true))) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if !good || f.rsi & 15 != 0 { f.rax = Errno::Fault.ret(); return rsp; }
            if s.tasks.iter().flatten().filter(|c| c.group == group && c.thread && c.state != State::Dead).count() >= sysabi::MAX_THREADS { f.rax = Errno::Again.ret(); return rsp; }
            let _ = me;
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (f.rdi, f.rsi, f.rdx, 0);
            t.svc = 3;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_FUTEX => sys_futex(s, cpu, cur, f, rsp),
        sysabi::SYS_SETPRIO | sysabi::SYS_AFFINITY => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            let pid = if f.rdi == 0 { me } else { f.rdi as u32 };
            let value = f.rsi;
            if me == 0 || s.tasks[cur].as_ref().unwrap().idle { f.rax = Errno::Perm.ret(); return rsp; }
            let call = f.rax;
            if call == sysabi::SYS_SETPRIO && value > sysabi::PRIO_REALTIME { f.rax = Errno::Inval.ret(); return rsp; }
            if call == sysabi::SYS_AFFINITY && value != NONE as u64 && value as usize >= smp::online() { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle && t.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
            if pid == 0 || crate::udrv::granted(pid) || (uid != 0 && t.uid != uid) { f.rax = Errno::Perm.ret(); return rsp; }
            if call == sysabi::SYS_SETPRIO {
                if uid != 0 && value > sysabi::PRIO_NORMAL { f.rax = Errno::Perm.ret(); return rsp; }
                f.rax = t.prio as u64;
                t.prio = value as u8;
            } else {
                if uid != 0 && value == 0 { f.rax = Errno::Perm.ret(); return rsp; }
                f.rax = if t.pin == NONE { NONE as u64 } else { t.pin as u64 };
                t.pin = value as u8;
            }
            rsp
        }
        sysabi::SYS_MSYNC => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let Some((start, len, live)) = t.sp(&s.spaces).and_then(|sp| sp.files.iter().find(|m| m.start == f.rdi).map(|m| (m.start, m.len, m.live()))) else { f.rax = Errno::Inval.ret(); return rsp; };
            if !live { f.rax = Errno::NoEnt.ret(); return rsp; }
            // Pages swapped to disk come back first (a Fault here restarts the call once they are in).
            if !t.sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(start, len, false)) { f.rax = Errno::Fault.ret(); return rsp; }
            t.req = (start, len, 0, 0);
            t.svc = 11;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_NICE => {
            let (me, uid, idle) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid, t.idle) };
            let pid = if f.rdi == 0 { me } else { f.rdi as u32 };
            let value = f.rsi as i64;
            if me == 0 || idle { f.rax = Errno::Perm.ret(); return rsp; }
            if !(sysabi::NICE_MIN..=sysabi::NICE_MAX).contains(&value) { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle && t.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
            if pid == 0 || crate::udrv::granted(pid) || is_init(pid) || (uid != 0 && t.uid != uid) { f.rax = Errno::Perm.ret(); return rsp; }
            // Only the admin may make a process more favoured.
            if uid != 0 && value < t.nice as i64 { f.rax = Errno::Perm.ret(); return rsp; }
            f.rax = (t.nice as i64 + 20) as u64;
            t.nice = value as i8;
            rsp
        }
        sysabi::SYS_OVERCOMMIT => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let old = OVERCOMMIT.load(Ordering::Relaxed);
            let (mode, ratio) = (f.rdi, f.rsi);
            if mode == sysabi::OVERCOMMIT_QUERY { f.rax = old; return rsp; }
            if uid != 0 { f.rax = Errno::Perm.ret(); return rsp; }
            if mode > sysabi::OVERCOMMIT_ALWAYS || (mode == sysabi::OVERCOMMIT_HEURISTIC && !(100..=sysabi::OVERCOMMIT_RATIO_MAX).contains(&ratio)) { f.rax = Errno::Inval.ret(); return rsp; }
            let ratio = if mode == sysabi::OVERCOMMIT_HEURISTIC { ratio } else { old >> 8 };
            OVERCOMMIT.store(mode | ratio << 8, Ordering::Relaxed);
            crate::serial::write_line(&format!("proc: commit policy {} ratio {}%, limit {} pages", ["heuristic", "strict", "always"][mode as usize], ratio, commit_limit()));
            f.rax = old;
            rsp
        }
        sysabi::SYS_CPU_SHARES => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let (who, value) = (f.rdi, f.rsi);
            if who > u32::MAX as u64 - 1 { f.rax = Errno::Inval.ret(); return rsp; }
            let who = who as u32;
            let old = s.shares.iter().find(|e| e.0 == who).map_or(sysabi::SHARES_DEFAULT, |e| e.1 as u64);
            if value == 0 { f.rax = old; return rsp; }
            if uid != 0 { f.rax = Errno::Perm.ret(); return rsp; }
            if !(sysabi::SHARES_MIN..=sysabi::SHARES_MAX).contains(&value) { f.rax = Errno::Inval.ret(); return rsp; }
            if let Some(e) = s.shares.iter_mut().find(|e| e.0 == who) {
                if value == sysabi::SHARES_DEFAULT { *e = (u32::MAX, 0); } else { e.1 = value as u32; }
            } else if value != sysabi::SHARES_DEFAULT {
                let Some(e) = s.shares.iter_mut().find(|e| e.0 == u32::MAX) else { f.rax = Errno::NoSpc.ret(); return rsp; };
                *e = (who, value as u32);
            }
            f.rax = old;
            rsp
        }
        sysabi::SYS_RLIMIT_CPU => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi == 0 || f.rdi > 86_400 { f.rax = Errno::Inval.ret(); return rsp; }
            let limit = t.ticks + f.rdi * 100;
            if t.cpu_limit != 0 && limit > t.cpu_limit { f.rax = Errno::Perm.ret(); return rsp; }
            t.cpu_limit = limit;
            f.rax = 0;
            rsp
        }
        sysabi::SYS_LIMIT => {
            let (me, group) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.group) };
            if me == 0 || s.tasks[cur].as_ref().unwrap().idle || crate::udrv::granted(me) { f.rax = Errno::Perm.ret(); return rsp; }
            // The caller's own process, or a child process (not a thread) it started.
            let target = if f.rdi == 0 { group } else {
                match s.tasks.iter().flatten().find(|t| t.pid == f.rdi as u32 && !t.idle && t.state != State::Dead) {
                    Some(t) if t.parent == me && !t.thread => t.group,
                    Some(_) => { f.rax = Errno::Perm.ret(); return rsp; }
                    None => { f.rax = Errno::Srch.ret(); return rsp; }
                }
            };
            let v = f.rdx;
            let leader = s.tasks.iter().flatten().find(|t| t.group == target && !t.thread);
            let (ticks, mem, allow, mapped, heap) = leader.map_or((0, 0, 0, 0, 0), |t| (t.ticks, t.mem_limit, t.allow, t.sp(&s.spaces).map_or(0, |sp| sp.mapped_pages()), t.heap));
            f.rax = match f.rsi {
                sysabi::LIMIT_CPU => {
                    if v == 0 || v > 86_400 { Errno::Inval.ret() } else {
                        let limit = ticks + v * 100;
                        let cur_limit = leader.map_or(0, |t| t.cpu_limit);
                        if cur_limit != 0 && limit > cur_limit { Errno::Perm.ret() } else {
                            for t in s.tasks.iter_mut().flatten() { if t.group == target { t.cpu_limit = limit; } }
                            v
                        }
                    }
                }
                sysabi::LIMIT_MEMORY => {
                    if v < sysabi::LIMIT_MEMORY_MIN { Errno::Inval.ret() }
                    else if mem != 0 && v > mem { Errno::Perm.ret() }
                    else if mapped + heap > v { Errno::NoMem.ret() }
                    else {
                        for t in s.tasks.iter_mut().flatten() { if t.group == target { t.mem_limit = v; } }
                        v
                    }
                }
                sysabi::LIMIT_CALLS => {
                    if v > u32::MAX as u64 { Errno::Inval.ret() } else {
                        let keep = allow & v as u32;
                        for t in s.tasks.iter_mut().flatten() { if t.group == target { t.allow = keep; } }
                        keep as u64
                    }
                }
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        sysabi::SYS_SET_TLS => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi != 0 && !(USER_BASE..USER_BASE + (1 << 39)).contains(&f.rdi) { f.rax = Errno::Fault.ret(); return rsp; }
            t.tls = f.rdi;
            x86_64::registers::model_specific::FsBase::write(x86_64::VirtAddr::new(t.tls));
            f.rax = 0;
            rsp
        }

        sysabi::SYS_MMAP | sysabi::SYS_MUNMAP | sysabi::SYS_MPROTECT | sysabi::SYS_SHM_OPEN | sysabi::SYS_SHM_UNLINK | sysabi::SYS_PAGEOUT => {
            let nr = f.rax;
            let ok = { let t = s.tasks[cur].as_ref().unwrap(); t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            let readable = |s: &mut Sched, ptr: u64, len: u64| s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(ptr, len, false));
            let req = match nr {
                sysabi::SYS_MMAP => {
                    let (hint, len, prot, flags, obj, extra) = (f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
                    let known = sysabi::MAP_SHM | sysabi::MAP_FILE | sysabi::MAP_PRIVATE | sysabi::MAP_POPULATE | sysabi::MAP_HUGE | sysabi::MAP_FIXED | sysabi::MAP_WRITEBACK | sysabi::MAP_SHARED;
                    if flags & sysabi::MAP_SHARED != 0 && flags & sysabi::MAP_FILE == 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    if flags & sysabi::MAP_WRITEBACK != 0 && (flags & sysabi::MAP_FILE == 0 || prot & sysabi::PROT_WRITE == 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    let fixed = flags & sysabi::MAP_FIXED != 0;
                    if fixed != (hint != 0) || (fixed && flags & (sysabi::MAP_HUGE | sysabi::MAP_FILE) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    let huge = flags & sysabi::MAP_HUGE != 0;
                    if huge && (flags & !(sysabi::MAP_HUGE | sysabi::MAP_POPULATE) != 0 || len % (sysabi::HUGE_PAGES * 4096) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    let both = flags & sysabi::MAP_SHM != 0 && flags & sysabi::MAP_FILE != 0;
                    if len == 0 || len > s.tasks[cur].as_ref().and_then(|t| t.sp(&s.spaces)).map_or(sysabi::MMAP_MAX_PAGES, |sp| sp.map_limit) * 4096 || prot & !3 != 0 || prot & 1 == 0 || flags & !known != 0 || both
                        || (flags & sysabi::MAP_PRIVATE != 0 && flags & sysabi::MAP_SHM == 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    if flags & sysabi::MAP_FILE != 0 && (extra == 0 || extra > 255 || !readable(s, obj, extra)) { f.rax = Errno::Fault.ret(); return rsp; }
                    // A memory limit (`limit` LIMIT_MEMORY) counts the heap and every mapping of the process.
                    let t = s.tasks[cur].as_ref().unwrap();
                    let (heap, mem_limit) = s.tasks.iter().flatten().find(|x| x.group == t.group && !x.thread).map_or((0, 0), |x| (x.heap, x.mem_limit));
                    if mem_limit != 0 && heap + t.sp(&s.spaces).map_or(0, |sp| sp.mapped_pages()) + len.div_ceil(4096) > mem_limit { f.rax = Errno::NoMem.ret(); return rsp; }
                    (len, prot, flags, obj, (extra, hint))
                }
                sysabi::SYS_MUNMAP | sysabi::SYS_MPROTECT | sysabi::SYS_PAGEOUT => {
                    if nr == sysabi::SYS_MPROTECT && (f.rdx & !7 != 0 || f.rdx & 1 == 0 || f.rdx & 6 == 6) { f.rax = Errno::Inval.ret(); return rsp; }
                    // Generating code is for signed system programs, not for apps.
                    if nr == sysabi::SYS_MPROTECT && f.rdx & sysabi::PROT_EXEC != 0 && s.tasks[cur].as_ref().unwrap().app { f.rax = Errno::Perm.ret(); return rsp; }
                    (f.rdi, f.rsi, f.rdx, 0, (0, 0))
                }
                _ => {
                    if f.rsi == 0 || f.rsi > sysabi::SHM_NAME_MAX { f.rax = Errno::Inval.ret(); return rsp; }
                    // Reject oversized requests before they reach the memory reclaimer.
                    if nr == sysabi::SYS_SHM_OPEN && (f.rdx > sysabi::SHM_MAX_PAGES || f.r10 & !(sysabi::SHM_CREATE | sysabi::SHM_EXCL) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    if !readable(s, f.rdi, f.rsi) { f.rax = Errno::Fault.ret(); return rsp; }
                    (f.rdi, f.rsi, f.rdx, f.r10, (0, 0))
                }
            };
            // A lazy anonymous mapping only records a region (no frame, no file, no TLB flush): made here, on the
            // caller's CPU, instead of a round trip through the kernel task (`perfbase` mmap: 4 ms a map and unmap).
            if nr == sysabi::SYS_MMAP && req.2 & (sysabi::MAP_SHM | sysabi::MAP_FILE | sysabi::MAP_HUGE | sysabi::MAP_POPULATE) == 0 {
                let pages = req.0.div_ceil(4096);
                f.rax = if committed(s).saturating_add(pages) > commit_limit() { Errno::NoMem.ret() } else {
                    match s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) {
                        Some(sp) => match sp.mmap_region(pages, req.1 & 2 != 0, paging::Kind::Anon, false, false, Vec::new(), req.4 .1) { Ok(va) => va, Err(e) => e.ret() },
                        None => Errno::Fault.ret(),
                    }
                };
                return rsp;
            }
            // Unmapping or protecting pages of a single-threaded program: no other CPU holds its translations
            // (switching address spaces drops them), so it is done here with a local flush, as the kernel task
            // would do it without a shootdown. Up to 1 MiB: this holds the scheduler lock, which every CPU needs to
            // switch tasks (8 MiB took 8 ms here); larger ranges go to the kernel task.
            if (nr == sysabi::SYS_MUNMAP || nr == sysabi::SYS_MPROTECT) && req.1 <= 1 << 20 {
                let t = s.tasks[cur].as_ref().unwrap();
                let alone = !space_has_peer(s, t.group, t.pid);
                if alone {
                    let r = match s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) {
                        Some(sp) => { sp.defer = false; if nr == sysabi::SYS_MUNMAP { sp.munmap(req.0, req.1) } else { sp.protect(req.0, req.1, req.2 & sysabi::PROT_WRITE != 0, req.2 & sysabi::PROT_EXEC != 0) } }
                        None => Err(Errno::Fault),
                    };
                    f.rax = match r { Ok(()) => 0, Err(e) => e.ret() };
                    return rsp;
                }
            }
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (req.0, req.1, req.2, req.3);
            t.req2 = req.4;
            t.svc = match nr { sysabi::SYS_MMAP => 4, sysabi::SYS_MUNMAP => 5, sysabi::SYS_MPROTECT => 6, sysabi::SYS_SHM_OPEN => 7, sysabi::SYS_PAGEOUT => 10, _ => 8 };
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_SOUND => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            // Threads share their process's streams.
            let g = t.group;
            let r = match f.rdi {
                // Made by the kernel task, which can take memory from others for it.
                sysabi::SOUND_OPEN => {
                    t.req = (0, f.rsi, 0, 0);
                    t.svc = 21;
                    t.taken = false;
                    t.state = State::Grow;
                    ask_kernel();
                    f.rax = 0;
                    return switch(s, cpu, rsp);
                }
                sysabi::SOUND_CLOSE => crate::soundport::close(g, f.rsi as u32).map(|()| { ask_kernel(); 0 }),
                sysabi::SOUND_KICK => crate::soundport::kick(g, f.rsi as u32).map(|d| { wake_sleeper(s, d); 0 }),
                sysabi::SOUND_STATE => crate::soundport::state(g).and_then(|w| {
                    let mut b = [0u8; 4 * crate::soundport::ipc::STATE_WORDS];
                    for (to, w) in b.chunks_exact_mut(4).zip(w) { to.copy_from_slice(&w.to_le_bytes()); }
                    if f.rdx < b.len() as u64 { return Err(Errno::Inval); }
                    let sp = t.sp_mut(&mut s.spaces).ok_or(Errno::Fault)?;
                    if sp.user_buffer(f.rsi, b.len() as u64, true) && sp.write_all(f.rsi, &b) { Ok(b.len() as u64) } else { Err(Errno::Fault) }
                }),
                sysabi::SOUND_CARD => crate::soundport::card(g, f.rsi == 1, f.rdx as u32, f.r10).map(|n| { ask_kernel(); n as u64 }),
                _ => Err(Errno::Inval),
            };
            f.rax = r.unwrap_or_else(|e| e.ret());
            rsp
        }
        sysabi::SYS_HELPER => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if !crate::helperport::known(f.rdi) { f.rax = Errno::Inval.ret(); return rsp; }
            t.req = (f.rdi, if f.rdi == sysabi::HELPER_MORE { f.rsi } else { 0 }, 0, 0);
            t.svc = 22;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_GPU_KICK => {
            let g = s.tasks[cur].as_ref().unwrap().group;
            f.rax = match crate::gpuport::driver_of(g) {
                Ok(d) if s.tasks.iter().flatten().any(|t| t.pid == d && t.state != State::Dead) => { wake_sleeper(s, d); 0 }
                Ok(_) => Errno::Srch.ret(),
                Err(e) => e.ret(),
            };
            rsp
        }
        sysabi::SYS_MEM_STAT => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = match f.rdi {
                sysabi::STAT_USED => user_in_use(s),
                sysabi::STAT_BUDGET => program_memory(),
                sysabi::STAT_MAP_LIMIT => t.sp(&s.spaces).map_or(0, |p| p.map_limit),
                sysabi::STAT_MAPPED => t.sp(&s.spaces).map_or(0, |p| p.mapped_pages()),
                sysabi::STAT_REGIONS => t.sp(&s.spaces).map_or(0, |p| p.regions() as u64),
                sysabi::STAT_OOM_KILLS => OOM_KILLS.load(Ordering::Relaxed),
                sysabi::STAT_FAULTS => paging::FAULTS.load(Ordering::Relaxed),
                sysabi::STAT_SHM_PAGES => crate::shm::total_pages(),
                sysabi::STAT_SWAPPED => t.sp(&s.spaces).map_or(0, |p| p.swapped_pages()),
                sysabi::STAT_SWAP_BYTES => crate::swap::RAM_BYTES.load(Ordering::Relaxed),
                sysabi::STAT_SWAP_INS => paging::SWAP_INS.load(Ordering::Relaxed),
                sysabi::STAT_HUGE => t.sp(&s.spaces).map_or(0, |p| p.huge_pages()),
                sysabi::STAT_RECLAIMED => crate::swap::RECLAIMED.load(Ordering::Relaxed),
                sysabi::STAT_DISK_PAGES => crate::swap::DISK_PAGES.load(Ordering::Relaxed),
                sysabi::STAT_DISK_READS => crate::swap::DISK_READS.load(Ordering::Relaxed),
                sysabi::STAT_SHOOTDOWNS => smp::SHOOTDOWNS.load(Ordering::Relaxed),
                sysabi::STAT_SCHED_PASSES => SCHED_PASSES.load(Ordering::Relaxed),
                sysabi::STAT_TIMER_SCANS => TIMER_SCANS.load(Ordering::Relaxed),
                sysabi::STAT_RESCHEDS => smp::RESCHEDS.load(Ordering::Relaxed),
                sysabi::STAT_WAKES => wake_latency().0,
                sysabi::STAT_WAKE_AVG_US => wake_latency().1,
                sysabi::STAT_WAKE_MAX_US => wake_latency().2,
                sysabi::STAT_PREEMPTS => PREEMPTS.load(Ordering::Relaxed),
                sysabi::STAT_BELLS => BELLS.load(Ordering::Relaxed),
                sysabi::STAT_COMMITTED => committed(s),
                sysabi::STAT_COMMIT_LIMIT => commit_limit(),
                sysabi::STAT_SYNC_RECLAIMED => SYNC_RECLAIMED.load(Ordering::Relaxed),
                sysabi::STAT_DISK_WRITES => crate::swap::DISK_WRITES.load(Ordering::Relaxed),
                sysabi::STAT_BC_HITS..=sysabi::STAT_BC_DEV_READS => crate::bcache_stats()[(f.rdi - sysabi::STAT_BC_HITS) as usize],
                sysabi::STAT_DEV_WRITES..=sysabi::STAT_DEV_FLUSHES => crate::dev_write_stats()[(f.rdi - sysabi::STAT_DEV_WRITES) as usize],
                sysabi::STAT_IO_SERVED => IO_SERVED.load(Ordering::Relaxed),
                sysabi::STAT_IO_DEFERRED => IO_DEFERRED.load(Ordering::Relaxed),
                sysabi::STAT_AIO_DONE => AIO_DONE.load(Ordering::Relaxed),
                sysabi::STAT_HEAP_FREE => { let (u, t) = crate::heap::stats(); (t.saturating_sub(u) / 4096) as u64 }
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        SYS_END => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle { f.rax = u64::MAX; return rsp; }
            t.state = State::Dead;
            t.died = TICKS.load(Ordering::Relaxed);
            if t.fault.0 == 0 { t.code = f.rdi as i32 as i64; }
            // The process ending (or any thread faulting) takes its threads with it.
            if !t.thread || t.fault.0 != 0 { let (g, c) = (t.group, t.code); end_group(s, g, c); note_exit(); }
            switch(s, cpu, rsp)
        }
        _ => { f.rax = u64::MAX; rsp }
    }
}
