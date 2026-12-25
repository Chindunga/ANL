//! Who is signed in, and their own service managers (`agentd`, docs/SERVICES.md). The kernel knows the sessions;
//! initd, which it tells of them, starts an `agentd` for each and keeps it running. initd's own account has no
//! rights to act for people: it asks for `agentd-<uid>`, and the kernel starts that under the account only while
//! that person has a session.
use super::*;

struct Person {
    uid: u32, name: String,
    /// The shell the session is about.
    shell: u32,
    /// The initd that was told, and the person's agentd (0: none).
    told: u32, agent: u32,
}
static PEOPLE: crate::klock::Mutex<Vec<Person>> = crate::klock::Mutex::new(Vec::new());

/// Someone signed in with shell `shell` (which may have been another person's until now).
pub(crate) fn signed_in(uid: u32, name: &str, shell: u32) {
    // Asked before the lock is taken: `alive` takes SCHED.
    let agent = PEOPLE.lock().iter().find(|x| x.uid == uid).map_or(0, |x| x.agent);
    let runs = agent != 0 && proc::alive(agent);
    let mut p = PEOPLE.lock();
    if let Some(x) = p.iter_mut().find(|x| x.uid == uid) {
        x.shell = shell;
        // A sign-in brings back one that was given up or told to quit. While one runs there is nothing to tell:
        // told again when it ends, initd would start it at once and forget how often it failed.
        if !runs { x.told = 0; }
    }
    else { p.push(Person { uid, name: String::from(name), shell, told: 0, agent: 0 }); }
    // The person before, whose shell it was, has no session any more (`pass` sees to the rest).
    for x in p.iter_mut().filter(|x| x.uid != uid && x.shell == shell) { x.shell = 0; }
}

/// A session's shell ended and another took its place.
pub(crate) fn shell_changed(old: u32, new: u32) { for x in PEOPLE.lock().iter_mut().filter(|x| x.shell == old) { x.shell = new; } }

/// Starts `agentd` for person `uid`, for initd.
pub(crate) fn start(uid: &str) -> Result<u32, proc::sysabi::Errno> {
    use proc::sysabi::Errno;
    let uid: u32 = uid.parse().map_err(|_| Errno::Inval)?;
    let (name, agent) = PEOPLE.lock().iter().find(|x| x.uid == uid && x.shell != 0).map(|x| (x.name.clone(), x.agent)).ok_or(Errno::Srch)?;
    if agent != 0 && proc::alive(agent) { return Err(Errno::Exist); }
    proc::end_children(agent);
    let image = PROGRAMS.iter().find(|(n, _)| *n == "agentd").map(|(_, i)| *i).ok_or(Errno::Srch)?;
    let pid = proc::spawn_held("agentd", verified("agentd", image).map_err(|_| Errno::Acces)?, uid, &name).map_err(|_| Errno::NoMem)?;
    if let Some(x) = PEOPLE.lock().iter_mut().find(|x| x.uid == uid) { x.agent = pid; }
    serial::write_line(&format!("proc: spawned agentd pid {} uid {} (by initd)", pid, uid));
    Ok(pid)
}

/// The service manager of person `uid`, while it runs.
pub(crate) fn of(uid: u32) -> Option<u32> {
    let agent = PEOPLE.lock().iter().find(|x| x.uid == uid).map_or(0, |x| x.agent);
    (agent != 0 && proc::alive(agent)).then_some(agent)
}

/// Once a pass: tells initd of sessions it has not heard of, and ends what belongs to sessions that are over.
pub(crate) fn pass(con: &Console) {
    if PEOPLE.lock().is_empty() { return; }
    let shells: Vec<u32> = core::iter::once(con.shell).chain(con.parked_shells.iter().map(|p| p.1)).collect();
    let over: Vec<Person> = { let mut p = PEOPLE.lock(); let (keep, over) = core::mem::take(&mut *p).into_iter().partition(|x| shells.contains(&x.shell)); *p = keep; over };
    let init = proc::init_pid();
    let up = init != 0 && proc::alive(init) && SHUTDOWN.load(Ordering::SeqCst) == 0;
    for x in over {
        if up { let _ = proc::kernel_send(init, format!("session-end {}", x.uid).as_bytes()); }
        if x.agent != 0 {
            let n = proc::end_children(x.agent) + proc::end(x.agent, 0, true).is_ok() as usize;
            if n > 0 { serial::write_line(&format!("session: uid {} has none any more; ended their agentd and {} service(s)", x.uid, n.saturating_sub(1))); }
        }
    }
    let waiting: Vec<(u32, u32, u32)> = PEOPLE.lock().iter().map(|x| (x.uid, x.told, x.agent)).collect();
    for (uid, told, agent) in waiting {
        // One that is running goes on through a reload of initd; the new initd hears of the person when it ends.
        let gone = agent != 0 && !proc::alive(agent);
        if gone && told != init { proc::end_children(agent); }
        let told = if up && told != init && (agent == 0 || gone) && proc::kernel_send(init, format!("session {}", uid).as_bytes()) { init } else { told };
        if let Some(x) = PEOPLE.lock().iter_mut().find(|x| x.uid == uid) { x.told = told; }
    }
}
